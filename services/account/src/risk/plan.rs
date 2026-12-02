//! The account service's risk engine: [`PlanEngine`] runs a [`kunlun_risk::Engine`] behind
//! [`RiskEngine`] in every shard ([`PlanFactory`]; `[risk] engine = "plan"` with a tracked market).
//!
//! | Hook | Engine |
//! |---|---|
//! | `check_new_order` | `check_new_order`: writes `OrderHeld` (also a shadow pass) or `OrderRejected` |
//! | `check_replace` | `check_replace`: FX writes `Replaced`; A-shares pass to the order service |
//! | `check_cancel` | passes |
//! | `apply_report` | `apply_report`: `Filled`, `Released`, `ReplaceSettled` |
//! | `release` | `release`: `Released` (forwarding failed, downstream refused, channel dropped) |
//! | `restore_replace` | `restore_replace`: `ReplaceSettled` (a replace that never left) |
//! | `check_queued` | `check_queued`: the off-hours queue's pre-check against the latest state, holding nothing |
//! | `release_queued` | nothing: the pre-check held nothing |
//! | `on_directory` | `on_directory` for the accounts this shard owns: `SettingsApplied` |
//! | `on_baseline` | `on_baseline` with the accounts this shard owns: `DayStarted`, `MarketBaselineAdded` |
//! | `ready` | `ready(market)`: an `off` market always; a tracked one once the risk day's baseline holds it |
//! | `after_batch` | flush the log, publish the view, gather the notifications |
//! | `checkpoint`, `fsync` | `maybe_checkpoint` on the shard timer; the periodic flush |
//!
//! - **Durable before forward**: `after_batch` flushes what the batch wrote before the worker
//!   lets any verdict of the batch go, so no order leaves the account service before its hold is
//!   on disk; a failed flush refuses the batch's approved orders with 6000. With
//!   `fsync_before_forward = false` the shard timer flushes instead.
//! - **Modes** per market (`off`, `shadow`, `enforce`): a shadow market's refusal passes and is
//!   counted (`risk_shadow_would_reject`) and logged as `account.risk: shadow.would_reject` (the
//!   engine logs new orders, the bridge replace requests and queue pre-checks with the text).
//! - **Errors**: an engine error refuses a tracked market's new orders with 6000
//!   (`risk engine error: …`) and marks it not ready. The first error that latches the engine is
//!   logged as `account.risk: engine.failed` (the alarm); others as `account.risk: engine.error`.
//! - **Risk days**: the shared [`DayTracker`] says which day is due; every hook first tells the
//!   engine (`expect_day`), so the tracked markets wait for that day's baseline.
//! - **Views**: `after_batch` publishes the shard's [`ShardState`]: the plans of the accounts
//!   the batch changed, every plan when the header or a market item changed, and the baseline
//!   still needed.
//! - **Notifications**: settings applied and risk days started give one [`RiskChanged`] per
//!   account; the worker sends them as notification kind 6.
//! - **Restart**: the engine reopens from its directory (snapshot and log) and its order table is
//!   compared with the order cache's orders of the shard; every difference is logged as
//!   `account.risk: reconcile.mismatch` and counted (`risk_reconcile_mismatches`). Nothing is
//!   corrected.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::anyhow;
use tracing::{debug, error, info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::ClientRepository;
use kunlun_common::error::RejectCode;
use kunlun_common::market::{classify_symbol, Market};
use kunlun_common::product::SymbolRepository;
use kunlun_common::risk::{RiskBaseline, RiskChanged, RiskDay, RiskPlanHeader};
use kunlun_common::risk_management::{shard_no, AccountKey, DirectoryUpdate, QueuedExposure, ReleaseReason, ReplyKind};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace};
use kunlun_risk::{BaselineOutcome, Decision, Engine, OrderSummary, RiskConfig, Verdict};

use super::baseline::DayTracker;
use super::engine::{RiskEngine, RiskEngineFactory, RiskVerdict};
use super::view::{market_list, NeededBaseline, RiskViews, ShardState};
use crate::metrics::Metrics;
use crate::order_cache::OrderRecord;

/// Leading words of the 6000 text of an engine error.
const ENGINE_ERROR: &str = "risk engine error";

/// The order cache's view of an order, for the engines' reconciliation.
pub fn order_summary(r: &OrderRecord) -> OrderSummary {
    OrderSummary {
        full_account: r.full_account,
        order_id: r.order_id,
        market: r.market,
        symbol: r.symbol.clone(),
        side: r.side,
        qty: r.qty,
        cum_qty: r.cum_qty,
        leaves_qty: r.leaves_qty,
    }
}

/// Creates the [`PlanEngine`] of every shard.
pub struct PlanFactory {
    config: RiskConfig,
    dir: PathBuf,
    views: Arc<RiskViews>,
    days: Arc<DayTracker>,
    metrics: Arc<Metrics>,
    orders: Arc<Vec<OrderSummary>>,
}

impl PlanFactory {
    /// Engines run with `config`, each in `{dir}/shard-{n}`, publishing into `views`, told the
    /// due risk day by `days`.
    pub fn new(
        config: RiskConfig,
        dir: PathBuf,
        views: Arc<RiskViews>,
        days: Arc<DayTracker>,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            config,
            dir,
            views,
            days,
            metrics,
            orders: Arc::new(Vec::new()),
        }
    }

    /// Reconcile every engine at its start with `orders`, the order cache's orders.
    pub fn with_orders(mut self, orders: Vec<OrderSummary>) -> Self {
        self.orders = Arc::new(orders);
        self
    }

    /// Directory of zero-based `shard`'s engine: `{dir}/shard-{n}`.
    pub fn shard_dir(&self, shard: usize) -> PathBuf {
        self.dir.join(format!("shard-{}", shard_no(shard)))
    }

    /// Open the engine of zero-based `shard`: reopen its state, reconcile it, tell it the due
    /// risk day, and publish its view. A failure is published in the shard's view.
    pub fn open(&self, shard: usize) -> anyhow::Result<PlanEngine> {
        let dir = self.shard_dir(shard);
        let engine = match Engine::open(&dir, &self.config) {
            Ok(e) => e,
            Err(e) => {
                Metrics::inc(&self.metrics.risk_engine_errors);
                let why = format!("{e:#}");
                error!(
                    "account.risk: engine.open.failed shd={} dir=\"{}\" err=\"{why}\"",
                    shard_no(shard),
                    dir.display()
                );
                self.views.shard(shard).fail(&why);
                return Err(e.context(format!("risk engine of shard {} ({})", shard_no(shard), dir.display())));
            }
        };
        let mut plan = PlanEngine {
            engine,
            shard,
            views: self.views.clone(),
            days: self.days.clone(),
            metrics: self.metrics.clone(),
            fsync_before_forward: self.config.fsync_before_forward,
            seen_due: None,
            notices: Vec::new(),
            failure_logged: false,
        };
        plan.reconcile(&self.orders);
        plan.sync_day();
        plan.publish(true);
        Ok(plan)
    }
}

impl RiskEngineFactory for PlanFactory {
    fn create(
        &self,
        shard: usize,
        _symbols: &dyn SymbolRepository,
        _clients: &dyn ClientRepository,
    ) -> anyhow::Result<Box<dyn RiskEngine>> {
        Ok(Box::new(self.open(shard)?))
    }
}

/// The risk engine of one shard.
pub struct PlanEngine {
    engine: Engine,
    shard: usize,
    views: Arc<RiskViews>,
    days: Arc<DayTracker>,
    metrics: Arc<Metrics>,
    fsync_before_forward: bool,
    seen_due: Option<RiskDay>,
    notices: Vec<(AccountKey, RiskChanged)>,
    failure_logged: bool,
}

/// `fx`, `cna`, or `-` for a market not known.
fn market_name(market: Option<Market>) -> &'static str {
    market.map_or("-", Market::as_str)
}

impl PlanEngine {
    /// The engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn shd(&self) -> usize {
        shard_no(self.shard)
    }

    fn owns(&self, account: &FullAccount) -> bool {
        self.views.shard_of(account) == self.shard
    }

    /// Tell the engine the risk day due, once per day.
    fn sync_day(&mut self) {
        let Some(due) = self.days.due() else {
            return;
        };
        if self.seen_due.is_some_and(|d| d >= due.day) {
            return;
        }
        self.seen_due = Some(due.day);
        self.engine.expect_day(due.day);
    }

    fn header(&self) -> RiskPlanHeader {
        let day = self.engine.current_day();
        RiskPlanHeader {
            day,
            ready: self.engine.all_ready(),
            synced_us: if day.is_some() {
                self.engine.store().synced_us
            } else {
                0
            },
            version: 0,
        }
    }

    /// The baseline the engine needs, with the publication to name: the one that started the
    /// current day for a market added on that day, the one that made a new day due otherwise.
    fn need(&self) -> Option<NeededBaseline> {
        let need = self.engine.needs_baseline()?;
        let generation = if Some(need.day) == self.engine.current_day() {
            self.engine.store().generation
        } else {
            self.days
                .due()
                .filter(|d| d.day == need.day)
                .map_or(0, |d| d.generation)
        };
        Some(NeededBaseline {
            day: need.day,
            generation,
            markets: need.markets,
        })
    }

    /// Gather the notifications of the changes and publish the view: the changed accounts'
    /// plans, or every plan with `full`, a changed header or changed market items.
    fn publish(&mut self, full: bool) {
        let changes = self.engine.take_changes();
        for a in &changes.notify {
            if let Some(c) = self.engine.risk_changed(a) {
                self.notices.push((a.clone(), c));
            }
        }
        let view = self.views.shard(self.shard);
        let cur = view.load();
        let header = self.header();
        let markets = self.engine.plan_markets();
        let need = self.need();
        let failure = self.engine.failure().map(str::to_string);
        let rebuild = full || cur.header != header || cur.markets != markets;
        if !rebuild && changes.accounts.is_empty() && cur.need == need && cur.failure == failure {
            return;
        }
        let (mut plans, accounts): (HashMap<AccountKey, _>, Vec<AccountKey>) = if rebuild {
            (
                HashMap::new(),
                self.engine.store().accounts.keys().map(AccountKey::from).collect(),
            )
        } else {
            (cur.plans.clone(), changes.accounts)
        };
        for a in accounts {
            match self.engine.plan(&a) {
                Some(p) => {
                    plans.insert(a, Arc::new(p));
                }
                None => {
                    plans.remove(&a);
                }
            }
        }
        view.store(ShardState {
            tracked: self.engine.any_tracked(),
            header,
            markets,
            plans,
            need,
            failure,
        });
    }

    /// Count and log an engine error: the alarm once the engine latched it, a warning otherwise.
    fn engine_error(&mut self, op: &str, err: &str) {
        Metrics::inc(&self.metrics.risk_engine_errors);
        let shd = self.shd();
        match self.engine.failure() {
            Some(f) if !self.failure_logged => {
                self.failure_logged = true;
                error!(
                    "account.risk: engine.failed shd={shd} op={op} err=\"{f}\" hint=\"tracked markets refuse new orders with 6000 until kunlun-account restarts; inspect the log with risk-wal\""
                );
            }
            Some(_) => debug!("account.risk: engine.error shd={shd} op={op} err=\"{err}\""),
            None => warn!("account.risk: engine.error shd={shd} op={op} err=\"{err}\""),
        }
    }

    /// The worker's verdict of a decision; counts and logs shadow refusals and engine errors.
    fn verdict(
        &mut self,
        stage: &'static str,
        account: &AccountKey,
        order_id: u64,
        market: Option<Market>,
        d: Decision,
    ) -> RiskVerdict {
        if let Some(r) = &d.shadow_would_reject {
            Metrics::inc(&self.metrics.risk_shadow_would_reject);
            if stage != "new" {
                info!(
                    "account.risk: shadow.would_reject shd={} acct={account} order={order_id} stage={stage} market={} code={} text=\"{}\"",
                    self.shd(),
                    market_name(market),
                    r.code.as_u16(),
                    r.text
                );
            }
        }
        match d.verdict {
            Verdict::Pass => RiskVerdict::Pass,
            Verdict::Reject { code, text } => {
                if code == RejectCode::ServiceNotReady && text.starts_with(ENGINE_ERROR) {
                    self.engine_error(stage, &text);
                }
                RiskVerdict::Reject { code, message: text }
            }
        }
    }

    fn order_market(&self, account: &AccountKey, order_id: u64) -> Option<Market> {
        let fa = FullAccount::try_from(account).ok()?;
        self.engine
            .store()
            .account(&fa)
            .and_then(|s| s.orders.get(&order_id))
            .map(|o| o.market)
    }

    /// Compare the engine's order table with the order cache's orders of this shard.
    fn reconcile(&mut self, orders: &[OrderSummary]) {
        let mine: Vec<OrderSummary> = orders.iter().filter(|o| self.owns(&o.full_account)).cloned().collect();
        let found = self.engine.reconcile(&mine);
        for m in &found {
            warn!("account.risk: reconcile.mismatch shd={} {m}", self.shd());
        }
        Metrics::add(&self.metrics.risk_reconcile_mismatches, found.len() as u64);
        info!(
            "account.risk: reconcile.done shd={} orders={} mismatches={}",
            self.shd(),
            mine.len(),
            found.len()
        );
    }

    /// The baseline with only the accounts this shard owns.
    fn own_part(&self, baseline: &RiskBaseline) -> RiskBaseline {
        RiskBaseline {
            day: baseline.day,
            generation: baseline.generation,
            funding_generation: baseline.funding_generation,
            synced_us: baseline.synced_us,
            markets: baseline.markets.clone(),
            accounts: baseline
                .accounts
                .iter()
                .filter(|a| self.owns(&a.full_account))
                .cloned()
                .collect(),
        }
    }
}

impl RiskEngine for PlanEngine {
    fn name(&self) -> &'static str {
        "plan"
    }

    fn check_new_order(&mut self, account: &AccountKey, order: &OrderNew) -> RiskVerdict {
        self.sync_day();
        let d = self.engine.check_new_order(account, order);
        let market = order.market.or_else(|| classify_symbol(&order.symbol).market());
        self.verdict("new", account, order.order_id, market, d)
    }

    fn check_replace(&mut self, account: &AccountKey, replace: &OrderReplace) -> RiskVerdict {
        self.sync_day();
        let market = self.order_market(account, replace.orig_order_id);
        let d = self.engine.check_replace(account, replace);
        self.verdict("replace", account, replace.order_id, market, d)
    }

    fn check_cancel(&mut self, account: &AccountKey, cancel: &OrderCancel) -> RiskVerdict {
        let d = self.engine.check_cancel(account, cancel);
        self.verdict("cancel", account, cancel.order_id, None, d)
    }

    fn apply_report(&mut self, account: &AccountKey, report: &ReplyKind) {
        self.sync_day();
        if let Err(e) = self.engine.apply_report(account, report) {
            self.engine_error("report", &format!("acct={account} {e:#}"));
        }
    }

    fn release(&mut self, account: &AccountKey, order_id: u64, reason: ReleaseReason) {
        if let Err(e) = self.engine.release(account, order_id, reason) {
            self.engine_error("release", &format!("acct={account} order={order_id} {e:#}"));
        }
    }

    fn restore_replace(&mut self, account: &AccountKey, orig_order_id: u64, reason: &str) {
        if let Err(e) = self.engine.restore_replace(account, orig_order_id, reason) {
            self.engine_error(
                "restore_replace",
                &format!("acct={account} order={orig_order_id} {e:#}"),
            );
        }
    }

    fn check_queued(&mut self, account: &AccountKey, order: &OrderNew, queued: &QueuedExposure) -> RiskVerdict {
        self.sync_day();
        let d = self.engine.check_queued(account, order, queued);
        let market = order.market.or_else(|| classify_symbol(&order.symbol).market());
        self.verdict("queue", account, order.order_id, market, d)
    }

    fn on_directory(&mut self, update: &DirectoryUpdate) {
        self.sync_day();
        let (views, shard) = (self.views.clone(), self.shard);
        let owns = move |fa: &FullAccount| views.shard_of(fa) == shard;
        match self.engine.on_directory(&update.entries, &owns) {
            Ok(n) => debug!(
                "account.risk: settings.applied shd={} gen={} records={n}",
                self.shd(),
                update.generation
            ),
            Err(e) => self.engine_error("directory", &format!("gen={} {e:#}", update.generation)),
        }
    }

    fn on_baseline(&mut self, baseline: &RiskBaseline) {
        self.sync_day();
        let mine = self.own_part(baseline);
        let accounts = mine.accounts.len();
        let shd = self.shd();
        match self.engine.on_baseline(&mine) {
            Ok(BaselineOutcome::Started { day, markets }) => {
                info!(
                    "account.risk: baseline.applied shd={shd} day={day} markets={} accounts={accounts} outcome=started",
                    market_list(&markets)
                );
            }
            Ok(BaselineOutcome::MarketsAdded(markets)) => {
                info!("account.risk: baseline.applied shd={shd} day={} markets={} accounts={accounts} outcome=markets_added", mine.day, market_list(&markets));
            }
            Ok(BaselineOutcome::Ignored) => debug!(
                "account.risk: baseline.applied shd={shd} day={} outcome=ignored",
                mine.day
            ),
            Err(e) => self.engine_error("baseline", &format!("day={} {e:#}", mine.day)),
        }
    }

    fn ready(&self, market: Market) -> bool {
        self.engine.ready(market)
    }

    fn after_batch(&mut self) -> anyhow::Result<()> {
        self.sync_day();
        let mut result = Ok(());
        if self.fsync_before_forward && self.engine.needs_fsync() {
            if let Err(e) = self.engine.fsync() {
                let why = format!("write-ahead log flush: {e:#}");
                self.engine_error("fsync", &why);
                result = Err(anyhow!(why));
            }
        }
        self.publish(false);
        result
    }

    fn take_notices(&mut self) -> Vec<(AccountKey, RiskChanged)> {
        std::mem::take(&mut self.notices)
    }

    fn checkpoint(&mut self) -> anyhow::Result<()> {
        self.sync_day();
        if self.engine.failure().is_some() {
            return Ok(());
        }
        self.engine.maybe_checkpoint(Instant::now()).map(|_| ())
    }

    fn fsync(&mut self) -> anyhow::Result<()> {
        if self.engine.failure().is_some() || !self.engine.needs_fsync() {
            return Ok(());
        }
        if let Err(e) = self.engine.fsync() {
            let why = format!("write-ahead log flush: {e:#}");
            self.engine_error("fsync", &why);
            return Err(anyhow!(why));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
