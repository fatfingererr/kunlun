//! Shard worker: one thread per shard processes account changes through its risk engine in order.
//!
//! - Messages are taken in batches: what the queue holds, at most [`MAX_BATCH`]. Every change of
//!   a batch is decided first; [`RiskEngine::after_batch`] then makes the batch durable, and only
//!   after it do the verdicts leave the shard, in arrival order (group commit). When it fails,
//!   the batch's approved new orders and replace requests are refused with 6000 instead.
//! - Approved order changes are wrapped in [`RiskCleared`] and sent to [`ShardSink::cleared`].
//!   The forwarding path accepts only this type, preventing orders from bypassing risk review.
//! - Rejections go to [`ShardSink::rejected`], which updates the order cache and notifies clients.
//! - Pre-checks of off-hours queued orders go to [`ShardSink::queue_checked`]; their
//!   withdrawals, reports, and buying-power restoration update only the engine state.
//! - Changed risk plans go to [`ShardSink::risk_changed`] (notification kind 6).
//! - After every batch and timer tick, the engine's readiness per market goes to
//!   [`EngineReadiness`], which the order gate reads.
//! - `DrainBarrier` lets a trading-halt flow confirm earlier changes have all been processed and
//!   their verdicts sent.
//! - An idle queue triggers periodic engine checkpoint and fsync calls.
//!
//! Workers run at normal priority, without CPU pinning or real-time scheduling.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::RecvTimeoutError;
use tracing::{debug, error, info, warn};

use kunlun_common::customer::ClientRepository;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::product::SymbolRepository;
use kunlun_common::risk::RiskChanged;
use kunlun_common::risk_management::{shard_no, AccountKey, Change, Dispatcher, Shard, ShardContext, ShardMessage};
use kunlun_common::sharding::shard_for;

use super::engine::{RiskEngine, RiskEngineFactory, RiskVerdict, UnavailableRisk};

/// Most messages one batch takes from the shard queue.
pub const MAX_BATCH: usize = 64;

/// Order change approved by risk; only a shard worker can create one.
#[derive(Debug)]
pub struct RiskCleared {
    change: Change,
}

impl RiskCleared {
    pub(in crate::risk) fn new(change: Change) -> Self {
        Self { change }
    }

    /// Contained change.
    pub fn change(&self) -> &Change {
        &self.change
    }

    /// Extract the change.
    pub fn into_change(self) -> Change {
        self.change
    }

    /// Construct directly for tests, bypassing risk review.
    #[cfg(test)]
    pub fn for_test(change: Change) -> Self {
        Self { change }
    }
}

/// Sink for shard risk decisions.
pub trait ShardSink: Send + Sync + 'static {
    /// Send an approved change to forwarding.
    fn cleared(&self, cleared: RiskCleared);
    /// Handle a rejected change.
    fn rejected(&self, change: Change, code: RejectCode, message: String);
    /// Verdict of the pre-check of an off-hours queued order.
    fn queue_checked(&self, order_id: u64, verdict: Result<(), (RejectCode, String)>);
    /// The risk plan of `account` changed: notification kind 6 to every session of the account.
    /// Nothing by default.
    fn risk_changed(&self, _account: &AccountKey, _changed: RiskChanged) {}
}

/// Position of `market` in [`Market::ALL`].
fn market_index(market: Market) -> usize {
    Market::ALL.iter().position(|m| *m == market).unwrap_or(0)
}

/// Readiness state of shard engines: whether each shard's engine runs, and per market whether
/// it can check new orders of that market now.
pub struct EngineReadiness {
    flags: Vec<AtomicBool>,
    markets: Vec<[AtomicBool; Market::ALL.len()]>,
}

impl EngineReadiness {
    /// Create with all shards unready; every market counts as ready once its shard is.
    pub fn new(shards: usize) -> Arc<Self> {
        Arc::new(Self {
            flags: (0..shards).map(|_| AtomicBool::new(false)).collect(),
            markets: (0..shards)
                .map(|_| std::array::from_fn(|_| AtomicBool::new(true)))
                .collect(),
        })
    }

    pub(crate) fn mark(&self, shard: usize, ready: bool) {
        if let Some(f) = self.flags.get(shard) {
            f.store(ready, Ordering::Release);
        }
    }

    /// Record whether the engine of `shard` can check new orders of `market`.
    pub(crate) fn mark_market(&self, shard: usize, market: Market, ready: bool) {
        if let Some(m) = self.markets.get(shard) {
            m[market_index(market)].store(ready, Ordering::Release);
        }
    }

    /// Whether all shards are ready.
    pub fn all_ready(&self) -> bool {
        !self.flags.is_empty() && self.flags.iter().all(|f| f.load(Ordering::Acquire))
    }

    /// Whether every shard is ready and its engine can check new orders of `market`.
    pub fn market_ready(&self, market: Market) -> bool {
        let i = market_index(market);
        self.all_ready() && self.markets.iter().all(|m| m[i].load(Ordering::Acquire))
    }

    /// Number of ready shards.
    pub fn ready_count(&self) -> usize {
        self.flags.iter().filter(|f| f.load(Ordering::Acquire)).count()
    }
}

/// Build account-hashed shards and return the dispatcher and each shard's receiver.
///
/// The map covers all accounts in client data. `shard_for(full_account)` selects a shard;
/// `route_single` returns `Err` for an unknown account so the caller can reject the order.
pub fn build_shards(clients: &dyn ClientRepository, count: usize, capacity: usize) -> (Arc<Dispatcher>, Vec<Shard>) {
    build_shards_with(clients, count, capacity, false)
}

/// [`build_shards`]; with `hash_fallback`, accounts that are not in the client data at start
/// (added later by a directory publication) are routed to their shard by the same hash.
pub fn build_shards_with(
    clients: &dyn ClientRepository,
    count: usize,
    capacity: usize,
    hash_fallback: bool,
) -> (Arc<Dispatcher>, Vec<Shard>) {
    let count = count.max(1);
    let mut txs = Vec::with_capacity(count);
    let mut rxs = Vec::with_capacity(count);
    for _ in 0..count {
        let (tx, rx) = crossbeam_channel::bounded(capacity.max(1));
        txs.push(tx);
        rxs.push(rx);
    }
    let mut mapping = HashMap::new();
    let mut per_shard: Vec<HashSet<AccountKey>> = vec![HashSet::new(); count];
    for rec in clients.all() {
        let idx = shard_for(&rec.full_account.to_string(), count);
        let key = AccountKey::from(&rec.full_account);
        per_shard[idx].insert(key.clone());
        mapping.insert(key, idx);
    }
    let shards = rxs
        .into_iter()
        .zip(per_shard)
        .enumerate()
        .map(|(id, (rx, accounts))| Shard {
            id,
            rx,
            ctx: ShardContext { accounts, shard_id: id },
        })
        .collect();
    let dispatcher = Dispatcher::new(txs, mapping);
    (
        Arc::new(if hash_fallback {
            dispatcher.with_hash_fallback()
        } else {
            dispatcher
        }),
        shards,
    )
}

/// Start every shard worker.
pub fn spawn_shard_workers(
    shards: Vec<Shard>,
    factory: &dyn RiskEngineFactory,
    symbols: &dyn SymbolRepository,
    clients: &dyn ClientRepository,
    sink: Arc<dyn ShardSink>,
    readiness: Arc<EngineReadiness>,
    checkpoint_interval: Duration,
) -> Vec<JoinHandle<()>> {
    let mut handles = Vec::with_capacity(shards.len());
    for shard in shards {
        let idx = shard.id;
        let (engine, ready): (Box<dyn RiskEngine>, bool) = match factory.create(idx, symbols, clients) {
            Ok(e) => (e, true),
            Err(e) => {
                error!(
                    "account.shard: engine.create.failed shd={} err=\"{e:#}\"",
                    shard_no(idx)
                );
                (
                    Box::new(UnavailableRisk {
                        reason: format!("{e:#}"),
                    }),
                    false,
                )
            }
        };
        info!(
            "account.shard: worker.start shd={} engine={} accounts={}",
            shard_no(idx),
            engine.name(),
            shard.ctx.accounts.len()
        );
        readiness.mark(idx, ready);
        let worker =
            ShardWorker::new(shard, engine, sink.clone(), checkpoint_interval).with_readiness(readiness.clone());
        worker.publish_readiness();
        let spawned = std::thread::Builder::new()
            .name(format!("shard-worker-{}", shard_no(idx)))
            .spawn(move || worker.run());
        match spawned {
            Ok(h) => handles.push(h),
            Err(e) => {
                readiness.mark(idx, false);
                error!("account.shard: worker.spawn.failed shd={} err=\"{e}\"", shard_no(idx));
            }
        }
    }
    handles
}

/// What one change of a batch produced, held until the end of the batch.
enum Outcome {
    /// A new order, cancel, or replace request: forward or refuse.
    Verdict(RiskVerdict),
    /// The pre-check of an off-hours queued order.
    Checked(u64, Result<(), (RejectCode, String)>),
    /// Engine state only.
    Applied,
}

/// Worker for one shard.
pub struct ShardWorker {
    shard: Shard,
    engine: Box<dyn RiskEngine>,
    sink: Arc<dyn ShardSink>,
    checkpoint_interval: Duration,
    readiness: Option<Arc<EngineReadiness>>,
}

impl ShardWorker {
    /// Create for tests and custom startup flows.
    pub fn new(
        shard: Shard,
        engine: Box<dyn RiskEngine>,
        sink: Arc<dyn ShardSink>,
        checkpoint_interval: Duration,
    ) -> Self {
        Self {
            shard,
            engine,
            sink,
            checkpoint_interval,
            readiness: None,
        }
    }

    /// Publish the engine's readiness per market to `readiness` after every batch.
    pub fn with_readiness(mut self, readiness: Arc<EngineReadiness>) -> Self {
        self.readiness = Some(readiness);
        self
    }

    /// Main loop; exits when the queue closes or `ShutdownEngine` arrives.
    pub fn run(mut self) {
        let shd = shard_no(self.shard.id);
        let mut last_checkpoint = Instant::now();
        loop {
            match self.shard.rx.recv_timeout(self.checkpoint_interval) {
                Ok(first) => {
                    let mut batch = Vec::with_capacity(8);
                    batch.push(first);
                    while batch.len() < MAX_BATCH {
                        match self.shard.rx.try_recv() {
                            Ok(m) => batch.push(m),
                            Err(_) => break,
                        }
                    }
                    if !self.handle_batch(shd, batch) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.persist(shd);
                    info!("account.shard: worker.stop.disconnected shd={shd}");
                    return;
                }
            }
            if last_checkpoint.elapsed() >= self.checkpoint_interval {
                self.persist(shd);
                self.finish(shd, Vec::new());
                last_checkpoint = Instant::now();
            }
        }
    }

    /// Handle one batch; return `false` once the worker stops.
    fn handle_batch(&mut self, shd: usize, batch: Vec<ShardMessage>) -> bool {
        let mut pending = Vec::with_capacity(batch.len());
        for msg in batch {
            match msg {
                ShardMessage::Change(change) => {
                    let outcome = self.decide(&change);
                    pending.push((change, outcome));
                }
                ShardMessage::Directory(update) => {
                    debug!(
                        "account.shard: directory shd={shd} gen={} accounts={}",
                        update.generation,
                        update.entries.len()
                    );
                    self.engine.on_directory(&update);
                }
                ShardMessage::RiskBaseline(baseline) => {
                    debug!(
                        "account.shard: risk.baseline shd={shd} day={} accounts={}",
                        baseline.day,
                        baseline.accounts.len()
                    );
                    self.engine.on_baseline(&baseline);
                }
                ShardMessage::InitEngine => {
                    info!(
                        "account.shard: engine.init.ignored shd={shd} engine={}",
                        self.engine.name()
                    );
                }
                ShardMessage::DrainBarrier { ack_tx } => {
                    self.finish(shd, std::mem::take(&mut pending));
                    if ack_tx.send(()).is_err() {
                        debug!("account.shard: drain.ack.receiver.gone shd={shd}");
                    }
                }
                ShardMessage::ShutdownEngine => {
                    self.finish(shd, std::mem::take(&mut pending));
                    self.persist(shd);
                    info!("account.shard: worker.stop shd={shd}");
                    return false;
                }
            }
        }
        self.finish(shd, pending);
        true
    }

    fn persist(&mut self, shd: usize) {
        if let Err(e) = self.engine.checkpoint() {
            warn!("account.shard: engine.checkpoint.failed shd={shd} err=\"{e}\"");
        }
        if let Err(e) = self.engine.fsync() {
            warn!("account.shard: engine.fsync.failed shd={shd} err=\"{e}\"");
        }
    }

    /// Let the engine decide one change; nothing leaves the shard yet.
    fn decide(&mut self, change: &Change) -> Outcome {
        match change {
            Change::Order { account, order, .. } => Outcome::Verdict(self.engine.check_new_order(account, order)),
            Change::CancelOrder { account, cancel, .. } => Outcome::Verdict(self.engine.check_cancel(account, cancel)),
            Change::ReplaceOrder { account, replace, .. } => {
                Outcome::Verdict(self.engine.check_replace(account, replace))
            }
            Change::Reply { account, reply, .. } => {
                self.engine.apply_report(account, reply);
                Outcome::Applied
            }
            Change::ReleaseQuota {
                account_key,
                order_id,
                reason,
            } => {
                self.engine.release(account_key, *order_id, *reason);
                Outcome::Applied
            }
            Change::ReplaceQuotaRestore {
                account_key,
                orig_order_id,
                reason,
            } => {
                self.engine.restore_replace(account_key, *orig_order_id, reason);
                Outcome::Applied
            }
            Change::QueueCheck {
                account,
                order,
                exposure,
            } => {
                let verdict = match self.engine.check_queued(account, order, exposure) {
                    RiskVerdict::Pass => Ok(()),
                    RiskVerdict::Reject { code, message } => Err((code, message)),
                };
                Outcome::Checked(order.order_id, verdict)
            }
            Change::QueueWithdrawn {
                account_key,
                order_id,
                reason,
            } => {
                self.engine.release_queued(account_key, *order_id, reason);
                Outcome::Applied
            }
        }
    }

    /// End of a batch: the engine makes it durable, then the verdicts leave in arrival order,
    /// then the notifications of changed risk plans, then the readiness per market.
    fn finish(&mut self, shd: usize, pending: Vec<(Change, Outcome)>) {
        let durable = self.engine.after_batch();
        if let Err(e) = &durable {
            warn!(
                "account.shard: batch.not_durable shd={shd} changes={} err=\"{e:#}\"",
                pending.len()
            );
        }
        for (change, outcome) in pending {
            match outcome {
                Outcome::Verdict(RiskVerdict::Pass) => match (&durable, &change) {
                    (Err(e), Change::Order { .. } | Change::ReplaceOrder { .. }) => {
                        self.sink
                            .rejected(change, RejectCode::ServiceNotReady, format!("risk engine error: {e:#}"));
                    }
                    _ => self.sink.cleared(RiskCleared::new(change)),
                },
                Outcome::Verdict(RiskVerdict::Reject { code, message }) => self.sink.rejected(change, code, message),
                Outcome::Checked(order_id, verdict) => self.sink.queue_checked(order_id, verdict),
                Outcome::Applied => {}
            }
        }
        for (account, changed) in self.engine.take_notices() {
            self.sink.risk_changed(&account, changed);
        }
        self.publish_readiness();
    }

    /// Publish the engine's readiness per market.
    fn publish_readiness(&self) {
        if let Some(r) = &self.readiness {
            for m in Market::ALL {
                r.mark_market(self.shard.id, m, self.engine.ready(m));
            }
        }
    }

    /// Handle one change as a batch of its own.
    pub fn handle_change(&mut self, change: Change) {
        let shd = shard_no(self.shard.id);
        let outcome = self.decide(&change);
        self.finish(shd, vec![(change, outcome)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::risk::engine::{PassThroughFactory, PassThroughRisk};
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::customer::FileClientRepository;
    use kunlun_common::market::Price;
    use kunlun_common::order_types::{OrdType, Side, TimeInForce};
    use kunlun_common::product::StaticSymbolRepository;
    use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace};
    use parking_lot::Mutex;

    #[derive(Default)]
    struct Collect {
        cleared: Mutex<Vec<u64>>,
        rejected: Mutex<Vec<(u64, RejectCode)>>,
        checked: Mutex<Vec<(u64, Option<RejectCode>)>>,
        changed: Mutex<Vec<(AccountKey, RiskChanged)>>,
        log: Option<Log>,
    }

    impl ShardSink for Collect {
        fn cleared(&self, c: RiskCleared) {
            let id = c.change().order_id().unwrap_or(0);
            if let Some(log) = &self.log {
                log.lock().push(format!("cleared {id}"));
            }
            self.cleared.lock().push(id);
        }
        fn rejected(&self, change: Change, code: RejectCode, _m: String) {
            self.rejected.lock().push((change.order_id().unwrap_or(0), code));
        }
        fn queue_checked(&self, order_id: u64, verdict: Result<(), (RejectCode, String)>) {
            self.checked.lock().push((order_id, verdict.err().map(|(c, _)| c)));
        }
        fn risk_changed(&self, account: &AccountKey, changed: RiskChanged) {
            self.changed.lock().push((account.clone(), changed));
        }
    }

    struct RejectAll;
    impl RiskEngine for RejectAll {
        fn name(&self) -> &'static str {
            "reject_all"
        }
        fn check_new_order(&mut self, _a: &AccountKey, _o: &OrderNew) -> RiskVerdict {
            RiskVerdict::reject("no")
        }
        fn check_replace(&mut self, _a: &AccountKey, _r: &OrderReplace) -> RiskVerdict {
            RiskVerdict::reject("no")
        }
    }

    type Log = Arc<Mutex<Vec<String>>>;

    /// Engine that records holds and flushes in `log`, fails its flush on demand, is not ready
    /// for A-shares, and reports one changed risk plan per batch that held something.
    struct Journal {
        log: Log,
        fail_flush: bool,
        held: Vec<AccountKey>,
    }

    impl RiskEngine for Journal {
        fn name(&self) -> &'static str {
            "journal"
        }
        fn check_new_order(&mut self, a: &AccountKey, o: &OrderNew) -> RiskVerdict {
            self.log.lock().push(format!("hold {}", o.order_id));
            self.held.push(a.clone());
            RiskVerdict::Pass
        }
        fn check_replace(&mut self, _a: &AccountKey, r: &OrderReplace) -> RiskVerdict {
            self.log.lock().push(format!("hold {}", r.order_id));
            RiskVerdict::Pass
        }
        fn ready(&self, market: Market) -> bool {
            market != Market::CnA
        }
        fn after_batch(&mut self) -> anyhow::Result<()> {
            self.log.lock().push("fsync".into());
            if self.fail_flush {
                anyhow::bail!("disk full");
            }
            Ok(())
        }
        fn take_notices(&mut self) -> Vec<(AccountKey, RiskChanged)> {
            let day = "2026-11-10".parse().unwrap();
            std::mem::take(&mut self.held)
                .into_iter()
                .map(|a| (a, RiskChanged { day, version: 1 }))
                .collect()
        }
    }

    fn clients() -> FileClientRepository {
        FileClientRepository::from_toml_str(
            r#"
[[client]]
full_account = "A0010000001"
markets = ["fx"]
[[client]]
full_account = "A0010000002"
markets = ["fx"]
[[client]]
full_account = "A0010000003"
markets = ["fx"]
"#,
        )
        .unwrap()
    }

    fn new_order(id: u64) -> Change {
        Change::from_new_order(
            OrderNew {
                order_id: id,
                full_account: FullAccount::from_parts("A001", "0000001").unwrap(),
                client_order_id: format!("c{id}"),
                market: Some(Market::Fx),
                symbol: "EURUSD".into(),
                side: Side::Buy,
                ord_type: OrdType::Limit,
                tif: TimeInForce::Day,
                price: Price::new(1, 0).unwrap(),
                qty: 1,
            },
            9,
        )
    }

    fn cancel(id: u64, orig: u64) -> Change {
        let fa = FullAccount::from_parts("A001", "0000001").unwrap();
        Change::CancelOrder {
            account: AccountKey::from(&fa),
            cancel: Arc::new(OrderCancel {
                order_id: id,
                orig_order_id: orig,
                full_account: fa,
                client_order_id: format!("x{id}"),
                orig_client_order_id: format!("c{orig}"),
            }),
            session_id: 9,
            forward_packet: None,
        }
    }

    #[test]
    fn hash_mapping_covers_all_clients() {
        let (dispatcher, shards) = build_shards(&clients(), 2, 16);
        assert_eq!(dispatcher.num_shards(), 2);
        let total: usize = shards.iter().map(|s| s.ctx.accounts.len()).sum();
        assert_eq!(total, 3);
        let key = AccountKey::new("A001", "0000002");
        let expected = shard_for("A0010000002", 2);
        assert_eq!(dispatcher.route_shard(&key), Some(expected));
        assert!(dispatcher.route_shard(&AccountKey::new("A001", "0000009")).is_none());
    }

    #[test]
    fn worker_passes_rejects_and_drains() {
        let (dispatcher, shards) = build_shards(&clients(), 1, 16);
        let sink = Arc::new(Collect::default());
        let readiness = EngineReadiness::new(1);
        let handles = spawn_shard_workers(
            shards,
            &PassThroughFactory,
            &StaticSymbolRepository::empty(),
            &clients(),
            sink.clone(),
            readiness.clone(),
            Duration::from_millis(20),
        );
        assert!(readiness.all_ready());
        assert!(readiness.market_ready(Market::Fx) && readiness.market_ready(Market::CnA));
        dispatcher.route_single(new_order(1)).unwrap();
        dispatcher.route_single(new_order(2)).unwrap();
        let (tx, rx) = crossbeam_channel::bounded(1);
        dispatcher.broadcast(|| ShardMessage::DrainBarrier { ack_tx: tx.clone() });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(*sink.cleared.lock(), vec![1, 2]);
        dispatcher.broadcast(|| ShardMessage::ShutdownEngine);
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn rejecting_engine_goes_to_sink_rejected() {
        let (_dispatcher, mut shards) = build_shards(&clients(), 1, 16);
        let sink = Arc::new(Collect::default());
        let mut worker = ShardWorker::new(
            shards.remove(0),
            Box::new(RejectAll),
            sink.clone(),
            Duration::from_millis(10),
        );
        worker.handle_change(new_order(5));
        assert_eq!(*sink.rejected.lock(), vec![(5, RejectCode::RiskRejected)]);
        let mut worker2 = ShardWorker::new(
            build_shards(&clients(), 1, 1).1.remove(0),
            Box::new(PassThroughRisk),
            sink.clone(),
            Duration::from_millis(10),
        );
        worker2.handle_change(new_order(6));
        assert_eq!(*sink.cleared.lock(), vec![6]);
    }

    #[test]
    fn queue_pre_checks_answer_the_queue_and_never_reach_forwarding() {
        let sink = Arc::new(Collect::default());
        let mut worker = ShardWorker::new(
            build_shards(&clients(), 1, 4).1.remove(0),
            Box::new(PassThroughRisk),
            sink.clone(),
            Duration::from_millis(10),
        );
        let Change::Order { order, .. } = new_order(7) else {
            unreachable!()
        };
        worker.handle_change(Change::queue_check(
            (*order).clone(),
            kunlun_common::risk_management::QueuedExposure::default(),
        ));
        let withdrawn = Change::QueueWithdrawn {
            account_key: AccountKey::new("A001", "0000001"),
            order_id: 7,
            reason: "canceled".into(),
        };
        worker.handle_change(withdrawn);
        assert_eq!(*sink.checked.lock(), vec![(7, None)]);
        assert!(sink.cleared.lock().is_empty() && sink.rejected.lock().is_empty());
    }

    #[test]
    fn a_batch_is_flushed_before_any_of_its_orders_is_forwarded() {
        let log: Log = Arc::default();
        let (dispatcher, mut shards) = build_shards(&clients(), 1, 16);
        let sink = Arc::new(Collect {
            log: Some(log.clone()),
            ..Collect::default()
        });
        let engine = Journal {
            log: log.clone(),
            fail_flush: false,
            held: Vec::new(),
        };
        let readiness = EngineReadiness::new(1);
        readiness.mark(0, true);
        let worker = ShardWorker::new(
            shards.remove(0),
            Box::new(engine),
            sink.clone(),
            Duration::from_secs(60),
        )
        .with_readiness(readiness.clone());
        // Three orders wait in the queue before the worker starts: one batch.
        for id in 1..=3 {
            dispatcher.route_single(new_order(id)).unwrap();
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        dispatcher.broadcast(|| ShardMessage::DrainBarrier { ack_tx: tx.clone() });
        let handle = std::thread::spawn(move || worker.run());
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            log.lock()[..7],
            [
                "hold 1",
                "hold 2",
                "hold 3",
                "fsync",
                "cleared 1",
                "cleared 2",
                "cleared 3"
            ]
        );
        // The notices of the batch follow its verdicts; the readiness per market is published.
        assert_eq!(sink.changed.lock().len(), 3);
        assert!(readiness.market_ready(Market::Fx));
        assert!(!readiness.market_ready(Market::CnA));
        dispatcher.broadcast(|| ShardMessage::ShutdownEngine);
        handle.join().unwrap();
    }

    #[test]
    fn a_batch_that_cannot_be_made_durable_refuses_its_orders() {
        let log: Log = Arc::default();
        let sink = Arc::new(Collect::default());
        let engine = Journal {
            log: log.clone(),
            fail_flush: true,
            held: Vec::new(),
        };
        let mut worker = ShardWorker::new(
            build_shards(&clients(), 1, 4).1.remove(0),
            Box::new(engine),
            sink.clone(),
            Duration::from_millis(10),
        );
        worker.handle_change(new_order(8));
        worker.handle_change(cancel(9, 8));
        assert_eq!(*sink.rejected.lock(), vec![(8, RejectCode::ServiceNotReady)]);
        assert_eq!(
            *sink.cleared.lock(),
            vec![9],
            "a cancel holds nothing and still goes out"
        );
    }
}
