//! kunlun-system's part of the account risk control: the risk settings of the accounts, the
//! baseline every risk day starts from, and the intraday funding adjustments.
//!
//! ```text
//! manager-app ─K24 risk.*─► manager::ops::risk ─► Store::write: risk_setting_event rows,
//!                                                 the sys_account.risk projection, audit_log
//!                                └─ Notice::Risk ─► directory: one `risk` publication (trading
//!                                                   view only) per publish_merge_ms
//!                                                 ─► sessions: risk.changed
//! account ─K7 risk_baseline─► baseline: wait for position's funding ack, K27, risk_baseline rows
//! position ack (transfer results) ─► funding: funding_adj of the day's accounts, as writes of
//!                                    kunlun-system itself (system.funding_adj)
//! ```
//!
//! | Module | Contents |
//! |---|---|
//! | [`projection`] | the `risk` column of `sys_account`: the settings, carried from day to day, the version, who set what |
//! | [`baseline`] | `risk_baseline` rows and the K7 `risk_baseline` answers |
//! | [`events`] | `risk_setting_event` rows and the before/after states they record |
//! | [`view`] | `RiskView` and `RiskSummary` of the manager protocol, with the use estimated from the position service's orders |
//! | [`funding`] | the intraday funding adjustments of the baseline cash |
//!
//! The risk day is the Asia/Shanghai date of the newest scheduled or catch-up publication
//! ([`crate::store::State::risk_day`]). The limits and levels a manager sets stay the account's
//! settings for every later risk day until they are changed or set back to the defaults; the
//! funding adjustments belong to their day ([`projection::carried`]). Market rules (which pool an order uses, what the baseline of a symbol is,
//! which levels are allowed) are the risk crate's, with kunlun-system's own FX margin rate
//! (`[risk.estimate.fx]`) for the estimates.

// `ManagerError` is the error JSON of the manager protocol (about 180 bytes). It is built only
// when a request fails and is moved into the answer, so functions return it by value.
#![allow(clippy::result_large_err)]

pub mod baseline;
pub mod events;
pub mod funding;
pub mod projection;
pub mod view;

use std::sync::Arc;
use std::time::Duration;

use chrono_tz::Tz;
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::manager::event::RiskChangedEvent;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::manager::model::{risk_level_key, risk_limit_key, RiskTargetKind};
use kunlun_common::manager::ManagerError;
use kunlun_common::market::Market;
use kunlun_common::position::Ccy;
use kunlun_common::risk::{BaselineAccount, FundingAdj, RiskDay, RiskSettings};
use kunlun_common::system_store::TableRows;
use kunlun_risk::{AccountBasis, Validator};
use serde_json::Value;
use tokio::sync::{broadcast, watch, Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::config::SystemConfig;
use crate::directory::Directory;
use crate::metrics::SystemMetrics;
use crate::position_link::PositionLink;
use crate::store::actor::now_us;
use crate::store::model::Account;
use crate::store::ulid::new_ulid;
use crate::store::{Audit, Caller, Change, Notice, Prepared, State, Store, WriteCtx};
use events::{level_base, level_state, limit_base, limit_state, EventRow, T_RISK_EVENT};
use projection::Projection;

/// Time zone of the risk day.
pub const RISK_DAY_TZ: Tz = chrono_tz::Asia::Shanghai;

/// The risk day of a publication made at `us`: its Asia/Shanghai date.
pub fn risk_day_of(us: i64) -> Option<RiskDay> {
    let t = chrono::DateTime::from_timestamp_micros(us)?;
    RiskDay::from_date(t.with_timezone(&RISK_DAY_TZ).date_naive())
}

/// The risk day settings are written for: the current one, or the date of now before the first
/// scheduled publication.
pub fn settings_day(state: &State) -> Option<RiskDay> {
    state.risk_day().or_else(|| risk_day_of(now_us()))
}

/// The basis the risk crate reads.
pub fn basis_for<'a>(
    markets: &'a [Market],
    baseline: Option<&'a BaselineAccount>,
    baseline_markets: &'a [Market],
    funding_adj: &'a [FundingAdj],
) -> AccountBasis<'a> {
    AccountBasis {
        markets,
        baseline,
        baseline_markets,
        funding_adj,
    }
}

/// What one account's settings are read against on one day.
#[derive(Debug, Clone)]
pub struct AccountDay {
    /// Risk day.
    pub day: RiskDay,
    /// Markets the account may trade.
    pub markets: Vec<Market>,
    /// The account's baseline row (an empty one when the day's baseline does not name it);
    /// `None` while the day's baseline is pending.
    pub baseline: Option<BaselineAccount>,
    /// Markets of the day's baseline.
    pub baseline_markets: Vec<Market>,
    /// The day's baseline.
    pub day_baseline: Option<baseline::DayBaseline>,
}

impl AccountDay {
    /// The account `a` on `day` in `state`.
    pub fn of(state: &State, a: &Account, day: RiskDay) -> Self {
        let held = state.baselines();
        let day_baseline = held.of(day);
        let baseline = day_baseline.as_ref().map(|_| {
            held.row(day, &a.full_account).map_or_else(
                || BaselineAccount {
                    full_account: a.full_account,
                    fund_code: Some(a.fund_code.clone()),
                    cash: Vec::new(),
                    positions: Vec::new(),
                    reply_seq_hwm: None,
                },
                |r| r.account.clone(),
            )
        });
        let baseline_markets = day_baseline.as_ref().map(|d| d.markets.clone()).unwrap_or_default();
        Self {
            day,
            markets: a.markets.clone(),
            baseline,
            baseline_markets,
            day_baseline,
        }
    }

    /// The basis with the funding adjustments `funding_adj`.
    pub fn basis<'a>(&'a self, funding_adj: &'a [FundingAdj]) -> AccountBasis<'a> {
        basis_for(
            &self.markets,
            self.baseline.as_ref(),
            &self.baseline_markets,
            funding_adj,
        )
    }
}

/// A limit or the levels of one symbol.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// The limit of a currency.
    Limit(Ccy),
    /// The levels of a symbol.
    Level(Market, String),
}

impl Target {
    /// `limit:{ccy}` or `level:{market}:{symbol}`.
    pub fn key(&self) -> String {
        match self {
            Target::Limit(c) => risk_limit_key(*c),
            Target::Level(m, s) => risk_level_key(*m, s),
        }
    }

    fn setting_json(&self, s: &RiskSettings) -> Option<Value> {
        match self {
            Target::Limit(c) => s
                .limit(*c)
                .map(|l| serde_json::to_value(l.input).unwrap_or(Value::Null)),
            Target::Level(m, sym) => s
                .level(*m, sym)
                .map(|l| serde_json::json!({ "lower": l.lower, "upper": l.upper })),
        }
    }
}

/// One write of an account's risk settings: what it changes, by whom, why.
pub struct SettingsWrite<'a> {
    /// The operation (`risk.set_limit`, …, `system.funding_adj`).
    pub op: &'static str,
    /// The account.
    pub full_account: FullAccount,
    /// The version the change is based on; `None` for kunlun-system's own changes.
    pub version: Option<u64>,
    /// Who.
    pub caller: &'a Caller,
    /// Idempotency key (a new one is made without).
    pub request_id: Option<&'a str>,
    /// Reason given.
    pub reason: &'a str,
}

/// The write set of a settings change made against `state`: `change` edits the settings of the
/// current risk day (the basis it gets is the one before) and names the targets it changed. One
/// `risk_setting_event` row per target, the projection with the next version, one audit row, and
/// a [`Notice::Risk`]; nothing when no target changed. The result is the account's view without
/// the position service's figures.
pub fn settings_prepare<F>(
    state: &State,
    w: &mut WriteCtx,
    validator: &Validator,
    x: &SettingsWrite<'_>,
    change: F,
) -> Result<Prepared, ManagerError>
where
    F: FnOnce(&mut RiskSettings, &AccountBasis<'_>, i64) -> Result<Vec<Target>, ManagerError>,
{
    let full = x.full_account;
    let a = state
        .account(&full)
        .ok_or_else(|| crate::manager::ops::not_found(format!("account {full}")))?;
    if a.status == AccountStatus::Closed {
        return Err(crate::manager::ops::invalid(
            "account_closed",
            format!("account {full} is closed"),
        ));
    }
    let projection = Projection::of(a);
    if let Some(v) = x.version {
        crate::manager::ops::check_version(&format!("the risk settings of account {full}"), projection.version(), v)?;
    }
    let day = settings_day(state).ok_or_else(|| ManagerError::from_code(9000, "the risk day cannot be told"))?;
    let ad = AccountDay::of(state, a, day);
    let before = projection.for_day(day);
    let mut next = before.clone();
    let mut targets = change(&mut next, &ad.basis(&before.funding_adj), w.now_us)?;
    targets.sort();
    targets.dedup();
    if targets.is_empty() {
        return Ok(Prepared::unchanged(view::risk_view(
            &view::Ctx { state, validator, day },
            a,
            None,
        )));
    }
    next.version = projection.version() + 1;
    next.day = day;
    next.validate().map_err(|e| ManagerError::from_code(4005, e))?;
    let (basis_before, basis_after) = (ad.basis(&before.funding_adj), ad.basis(&next.funding_adj));
    let request_id = x.request_id.map_or_else(new_ulid, str::to_string);
    let mut rows = Vec::with_capacity(targets.len());
    let (mut set, mut cleared) = (Vec::new(), Vec::new());
    for t in &targets {
        let (kind, ccy, market, symbol, before_state, after_state, base) = match t {
            Target::Limit(c) => {
                let (old, new) = (before.limit(*c), next.limit(*c));
                (
                    RiskTargetKind::Limit,
                    Some(*c),
                    None,
                    None,
                    old.map(|o| serde_json::to_value(limit_state(validator, &basis_before, *c, Some(o)))),
                    serde_json::to_value(limit_state(validator, &basis_after, *c, new)),
                    limit_base(validator, &basis_after, *c).map(serde_json::to_value),
                )
            }
            Target::Level(m, sym) => {
                let (old, new) = (before.level(*m, sym), next.level(*m, sym));
                (
                    RiskTargetKind::Level,
                    None,
                    Some(*m),
                    Some(sym.clone()),
                    old.map(|o| serde_json::to_value(level_state(validator, &basis_before, *m, sym, Some(o)))),
                    serde_json::to_value(level_state(validator, &basis_after, *m, sym, new)),
                    level_base(validator, &basis_after, *m, sym).map(serde_json::to_value),
                )
            }
        };
        let encode = |r: Result<Value, serde_json::Error>| {
            r.map_err(|e| ManagerError::from_code(9000, format!("cannot encode a risk event: {e}")))
        };
        if t.setting_json(&before) != t.setting_json(&next) {
            if t.setting_json(&next).is_some() {
                set.push(t.key())
            } else {
                cleared.push(t.key())
            }
        }
        rows.push(
            EventRow {
                event_id: w.seq(),
                day,
                full_account: full,
                fund_code: a.fund_code.clone(),
                version: next.version,
                op: x.op.to_string(),
                target_kind: kind,
                ccy,
                market,
                symbol,
                target_key: t.key(),
                before: before_state.map(encode).transpose()?,
                after: encode(after_state)?,
                base: base.map(encode).transpose()?,
                reason: Some(x.reason.to_string()),
                caller: x.caller.clone(),
                request_id: request_id.clone(),
                created_us: w.now_us,
            }
            .to_row(),
        );
    }
    let user = x.caller.user_id;
    let next_projection = projection.next(next.clone(), w.now_us, user, &set, &cleared);
    let mut next_account = a.clone();
    next_account.risk = next_projection.to_value();
    let result = view::risk_view(&view::Ctx { state, validator, day }, &next_account, None);
    let mut audit = Audit::new(x.op, format!("risk:{full}"))
        .fund(&a.fund_code)
        .before(&before)
        .after(&next)
        .detail("targets", targets.iter().map(Target::key).collect::<Vec<_>>());
    if !x.reason.is_empty() {
        audit = audit.detail("reason", x.reason);
    }
    let mut p = Prepared::new(vec![Change::Account(next_account)], audit, result);
    let mut inserts = TableRows::new();
    inserts.insert(T_RISK_EVENT.to_string(), rows);
    p.inserts = inserts;
    Ok(p.notifying(Notice::Risk(RiskChangedEvent {
        full_account: full,
        day,
        version: next.version,
    })))
}

/// Settings of `[risk]` the service runs with.
#[derive(Debug, Clone)]
pub struct RiskOptions {
    /// Longest wait for the position service's funding acknowledgment.
    pub ack_timeout: Duration,
    /// `retry_after_ms` of `not_ready` and `unavailable`.
    pub retry_after_ms: u64,
    /// Accounts per write set of a baseline.
    pub write_rows: usize,
    /// Interval of the funding adjustment check.
    pub funding_check: Duration,
}

impl RiskOptions {
    /// The options of `[risk]`.
    pub fn from_config(cfg: &SystemConfig) -> Self {
        let r = &cfg.risk;
        Self {
            ack_timeout: Duration::from_millis(r.baseline_ack_timeout_ms),
            retry_after_ms: r.baseline_retry_after_ms,
            write_rows: r.baseline_write_rows,
            funding_check: Duration::from_millis(r.funding_check_ms),
        }
    }
}

/// The risk service shared by the K7 workers, the manager operations and its own task.
pub struct Risk {
    store: Store,
    directory: Option<Directory>,
    position: Option<Arc<PositionLink>>,
    options: RiskOptions,
    validator: Arc<Validator>,
    build: AsyncMutex<()>,
    /// A day whose baseline was not stored whole (a write set of it failed): its next request
    /// reads again and stores the accounts still missing.
    partial: std::sync::Mutex<Option<RiskDay>>,
    metrics: Arc<SystemMetrics>,
}

impl std::fmt::Debug for Risk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Risk")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Risk {
    /// The service over `store`, publishing through `directory` and reading `position`.
    pub fn new(
        cfg: &SystemConfig,
        store: Store,
        directory: Option<Directory>,
        position: Option<Arc<PositionLink>>,
        metrics: Arc<SystemMetrics>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            directory,
            position,
            options: RiskOptions::from_config(cfg),
            validator: Arc::new(Validator::new(&cfg.risk.engine_config())),
            build: AsyncMutex::new(()),
            partial: std::sync::Mutex::new(None),
            metrics,
        })
    }

    /// The store.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The directory, with `[directory] enabled`.
    pub fn directory(&self) -> Option<&Directory> {
        self.directory.as_ref()
    }

    /// The link to kunlun-position, with `[position_query] enabled`.
    pub fn position(&self) -> Option<&Arc<PositionLink>> {
        self.position.as_ref()
    }

    /// Options.
    pub fn options(&self) -> &RiskOptions {
        &self.options
    }

    /// The market rules of the checks and estimates.
    pub fn validator(&self) -> &Arc<Validator> {
        &self.validator
    }

    /// Counters.
    pub fn metrics(&self) -> &Arc<SystemMetrics> {
        &self.metrics
    }

    /// Whether the store takes writes now.
    pub fn store_writable(&self) -> bool {
        self.store.mode().mode == StoreMode::Normal && self.store.bootstrapped()
    }

    async fn lock_build(&self) -> AsyncMutexGuard<'_, ()> {
        self.build.lock().await
    }

    fn partial(&self) -> std::sync::MutexGuard<'_, Option<RiskDay>> {
        self.partial.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Starts the task that keeps the funding adjustments of the day's accounts current.
    pub fn spawn(self: &Arc<Self>) -> RiskTask {
        let (stop, stop_rx) = watch::channel(false);
        let notices = self.store.notices();
        let handle = tokio::spawn(self.clone().run(notices, stop_rx));
        RiskTask { handle, stop }
    }

    async fn run(self: Arc<Self>, mut notices: broadcast::Receiver<Notice>, mut stop: watch::Receiver<bool>) {
        info!(
            "system.risk: start funding_check.ms={} ack_timeout.ms={}",
            self.options.funding_check.as_millis(),
            self.options.ack_timeout.as_millis()
        );
        let mut tick = tokio::time::interval(self.options.funding_check);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut due: Option<tokio::time::Instant> = None;
        loop {
            let wake = due.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
            tokio::select! {
                r = stop.changed() => {
                    if r.is_err() || *stop.borrow() {
                        break;
                    }
                }
                n = notices.recv() => match n {
                    // Transfers decided or published, a new day's baseline: check soon.
                    Ok(Notice::Transfer(_)) | Ok(Notice::Published(_)) | Ok(Notice::RiskBaseline) => {
                        due.get_or_insert(tokio::time::Instant::now() + funding::SETTLE);
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!("system.risk: notices.lagged n={n}");
                        due.get_or_insert(tokio::time::Instant::now());
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tokio::time::sleep_until(wake), if due.is_some() => {
                    due = None;
                    self.sync_funding().await;
                }
                _ = tick.tick() => {
                    self.sync_funding().await;
                }
            }
        }
        debug!("system.risk: stop");
    }
}

/// The running funding adjustment task.
pub struct RiskTask {
    handle: JoinHandle<()>,
    stop: watch::Sender<bool>,
}

impl RiskTask {
    /// Stops the task.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.handle).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_risk_day_is_the_shanghai_date() {
        // 2026-11-10 00:00 UTC is 08:00 in Shanghai.
        assert_eq!(
            risk_day_of(1_794_268_800_000_000).map(|d| d.to_string()),
            Some("2026-11-10".into())
        );
        // 2026-11-09 23:59 UTC is 07:59 on the 10th in Shanghai.
        assert_eq!(
            risk_day_of(1_794_268_740_000_000).map(|d| d.to_string()),
            Some("2026-11-10".into())
        );
        // 2026-11-09 15:59 UTC is 23:59 on the 9th.
        assert_eq!(
            risk_day_of(1_794_239_940_000_000).map(|d| d.to_string()),
            Some("2026-11-09".into())
        );
        assert_eq!(Target::Level(Market::CnA, "600519".into()).key(), "level:cna:600519");
        assert_eq!(Target::Limit(Ccy::USD).key(), "limit:USD");
    }
}
