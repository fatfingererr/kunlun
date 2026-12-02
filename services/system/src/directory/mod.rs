//! The daily directory publication (`[directory]`): what dispatch (`auth`, K25), account
//! (`trading`, K7) and position (`funding`, K26) know about accounts and pending transfers.
//!
//! ```text
//! due (08:00 Asia/Shanghai, catch-up, admin, security change)
//!   └─ Store::write: prepare builds the views from the state (one consistent state), the next
//!      generation, manifests and digests; the shrink guard; directory_publication + audit_log
//!      ─K28─► kunlun-data ─► committed
//!        └─ Notice::Published ─► 0x06 to every subscriber of the view (persisted before pushed)
//!                                 0x07 acknowledgments ─► directory_ack rows (written in batches)
//! ```
//!
//! | Rule | Detail |
//! |---|---|
//! | Generation | one more than the highest known: kunlun-data's `publication_head` (from every `open`) and every publication confirmed since; never repeated, also across restarts |
//! | Full publication | every account as it is now: `scheduled` at a publish time, `catch_up` when a publish time passed without one (start, kunlun-data back), `manual` by an admin (`directory.publish`) |
//! | Security publication | the newest publication plus only the changes that take effect at once (an account suspended or closed, a new password, markets narrowed), made at once after such a change; other changes wait for the next full publication |
//! | Shrink guard | a full publication with more than `shrink_guard_pct` fewer accounts than the newest one, or with no account, needs `confirm_shrink` (E4104 otherwise); a scheduled one is retried every minute and logged |
//! | No data | nothing is published while the store cannot write (kunlun-data unavailable, starting, a write set in doubt, blocked) or never loaded (N2 degraded); consumers keep their last-applied publication, and a publish time missed meanwhile is caught up once the store is back |
//! | Subscribers | `subscribe_directory` on the system listener names the views and what was last applied; the current publication goes to every view behind at once and again every `resend_unacked_ms` until acknowledged ([`subscribers`]) |
//! | Acknowledgments | `applied`, `stale` or `rejected`, kept per consumer for `directory.status` and written as `directory_ack` rows once the store can write |
//! | Funding | a full publication carries every pending allocation and recall (share transfers only before `stock_transfer_cutoff` local time) with a `published` ledger event each, and `ledger_hwm` = the newest ledger event; a security publication carries the newest publication's transfers still pending; position answers them in its acknowledgment (`txn_results`), written with that acknowledgment as one write set ([`crate::ledger::ops::apply_results`]) |
//! | Emergency publication | made by the store while kunlun-data is unavailable ([`crate::store::emergency`]): pushed once its journal line is synced, to the `auth` and `trading` views only; its acknowledgments go into the write set that later stores it |
//! | Risk publication | made after a change of an account's risk settings ([`Notice::Risk`]), the changes of `[risk] publish_merge_ms` together: the newest publication with only the `risk` of the changed accounts' `trading` entries replaced; only `trading` is pushed, and its `auth` and `funding` views (the newest publication's, under the new generation, `base_generation` naming where they come from) go only to consumers that lack them |
//! | Task publication | made after a task changed or a fund's tasks were evaluated ([`Notice::Task`]), the changes of `[tasks] publish_merge_ms` together: like a risk publication, with the `risk` and `tasks` of every `trading` entry rebuilt from the state; with `[tasks] enabled` every publication carries each account's `tasks`, without it none does |
//! | Risk day | a scheduled or catch-up publication starts the risk day of its Asia/Shanghai date and carries no risk settings of an earlier day; the others carry the settings of the current risk day |
//!
//! The newest publication lives in the store's state ([`crate::store::DirectoryState`]), loaded at
//! start from kunlun-data, so a restarted kunlun-system serves the same publication.
//!
//! Log events: `system.directory: start|published|publish.refused|publish.failed|publish.waiting|subscribe|subscriber.removed|push.failed|ack|ack.invalid|results.stored|results.not_stored|results.in_doubt|result.unused|stop`.

pub mod publication;
pub mod schedule;
pub mod subscribers;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kunlun_common::data_query::system::{PublicationsPage, PublicationsQuery, SystemQueryResult};
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::{DirectoryAck, PublishReason, SubscribeAnswer, SubscribeDirectory, TxnResult};
use kunlun_common::manager::model::{DirectoryStatus, EventSource, StoreMode};
use kunlun_common::manager::ops::{Page, PublishResult};
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::redundant_tcp_server::SessionPushHandle;
use kunlun_common::system_store::{Row, TableRows};
use kunlun_common::uds_mux_protocol::ChannelId;
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

use crate::config::SystemConfig;
use crate::ledger::{ops as ledger_ops, LedgerSettings, Post, Posted};
use crate::metrics::SystemMetrics;
use crate::risk::risk_day_of;
use crate::store::actor::now_us;
use crate::store::state::is_daily;
use crate::store::ulid::new_ulid;
use crate::store::{Audit, Caller, Change, Done, Notice, PrepareFn, Prepared, Store, WriteOutcome};
use crate::tasks::TaskPublish;
use publication::{full_views_with, patched_trading, tightened_views, Publication, PublicationMeta, T_ACK};
use schedule::Schedule;
use subscribers::{PushTarget, Subscribers};

/// Period of the task's checks.
const TICK: Duration = Duration::from_millis(200);
/// A security change waits this long so that changes made together go out together.
const SECURITY_DELAY: Duration = Duration::from_millis(200);
/// Wait before a refused or failed publication is tried again.
const RETRY_REFUSED: Duration = Duration::from_secs(60);
/// Wait before a publication the store could not take is tried again.
const RETRY_UNAVAILABLE: Duration = Duration::from_secs(1);
/// Interval of the `directory_ack` writes.
const ACK_FLUSH: Duration = Duration::from_secs(1);
/// Most acknowledgment rows in one write set.
const ACK_BATCH: usize = 500;
/// Most acknowledgment rows kept while the store cannot write; older ones are dropped.
const ACK_BACKLOG: usize = 10_000;

/// Settings of `[directory]`.
#[derive(Debug, Clone)]
pub struct DirectorySettings {
    /// Publish times.
    pub schedule: Schedule,
    /// Publish at start when a time passed without a publication.
    pub catchup_on_start: bool,
    /// Shrink guard (percent).
    pub shrink_guard_pct: u32,
    /// Interval of resends to consumers that have not acknowledged.
    pub resend_unacked: Duration,
    /// Markets whose trading day a publication takes effect on (`effective_days`).
    pub markets: Vec<(Market, MarketParams)>,
    /// The share-transfer cutoff.
    pub ledger: LedgerSettings,
    /// Risk changes within this window go out in one risk publication.
    pub risk_merge: Duration,
    /// The `tasks` of the `trading` entries, with `[tasks] enabled`.
    pub tasks: Option<TaskPublish>,
    /// Task changes within this window go out in one task publication.
    pub task_merge: Duration,
}

impl DirectorySettings {
    /// The settings of `[directory]` and `[markets.*]`.
    pub fn from_config(cfg: &SystemConfig) -> Result<Self, String> {
        let d = &cfg.directory;
        let markets = Market::ALL
            .iter()
            .map(|m| cfg.markets.get(*m).to_params(*m).map(|p| (*m, p)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            schedule: Schedule::new(&d.timezone, &d.publish_times)?,
            catchup_on_start: d.catchup_on_start,
            shrink_guard_pct: d.shrink_guard_pct,
            resend_unacked: Duration::from_millis(d.resend_unacked_ms.max(1)),
            markets,
            ledger: LedgerSettings::from_config(cfg)?,
            risk_merge: Duration::from_millis(cfg.risk.publish_merge_ms.max(1)),
            tasks: cfg
                .tasks
                .enabled
                .then(|| TaskPublish::from_config(&cfg.tasks, crate::tasks::TaskCalendar::new())),
            task_merge: Duration::from_millis(cfg.tasks.publish_merge_ms.max(1)),
        })
    }
}

/// Why a full publication of `count` accounts needs a confirmation after one of `previous`.
pub fn shrink_refusal(previous: Option<u64>, count: u64, pct: u32) -> Option<String> {
    if count == 0 && previous != Some(0) {
        return Some("the publication would carry no account; confirm to publish it".into());
    }
    let prev = previous?;
    if count < prev && (prev - count).saturating_mul(100) > prev.saturating_mul(u64::from(pct)) {
        return Some(format!("the publication would carry {count} accounts, {} fewer than the {prev} of the newest one (more than {pct}%); confirm to publish it", prev - count));
    }
    None
}

/// Trading day of every market at `now_us` (`YYYYMMDD`).
pub fn effective_days(markets: &[(Market, MarketParams)], now_us: i64) -> BTreeMap<String, u32> {
    let Some(now) = chrono::DateTime::from_timestamp_micros(now_us) else {
        return BTreeMap::new();
    };
    markets
        .iter()
        .filter_map(|(m, p)| {
            use chrono::Datelike;
            let d = p.trading_date(now).ok()?;
            let day = u32::try_from(d.year()).ok()? * 10_000 + d.month() * 100 + d.day();
            Some((m.as_str().to_string(), day))
        })
        .collect()
}

fn internal(e: impl std::fmt::Display) -> ManagerError {
    ManagerError::from_code(9000, format!("cannot build the publication: {e}"))
}

/// The write of a full publication: every account, every pending transfer (share transfers
/// only before the cutoff), each transfer with its `published` event.
#[allow(clippy::too_many_arguments)]
pub fn full_prepare(
    reason: PublishReason,
    caller: Caller,
    confirm_shrink: bool,
    note: String,
    guard_pct: u32,
    markets: Vec<(Market, MarketParams)>,
    ledger: LedgerSettings,
) -> PrepareFn {
    full_prepare_with(reason, caller, confirm_shrink, note, guard_pct, markets, ledger, None)
}

/// [`full_prepare`] with the `tasks` of every account (`[tasks] enabled`).
#[allow(clippy::too_many_arguments)]
pub fn full_prepare_with(
    reason: PublishReason,
    caller: Caller,
    confirm_shrink: bool,
    note: String,
    guard_pct: u32,
    markets: Vec<(Market, MarketParams)>,
    ledger: LedgerSettings,
    tasks: Option<TaskPublish>,
) -> PrepareFn {
    Box::new(move |state, w| {
        let d = state.directory();
        // A scheduled or catch-up publication starts the risk day of its own date.
        let day = if is_daily(reason) {
            risk_day_of(w.now_us)
        } else {
            state.risk_day()
        };
        let (auth, trading) = full_views_with(state, day, tasks.as_ref(), w.now_us);
        if !confirm_shrink {
            if let Some(why) = shrink_refusal(d.last().map(|p| p.account_count()), auth.len() as u64, guard_pct) {
                return Err(ManagerError::new(ManagerErrorCode::PublishConfirmationRequired, why));
            }
        }
        let generation = d.next_generation();
        let now = w.now_us;
        let with_shares = ledger.shares_allowed(now);
        let (source, actor) = match reason {
            PublishReason::Manual => (EventSource::ManagerApp, Some(&caller)),
            PublishReason::Scheduled | PublishReason::CatchUp => (EventSource::Scheduler, None),
            _ => (EventSource::System, None),
        };
        let mut post = Post::new(state.ledger(), w);
        let funding = ledger_ops::publish(&mut post, generation, with_shares, source, actor);
        let posted = post.finish()?;
        let meta = PublicationMeta {
            generation,
            published_us: now,
            reason,
            base_generation: None,
            actor_user_id: caller.user_id,
            ledger_hwm: posted.delta.hwm,
            effective_days: effective_days(&markets, now),
        };
        let p = Publication::build(meta, auth, trading, funding).map_err(internal)?;
        Ok(prepared(p, note, posted))
    })
}

/// The write of a security publication; nothing when no change takes effect at once. Its
/// `funding` view is the newest publication's transfers still pending (new transfers wait for a
/// full publication).
pub fn security_prepare() -> PrepareFn {
    Box::new(move |state, w| {
        let d = state.directory();
        let Some(base) = d.last() else {
            return Ok(Prepared::unchanged(Value::Null));
        };
        let Some((auth, trading)) = tightened_views(base, state) else {
            return Ok(Prepared::unchanged(Value::Null));
        };
        let generation = d.next_generation();
        let now = w.now_us;
        let mut post = Post::new(state.ledger(), w);
        let funding = ledger_ops::republish(&mut post, generation, base.funding());
        let posted = post.finish()?;
        let meta = PublicationMeta {
            generation,
            published_us: now,
            reason: PublishReason::Security,
            base_generation: None,
            actor_user_id: None,
            ledger_hwm: posted.delta.hwm,
            effective_days: base.meta().effective_days.clone(),
        };
        let p = Publication::build(meta, auth, trading, funding).map_err(internal)?;
        Ok(prepared(p, String::new(), posted))
    })
}

/// The write of a risk publication without tasks ([`patch_prepare`]).
pub fn risk_prepare() -> PrepareFn {
    patch_prepare(PublishReason::Risk, None)
}

/// The write of a risk or task publication (`reason`): the newest publication with the `risk`
/// and the `tasks` (those of `tasks`, none without) of the accounts whose ones changed replaced;
/// nothing when none did. Only its `trading` view is pushed; its `auth` and `funding` views are
/// the newest publication's, carried from the publication that last pushed them
/// (`base_generation`), and no transfer gets a `published` event.
pub fn patch_prepare(reason: PublishReason, tasks: Option<TaskPublish>) -> PrepareFn {
    Box::new(move |state, w| {
        let d = state.directory();
        let Some(base) = d.last() else {
            return Ok(Prepared::unchanged(Value::Null));
        };
        let Some((trading, changed)) = patched_trading(base, state, tasks.as_ref(), w.now_us) else {
            return Ok(Prepared::unchanged(Value::Null));
        };
        let generation = d.next_generation();
        let meta = PublicationMeta {
            generation,
            published_us: w.now_us,
            reason,
            base_generation: Some(base.source_generation()),
            actor_user_id: None,
            ledger_hwm: base.meta().ledger_hwm,
            effective_days: base.meta().effective_days.clone(),
        };
        let p = Publication::build(
            meta,
            base.auth_entries().cloned().collect(),
            trading,
            base.funding().to_vec(),
        )
        .map_err(internal)?;
        let mut after = p.summary();
        after["accounts_changed"] = json!(changed.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let result = PublishResult {
            generation: p.generation(),
            published_us: p.published_us(),
            account_count: p.account_count(),
        };
        let audit = Audit::new("directory.publish", format!("directory:{}", p.generation())).after(after);
        Ok(Prepared::new(vec![Change::Publication(Arc::new(p))], audit, result))
    })
}

fn prepared(p: Publication, note: String, posted: Posted) -> Prepared {
    let mut after = p.summary();
    if !note.is_empty() {
        after["note"] = json!(note);
    }
    let result = PublishResult {
        generation: p.generation(),
        published_us: p.published_us(),
        account_count: p.account_count(),
    };
    let audit = Audit::new("directory.publish", format!("directory:{}", p.generation())).after(after);
    let mut changes = vec![Change::Publication(Arc::new(p))];
    if !posted.delta.is_empty() {
        changes.push(Change::Ledger(Box::new(posted.delta)));
    }
    let mut prepared = Prepared::new(changes, audit, result);
    prepared.inserts = posted.inserts;
    prepared.notices = posted.events.into_iter().map(Notice::Transfer).collect();
    prepared
}

/// An acknowledgment of the `funding` view with position's transfer results, waiting to be
/// written.
#[derive(Debug, Clone)]
pub struct Answered {
    /// Generation acknowledged.
    pub generation: u64,
    /// Consumer service.
    pub consumer: String,
    /// The transfer results.
    pub results: Vec<TxnResult>,
    /// The `directory_ack` row.
    pub row: Row,
}

/// The write of position's answers: the outcome of every transfer still pending (ledger rows,
/// projections, `transfer.state` notices) and the acknowledgment rows that carried them. The
/// transfers take effect on the A-share trading day of the write
/// ([`LedgerSettings::trading_day`]).
pub fn results_prepare(answers: Vec<Answered>, ledger: LedgerSettings) -> PrepareFn {
    Box::new(move |state, w| {
        let acks: Vec<Row> = answers.iter().map(|a| a.row.clone()).collect();
        for _ in &acks {
            w.seq();
        }
        let day = ledger.trading_day(w.now_us);
        let mut post = Post::new(state.ledger(), w);
        let mut notes = Vec::new();
        for a in &answers {
            notes.extend(ledger_ops::apply_results(
                &mut post,
                a.generation,
                &a.consumer,
                &a.results,
                day,
            ));
        }
        for n in &notes {
            warn!("system.directory: result.unused {n}");
        }
        let posted = post.finish()?;
        let mut inserts = posted.inserts;
        inserts.entry(T_ACK.to_string()).or_default().extend(acks);
        let decided = posted.delta.txns.len();
        let mut p = Prepared::rows(
            inserts,
            json!({ "acks": answers.len(), "transfers": decided, "unused": notes }),
        );
        if !posted.delta.is_empty() {
            p.changes.push(Change::Ledger(Box::new(posted.delta)));
        }
        p.notices = posted.events.into_iter().map(Notice::Transfer).collect();
        Ok(p)
    })
}

#[derive(Debug, Default)]
struct TaskState {
    /// A publish time is due but the store cannot write.
    waiting_for_data: bool,
}

struct Inner {
    store: Store,
    settings: DirectorySettings,
    subs: Subscribers,
    started_us: i64,
    acks: Mutex<Vec<Row>>,
    answered: Mutex<Vec<Answered>>,
    acks_dropped: AtomicU64,
    task: Mutex<TaskState>,
    metrics: Arc<SystemMetrics>,
}

/// Handle of the directory.
#[derive(Clone)]
pub struct Directory {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Directory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Directory")
            .field("subscribers", &self.inner.subs.count())
            .finish_non_exhaustive()
    }
}

/// The running task of the directory.
pub struct DirectoryTask {
    handle: JoinHandle<()>,
    stop: watch::Sender<bool>,
}

impl DirectoryTask {
    /// Stops the task.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.handle).await;
    }
}

impl Directory {
    /// Starts the directory over `store`. Must run inside a Tokio runtime.
    pub fn start(settings: DirectorySettings, store: Store, metrics: Arc<SystemMetrics>) -> (Directory, DirectoryTask) {
        let inner = Arc::new(Inner {
            store,
            settings,
            subs: Subscribers::default(),
            started_us: now_us(),
            acks: Mutex::new(Vec::new()),
            answered: Mutex::new(Vec::new()),
            acks_dropped: AtomicU64::new(0),
            task: Mutex::new(TaskState::default()),
            metrics,
        });
        let dir = Directory { inner };
        let (stop, stop_rx) = watch::channel(false);
        // Subscribed before the task starts, so no notice of a write confirmed meanwhile is lost.
        let notices = dir.inner.store.notices();
        let handle = tokio::spawn(dir.clone().run(notices, stop_rx));
        (dir, DirectoryTask { handle, stop })
    }

    /// The newest publication.
    pub fn current(&self) -> Option<Arc<Publication>> {
        self.inner.store.read().directory().last().cloned()
    }

    /// The subscribers.
    pub fn subscribers(&self) -> &Subscribers {
        &self.inner.subs
    }

    /// Acknowledgment rows not written yet.
    pub fn pending_acks(&self) -> usize {
        self.acks().len() + self.answered().len()
    }

    fn answered(&self) -> MutexGuard<'_, Vec<Answered>> {
        self.inner.answered.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn acks(&self) -> MutexGuard<'_, Vec<Row>> {
        self.inner.acks.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn task_state(&self) -> MutexGuard<'_, TaskState> {
        self.inner.task.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The state `directory.status` and `/admin/directory` show.
    pub fn status(&self) -> DirectoryStatus {
        let (last, pending) = {
            let s = self.inner.store.read();
            (s.directory().last().cloned(), s.pending_publish_count())
        };
        DirectoryStatus {
            generation: last.as_ref().map(|p| p.generation()),
            published_us: last.as_ref().map(|p| p.published_us()),
            reason: last.as_ref().map(|p| p.reason()),
            account_count: last.as_ref().map_or(0, |p| p.account_count()),
            pending_changes: pending,
            next_publish_us: self.inner.settings.schedule.next_slot(now_us()),
            waiting_for_data: self.task_state().waiting_for_data,
            consumers: self.inner.subs.statuses(),
        }
    }

    /// A full publication now (`scheduled`, `catch_up` or `manual`); answered once kunlun-data
    /// stored it.
    pub async fn publish(
        &self,
        caller: Caller,
        request_id: Option<String>,
        reason: PublishReason,
        confirm_shrink: bool,
        note: String,
    ) -> WriteOutcome {
        let s = &self.inner.settings;
        let prepare = full_prepare_with(
            reason,
            caller.clone(),
            confirm_shrink,
            note,
            s.shrink_guard_pct,
            s.markets.clone(),
            s.ledger.clone(),
            s.tasks.clone(),
        );
        let outcome = self
            .inner
            .store
            .write(caller, request_id, "directory.publish", prepare)
            .await;
        self.count_failure(&outcome);
        outcome
    }

    fn count_failure(&self, outcome: &WriteOutcome) {
        if let Err(e) = outcome {
            let label = if e.code == ManagerErrorCode::PublishConfirmationRequired.code() {
                "refused"
            } else {
                "failed"
            };
            self.inner.metrics.publications.inc(label);
        }
    }

    /// `directory.history`: stored publications, newest first (K12 `system_publications`).
    pub async fn history(
        &self,
        cursor: Option<u64>,
        limit: u32,
    ) -> Result<Page<kunlun_common::manager::model::PublicationRow>, ManagerError> {
        let link = self.inner.store.link();
        let q = PublicationsQuery {
            request_id: link.query_id(),
            cursor,
            limit,
        };
        let page: PublicationsPage = match link.query(&DataQuery::SystemPublications(q)).await {
            Ok(p) => p,
            Err(e) => {
                warn!("system.directory: history.unavailable err=\"{e}\"");
                return Err(self.inner.store.unavailable_error());
            }
        };
        match page.result {
            SystemQueryResult::Ok | SystemQueryResult::NotFound => {}
            SystemQueryResult::Invalid => {
                return Err(ManagerError::from_code(4005, page.detail).with_reason("query"));
            }
            SystemQueryResult::Unavailable => {
                return Err(self.inner.store.unavailable_error());
            }
        }
        Ok(Page {
            items: page.rows,
            next_cursor: page.next_cursor.map(|c| c.to_string()),
            has_more: page.has_more,
        })
    }

    /// A `subscribe_directory` body from `channel_id`: registers it and returns the answer.
    pub fn subscribe(
        &self,
        channel_id: ChannelId,
        body: &[u8],
        peer: std::net::SocketAddr,
        push: Arc<SessionPushHandle>,
    ) -> (SubscribeAnswer, bool) {
        let sub = match SubscribeDirectory::from_json(body) {
            Ok(s) => s,
            Err(e) => {
                return (
                    SubscribeAnswer {
                        ok: false,
                        error: Some(e.to_string()),
                        generation: None,
                    },
                    false,
                );
            }
        };
        self.inner.subs.register(channel_id, &sub, peer, push);
        (
            SubscribeAnswer {
                ok: true,
                error: None,
                generation: self.current().map(|p| p.generation()),
            },
            true,
        )
    }

    /// Pushes the current publication to the views of `channel_id` that are behind.
    pub async fn push_to(&self, channel_id: &ChannelId) {
        if let Some(cur) = self.current() {
            let targets = self.inner.subs.due_for(channel_id, &cur);
            self.push(&cur, targets).await;
        }
    }

    /// An acknowledgment body (`0x07` without its kind byte) from `channel_id`.
    pub fn on_ack(&self, channel_id: &ChannelId, body: &[u8]) {
        let metrics = &self.inner.metrics;
        let ack = match DirectoryAck::from_json(body) {
            Ok(a) => a,
            Err(e) => {
                metrics.acks.inc("invalid");
                warn!(
                    "system.directory: ack.invalid cid={} err=\"{e}\"",
                    channel_id.short_hex()
                );
                return;
            }
        };
        let status = serde_json::to_value(ack.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        metrics.acks.inc(&status);
        let now = now_us();
        info!(
            "system.directory: ack svc={} view={} gen={} status={status} results={} detail=\"{}\"",
            ack.consumer,
            ack.view.as_str(),
            ack.generation,
            ack.txn_results.len(),
            ack.detail.as_deref().unwrap_or("")
        );
        self.inner.subs.on_ack(channel_id, &ack, now);
        let row = json!({
            "ack_uid": new_ulid(),
            "generation": ack.generation,
            "consumer": ack.consumer,
            "view": ack.view,
            "status": ack.status,
            "digest": ack.digest.chars().take(80).collect::<String>(),
            "detail": ack.detail.as_ref().map(|d| d.chars().take(512).collect::<String>()),
            "ts_us": now,
        });
        if let Value::Object(row) = row {
            // An acknowledgment of an emergency publication goes into its write set.
            if self.inner.store.keep_emergency_ack(ack.generation, row.clone()) {
                return;
            }
            // Position's transfer results go with their acknowledgment into one write set.
            if !ack.txn_results.is_empty() {
                let mut answered = self.answered();
                // A dropped answer comes back: position answers every later publication carrying
                // the transfer with what it decided.
                if answered.len() >= ACK_BACKLOG {
                    answered.remove(0);
                    self.inner.acks_dropped.fetch_add(1, Ordering::Relaxed);
                }
                answered.push(Answered {
                    generation: ack.generation,
                    consumer: ack.consumer.clone(),
                    results: ack.txn_results.clone(),
                    row,
                });
                return;
            }
            let mut acks = self.acks();
            if acks.len() >= ACK_BACKLOG {
                acks.remove(0);
                self.inner.acks_dropped.fetch_add(1, Ordering::Relaxed);
            }
            acks.push(row);
        }
    }

    async fn push(&self, p: &Publication, targets: Vec<PushTarget>) -> usize {
        let now = Instant::now();
        let mut sent = 0;
        for t in targets {
            let payload = p.payload(t.view);
            match t.push.push(&payload).await {
                Ok(()) => {
                    sent += 1;
                    self.inner.metrics.pushes.inc("sent");
                    self.inner.subs.mark_pushed(&t.channel_id, t.view, p.generation(), now);
                    debug!(
                        "system.directory: push svc={} view={} gen={} bytes={}",
                        t.service,
                        t.view.as_str(),
                        p.generation(),
                        payload.len()
                    );
                }
                Err(e) => {
                    self.inner.metrics.pushes.inc("failed");
                    warn!(
                        "system.directory: push.failed svc={} view={} gen={} err=\"{e}\"",
                        t.service,
                        t.view.as_str(),
                        p.generation()
                    );
                    self.inner.subs.remove(&t.channel_id);
                }
            }
        }
        sent
    }

    async fn on_published(&self, p: &Publication) {
        let label = serde_json::to_value(p.reason())
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        self.inner.metrics.publications.inc(&label);
        let targets = self.inner.subs.all_targets(p);
        let n = targets.len();
        let sent = self.push(p, targets).await;
        info!(
            "system.directory: published gen={} reason={label} accounts={} funding={} pushed={sent}/{n} digest.auth={}",
            p.generation(),
            p.account_count(),
            p.funding().len(),
            p.digests().auth
        );
    }

    fn store_ready(&self) -> bool {
        self.inner.store.mode().mode == StoreMode::Normal && self.inner.store.bootstrapped()
    }

    /// Writes position's transfer results with their acknowledgments; kept for the next try
    /// while the store cannot write.
    async fn flush_results(&self) {
        let answers: Vec<Answered> = std::mem::take(&mut *self.answered());
        if answers.is_empty() {
            return;
        }
        let n = answers.len();
        match self
            .inner
            .store
            .write(
                Caller::system(),
                None,
                "directory.results",
                results_prepare(answers.clone(), self.inner.settings.ledger.clone()),
            )
            .await
        {
            Ok(Done { result, .. }) => info!(
                "system.directory: results.stored acks={n} transfers={}",
                result["transfers"]
            ),
            // The write set is in doubt: the store resends it until kunlun-data answers.
            Err(e) if e.in_doubt.is_some() => debug!("system.directory: results.in_doubt acks={n}"),
            Err(e) => {
                debug!("system.directory: results.not_stored acks={n} err=\"{e}\"");
                let mut kept = self.answered();
                let mut back = answers;
                back.append(&mut kept);
                *kept = back;
            }
        }
    }

    async fn flush_acks(&self) {
        if self.inner.store.mode().mode != StoreMode::Normal {
            return;
        }
        self.flush_results().await;
        let settled = self.inner.store.take_settled_emergency_acks();
        let rows: Vec<Row> = {
            let mut acks = self.acks();
            if !settled.is_empty() {
                let mut back = settled;
                back.append(&mut acks);
                *acks = back;
            }
            let n = acks.len().min(ACK_BATCH);
            acks.drain(..n).collect()
        };
        if rows.is_empty() {
            return;
        }
        let n = rows.len();
        let mut inserts = TableRows::new();
        inserts.insert(T_ACK.to_string(), rows.clone());
        let prepare: PrepareFn = Box::new(move |_, w| {
            for _ in 0..n {
                w.seq();
            }
            Ok(Prepared::rows(inserts, json!({ "acks": n })))
        });
        match self
            .inner
            .store
            .write(Caller::system(), None, "directory.ack", prepare)
            .await
        {
            Ok(_) => debug!("system.directory: acks.stored n={n}"),
            // The write set is in doubt: the store resends it until kunlun-data answers.
            Err(e) if e.in_doubt.is_some() => debug!("system.directory: acks.in_doubt n={n}"),
            Err(e) => {
                debug!("system.directory: acks.not_stored n={n} err=\"{e}\"");
                let mut acks = self.acks();
                let mut back = rows;
                back.append(&mut acks);
                *acks = back;
            }
        }
    }

    /// Makes a risk or task publication; the time of the next try when it should be tried again.
    async fn patch(&self, reason: PublishReason) -> Option<Instant> {
        let label = if reason == PublishReason::Task { "task" } else { "risk" };
        let outcome = self
            .inner
            .store
            .write(
                Caller::system(),
                None,
                "directory.publish",
                patch_prepare(reason, self.inner.settings.tasks.clone()),
            )
            .await;
        self.count_failure(&outcome);
        match outcome {
            Ok(_) => None,
            Err(e) if e.code == 9000 => {
                error!("system.directory: publish.failed reason={label} err=\"{e}\"");
                None
            }
            Err(e) => {
                debug!(
                    "system.directory: publish.failed reason={label} err=\"{e}\" retry.ms={}",
                    RETRY_UNAVAILABLE.as_millis()
                );
                Some(Instant::now() + RETRY_UNAVAILABLE)
            }
        }
    }

    async fn run(self, mut notices: broadcast::Receiver<Notice>, mut stop: watch::Receiver<bool>) {
        let s = &self.inner.settings;
        info!(
            "system.directory: start timezone={} times={:?} catchup_on_start={} shrink_guard_pct={} resend.ms={}",
            s.schedule.timezone(),
            s.schedule.times(),
            s.catchup_on_start,
            s.shrink_guard_pct,
            s.resend_unacked.as_millis()
        );
        let floor = if s.catchup_on_start {
            i64::MIN
        } else {
            self.inner.started_us
        };
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut security_at: Option<Instant> = None;
        let mut risk_at: Option<Instant> = None;
        let mut task_at: Option<Instant> = None;
        let mut slot_retry: Option<(i64, Instant)> = None;
        let mut waiting_logged: Option<i64> = None;
        let mut next_flush = Instant::now();
        loop {
            tokio::select! {
                r = stop.changed() => {
                    if r.is_err() || *stop.borrow() {
                        break;
                    }
                }
                n = notices.recv() => match n {
                    Ok(Notice::Published(p)) => self.on_published(&p).await,
                    Ok(Notice::SecurityChange) => {
                        security_at.get_or_insert(Instant::now() + SECURITY_DELAY);
                    }
                    Ok(Notice::Risk(_)) => {
                        risk_at.get_or_insert(Instant::now() + s.risk_merge);
                    }
                    Ok(Notice::Task(_)) => {
                        task_at.get_or_insert(Instant::now() + s.task_merge);
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(n)) => warn!("system.directory: notices.lagged n={n}"),
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => {
                    let now = Instant::now();
                    let ready = self.store_ready();
                    if ready && security_at.is_some_and(|t| now >= t) {
                        let outcome = self.inner.store.write(Caller::system(), None, "directory.publish", security_prepare()).await;
                        self.count_failure(&outcome);
                        security_at = match outcome {
                            Ok(_) => None,
                            Err(e) if e.code == 9000 => {
                                error!("system.directory: publish.failed reason=security err=\"{e}\"");
                                None
                            }
                            Err(e) => {
                                debug!("system.directory: publish.failed reason=security err=\"{e}\" retry.ms={}", RETRY_UNAVAILABLE.as_millis());
                                Some(Instant::now() + RETRY_UNAVAILABLE)
                            }
                        };
                    }
                    if ready && risk_at.is_some_and(|t| now >= t) {
                        risk_at = self.patch(PublishReason::Risk).await;
                    }
                    if ready && task_at.is_some_and(|t| now >= t) {
                        task_at = self.patch(PublishReason::Task).await;
                    }
                    let last_full = self.inner.store.read().directory().last_full_us();
                    let due = s.schedule.due(now_us(), last_full, floor);
                    self.task_state().waiting_for_data = due.is_some() && !ready;
                    match due {
                        Some(d) if !ready => {
                            if waiting_logged != Some(d.slot_us) {
                                waiting_logged = Some(d.slot_us);
                                warn!("system.directory: publish.waiting slot_us={} store={:?}", d.slot_us, self.inner.store.mode().mode);
                            }
                        }
                        Some(d) if slot_retry.is_none_or(|(slot, at)| slot != d.slot_us || now >= at) => {
                            match self.publish(Caller::system(), None, d.reason, false, String::new()).await {
                                Ok(Done { result, .. }) => {
                                    slot_retry = None;
                                    debug!("system.directory: slot.done slot_us={} result={result}", d.slot_us);
                                }
                                Err(e) if e.code == ManagerErrorCode::PublishConfirmationRequired.code() || e.code == 9000 => {
                                    error!("system.directory: publish.refused reason={:?} slot_us={} err=\"{}\" retry.ms={}", d.reason, d.slot_us, e.message, RETRY_REFUSED.as_millis());
                                    slot_retry = Some((d.slot_us, Instant::now() + RETRY_REFUSED));
                                }
                                Err(e) => {
                                    debug!("system.directory: publish.failed reason={:?} err=\"{e}\"", d.reason);
                                    slot_retry = Some((d.slot_us, Instant::now() + RETRY_UNAVAILABLE));
                                }
                            }
                        }
                        _ => {}
                    }
                    if let Some(cur) = self.current() {
                        let targets = self.inner.subs.due(&cur, s.resend_unacked, Instant::now());
                        if !targets.is_empty() {
                            self.push(&cur, targets).await;
                        }
                    }
                    if Instant::now() >= next_flush {
                        next_flush = Instant::now() + ACK_FLUSH;
                        self.flush_acks().await;
                    }
                }
            }
        }
        info!(
            "system.directory: stop subscribers={} acks.pending={} acks.dropped={}",
            self.inner.subs.count(),
            self.pending_acks(),
            self.inner.acks_dropped.load(Ordering::Relaxed)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shrink_guard_wants_a_confirmation_for_a_large_drop_or_nothing() {
        assert_eq!(shrink_refusal(Some(100), 100, 20), None);
        assert_eq!(shrink_refusal(Some(100), 80, 20), None, "exactly 20% fewer");
        assert!(shrink_refusal(Some(100), 79, 20).is_some());
        assert_eq!(shrink_refusal(Some(100), 150, 20), None);
        assert_eq!(shrink_refusal(None, 5, 20), None, "the first publication");
        assert!(
            shrink_refusal(None, 0, 20).is_some(),
            "a first publication without accounts"
        );
        assert!(shrink_refusal(Some(3), 0, 100).is_some(), "no account at all");
        assert_eq!(
            shrink_refusal(Some(0), 0, 20),
            None,
            "an empty directory confirmed before"
        );
        assert!(shrink_refusal(Some(10), 9, 0).is_some(), "0% allows no drop");
    }

    /// 08:00 Asia/Shanghai on 2026-11-`d`.
    fn eight(d: i64) -> i64 {
        1_793_750_400_000_000 + (d - 4) * 86_400_000_000
    }

    fn settings(version: u64, day: &str, bp: u32) -> serde_json::Value {
        let mut s = kunlun_common::risk::RiskSettings::new(version, day.parse().unwrap());
        s.limits.push(kunlun_common::risk::LimitSetting {
            ccy: kunlun_common::position::Ccy::CNY,
            input: kunlun_common::risk::LimitInput::Pct { bp },
            set_us: None,
        });
        serde_json::to_value(s).unwrap()
    }

    fn only_publication(p: &Prepared) -> Arc<Publication> {
        match p.changes.as_slice() {
            [Change::Publication(p)] => p.clone(),
            other => panic!("not one publication: {other:?}"),
        }
    }

    #[test]
    fn a_new_risk_day_drops_the_settings_of_the_day_before_and_risk_publications_change_only_risk() {
        use crate::store::model::Account;
        use crate::store::{State, WriteCtx};
        use kunlun_common::customer::AccountStatus;
        use kunlun_common::directory::DirectoryView;

        let full: kunlun_common::account_id::FullAccount = "B0010000001".parse().unwrap();
        let account = |risk: Option<serde_json::Value>| Account {
            full_account: full,
            fund_code: "B001".into(),
            seq: 1,
            name: "one".into(),
            status: AccountStatus::Active,
            markets: vec![Market::CnA],
            password_hash: Some("h".into()),
            must_change_password: false,
            dma: None,
            risk,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            closed_us: None,
            version: 1,
        };
        let markets: Vec<(Market, MarketParams)> = Market::ALL
            .iter()
            .map(|m| (*m, MarketParams::default_for(*m)))
            .collect();
        let full_at = |state: &State, reason: PublishReason, at: i64| {
            let prepare = full_prepare(
                reason,
                Caller::system(),
                true,
                String::new(),
                20,
                markets.clone(),
                LedgerSettings::default(),
            );
            only_publication(&prepare(state, &mut crate::store::WriteCtx::new(at, state.head_seq())).unwrap())
        };
        // The 10th starts with a setting of the 10th.
        let mut state = State::from_parts(
            vec![],
            vec![],
            vec![],
            vec![account(Some(settings(1, "2026-11-10", 5000)))],
            vec![],
            1,
        );
        let day10 = full_at(&state, PublishReason::Scheduled, eight(10));
        assert!(
            day10.trading_entry(&full).unwrap().risk.is_some(),
            "the scheduled publication of the 10th carries the 10th's settings"
        );
        state.apply(&[Change::Publication(day10.clone())], 2);
        assert_eq!(state.risk_day().map(|d| d.to_string()), Some("2026-11-10".into()));
        assert!(!state.account_view(state.account(&full).unwrap()).pending_publish);

        // Nothing changed: no risk publication.
        assert!(risk_prepare()(&state, &mut WriteCtx::new(eight(10) + 1, 2))
            .unwrap()
            .is_unchanged());
        // A change of the settings: a risk publication of the trading view with only `risk` new.
        let mut changed = state.account(&full).unwrap().clone();
        changed.risk = Some(settings(2, "2026-11-10", 4000));
        state.apply(&[Change::Account(changed)], 3);
        assert!(state.account_view(state.account(&full).unwrap()).pending_publish);
        let p = risk_prepare()(&state, &mut WriteCtx::new(eight(10) + 2, 3)).unwrap();
        let risk = only_publication(&p);
        assert_eq!(
            (risk.reason(), risk.generation(), risk.meta().base_generation),
            (PublishReason::Risk, day10.generation() + 1, Some(day10.generation()))
        );
        assert_eq!(risk.pushed_views(), &[DirectoryView::Trading]);
        assert_eq!(
            (
                risk.carried_from(DirectoryView::Auth),
                risk.carried_from(DirectoryView::Funding),
                risk.carried_from(DirectoryView::Trading)
            ),
            (Some(day10.generation()), Some(day10.generation()), None)
        );
        assert!(!risk.is_full());
        assert_eq!(
            risk.trading_entry(&full).unwrap().risk.as_ref().map(|s| s.version),
            Some(2)
        );
        let (before, after) = (day10.trading_entry(&full).unwrap(), risk.trading_entry(&full).unwrap());
        assert_eq!(
            (&before.status, &before.markets, &before.name),
            (&after.status, &after.markets, &after.name)
        );
        assert_eq!(risk.digests().auth, day10.digests().auth);
        assert_eq!(risk.digests().funding, day10.digests().funding);
        for v in DirectoryView::ALL {
            let push = risk.push(v);
            push.validate().unwrap();
            assert_eq!(
                (push.manifest.reason, push.manifest.base_generation),
                (PublishReason::Risk, None),
                "the pushes name no base"
            );
        }
        kunlun_system_schema::table(publication::T_PUBLICATION)
            .unwrap()
            .check_row(kunlun_system_schema::RowOp::Insert, &risk.row())
            .unwrap();
        state.apply(&[Change::Publication(risk.clone())], 4);
        assert_eq!(
            state.risk_day().map(|d| d.to_string()),
            Some("2026-11-10".into()),
            "a risk publication does not start a day"
        );
        assert_eq!(state.directory().last_full_us(), Some(day10.published_us()));
        assert!(!state.account_view(state.account(&full).unwrap()).pending_publish);
        // A later risk publication carries the views from where the first one carried them.
        let mut again = state.account(&full).unwrap().clone();
        again.risk = Some(settings(3, "2026-11-10", 3000));
        state.apply(&[Change::Account(again)], 5);
        let second = only_publication(&risk_prepare()(&state, &mut WriteCtx::new(eight(10) + 3, 5)).unwrap());
        assert_eq!(second.meta().base_generation, Some(day10.generation()));
        state.apply(&[Change::Publication(second)], 6);

        // A manual publication keeps the day's settings; the scheduled one of the 11th carries them
        // into the new day, stamped with it, at the same version.
        let manual = full_at(&state, PublishReason::Manual, eight(10) + 3_600_000_000);
        assert_eq!(
            manual.trading_entry(&full).unwrap().risk.as_ref().map(|s| s.version),
            Some(3)
        );
        let day11 = full_at(&state, PublishReason::Scheduled, eight(11));
        let carried = day11
            .trading_entry(&full)
            .unwrap()
            .risk
            .clone()
            .expect("the settings carry into the next day");
        assert_eq!(
            (carried.version, carried.day.to_string(), carried.limits.len()),
            (3, "2026-11-11".into(), 1)
        );
        let catch_up = full_at(&state, PublishReason::CatchUp, eight(11) + 600_000_000);
        assert_eq!(catch_up.trading_entry(&full).unwrap().risk, Some(carried));
        state.apply(&[Change::Publication(day11)], 7);
        assert_eq!(state.risk_day().map(|d| d.to_string()), Some("2026-11-11".into()));
        assert!(
            !state.account_view(state.account(&full).unwrap()).pending_publish,
            "the 11th carries the settings"
        );
        assert!(risk_prepare()(&state, &mut WriteCtx::new(eight(11) + 1, 7))
            .unwrap()
            .is_unchanged());
    }

    #[test]
    fn effective_days_follow_each_market() {
        let markets: Vec<(Market, MarketParams)> = Market::ALL
            .iter()
            .map(|m| (*m, MarketParams::default_for(*m)))
            .collect();
        // 2026-11-04 08:00 Asia/Shanghai.
        let days = effective_days(&markets, 1_793_750_400_000_000);
        assert_eq!(days.get("cna"), Some(&20261104));
        assert!(days.contains_key("fx"));
    }
}
