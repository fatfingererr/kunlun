//! Tests of the release task: the queue, the intake, the shard workers with an injected risk
//! engine, and a forwarding consumer standing in for K5, driven by a [`ManualClock`].

use super::*;

use std::path::Path;
use std::sync::atomic::AtomicU32;

use chrono::{NaiveDateTime, TimeZone};
use tokio::sync::mpsc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::clordid::decode;
use kunlun_common::customer::{ClientRepository, FileClientRepository};
use kunlun_common::market::Price;
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::product::{StaticSymbolRepository, SymbolRepository};
use kunlun_common::risk_management::{AccountKey, ShardMessage};
use kunlun_common::wire::client::{Cancel, NewOrder, OrderStatus, Reject, Replace};
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::link::{DownBody, LinkDown, Target};
use kunlun_common::wire::order::OrderReplace;

use crate::clordid::tests::test_key;
use crate::config::{AccountConfig, LimitsSection};
use crate::forward::{ForwardItem, ForwardSink, Forwarder, LinkFlags};
use crate::gate::{HaltCauses, HaltFlags, MarketScope};
use crate::ingress::OrderIntake;
use crate::link::Downlink;
use crate::order_id::{IdRange, OrderIdAllocator, RangeCheckpoint, RangeSource};
use crate::queue::store::QUEUE_WAL_FILE;
use crate::queue::{ManualClock, QueueAdminError, QueueStore, QueuedRecord};
use crate::risk::{
    build_shards, spawn_shard_workers, EngineReadiness, PassThroughFactory, RiskEngine, RiskEngineFactory, RiskVerdict,
};
use crate::wal::{WalHandle, ORDER_WAL_MAGIC};
use kunlun_common::risk_management::QueuedExposure;

const WAIT: Duration = Duration::from_secs(5);
/// Session the test orders come from.
const SESSION: u64 = 7;
/// Service trading day of the A-share release on Thursday 2026-11-05 at 09:29 Shanghai time.
const THURSDAY: u32 = 20_261_105;

/// Instant of a Shanghai local time `YYYY-MM-DD HH:MM:SS`.
fn sh(s: &str) -> DateTime<Utc> {
    let local = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
    chrono_tz::Asia::Shanghai
        .from_local_datetime(&local)
        .single()
        .unwrap()
        .with_timezone(&Utc)
}

fn fa() -> FullAccount {
    "A0010000001".parse().unwrap()
}

fn px(m: i64, s: u8) -> Price {
    Price::new(m, s).unwrap()
}

fn limit(client_ref: u32, symbol: &str, qty: u64) -> NewOrder {
    NewOrder {
        full_account: fa(),
        client_ref,
        market: None,
        symbol: symbol.to_string(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: px(168_800, 2),
        qty,
    }
}

struct NoSource;

#[async_trait::async_trait]
impl RangeSource for NoSource {
    async fn fetch(&self) -> anyhow::Result<IdRange> {
        anyhow::bail!("no ranges in tests")
    }
}

/// Risk engine that rejects the new orders of one symbol.
struct RejectSymbol(&'static str);

impl RiskEngine for RejectSymbol {
    fn name(&self) -> &'static str {
        "reject_symbol"
    }
    fn check_new_order(&mut self, _a: &AccountKey, o: &OrderNew) -> RiskVerdict {
        if o.symbol == self.0 {
            RiskVerdict::reject(format!("{} not allowed", o.symbol))
        } else {
            RiskVerdict::Pass
        }
    }
    fn check_replace(&mut self, _a: &AccountKey, _r: &OrderReplace) -> RiskVerdict {
        RiskVerdict::Pass
    }
}

struct RejectSymbolFactory(&'static str);

impl RiskEngineFactory for RejectSymbolFactory {
    fn create(
        &self,
        _shard: usize,
        _s: &dyn SymbolRepository,
        _c: &dyn ClientRepository,
    ) -> anyhow::Result<Box<dyn RiskEngine>> {
        Ok(Box::new(RejectSymbol(self.0)))
    }
}

/// Orders the risk engine heard were withdrawn from the queue, with the reason.
type Withdrawn = Arc<parking_lot::Mutex<Vec<(u64, String)>>>;

/// Risk engine that lets an account queue one order at a time and records withdrawals.
struct OneQueued(Withdrawn);

impl RiskEngine for OneQueued {
    fn name(&self) -> &'static str {
        "one_queued"
    }
    fn check_new_order(&mut self, _a: &AccountKey, _o: &OrderNew) -> RiskVerdict {
        RiskVerdict::Pass
    }
    fn check_replace(&mut self, _a: &AccountKey, _r: &OrderReplace) -> RiskVerdict {
        RiskVerdict::Pass
    }
    fn check_queued(&mut self, _a: &AccountKey, o: &OrderNew, queued: &QueuedExposure) -> RiskVerdict {
        if queued.orders > 0 {
            return RiskVerdict::reject(format!(
                "{} order(s) of {} queued already; buy qty {} + {}",
                queued.orders, o.full_account, queued.buy_qty, o.qty
            ));
        }
        RiskVerdict::Pass
    }
    fn release_queued(&mut self, _a: &AccountKey, order_id: u64, reason: &str) {
        self.0.lock().push((order_id, reason.to_string()));
    }
}

struct OneQueuedFactory(Withdrawn);

impl RiskEngineFactory for OneQueuedFactory {
    fn create(
        &self,
        _shard: usize,
        _s: &dyn SymbolRepository,
        _c: &dyn ClientRepository,
    ) -> anyhow::Result<Box<dyn RiskEngine>> {
        Ok(Box::new(OneQueued(self.0.clone())))
    }
}

/// `[offhours_queue]` keys, and keys of `[offhours_queue.markets.cna]`.
#[derive(Default)]
struct Extra {
    queue: &'static str,
    cna: &'static str,
}

fn config(data: &Path, extra: &Extra) -> AccountConfig {
    let text = format!(
        "[account]\ndata_dir = \"{}\"\n\n[offhours_queue]\nenabled = true\nrelease_rate_per_sec = 50\n{}\n\n[offhours_queue.markets.cna]\nenabled = true\n{}\n\n{}",
        data.display().to_string().replace('\\', "/"),
        extra.queue,
        extra.cna,
        crate::config::tests::key_section()
    );
    AccountConfig::from_toml_str(&text).unwrap()
}

struct Harness {
    clock: ManualClock,
    queue: Arc<OffHoursQueue>,
    cache: Arc<OrderCache>,
    intake: Arc<OrderIntake>,
    notices: Arc<OrderNotices>,
    day: Arc<AtomicU32>,
    releaser: Releaser,
    links: Arc<LinkFlags>,
    halts: Arc<HaltFlags>,
    readiness: Arc<EngineReadiness>,
    metrics: Arc<Metrics>,
    dispatcher: Arc<Dispatcher>,
    down: mpsc::Receiver<LinkDown>,
    forwarded: mpsc::UnboundedReceiver<OrderNew>,
}

impl Harness {
    async fn start(
        data: &Path,
        at: DateTime<Utc>,
        factory: &dyn RiskEngineFactory,
        extra: &Extra,
        service_day: u32,
    ) -> Self {
        Self::start_cfg(&config(data, extra), at, factory, service_day).await
    }

    async fn start_cfg(
        cfg: &AccountConfig,
        at: DateTime<Utc>,
        factory: &dyn RiskEngineFactory,
        service_day: u32,
    ) -> Self {
        let clock = ManualClock::new(at);
        let cache = Arc::new(OrderCache::new(Arc::new(WalHandle::disabled("order", ORDER_WAL_MAGIC))));
        let queue = Arc::new(OffHoursQueue::open(cfg, clock.clock(), &cache).unwrap());
        let metrics = Arc::new(Metrics::default());
        let (downlink, down) = Downlink::new(1_024, metrics.clone());
        let clients = FileClientRepository::from_toml_str(crate::gate::tests::CLIENTS).unwrap();
        let (dispatcher, shards) = build_shards(&clients, 2, 64);
        let notices = OrderNotices::new(
            cache.clone(),
            downlink,
            dispatcher.clone(),
            metrics.clone(),
            Arc::new(kunlun_common::audit::NoopAuditSink),
            queue.clone(),
        );
        let (forwarder, mut forward_rx) = Forwarder::new(64);
        spawn_shard_workers(
            shards,
            factory,
            &StaticSymbolRepository::empty(),
            &clients,
            ForwardSink::new(forwarder, notices.clone()),
            EngineReadiness::new(2),
            Duration::from_millis(20),
        );
        // Stands in for the forwarding task and K5: every cleared order counts as forwarded.
        let (sent_tx, forwarded) = mpsc::unbounded_channel();
        let consumer = notices.clone();
        tokio::spawn(async move {
            while let Some(item) = forward_rx.recv().await {
                match item {
                    ForwardItem::Cleared(c) => {
                        if let Change::Order { order, .. } = c.into_change() {
                            consumer.order_forwarded(&order.full_account, order.order_id, 1);
                            let _ = sent_tx.send((*order).clone());
                        }
                    }
                    ForwardItem::Barrier(ack) => {
                        let _ = ack.send(());
                    }
                }
            }
        });
        let fixture = crate::gate::tests::fixture(LimitsSection::default());
        let gate = Arc::new(fixture.gate);
        let ids = OrderIdAllocator::new(
            Arc::new(NoSource),
            cache.clone() as Arc<dyn RangeCheckpoint>,
            0.1,
            Duration::from_millis(10),
        );
        ids.install(IdRange {
            start: 1_000,
            end: 2_000,
        });
        let day = Arc::new(AtomicU32::new(service_day));
        let clordids = ClOrdIdAssigner::new(test_key(), day.clone());
        let intake = Arc::new(OrderIntake {
            gate: gate.clone(),
            ids,
            clordids: clordids.clone(),
            cache: cache.clone(),
            dispatcher: dispatcher.clone(),
            notices: notices.clone(),
            metrics: metrics.clone(),
            id_wait: Duration::from_millis(100),
            queue: queue.clone(),
        });
        let releaser = Releaser::new(
            queue.clone(),
            cache.clone(),
            gate,
            clordids,
            dispatcher.clone(),
            notices.clone(),
            metrics.clone(),
            Duration::from_millis(50),
            50,
        );
        Self {
            clock,
            queue,
            cache,
            intake,
            notices,
            day,
            releaser,
            links: fixture.links,
            halts: fixture.halts,
            readiness: fixture.readiness,
            metrics,
            dispatcher,
            down,
            forwarded,
        }
    }

    async fn default_at(data: &Path, at: &str) -> Self {
        Self::start(data, sh(at), &PassThroughFactory, &Extra::default(), THURSDAY).await
    }

    fn at(&self, local: &str) {
        self.clock.set(sh(local));
    }

    async fn submit(&self, order: NewOrder) {
        self.intake.new_order(SESSION, order, b"").await;
    }

    /// The next order status sent downlink, with its target.
    async fn status(&mut self) -> (Target, OrderStatus) {
        let deadline = Instant::now() + WAIT;
        loop {
            match self.down.try_recv() {
                Ok(LinkDown {
                    target,
                    body: DownBody::OrderStatus(s),
                }) => return (target, s),
                Ok(_) => continue,
                Err(_) => {
                    assert!(Instant::now() < deadline, "no order status");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }

    /// The next reject sent downlink.
    async fn reject(&mut self) -> Reject {
        let deadline = Instant::now() + WAIT;
        loop {
            match self.down.try_recv() {
                Ok(LinkDown {
                    body: DownBody::Reject(r),
                    ..
                }) => return r,
                Ok(_) => continue,
                Err(_) => {
                    assert!(Instant::now() < deadline, "no reject");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }

    fn no_downlink(&mut self) {
        assert!(self.down.try_recv().is_err(), "nothing else is sent downlink");
    }

    /// The next `n` orders that reached the stand-in for K5.
    async fn forwarded(&mut self, n: usize) -> Vec<OrderNew> {
        let deadline = Instant::now() + WAIT;
        let mut out = Vec::new();
        while out.len() < n {
            match self.forwarded.try_recv() {
                Ok(o) => out.push(o),
                Err(_) => {
                    assert!(Instant::now() < deadline, "forwarded {} of {n}", out.len());
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
        out
    }

    /// Passes until the market's release run is done.
    async fn release(&mut self) {
        let deadline = Instant::now() + WAIT;
        self.releaser.run_once().await;
        while self.releaser.markets[&Market::CnA].run.is_some() {
            assert!(Instant::now() < deadline, "the release did not finish");
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.releaser.run_once().await;
        }
    }

    fn cna(&self) -> serde_json::Value {
        self.queue.summary()["markets"]["cna"].clone()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.broadcast(|| ShardMessage::ShutdownEngine);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overnight_orders_are_released_in_arrival_order_paced_and_account_wide() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    for r in 1..=4 {
        h.submit(limit(r, "600519", 100 * u64::from(r))).await;
        let (target, s) = h.status().await;
        assert_eq!(
            target,
            Target::Session(SESSION),
            "the queued status answers the request"
        );
        assert_eq!(
            (s.client_ref, s.ord_status, s.reject_code),
            (r, OrdStatus::PendingNew, 0)
        );
        assert_eq!(s.text, "queued release_at=2026-11-05T09:29:00+08:00 day=20261105");
        assert_eq!(
            decode(&test_key(), &s.client_order_id, THURSDAY),
            Some((ClOrdIdKind::New, s.order_id)),
            "keyed with the release day"
        );
    }
    let rec = h.cache.get(&fa(), 1_000).unwrap();
    assert_eq!(
        (rec.ord_status, rec.route_endpoint, rec.account_wide),
        (OrdStatus::PendingNew, 0, true)
    );
    assert_eq!(
        (h.cna()["state"].as_str(), h.cna()["depth"].as_u64()),
        (Some("queueing"), Some(4))
    );
    assert_eq!(Metrics::get(&h.metrics.queue_accepted), 4);
    // Nothing leaves before the release.
    assert!(!h.releaser.run_once().await);
    h.at("2026-11-05 09:28:59");
    assert!(!h.releaser.run_once().await);
    assert!(h.forwarded.try_recv().is_err());

    h.at("2026-11-05 09:29:00");
    let started = Instant::now();
    h.release().await;
    let sent = h.forwarded(4).await;
    assert!(
        started.elapsed() >= Duration::from_millis(55),
        "four orders at 50 per second take three intervals"
    );
    assert_eq!(
        sent.iter().map(|o| o.order_id).collect::<Vec<_>>(),
        [1_000, 1_001, 1_002, 1_003],
        "arrival order"
    );
    assert_eq!(sent.iter().map(|o| o.qty).collect::<Vec<_>>(), [100, 200, 300, 400]);
    assert_eq!(sent[0].market, Some(Market::CnA));
    for o in &sent {
        let (target, s) = h.status().await;
        assert_eq!(
            target,
            Target::Account(fa()),
            "later statuses reach every session of the account"
        );
        assert_eq!(
            (s.order_id, s.client_ref, s.ord_status, s.text.as_str()),
            (o.order_id, 0, OrdStatus::New, "accepted")
        );
        assert_eq!(s.client_order_id, o.client_order_id, "same day, same ClOrdID");
    }
    assert_eq!(h.queue.depth(Market::CnA), 0);
    assert_eq!(h.cache.get(&fa(), 1_003).unwrap().route_endpoint, 1);
    let last = &h.cna()["last_release"];
    assert_eq!(
        (
            last["released"].as_u64(),
            last["rejected"].as_u64(),
            last["late"].as_bool()
        ),
        (Some(4), Some(0), Some(false)),
        "{last}"
    );
    assert_eq!(Metrics::get(&h.metrics.queue_released), 4);
    let (_, replayed) = QueueStore::open(dir.path().join("queue").join(QUEUE_WAL_FILE), true).unwrap();
    assert_eq!(replayed.records.len(), 1, "compacted to the sequence mark");

    // The queue is empty inside the direct interval: the direct path.
    h.at("2026-11-05 09:31:00");
    h.submit(limit(9, "600519", 100)).await;
    let o = h.forwarded(1).await.remove(0);
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.client_ref, s.ord_status, o.market),
        (Target::Session(SESSION), 9, OrdStatus::New, None)
    );
    assert!(!h.cache.get(&fa(), o.order_id).unwrap().account_wide);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_risk_reject_at_release_closes_only_that_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-04 20:00:00"),
        &RejectSymbolFactory("601318"),
        &Extra::default(),
        THURSDAY,
    )
    .await;
    for (r, sym) in [(1, "600519"), (2, "601318"), (3, "600519")] {
        h.submit(limit(r, sym, 100)).await;
        assert_eq!(h.status().await.1.ord_status, OrdStatus::PendingNew);
    }
    h.at("2026-11-05 09:29:00");
    h.release().await;
    let sent = h.forwarded(2).await;
    assert_eq!(sent.iter().map(|o| o.order_id).collect::<Vec<_>>(), [1_000, 1_002]);
    let mut statuses = Vec::new();
    for _ in 0..3 {
        statuses.push(h.status().await);
    }
    let (target, rejected) = statuses.iter().find(|(_, s)| s.order_id == 1_001).cloned().unwrap();
    assert_eq!(target, Target::Account(fa()));
    assert_eq!(
        (rejected.ord_status, rejected.reject_code, rejected.client_ref),
        (OrdStatus::Rejected, RejectCode::RiskRejected.as_u16(), 0)
    );
    assert_eq!(rejected.text, "release: 601318 not allowed");
    assert_eq!(h.cache.get(&fa(), 1_001).unwrap().ord_status, OrdStatus::Rejected);
    let last = &h.cna()["last_release"];
    assert_eq!(
        (last["released"].as_u64(), last["rejected"].as_u64()),
        (Some(2), Some(1))
    );
    assert_eq!(Metrics::get(&h.metrics.queue_release_rejected), 1);
    assert_eq!(h.queue.depth(Market::CnA), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_waits_for_the_order_link_and_new_orders_join_its_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    h.submit(limit(1, "600519", 100)).await;
    h.status().await;
    h.links.set(0, false);
    h.at("2026-11-05 09:29:00");
    assert!(!h.releaser.run_once().await);
    assert_eq!(
        (h.cna()["state"].as_str(), h.cna()["blocked"].as_str()),
        (Some("blocked"), Some("order_link_down"))
    );
    // Inside the direct interval while an order waits: queued at the tail, due at once.
    h.at("2026-11-05 09:35:00");
    h.submit(limit(2, "600519", 200)).await;
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.ord_status),
        (Target::Session(SESSION), OrdStatus::PendingNew)
    );
    assert_eq!(s.text, "queued release_at=2026-11-05T09:35:00+08:00 day=20261105");
    assert!(!h.releaser.run_once().await, "still blocked");
    h.links.set(0, true);
    h.release().await;
    assert_eq!(
        h.forwarded(2).await.iter().map(|o| o.order_id).collect::<Vec<_>>(),
        [1_000, 1_001]
    );
    assert!(h.cna()["blocked"].is_null());
    assert_eq!(h.cna()["last_release"]["released"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_waits_while_risk_cannot_check_the_market() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    h.submit(limit(1, "600519", 100)).await;
    h.status().await;
    // The risk day's baseline has not arrived: A-shares are not ready, FX is.
    h.readiness.mark_market(0, Market::CnA, false);
    h.at("2026-11-05 09:29:00");
    assert!(!h.releaser.run_once().await);
    assert_eq!(h.cna()["blocked"], "risk_not_ready");
    assert!(h.forwarded.try_recv().is_err(), "nothing is refused, the release waits");
    h.readiness.mark_market(0, Market::CnA, true);
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 1_000);
    assert!(h.cna()["blocked"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn orders_still_waiting_at_the_end_of_the_interval_expire() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    h.submit(limit(1, "600519", 100)).await;
    h.status().await;
    h.links.set(0, false);
    h.at("2026-11-05 09:29:00");
    h.releaser.run_once().await;
    h.at("2026-11-05 14:54:59");
    h.releaser.run_once().await;
    assert_eq!(h.queue.depth(Market::CnA), 1);
    h.at("2026-11-05 14:55:00");
    h.releaser.run_once().await;
    let (target, s) = h.status().await;
    assert_eq!(target, Target::Account(fa()));
    assert_eq!(
        (s.order_id, s.ord_status, s.client_ref, s.text.as_str()),
        (1_000, OrdStatus::Expired, 0, "expired in queue: not_released_in_window")
    );
    let rec = h.cache.get(&fa(), 1_000).unwrap();
    assert_eq!((rec.ord_status, rec.leaves_qty), (OrdStatus::Expired, 0));
    assert_eq!(h.queue.depth(Market::CnA), 0);
    assert_eq!(Metrics::get(&h.metrics.queue_expired), 1);
    assert!(h.forwarded.try_recv().is_err());
    assert_eq!(h.cna()["state"], "queueing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_halt_refuses_new_orders_and_pauses_the_release() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    h.submit(limit(1, "600519", 100)).await;
    h.status().await;
    h.halts.set(MarketScope::One(Market::CnA), true);
    h.submit(limit(2, "600519", 100)).await;
    let (_, s) = h.status().await;
    assert_eq!(
        (s.client_ref, s.ord_status, s.reject_code, s.order_id),
        (2, OrdStatus::Rejected, RejectCode::MarketHalted.as_u16(), 0)
    );
    assert_eq!(s.text, "market cna halted");
    h.at("2026-11-05 09:29:00");
    assert!(!h.releaser.run_once().await);
    assert_eq!(h.cna()["blocked"], "halted");
    h.halts.set(MarketScope::One(Market::CnA), false);
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 1_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unqueueable_orders_and_full_queues_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let extra = Extra {
        queue: "max_per_account = 2",
        cna: "",
    };
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-04 20:00:00"),
        &PassThroughFactory,
        &extra,
        THURSDAY,
    )
    .await;
    let refused = |s: &OrderStatus| (s.order_id, s.ord_status, s.reject_code, s.text.clone());
    let mut ioc = limit(1, "600519", 100);
    ioc.tif = TimeInForce::Ioc;
    h.submit(ioc).await;
    assert_eq!(
        refused(&h.status().await.1),
        (
            0,
            OrdStatus::Rejected,
            5009,
            "market closed: only day limit orders are queued".to_string()
        )
    );
    let mut market = limit(2, "600519", 100);
    market.ord_type = OrdType::Market;
    market.price = Price::ZERO;
    h.submit(market).await;
    assert_eq!(refused(&h.status().await.1).2, 5009);
    h.submit(limit(3, "600519", 150)).await;
    assert_eq!(
        refused(&h.status().await.1),
        (
            0,
            OrdStatus::Rejected,
            5004,
            "qty 150 is not a multiple of lot 100".to_string()
        )
    );
    let mut odd = limit(4, "600519", 100);
    odd.price = px(1_688_005, 3);
    h.submit(odd).await;
    assert_eq!(refused(&h.status().await.1).2, 5005);
    for r in [5, 6] {
        h.submit(limit(r, "600519", 100)).await;
        assert_eq!(h.status().await.1.ord_status, OrdStatus::PendingNew);
    }
    h.submit(limit(7, "600519", 100)).await;
    let s = h.status().await.1;
    assert_eq!(
        (s.ord_status, s.reject_code),
        (OrdStatus::Rejected, RejectCode::RateLimited.as_u16())
    );
    assert!(s.text.starts_with("queue full"), "{}", s.text);
    assert_eq!(Metrics::get(&h.metrics.queue_type_rejected), 2);
    assert_eq!(Metrics::get(&h.metrics.queue_full_rejected), 1);
    assert_eq!(h.queue.depth(Market::CnA), 2);
    // Unknown markets and FX stay direct.
    h.submit(NewOrder {
        symbol: "EURUSD".to_string(),
        qty: 1_000,
        price: px(108_345, 5),
        ..limit(8, "EURUSD", 1_000)
    })
    .await;
    assert_eq!(h.forwarded(1).await[0].symbol, "EURUSD");

    // With a one-day horizon, Friday evening cannot reach Monday's release.
    let dir = tempfile::tempdir().unwrap();
    let extra = Extra {
        queue: "",
        cna: "max_wait_days = 1",
    };
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-06 20:00:00"),
        &PassThroughFactory,
        &extra,
        THURSDAY,
    )
    .await;
    h.submit(limit(1, "600519", 100)).await;
    assert_eq!(
        refused(&h.status().await.1),
        (
            0,
            OrdStatus::Rejected,
            5009,
            "market closed: next release beyond queue horizon".to_string()
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_orders_are_canceled_in_the_queue_and_refuse_replaces() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    h.submit(limit(1, "600519", 100)).await;
    h.submit(limit(2, "600519", 100)).await;
    h.status().await;
    h.status().await;
    h.intake
        .replace(
            SESSION,
            Replace {
                full_account: fa(),
                client_ref: 3,
                order_id: 1_000,
                change: ReplaceChange::Qty(200),
            },
        )
        .await;
    let r = h.reject().await;
    assert_eq!((r.client_ref, r.code), (3, RejectCode::ReplaceNotSupported.as_u16()));
    assert!(r.text.ends_with("cancel and resubmit"), "{}", r.text);
    h.intake
        .cancel(
            SESSION,
            Cancel {
                full_account: fa(),
                client_ref: 4,
                order_id: 1_000,
            },
        )
        .await;
    let (target, s) = h.status().await;
    assert_eq!(target, Target::Account(fa()));
    assert_eq!(
        (s.order_id, s.ord_status, s.client_ref, s.text.as_str()),
        (1_000, OrdStatus::Canceled, 0, "canceled in queue")
    );
    h.no_downlink();
    assert_eq!(h.cache.get(&fa(), 1_000).unwrap().ord_status, OrdStatus::Canceled);
    assert_eq!(Metrics::get(&h.metrics.queue_canceled), 1);
    // Closed: the usual lifecycle answer.
    h.intake
        .cancel(
            SESSION,
            Cancel {
                full_account: fa(),
                client_ref: 5,
                order_id: 1_000,
            },
        )
        .await;
    assert_eq!(h.reject().await.code, RejectCode::OrderAlreadyClosed.as_u16());
    // Releasing: retry later.
    h.links.set(0, true);
    h.at("2026-11-05 09:29:00");
    h.queue
        .record(QueueRecord::Releasing(ReleasingRecord {
            order_id: 1_001,
            at_us: unix_us(h.queue.now()),
            ..ReleasingRecord::default()
        }))
        .unwrap();
    h.intake
        .cancel(
            SESSION,
            Cancel {
                full_account: fa(),
                client_ref: 6,
                order_id: 1_001,
            },
        )
        .await;
    let r = h.reject().await;
    assert_eq!(
        (r.client_ref, r.code, r.text.as_str()),
        (
            6,
            RejectCode::ServiceNotReady.as_u16(),
            "order is being released; retry"
        )
    );
    // Only the order not canceled is released, as a resend of its release.
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 1_001);
    assert!(h.forwarded.try_recv().is_err());
}

/// Store holding one queued order of Thursday's release, optionally with its release started.
fn stored(data: &Path, releasing: bool) -> QueuedRecord {
    let clordid_day = THURSDAY;
    let cl = ClOrdIdAssigner::new(test_key(), Arc::new(AtomicU32::new(clordid_day))).assign(ClOrdIdKind::New, 900);
    let mut order = crate::order_cache::tests::sample(900, &cl);
    order.full_account = fa();
    order.market = Some(Market::CnA);
    order.symbol = "600519".to_string();
    order.price = px(168_800, 2);
    order.qty = 100;
    order.leaves_qty = 100;
    order.account_wide = true;
    let q = QueuedRecord {
        order,
        seq: 1,
        arrival_us: unix_us(sh("2026-11-04 20:00:00")),
        release_at_us: unix_us(sh("2026-11-05 09:29:00")),
        target_day: THURSDAY,
        clordid_day,
        key_fp: ClOrdIdAssigner::new(test_key(), Arc::new(AtomicU32::new(clordid_day))).key_fp(),
    };
    let (store, _) = QueueStore::open(data.join("queue").join(QUEUE_WAL_FILE), true).unwrap();
    store.append(&QueueRecord::Queued(q.clone())).unwrap();
    if releasing {
        store
            .append(&QueueRecord::Releasing(ReleasingRecord {
                order_id: 900,
                at_us: unix_us(sh("2026-11-05 09:29:00")),
                ..ReleasingRecord::default()
            }))
            .unwrap();
    }
    store.fsync_if_dirty();
    q
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_cut_short_is_sent_again_with_the_same_order_id_and_clordid() {
    let dir = tempfile::tempdir().unwrap();
    let q = stored(dir.path(), true);
    let mut h = Harness::default_at(dir.path(), "2026-11-05 09:29:30").await;
    assert_eq!(h.queue.state_of(900), Some(EntryState::Releasing));
    assert!(
        h.cache.get(&fa(), 900).is_some(),
        "reconciliation put the order into the order cache"
    );
    h.release().await;
    let o = h.forwarded(1).await.remove(0);
    assert_eq!(
        (o.order_id, o.client_order_id.as_str()),
        (900, q.order.client_order_id.as_str())
    );
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.order_id, s.ord_status, s.client_order_id),
        (
            Target::Account(fa()),
            900,
            OrdStatus::New,
            q.order.client_order_id.clone()
        )
    );
    assert_eq!(h.cna()["last_release"]["resent"], 1);
    assert_eq!(Metrics::get(&h.metrics.queue_clordid_reassigned), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_after_the_window_expires_what_it_missed() {
    let dir = tempfile::tempdir().unwrap();
    stored(dir.path(), true);
    let mut h = Harness::default_at(dir.path(), "2026-11-05 15:10:00").await;
    h.releaser.run_once().await;
    let (_, s) = h.status().await;
    assert_eq!((s.order_id, s.ord_status), (900, OrdStatus::Expired));
    assert!(h.forwarded.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_start_inside_the_window_releases_at_once() {
    let dir = tempfile::tempdir().unwrap();
    stored(dir.path(), false);
    let mut h = Harness::default_at(dir.path(), "2026-11-05 10:30:00").await;
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 900);
    assert_eq!(h.cna()["last_release"]["late"], true);
    assert_eq!(Metrics::get(&h.metrics.queue_release_late), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_service_day_reassigns_the_clordid_at_release() {
    let dir = tempfile::tempdir().unwrap();
    let q = stored(dir.path(), false);
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-05 09:29:00"),
        &PassThroughFactory,
        &Extra::default(),
        20_261_106,
    )
    .await;
    h.release().await;
    let o = h.forwarded(1).await.remove(0);
    assert_ne!(o.client_order_id, q.order.client_order_id);
    assert_eq!(
        decode(&test_key(), &o.client_order_id, 20_261_106),
        Some((ClOrdIdKind::New, 900))
    );
    assert_eq!(
        h.cache.get(&fa(), 900).unwrap().client_order_id,
        o.client_order_id,
        "the order cache keeps the new ClOrdID"
    );
    let (_, s) = h.status().await;
    assert_eq!(s.client_order_id, o.client_order_id, "the accepted status carries it");
    assert_eq!(Metrics::get(&h.metrics.queue_clordid_reassigned), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_on_a_non_trading_day_moves_to_the_next_release() {
    let dir = tempfile::tempdir().unwrap();
    stored(dir.path(), false);
    std::fs::write(dir.path().join("holidays.txt"), "2026-11-05\n").unwrap();
    let mut cfg = config(dir.path(), &Extra::default());
    cfg.offhours_queue.markets.get_mut("cna").unwrap().holidays_file = dir.path().join("holidays.txt");
    let mut h = Harness::start_cfg(&cfg, sh("2026-11-05 08:00:00"), &PassThroughFactory, THURSDAY).await;
    h.releaser.run_once().await;
    let e = h.queue.entry(900).unwrap();
    assert_eq!(
        (e.queued.release_at_us, e.queued.target_day),
        (unix_us(sh("2026-11-06 09:29:00")), 20_261_106)
    );
    assert_eq!(e.state, EntryState::Queued);
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.ord_status, s.text.as_str()),
        (
            Target::Account(fa()),
            OrdStatus::PendingNew,
            "queued release_at=2026-11-06T09:29:00+08:00 day=20261106"
        )
    );
    h.at("2026-11-05 09:29:00");
    assert!(!h.releaser.run_once().await, "not on the holiday");
    h.at("2026-11-06 09:29:00");
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 900);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_halt_neither_refuses_nor_holds_queued_orders() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    // system closes the A-share market on its own schedule: the queue owns that schedule.
    h.halts.set_causes(MarketScope::One(Market::CnA), HaltCauses::SCHEDULE);
    assert!(!h.halts.is_halted(Market::CnA));
    h.submit(limit(1, "600519", 100)).await;
    assert_eq!(h.status().await.1.ord_status, OrdStatus::PendingNew);
    // order stops as well: an operational halt refuses new orders and holds the release.
    h.halts.set_causes(
        MarketScope::One(Market::CnA),
        HaltCauses::SCHEDULE.with(HaltCauses::ORDER_STOP),
    );
    h.submit(limit(2, "600519", 100)).await;
    let (_, s) = h.status().await;
    assert_eq!(
        (s.ord_status, s.reject_code, s.text.as_str()),
        (
            OrdStatus::Rejected,
            RejectCode::MarketHalted.as_u16(),
            "market cna halted"
        )
    );
    h.at("2026-11-05 09:29:00");
    assert!(!h.releaser.run_once().await);
    assert_eq!(h.cna()["blocked"], "halted");
    // order resumes while the schedule halt stays: the release goes on.
    h.halts.set_causes(MarketScope::One(Market::CnA), HaltCauses::SCHEDULE);
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 1_000);
    let (target, s) = h.status().await;
    assert_eq!((target, s.ord_status), (Target::Account(fa()), OrdStatus::New));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn amendments_in_the_queue_keep_or_lose_their_place() {
    let dir = tempfile::tempdir().unwrap();
    let extra = Extra {
        queue: "",
        cna: "replace = \"allow\"",
    };
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-04 20:00:00"),
        &PassThroughFactory,
        &extra,
        THURSDAY,
    )
    .await;
    for (r, qty) in [(1, 100), (2, 300), (3, 100), (4, 100)] {
        h.submit(limit(r, "600519", qty)).await;
        assert_eq!(h.status().await.1.ord_status, OrdStatus::PendingNew);
    }
    let amend = |client_ref, order_id, change| Replace {
        full_account: fa(),
        client_ref,
        order_id,
        change,
    };
    // A new price: to the tail.
    h.intake
        .replace(SESSION, amend(11, 1_000, ReplaceChange::Price(px(170_000, 2))))
        .await;
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.order_id, s.client_ref, s.ord_status),
        (Target::Account(fa()), 1_000, 0, OrdStatus::PendingNew)
    );
    assert_eq!(
        s.text,
        "queued release_at=2026-11-05T09:29:00+08:00 day=20261105 replaced"
    );
    let rec = h.cache.get(&fa(), 1_000).unwrap();
    assert_eq!(
        (rec.price, rec.qty, rec.ord_status),
        (px(170_000, 2), 100, OrdStatus::PendingNew)
    );
    // A smaller quantity keeps the place; a larger one goes to the tail.
    h.intake
        .replace(SESSION, amend(12, 1_001, ReplaceChange::Qty(200)))
        .await;
    assert_eq!(h.status().await.1.order_id, 1_001);
    h.intake
        .replace(SESSION, amend(13, 1_002, ReplaceChange::Qty(200)))
        .await;
    assert_eq!(h.status().await.1.order_id, 1_002);
    // Trading units hold for the amended order too.
    h.intake
        .replace(SESSION, amend(14, 1_003, ReplaceChange::Qty(150)))
        .await;
    let r = h.reject().await;
    assert_eq!((r.client_ref, r.code), (14, RejectCode::InvalidQuantity.as_u16()));
    assert_eq!(Metrics::get(&h.metrics.queue_amended), 3);
    let queued: Vec<(u64, u64)> = h
        .queue
        .entries_of(Market::CnA)
        .iter()
        .map(|e| (e.order_id(), e.queued.order.qty))
        .collect();
    assert_eq!(queued, [(1_001, 200), (1_003, 100), (1_000, 100), (1_002, 200)]);

    h.at("2026-11-05 09:29:00");
    h.release().await;
    let sent = h.forwarded(4).await;
    assert_eq!(
        sent.iter().map(|o| (o.order_id, o.qty)).collect::<Vec<_>>(),
        [(1_001, 200), (1_003, 100), (1_000, 100), (1_002, 200)]
    );
    assert_eq!(sent[2].price, px(170_000, 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_amendment_while_the_release_drains_joins_its_tail() {
    let dir = tempfile::tempdir().unwrap();
    let extra = Extra {
        queue: "",
        cna: "replace = \"allow\"",
    };
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-04 20:00:00"),
        &PassThroughFactory,
        &extra,
        THURSDAY,
    )
    .await;
    h.submit(limit(1, "600519", 100)).await;
    h.status().await;
    h.links.set(0, false);
    h.at("2026-11-05 09:35:00");
    h.submit(limit(2, "600519", 100)).await;
    assert_eq!(
        h.status().await.1.text,
        "queued release_at=2026-11-05T09:35:00+08:00 day=20261105"
    );
    h.at("2026-11-05 09:40:00");
    h.intake
        .replace(
            SESSION,
            Replace {
                full_account: fa(),
                client_ref: 3,
                order_id: 1_000,
                change: ReplaceChange::Qty(300),
            },
        )
        .await;
    assert_eq!(
        h.status().await.1.text,
        "queued release_at=2026-11-05T09:40:00+08:00 day=20261105 replaced"
    );
    h.links.set(0, true);
    h.release().await;
    assert_eq!(
        h.forwarded(2).await.iter().map(|o| o.order_id).collect::<Vec<_>>(),
        [1_001, 1_000]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_risk_pre_check_sees_the_accounts_queued_orders() {
    let dir = tempfile::tempdir().unwrap();
    let withdrawn: Withdrawn = Arc::default();
    let mut h = Harness::start(
        dir.path(),
        sh("2026-11-04 20:00:00"),
        &OneQueuedFactory(withdrawn.clone()),
        &Extra::default(),
        THURSDAY,
    )
    .await;
    h.submit(limit(1, "600519", 100)).await;
    assert_eq!(h.status().await.1.ord_status, OrdStatus::PendingNew);
    h.submit(limit(2, "600519", 200)).await;
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.client_ref, s.order_id, s.ord_status, s.reject_code),
        (
            Target::Session(SESSION),
            2,
            0,
            OrdStatus::Rejected,
            RejectCode::RiskRejected.as_u16()
        )
    );
    assert_eq!(s.text, "1 order(s) of A0010000001 queued already; buy qty 100 + 200");
    assert_eq!(h.queue.depth(Market::CnA), 1);
    // A cancel in the queue reaches the engine, and the account may queue again.
    h.intake
        .cancel(
            SESSION,
            Cancel {
                full_account: fa(),
                client_ref: 3,
                order_id: 1_000,
            },
        )
        .await;
    assert_eq!(h.status().await.1.ord_status, OrdStatus::Canceled);
    let deadline = Instant::now() + WAIT;
    while withdrawn.lock().is_empty() {
        assert!(Instant::now() < deadline, "the engine heard of no withdrawal");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(*withdrawn.lock(), [(1_000, "canceled".to_string())]);
    h.submit(limit(4, "600519", 100)).await;
    assert_eq!(h.status().await.1.ord_status, OrdStatus::PendingNew);
    // The release itself is not pre-checked again: the full new-order check decides.
    h.at("2026-11-05 09:29:00");
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 1_002);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reloaded_holiday_moves_the_release_and_reassigns_the_clordid() {
    let dir = tempfile::tempdir().unwrap();
    let holidays = dir.path().join("holidays.txt");
    let mut cfg = config(dir.path(), &Extra::default());
    cfg.offhours_queue.markets.get_mut("cna").unwrap().holidays_file = holidays.clone();
    let mut h = Harness::start_cfg(&cfg, sh("2026-11-04 20:00:00"), &PassThroughFactory, THURSDAY).await;
    assert_eq!(h.cna()["holidays"]["source"], "missing");
    h.submit(limit(1, "600519", 100)).await;
    let queued = h.status().await.1;
    assert_eq!(queued.text, "queued release_at=2026-11-05T09:29:00+08:00 day=20261105");
    // Thursday turns out to be a holiday.
    std::fs::write(&holidays, "2026-11-05\n").unwrap();
    let out = h.queue.reload_holidays().unwrap();
    assert_eq!(
        (
            out["markets"]["cna"]["count"].as_u64(),
            out["markets"]["cna"]["source"].as_str()
        ),
        (Some(1), Some("loaded"))
    );
    h.releaser.run_once().await;
    let (target, s) = h.status().await;
    assert_eq!((target, s.order_id, s.client_ref), (Target::Account(fa()), 1_000, 0));
    assert_eq!(s.text, "queued release_at=2026-11-06T09:29:00+08:00 day=20261106");
    // A malformed file keeps the calendar in force.
    std::fs::write(&holidays, "not a date\n").unwrap();
    assert!(matches!(h.queue.reload_holidays(), Err(QueueAdminError::Failed(_))));
    assert_eq!(h.cna()["holidays"]["count"], 1);
    // Friday's release is on another service day: the ClOrdID is assigned again.
    h.at("2026-11-05 09:29:00");
    assert!(!h.releaser.run_once().await, "not on the holiday");
    h.at("2026-11-06 09:29:00");
    h.day.store(20_261_106, std::sync::atomic::Ordering::SeqCst);
    h.release().await;
    let o = h.forwarded(1).await.remove(0);
    assert_ne!(o.client_order_id, queued.client_order_id);
    assert_eq!(
        decode(&test_key(), &o.client_order_id, 20_261_106),
        Some((ClOrdIdKind::New, 1_000))
    );
    assert_eq!(Metrics::get(&h.metrics.queue_clordid_reassigned), 1);
}

/// kunlun-quote's calendar before the 2027 notice: 2026 applied, New Year's Day 2027 (a Friday)
/// provisional.
fn calendar_before_the_2027_notice() -> kunlun_common::market::trading_calendar::CalendarSnapshot {
    let d = |m, day| chrono::NaiveDate::from_ymd_opt(2026, m, day).unwrap();
    let holidays = vec![d(10, 1), d(10, 2), d(10, 5), d(10, 6), d(10, 7)];
    let provisional = vec![chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()];
    kunlun_common::market::trading_calendar::CalendarSnapshot {
        market: "cna".into(),
        version: 3,
        sha256: kunlun_common::market::trading_calendar::sha256_of(&holidays, &provisional),
        years: vec![2026],
        holidays,
        provisional,
        overrides: vec![],
        as_of_us: 1_793_930_112_000_000,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_day_the_calendar_closes_releases_nothing_and_its_orders_move_on() {
    use kunlun_common::market::trading_calendar::cache::CalendarOrigin;
    let dir = tempfile::tempdir().unwrap();
    let extra = Extra {
        queue: "",
        cna: "\n[calendar]\nsource = \"quote\"",
    };
    let mut h = Harness::start(
        dir.path(),
        sh("2026-12-31 20:00:00"),
        &PassThroughFactory,
        &extra,
        20_261_231,
    )
    .await;
    assert!(h.queue.follows_quote_calendar());
    assert_eq!(
        h.cna()["holidays"]["calendar"]["origin"],
        "file",
        "no cache, no calendar yet"
    );
    // Without a calendar the holiday file (none here) knows nothing of 2027: New Year's Day.
    h.submit(limit(1, "600519", 100)).await;
    let (target, queued) = h.status().await;
    assert_eq!(target, Target::Session(SESSION));
    assert_eq!(queued.text, "queued release_at=2027-01-01T09:29:00+08:00 day=20270101");

    // kunlun-quote's calendar arrives: New Year's Day is provisionally closed.
    h.queue
        .apply_calendar(&calendar_before_the_2027_notice(), CalendarOrigin::Quote);
    assert_eq!(
        (h.cna()["holidays"]["source"].as_str(), h.cna()["next_release"].as_str()),
        (Some("quote"), Some("2027-01-04T09:29:00+08:00"))
    );
    tokio::time::timeout(Duration::from_secs(1), h.queue.woken())
        .await
        .expect("the release task is woken");
    assert!(!h.releaser.run_once().await);
    let (target, moved) = h.status().await;
    assert_eq!(
        (target, moved.order_id, moved.client_ref, moved.ord_status),
        (Target::Account(fa()), queued.order_id, 0, OrdStatus::PendingNew)
    );
    assert_eq!(moved.text, "queued release_at=2027-01-04T09:29:00+08:00 day=20270104");
    let e = h.queue.entry(queued.order_id).unwrap();
    assert_eq!(
        (e.state, e.queued.release_at_us, e.queued.target_day),
        (EntryState::Queued, unix_us(sh("2027-01-04 09:29:00")), 20_270_104)
    );

    // New Year's Day: nothing is released at 09:29, and an order of that morning waits too.
    for at in ["2027-01-01 09:29:00", "2027-01-01 09:30:00"] {
        h.at(at);
        assert!(!h.releaser.run_once().await, "{at}");
        assert!(h.forwarded.try_recv().is_err(), "{at}");
    }
    h.submit(limit(2, "600519", 100)).await;
    let (_, second) = h.status().await;
    assert_eq!(
        (second.ord_status, second.text.as_str()),
        (
            OrdStatus::PendingNew,
            "queued release_at=2027-01-04T09:29:00+08:00 day=20270104"
        )
    );
    assert_eq!(h.cna()["state"], "queueing");
    h.no_downlink();

    // Monday 2027-01-04 09:29: both leave in arrival order.
    h.at("2027-01-04 09:29:00");
    h.release().await;
    assert_eq!(
        h.forwarded(2).await.iter().map(|o| o.order_id).collect::<Vec<_>>(),
        [queued.order_id, second.order_id]
    );
    assert_eq!(h.queue.depth(Market::CnA), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operators_release_inside_the_interval_and_expire_waiting_orders() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::default_at(dir.path(), "2026-11-04 20:00:00").await;
    h.submit(limit(1, "600519", 100)).await;
    h.submit(limit(2, "600519", 100)).await;
    h.status().await;
    h.status().await;
    let refused = h.queue.release_now(Market::CnA).unwrap_err();
    assert!(
        matches!(&refused, QueueAdminError::Conflict(t) if t.contains("outside its direct interval") && t.contains("2026-11-05T09:29:00+08:00")),
        "{refused}"
    );
    assert_eq!(
        h.queue.release_now(Market::Fx).unwrap_err(),
        QueueAdminError::UnknownMarket("fx".to_string())
    );
    // Expire one waiting order.
    let e = h.notices.expire_queued(1_001).unwrap();
    assert_eq!(e.order_id(), 1_001);
    let (target, s) = h.status().await;
    assert_eq!(
        (target, s.order_id, s.ord_status, s.client_ref, s.text.as_str()),
        (
            Target::Account(fa()),
            1_001,
            OrdStatus::Expired,
            0,
            "expired in queue: operator"
        )
    );
    assert_eq!(h.cache.get(&fa(), 1_001).unwrap().ord_status, OrdStatus::Expired);
    assert_eq!(
        h.notices.expire_queued(1_001).unwrap_err(),
        QueueAdminError::NotFound(1_001)
    );
    assert_eq!(Metrics::get(&h.metrics.queue_expired), 1);
    // Inside the interval with the order link down: the release waits; asked again, it retries.
    h.links.set(0, false);
    h.at("2026-11-05 09:29:00");
    h.releaser.run_once().await;
    let out = h.queue.release_now(Market::CnA).unwrap();
    assert_eq!(
        (out["due"].as_u64(), out["blocked"].as_str(), out["day"].as_u64()),
        (Some(1), Some("order_link_down"), Some(20_261_105))
    );
    tokio::time::timeout(Duration::from_secs(1), h.queue.woken())
        .await
        .expect("the release task is woken");
    // An order being released cannot be expired.
    h.queue
        .record(QueueRecord::Releasing(ReleasingRecord {
            order_id: 1_000,
            at_us: unix_us(h.queue.now()),
            ..ReleasingRecord::default()
        }))
        .unwrap();
    assert!(matches!(
        h.notices.expire_queued(1_000),
        Err(QueueAdminError::Conflict(_))
    ));
    h.links.set(0, true);
    h.release().await;
    assert_eq!(h.forwarded(1).await[0].order_id, 1_000);
}
