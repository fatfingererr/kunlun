//! Off-hours order queue: orders that arrive outside a market's direct windows wait in account
//! and are released shortly before the market opens.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`clock`] | Time source |
//! | [`schedule`] | Direct windows, trading calendar, and time zone of each market; queue-or-direct decisions |
//! | [`store`] | Store file `{data_dir}/{store_dir}/offhours.wal`: records, append, replay, compaction |
//! | [`book`] | In-memory FIFO, lookup by order ID, per-account counts, and the entry state machine |
//! | [`release`] | Release task: timing, FIFO pacing, blocked retries, expiry, and resends after a restart |
//!
//! [`OffHoursQueue`] holds the schedules of the markets that enable the queue and, with
//! `[offhours_queue] enabled = true`, the store and the book. It opens during startup, right
//! after the order cache is restored:
//!
//! 1. Load the schedules: their holiday files and, when the queue follows kunlun-quote's
//!    trading calendar, the calendar cached by the previous run.
//! 2. Replay the store into the book.
//! 3. Reconcile the book with the order cache ([`reconcile`]). The store decides whether an
//!    order is still queued; the order cache serves queries and lookups.
//! 4. Compact the store to the live entries.
//!
//! # Flow
//!
//! ```text
//! NewOrder ─► gate static checks ─► OffHoursQueue::decide(market, now)
//!   ├─ Direct ─► gate dispatch checks ─► order cache ─► shard (risk) ─► K5 ─► OrderStatus '0'
//!   ├─ Queue  ─► operational halt, order type, trading units, limits, risk pre-check (shard)
//!   │            ─► QUEUED (synced) ─► order cache (PendingNew, account-wide)
//!   │            ─► OrderStatus 'A' "queued release_at=… day=…" to the session
//!   └─ BeyondHorizon ─► OrderStatus '8' (5009)
//! Releaser, at the window's release: RELEASING ─► gate static checks ─► shard (risk) ─► K5
//!   ─► RELEASED and OrderStatus '0' "accepted" to every session of the account
//! ```
//!
//! - **Decision**: the queue takes a market's orders outside its direct intervals, and inside
//!   one while entries of the market still wait for their release, so a new order never
//!   overtakes a queued one. Without the master switch, without a schedule for the market, or
//!   for an order whose market is unresolved, every order takes the direct path.
//! - **Locks**: an operation that changes an entry and the order cache together
//!   ([`OffHoursQueue::admit`], [`OffHoursQueue::record_then`]) runs its order cache change
//!   while holding the book; code holding an order cache lock never takes the book.
//! - **Notices**: after the queued status of the arrival, every status of a queued order
//!   addresses the whole account with `client_ref` zero (`account_wide`).
//! - **Risk pre-check**: before it takes or amends an order, the intake asks the account's shard
//!   ([`kunlun_common::risk_management::Change::QueueCheck`]) with the account's other queued
//!   orders ([`OffHoursQueue::exposure`]); the shard's verdict comes back through
//!   [`OffHoursQueue::complete_check`].
//! - **Operations**: [`OffHoursQueue::reload_holidays`] swaps in schedules with the holiday files
//!   read again (the release task then moves entries whose day stopped being a trading day),
//!   and [`OffHoursQueue::release_now`] wakes the release task inside a direct interval.
//!
//! # Trading calendar
//!
//! With `[calendar] source = "quote"`, while the queue is on and schedules the A-share market,
//! the A-share holidays follow kunlun-quote's trading calendar ([`crate::calendar_link`], K30):
//!
//! | Situation | A-share holidays | `holidays.source` / `calendar.origin` |
//! |---|---|---|
//! | kunlun-quote sent a calendar | that calendar for the years it covers, the holiday file for the others | `quote` / `quote` |
//! | no calendar from kunlun-quote yet, a valid cache | the cached calendar merged the same way | `quote` / `cache` |
//! | neither | the holiday file alone | `loaded` (or `missing`, `none`) / `file` |
//!
//! - [`OffHoursQueue::apply_calendar`] takes the next calendar whatever its version (a version
//!   below the one in use is logged as `account.calendar: version.regressed`), swaps in the
//!   schedules with it merged with the holiday file read at the last build, and wakes the
//!   release task: as after a reload, every queued entry whose day stopped being a trading day
//!   moves to the next direct interval with `OrderStatus 'A'` and its new release.
//! - [`OffHoursQueue::reload_holidays`] reads the holiday files again and merges them with the
//!   calendar in use.
//! - Both build and swap the schedules under one lock, so a calendar and a reload arriving
//!   together leave the schedules with the latest calendar and the latest holiday files.
//! - Coverage ([`MarketQueueSchedule::holidays_cover`]) follows the calendar's `years`.

pub mod book;
pub mod clock;
pub mod release;
pub mod schedule;
pub mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, Utc};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Notify};
use tracing::{info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::market::trading_calendar::cache::{CalendarCache, CalendarOrigin};
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::order_types::OrdStatus;
use kunlun_common::risk_management::QueuedExposure;

use crate::config::AccountConfig;
use crate::fsync::service_day_at;
use crate::order_cache::OrderCache;

pub use book::{BookError, BookRestore, EntryState, QueueBook, QueueEntry};
pub use clock::{clock_from_env, file_clock, fixed_clock, system_clock, Clock, ManualClock, CLOCK_FILE_VAR};
pub use release::Releaser;
pub use schedule::{
    Decision, HolidaySource, MarketQueueSchedule, QueueSchedule, QuoteCalendar, ReleaseSlot, ScheduleSource,
};
pub use store::{QueueRecord, QueueStore, QueuedRecord};

use store::{ClosedRecord, RejectedRecord, ReleasedRecord, ReleasingRecord};

/// Days ahead the holidays should cover; checked at startup, at each reload, and with each
/// calendar from kunlun-quote.
const HOLIDAY_COVERAGE_DAYS: u32 = 30;

/// Unix microseconds of an instant (0 before 1970).
pub fn unix_us(t: DateTime<Utc>) -> u64 {
    u64::try_from(t.timestamp_micros()).unwrap_or(0)
}

/// Instant of Unix microseconds.
pub fn from_unix_us(us: u64) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(i64::try_from(us).unwrap_or(i64::MAX)).unwrap_or_default()
}

/// `text` of the queued status: `queued release_at=<RFC 3339 local> day=<YYYYMMDD>`.
pub fn queued_text(release_at: &str, day: u32) -> String {
    format!("queued release_at={release_at} day={day}")
}

/// Suffix of the queued status that follows an amendment in the queue.
pub const REPLACED_SUFFIX: &str = " replaced";
/// Reason of an order an operator expired (`/admin/queue/expire`).
pub const EXPIRED_BY_OPERATOR: &str = "operator";

/// `text` of the status of an order canceled in the queue.
pub const CANCELED_TEXT: &str = "canceled in queue";
/// Reason of an order whose window ended before its release.
pub const NOT_RELEASED_IN_WINDOW: &str = "not_released_in_window";
/// Prefix of the `text` of an order rejected at its release.
pub const RELEASE_REJECT_PREFIX: &str = "release: ";

/// `text` of the status of an order that expired in the queue.
pub fn expired_text(reason: &str) -> String {
    format!("expired in queue: {reason}")
}

/// What reconciliation did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileStat {
    /// Live entries missing from the order cache, written into the current trading day's WAL.
    pub inserted: usize,
    /// Live entries the order cache shows forwarded, closed as released.
    pub released: usize,
    /// Live entries the order cache shows closed before forwarding, closed the same way.
    pub closed: usize,
    /// Order cache records still open whose entry is closed, set to the entry's terminal state.
    pub corrected: usize,
}

/// Reconcile the book, and the entries `closed` during its replay, with the order cache.
///
/// | Entry | Order cache | Action |
/// |---|---|---|
/// | Live | Missing (another trading day's WAL) | Insert the entry's order into the cache, writing it to the current WAL |
/// | Live | Forwarded (`route_endpoint != 0`) | Close the entry as released |
/// | Live | Terminal, never forwarded | Close the entry the same way (`Canceled`, `Expired`, `Rejected`) |
/// | Live | Open, never forwarded | Nothing: a `Releasing` entry is sent again by the release |
/// | Closed | Open, never forwarded | Set the cache record to the entry's terminal state |
pub fn reconcile(book: &mut QueueBook, closed: &[QueueEntry], cache: &OrderCache, now_us: u64) -> ReconcileStat {
    let mut stat = ReconcileStat::default();
    let live: Vec<QueueEntry> = book.entries().cloned().collect();
    for e in live {
        let (fa, id) = (e.full_account(), e.order_id());
        let Some(rec) = cache.get(&fa, id) else {
            if cache.insert_restored(e.queued.order.clone()) {
                stat.inserted += 1;
            }
            continue;
        };
        let start = (e.state == EntryState::Queued).then(|| {
            QueueRecord::Releasing(ReleasingRecord {
                order_id: id,
                at_us: now_us,
                ..ReleasingRecord::default()
            })
        });
        let end = if rec.route_endpoint != 0 {
            stat.released += 1;
            QueueRecord::Released(ReleasedRecord {
                order_id: id,
                endpoint: rec.route_endpoint,
                at_us: now_us,
            })
        } else {
            let reason = || "closed in the order cache".to_string();
            let end = match rec.ord_status {
                OrdStatus::Canceled if e.state == EntryState::Queued => QueueRecord::Canceled(ClosedRecord {
                    order_id: id,
                    reason: reason(),
                    at_us: now_us,
                }),
                OrdStatus::Expired => QueueRecord::Expired(ClosedRecord {
                    order_id: id,
                    reason: reason(),
                    at_us: now_us,
                }),
                OrdStatus::Rejected => QueueRecord::Rejected(RejectedRecord {
                    order_id: id,
                    code: rec.reject_code,
                    text: reason(),
                    at_us: now_us,
                }),
                _ => {
                    continue;
                }
            };
            stat.closed += 1;
            end
        };
        let steps = match (&start, &end) {
            (Some(s), QueueRecord::Released(_) | QueueRecord::Rejected(_)) => vec![s.clone(), end],
            _ => vec![end],
        };
        for step in &steps {
            if let Err(err) = book.apply(step) {
                warn!("account.queue: reconcile.refused oid={id} err=\"{err}\"");
            }
        }
    }
    for e in closed {
        let (fa, id) = (e.full_account(), e.order_id());
        let Some(rec) = cache.get(&fa, id) else {
            continue;
        };
        if rec.is_terminal() || rec.route_endpoint != 0 {
            continue;
        }
        let order = &e.queued.order;
        let changed = match e.state {
            EntryState::Released => cache.mark_forwarded(&fa, id, order.route_endpoint).is_some(),
            EntryState::Rejected => cache.mark_rejected(&fa, id, order.reject_code).is_some(),
            EntryState::Canceled | EntryState::Expired => {
                let status = if e.state == EntryState::Canceled {
                    OrdStatus::Canceled
                } else {
                    OrdStatus::Expired
                };
                cache
                    .update(&fa, id, |r| {
                        r.ord_status = status;
                        r.leaves_qty = 0;
                        true
                    })
                    .is_some()
            }
            EntryState::Queued | EntryState::Releasing => false,
        };
        if changed {
            stat.corrected += 1;
        }
    }
    stat
}

/// What opening the queue found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct QueueOpenStat {
    /// Records read from the store.
    pub records: usize,
    /// Valid records that could not be decoded.
    pub skipped: usize,
    /// Records the state machine refused.
    pub refused: usize,
    /// Live entries after reconciliation.
    pub live: usize,
    /// Reconciliation with the order cache.
    pub reconcile: ReconcileStat,
    /// Bytes of the compacted store.
    pub bytes: u64,
}

/// Why a queue change was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    /// `[offhours_queue] enabled = false`.
    Disabled,
    /// A limit of the queue is reached: `max_per_account` or `max_total`.
    Full(String),
    /// The state machine refused the record.
    Book(BookError),
    /// The store could not write it.
    Store(String),
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueError::Disabled => f.write_str("the off-hours queue is disabled"),
            QueueError::Full(e) => f.write_str(e),
            QueueError::Book(e) => write!(f, "{e}"),
            QueueError::Store(e) => write!(f, "queue store: {e}"),
        }
    }
}

impl std::error::Error for QueueError {}

/// Verdict of the risk pre-check of a queued order: the rejection code and text on refusal.
pub type CheckVerdict = Result<(), (RejectCode, String)>;

/// Why an operation on the queue was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueAdminError {
    /// `[offhours_queue] enabled = false`.
    Disabled,
    /// No queue schedule for the named market.
    UnknownMarket(String),
    /// The order is not in the queue.
    NotFound(u64),
    /// The state of the queue or the entry does not allow it.
    Conflict(String),
    /// The holiday files could not be read.
    Failed(String),
}

impl std::fmt::Display for QueueAdminError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueAdminError::Disabled => f.write_str("the off-hours queue is disabled"),
            QueueAdminError::UnknownMarket(m) => write!(f, "market {m} has no queue schedule"),
            QueueAdminError::NotFound(id) => write!(f, "order {id} is not in the queue"),
            QueueAdminError::Conflict(e) | QueueAdminError::Failed(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for QueueAdminError {}

/// Outcome counts of the release in progress of one market.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RunCounts {
    /// Orders forwarded to the order service.
    pub released: usize,
    /// Orders rejected at their release.
    pub rejected: usize,
    /// Queue clock time of the latest forwarded order (Unix microseconds; 0 for none).
    pub last_us: u64,
}

/// Release state of one market, kept for the summary.
#[derive(Debug, Default, Clone)]
struct MarketStatus {
    blocked: Option<&'static str>,
    run: Option<RunCounts>,
    last: Option<Value>,
}

struct Persist {
    store: Arc<QueueStore>,
    book: Mutex<QueueBook>,
}

/// The off-hours queue of the account service.
pub struct OffHoursQueue {
    enabled: bool,
    schedule: RwLock<Arc<QueueSchedule>>,
    sources: Vec<ScheduleSource>,
    /// Whether the A-share holidays follow kunlun-quote's trading calendar.
    follows_quote: bool,
    /// kunlun-quote's calendar in use; held while the schedules are rebuilt and swapped, so
    /// rebuilds never interleave.
    calendar: Mutex<Option<QuoteCalendar>>,
    /// Whether K30 is answered with the subscription accepted.
    calendar_link_up: AtomicBool,
    checks: Mutex<HashMap<u64, oneshot::Sender<CheckVerdict>>>,
    wake: Notify,
    clock: Clock,
    clock_file: Option<PathBuf>,
    compact_bytes: u64,
    max_per_account: usize,
    max_total: usize,
    day_params: MarketParams,
    persist: Option<Persist>,
    opened: QueueOpenStat,
    status: Mutex<BTreeMap<Market, MarketStatus>>,
}

impl OffHoursQueue {
    /// Open from the configuration: load the schedules (with the cached trading calendar when the
    /// queue follows kunlun-quote's) and, when enabled, restore the store, reconcile it with
    /// `cache`, and compact it.
    pub fn open(cfg: &AccountConfig, clock: Clock, cache: &OrderCache) -> Result<Self> {
        let sources = QueueSchedule::sources(cfg);
        let follows_quote = cfg.queue_follows_quote();
        let calendar = if follows_quote {
            cached_calendar(&CalendarCache::new(cfg.calendar_cache_dir()))
        } else {
            None
        };
        let schedule = QueueSchedule::build(&sources, calendar.as_ref())?;
        let now = clock();
        for s in schedule.iter() {
            log_schedule(s, now);
        }
        let section = &cfg.offhours_queue;
        let mut opened = QueueOpenStat::default();
        let persist = if section.enabled {
            let path = cfg.queue_store_path();
            let failed = |e: String| anyhow!("off-hours queue store {}: {e}", path.display());
            let (store, replayed) = QueueStore::open(&path, section.fsync_on_append).map_err(failed)?;
            let (mut book, restored) = QueueBook::restore(&replayed.records);
            let reconcile = reconcile(&mut book, &restored.closed, cache, unix_us(now));
            opened = QueueOpenStat {
                records: replayed.records.len(),
                skipped: replayed.skipped,
                refused: restored.refused,
                live: book.len(),
                reconcile,
                bytes: store.compact(&book.live_records()).map_err(failed)?,
            };
            info!(
                "account.queue: store.restored path=\"{}\" records={} skipped={} refused={} live={} inserted={} released={} closed={} corrected={} bytes={}",
                path.display(),
                opened.records,
                opened.skipped,
                opened.refused,
                opened.live,
                reconcile.inserted,
                reconcile.released,
                reconcile.closed,
                reconcile.corrected,
                opened.bytes
            );
            Some(Persist {
                store: Arc::new(store),
                book: Mutex::new(book),
            })
        } else {
            info!("account.queue: disabled markets={} hint=\"[offhours_queue] enabled = false keeps no store and queues nothing\"", schedule.iter().count());
            None
        };
        Ok(Self {
            enabled: section.enabled,
            schedule: RwLock::new(Arc::new(schedule)),
            sources,
            follows_quote,
            calendar: Mutex::new(calendar),
            calendar_link_up: AtomicBool::new(false),
            checks: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            clock,
            clock_file: None,
            compact_bytes: section.compact_bytes,
            max_per_account: section.max_per_account,
            max_total: section.max_total,
            day_params: cfg.market_params(cfg.account.trading_day_market),
            persist,
            opened,
            status: Mutex::new(BTreeMap::new()),
        })
    }

    /// A queue with no schedule and no store: every order takes the direct path.
    pub fn disabled() -> Self {
        let section = crate::config::OffHoursQueueSection::default();
        Self {
            enabled: false,
            schedule: RwLock::new(Arc::new(QueueSchedule::default())),
            sources: Vec::new(),
            follows_quote: false,
            calendar: Mutex::new(None),
            calendar_link_up: AtomicBool::new(false),
            checks: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            clock: system_clock(),
            clock_file: None,
            compact_bytes: section.compact_bytes,
            max_per_account: section.max_per_account,
            max_total: section.max_total,
            day_params: MarketParams::fx_default(),
            persist: None,
            opened: QueueOpenStat::default(),
            status: Mutex::new(BTreeMap::new()),
        }
    }

    /// Record that the clock reads `path` ([`file_clock`]), for the summary and the logs.
    pub fn with_clock_file(mut self, path: Option<PathBuf>) -> Self {
        if let Some(p) = &path {
            warn!("account.queue: clock.file path=\"{}\" hint=\"the queue follows the time in this file; unset the variable outside tests\"", p.display());
        }
        self.clock_file = path;
        self
    }

    /// Whether `[offhours_queue] enabled = true`.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Schedules in force.
    pub fn schedule(&self) -> Arc<QueueSchedule> {
        self.schedule.read().clone()
    }

    /// Read the holiday files again and swap in the schedules built from them (merged with
    /// kunlun-quote's calendar in use), then wake the release task, which moves every queued
    /// entry whose day stopped being a trading day to the next direct interval (entries never
    /// move earlier). A malformed file keeps the schedules in force. Return the holidays of each
    /// market.
    pub fn reload_holidays(&self) -> Result<Value, QueueAdminError> {
        let calendar = self.calendar.lock();
        let fresh = QueueSchedule::build(&self.sources, calendar.as_ref()).map_err(|e| {
            warn!("account.queue: holidays.reload.failed err=\"{e:#}\"");
            QueueAdminError::Failed(format!("{e:#}"))
        })?;
        let now = self.now();
        let mut markets = serde_json::Map::new();
        for s in fresh.iter() {
            let before = self
                .schedule()
                .get(s.market())
                .map_or(0, MarketQueueSchedule::holiday_count);
            info!(
                "account.queue: holidays.reloaded mkt={} before={before} after={} source={}",
                s.market(),
                s.holiday_count(),
                s.holiday_source().as_str()
            );
            log_schedule(s, now);
            markets.insert(s.market().as_str().to_string(), self.holidays_json(s));
        }
        *self.schedule.write() = Arc::new(fresh);
        drop(calendar);
        self.wake();
        Ok(json!({ "reloaded": true, "markets": markets }))
    }

    /// Take `snapshot` of kunlun-quote's trading calendar (from `origin`) whatever its version:
    /// swap in the schedules with it merged with the holiday files read at their last build, then
    /// wake the release task, which moves every queued entry whose day stopped being a trading
    /// day to the next direct interval as [`OffHoursQueue::reload_holidays`] does. The caller
    /// checks the snapshot ([`CalendarSnapshot::validate`]) first.
    pub fn apply_calendar(&self, snapshot: &CalendarSnapshot, origin: CalendarOrigin) {
        let mut calendar = self.calendar.lock();
        if let Some(prev) = calendar.as_ref().filter(|c| snapshot.version < c.snapshot.version) {
            warn!(
                "account.calendar: version.regressed from={} from.origin={} to={} rsn=\"kunlun-quote's calendar is used whatever its version\" hint=\"its calendar was rebuilt\"",
                prev.snapshot.version,
                prev.origin,
                snapshot.version
            );
        }
        let next = QuoteCalendar {
            snapshot: snapshot.clone(),
            origin,
        };
        let fresh = self.schedule().with_calendar(Some(&next));
        let in_use = fresh.get(Market::CnA).map_or(0, MarketQueueSchedule::holiday_count);
        info!(
            "account.calendar: applied version={} sha256={} years={:?} holidays={} provisional={} in.use={in_use} origin={origin}",
            snapshot.version,
            snapshot.sha256,
            snapshot.years,
            snapshot.holidays.len(),
            snapshot.provisional.len()
        );
        if let Some(s) = fresh.get(Market::CnA) {
            log_schedule(s, self.now());
        }
        *self.schedule.write() = Arc::new(fresh);
        *calendar = Some(next);
        drop(calendar);
        self.wake();
    }

    /// Whether the A-share holidays follow kunlun-quote's trading calendar (`[calendar] source =
    /// "quote"` with the queue on and an A-share schedule).
    pub fn follows_quote_calendar(&self) -> bool {
        self.follows_quote
    }

    /// kunlun-quote's calendar in use; `None` while the holiday files alone are used.
    pub fn calendar(&self) -> Option<QuoteCalendar> {
        self.calendar.lock().clone()
    }

    /// Version of kunlun-quote's calendar in use.
    pub fn calendar_version(&self) -> Option<u64> {
        self.calendar.lock().as_ref().map(|c| c.snapshot.version)
    }

    /// Record whether K30 is answered with the subscription accepted (for the summary).
    pub fn set_calendar_link(&self, up: bool) {
        self.calendar_link_up.store(up, Ordering::Relaxed);
    }

    /// Whether K30 is answered with the subscription accepted.
    pub fn calendar_link_up(&self) -> bool {
        self.calendar_link_up.load(Ordering::Relaxed)
    }

    /// Wake the release task for a pass at once.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Completes at the next [`OffHoursQueue::wake`], or at once for a wake nobody awaited yet.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    /// Start or retry the release of `market` at once. Only inside a direct interval, where the
    /// market's due entries are released; elsewhere the release waits for its time.
    pub fn release_now(&self, market: Market) -> Result<Value, QueueAdminError> {
        if self.persist.is_none() {
            return Err(QueueAdminError::Disabled);
        }
        let schedules = self.schedule();
        let s = schedules
            .get(market)
            .ok_or_else(|| QueueAdminError::UnknownMarket(market.as_str().to_string()))?;
        let now = self.now();
        let Some(slot) = s.window_at(now) else {
            let next = s
                .next_release_after(now)
                .map_or_else(|| "none".to_string(), |n| s.local_text(n.release_at));
            return Err(QueueAdminError::Conflict(format!(
                "market {market} is outside its direct interval; next release {next}"
            )));
        };
        let due = self.waiting(market, unix_us(now));
        let blocked = self.status.lock().get(&market).and_then(|st| st.blocked);
        info!(
            "account.queue: release.requested mkt={market} due={due} blocked={}",
            blocked.unwrap_or("-")
        );
        self.wake();
        Ok(
            json!({ "market": market.as_str(), "due": due, "day": slot.day_key(), "until": s.local_text(slot.until_at), "blocked": blocked }),
        )
    }

    /// Await the verdict of the risk pre-check of `order_id`; register before the check is sent.
    pub fn expect_check(&self, order_id: u64) -> oneshot::Receiver<CheckVerdict> {
        let (tx, rx) = oneshot::channel();
        self.checks.lock().insert(order_id, tx);
        rx
    }

    /// The shard answered the risk pre-check of `order_id`; a verdict nobody awaits is dropped.
    pub fn complete_check(&self, order_id: u64, verdict: CheckVerdict) {
        if let Some(tx) = self.checks.lock().remove(&order_id) {
            let _ = tx.send(verdict);
        }
    }

    /// Stop awaiting the pre-check of `order_id`.
    pub fn forget_check(&self, order_id: u64) {
        self.checks.lock().remove(&order_id);
    }

    /// The live entries of `fa` summed per side, without the order `except`: what the risk
    /// pre-check of a further order of the account sees.
    pub fn exposure(&self, fa: &FullAccount, except: Option<u64>) -> QueuedExposure {
        self.with_book(|b| b.exposure(fa, except)).unwrap_or_default()
    }

    /// Current time of the queue's clock.
    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// Store, when enabled.
    pub fn store(&self) -> Option<Arc<QueueStore>> {
        self.persist.as_ref().map(|p| p.store.clone())
    }

    /// What opening found.
    pub fn open_stat(&self) -> &QueueOpenStat {
        &self.opened
    }

    /// Read the book, when enabled.
    pub fn with_book<R>(&self, f: impl FnOnce(&QueueBook) -> R) -> Option<R> {
        self.persist.as_ref().map(|p| f(&p.book.lock()))
    }

    /// Next arrival sequence number, when enabled.
    pub fn alloc_seq(&self) -> Option<u64> {
        self.persist.as_ref().map(|p| p.book.lock().alloc_seq())
    }

    /// Where an order of `market` arriving now goes, with the time the decision was made for.
    /// [`Decision::Direct`] without the master switch, for an unresolved market, and for a
    /// market without a schedule.
    pub fn decide(&self, market: Option<Market>) -> (Decision, DateTime<Utc>) {
        let now = self.now();
        let (Some(m), true) = (market, self.persist.is_some()) else {
            return (Decision::Direct, now);
        };
        let schedules = self.schedule();
        let Some(schedule) = schedules.get(m) else {
            return (Decision::Direct, now);
        };
        let draining = self.waiting(m, unix_us(now)) > 0;
        (schedule.decide(now, draining), now)
    }

    /// Service trading day (`YYYYMMDD`, `[account] trading_day_market`) at `t`: the day whose
    /// ClOrdID permutation an order released at `t` uses.
    pub fn clordid_day(&self, t: DateTime<Utc>) -> u32 {
        service_day_at(&self.day_params, t)
    }

    /// Whether one more order of `fa` fits in the queue.
    pub fn check_room(&self, fa: &FullAccount) -> Result<(), QueueError> {
        let p = self.persist.as_ref().ok_or(QueueError::Disabled)?;
        self.room(&p.book.lock(), fa)
    }

    fn room(&self, book: &QueueBook, fa: &FullAccount) -> Result<(), QueueError> {
        if book.account_depth(fa) >= self.max_per_account {
            return Err(QueueError::Full(format!(
                "queue full: {} orders queued for account {fa}",
                self.max_per_account
            )));
        }
        if book.len() >= self.max_total {
            return Err(QueueError::Full(format!(
                "queue full: {} orders queued",
                self.max_total
            )));
        }
        Ok(())
    }

    /// Take an order: check the limits, give it the next arrival sequence number, store its
    /// `QUEUED` record (synced with `fsync_on_append`), apply it to the book, and run `then`
    /// before another operation can see the entry. Return the sequence number and the result
    /// of `then`.
    pub fn admit<R>(
        &self,
        mut queued: QueuedRecord,
        then: impl FnOnce(&QueuedRecord) -> R,
    ) -> Result<(u64, R), QueueError> {
        let p = self.persist.as_ref().ok_or(QueueError::Disabled)?;
        let mut book = p.book.lock();
        self.room(&book, &queued.order.full_account)?;
        queued.seq = book.alloc_seq();
        let rec = QueueRecord::Queued(queued);
        book.check(&rec).map_err(QueueError::Book)?;
        p.store.append(&rec).map_err(QueueError::Store)?;
        book.apply(&rec).map_err(QueueError::Book)?;
        let QueueRecord::Queued(queued) = &rec else {
            unreachable!("the record was built as QUEUED");
        };
        let out = then(queued);
        Ok((queued.seq, out))
    }

    /// Store a record and apply it to the book, compacting once the store exceeds
    /// `compact_bytes`; return the entry when it left the book. A record the state machine
    /// refuses is not stored.
    pub fn record(&self, rec: QueueRecord) -> Result<Option<QueueEntry>, QueueError> {
        self.record_then(rec, || ()).map(|(closed, ())| closed)
    }

    /// [`OffHoursQueue::record`], then `then` before another operation can see the change;
    /// return the entry when it left the book and the result of `then`.
    pub fn record_then<R>(
        &self,
        rec: QueueRecord,
        then: impl FnOnce() -> R,
    ) -> Result<(Option<QueueEntry>, R), QueueError> {
        let p = self.persist.as_ref().ok_or(QueueError::Disabled)?;
        let mut book = p.book.lock();
        book.check(&rec).map_err(QueueError::Book)?;
        p.store.append(&rec).map_err(QueueError::Store)?;
        let out = book.apply(&rec).map_err(QueueError::Book)?;
        let then = then();
        if p.store.len_bytes() > self.compact_bytes {
            if let Err(e) = p.store.compact(&book.live_records()) {
                warn!(
                    "account.queue: compact.failed path=\"{}\" err=\"{e}\"",
                    p.store.path().display()
                );
            }
        }
        Ok((out, then))
    }

    /// Compact the store to the live entries; return its bytes.
    pub fn compact(&self) -> Result<u64, QueueError> {
        let p = self.persist.as_ref().ok_or(QueueError::Disabled)?;
        let book = p.book.lock();
        p.store.compact(&book.live_records()).map_err(QueueError::Store)
    }

    /// Entry of an order.
    pub fn entry(&self, order_id: u64) -> Option<QueueEntry> {
        self.with_book(|b| b.get(order_id).cloned()).flatten()
    }

    /// State of an order's entry; `None` when the order is not in the queue.
    pub fn state_of(&self, order_id: u64) -> Option<EntryState> {
        self.with_book(|b| b.state_of(order_id)).flatten()
    }

    /// Live entries of a market in FIFO order.
    pub fn entries_of(&self, market: Market) -> Vec<QueueEntry> {
        self.with_book(|b| b.of_market(market).cloned().collect())
            .unwrap_or_default()
    }

    /// Order IDs of a market's `Queued` entries due at `now_us`, in FIFO order.
    pub fn due(&self, market: Market, now_us: u64) -> Vec<u64> {
        self.with_book(|b| b.due(market, now_us)).unwrap_or_default()
    }

    /// Order IDs of a market's `Releasing` entries, in FIFO order.
    pub fn releasing(&self, market: Market) -> Vec<u64> {
        self.with_book(|b| b.releasing(market)).unwrap_or_default()
    }

    /// Live entries of a market whose release is due at `now_us`.
    pub fn waiting(&self, market: Market, now_us: u64) -> usize {
        self.with_book(|b| b.waiting(market, now_us)).unwrap_or(0)
    }

    /// Earliest release of a `Queued` entry after `now_us`.
    pub fn next_release_after(&self, now_us: u64) -> Option<u64> {
        self.with_book(|b| b.next_release_after(now_us)).flatten()
    }

    /// The order went to the order service: close its `Releasing` entry as released. Return
    /// whether an entry was closed.
    pub fn on_forwarded(&self, order_id: u64, endpoint: u32) -> bool {
        let at_us = unix_us(self.now());
        self.finish(
            QueueRecord::Released(ReleasedRecord {
                order_id,
                endpoint,
                at_us,
            }),
            at_us,
            |c| c.released += 1,
        )
    }

    /// The order was rejected: close its `Releasing` entry as rejected. Return whether an entry
    /// was closed.
    pub fn on_rejected(&self, order_id: u64, code: u16, text: &str) -> bool {
        let at_us = unix_us(self.now());
        self.finish(
            QueueRecord::Rejected(RejectedRecord {
                order_id,
                code,
                text: text.to_string(),
                at_us,
            }),
            0,
            |c| c.rejected += 1,
        )
    }

    fn finish(&self, rec: QueueRecord, last_us: u64, count: impl FnOnce(&mut RunCounts)) -> bool {
        let Some(order_id) = rec.order_id() else {
            return false;
        };
        if self.state_of(order_id) != Some(EntryState::Releasing) {
            return false;
        }
        let closed = match self.record(rec) {
            Ok(Some(e)) => e,
            Ok(None) | Err(QueueError::Book(_)) => {
                return false;
            }
            Err(e) => {
                warn!("account.queue: release.close.failed oid={order_id} err=\"{e}\"");
                return false;
            }
        };
        if let Some(m) = closed.market() {
            let mut status = self.status.lock();
            if let Some(run) = status.entry(m).or_default().run.as_mut() {
                count(run);
                run.last_us = run.last_us.max(last_us);
            }
        }
        true
    }

    /// Mark the release of `market` blocked for `reason`, or no longer blocked.
    pub fn set_blocked(&self, market: Market, reason: Option<&'static str>) {
        self.status.lock().entry(market).or_default().blocked = reason;
    }

    /// Start counting the outcomes of a release of `market`.
    pub fn begin_run(&self, market: Market) {
        self.status.lock().entry(market).or_default().run = Some(RunCounts::default());
    }

    /// Outcomes counted since [`OffHoursQueue::begin_run`].
    pub fn run_counts(&self, market: Market) -> Option<RunCounts> {
        self.status.lock().get(&market).and_then(|s| s.run)
    }

    /// End the release of `market`, keeping `summary` as its `last_release`; return its counts.
    pub fn end_run(&self, market: Market, summary: Value) -> RunCounts {
        let mut status = self.status.lock();
        let s = status.entry(market).or_default();
        s.last = Some(summary);
        s.run.take().unwrap_or_default()
    }

    /// Live entries of a market (0 when disabled).
    pub fn depth(&self, market: Market) -> usize {
        self.with_book(|b| b.depth(market)).unwrap_or(0)
    }

    /// Highest order ID in the book (0 when disabled or empty).
    pub fn max_order_id(&self) -> u64 {
        self.with_book(QueueBook::max_order_id).unwrap_or(0)
    }

    /// Live entries, optionally of one market and one account, for `/admin/query?type=queue`.
    pub fn list(&self, market: Option<Market>, account: Option<&FullAccount>) -> Value {
        let entries: Vec<Value> = self
            .with_book(|b| {
                b.entries()
                    .filter(|e| market.is_none_or(|m| e.market() == Some(m)))
                    .filter(|e| account.is_none_or(|fa| e.full_account() == *fa))
                    .map(|e| self.entry_json(e))
                    .collect()
            })
            .unwrap_or_default();
        json!({ "enabled": self.enabled, "count": entries.len(), "entries": entries })
    }

    fn entry_json(&self, e: &QueueEntry) -> Value {
        let o = &e.queued.order;
        let release_at = from_unix_us(e.queued.release_at_us);
        let schedules = self.schedule();
        let local = e
            .market()
            .and_then(|m| schedules.get(m))
            .map_or_else(|| release_at.to_rfc3339(), |s| s.local_text(release_at));
        json!({
            "order_id": o.order_id,
            "account": o.full_account.to_string(),
            "client_order_id": o.client_order_id,
            "market": o.market.map(Market::as_str),
            "symbol": o.symbol,
            "side": o.side,
            "ord_type": o.ord_type,
            "tif": o.tif,
            "price": o.price,
            "qty": o.qty,
            "state": e.state.as_str(),
            "seq": e.queued.seq,
            "arrival_us": e.queued.arrival_us,
            "release_at": local,
            "release_at_us": e.queued.release_at_us,
            "target_day": e.queued.target_day,
            "clordid_day": e.queued.clordid_day,
            "state_us": e.state_us,
        })
    }

    /// The `offhours_queue` part of the administration summary.
    ///
    /// Per market `state` is `disabled` with the master switch off; otherwise `blocked` while
    /// due entries wait for a halt, the order link, or the risk engine, `draining` inside a
    /// direct interval while entries wait, `direct` inside one with nothing waiting, and
    /// `queueing` outside.
    pub fn summary(&self) -> Value {
        let now = self.now();
        let now_us = unix_us(now);
        let status = self.status.lock().clone();
        let schedules = self.schedule();
        let markets: serde_json::Map<String, Value> = schedules
            .iter()
            .map(|s| {
                let m = s.market();
                let depth = self.depth(m);
                let waiting = self.waiting(m, now_us);
                let st = status.get(&m).cloned().unwrap_or_default();
                let state = match (self.enabled, s.window_at(now)) {
                    (false, _) => "disabled",
                    (true, _) if waiting > 0 && st.blocked.is_some() => "blocked",
                    (true, Some(_)) if waiting > 0 => "draining",
                    (true, Some(_)) => "direct",
                    (true, None) => "queueing",
                };
                let next = s.next_release_after(now);
                let holidays = self.holidays_json(s);
                let value = json!({
                    "state": state,
                    "depth": depth,
                    "waiting": waiting,
                    "blocked": st.blocked,
                    "next_release": next.map(|n| s.local_text(n.release_at)),
                    "next_release_day": next.map(|n| n.day_key()),
                    "last_release": st.last,
                    "windows": s.windows_text(),
                    "release_lead_s": s.release_lead_s(),
                    "max_wait_days": s.max_wait_days(),
                    "holidays": holidays,
                });
                (m.as_str().to_string(), value)
            })
            .collect();
        json!({
            "enabled": self.enabled,
            "store": self.persist.as_ref().map(|p| p.store.path().display().to_string()),
            "clock": self.clock_file.as_ref().map_or_else(|| "system".to_string(), |p| format!("file:{}", p.display())),
            "now": now.to_rfc3339(),
            "depth": self.with_book(QueueBook::len).unwrap_or(0),
            "markets": markets,
        })
    }

    /// Holidays of a market for the summary and the reload answer; the A-share market of a queue
    /// following kunlun-quote's calendar also shows that calendar (`calendar`).
    fn holidays_json(&self, s: &MarketQueueSchedule) -> Value {
        let source = s.holiday_source();
        let mut out = json!({
            "source": source.as_str(),
            "path": source.path().map(|p| p.display().to_string()),
            "count": s.holiday_count(),
            "last": s.last_holiday().map(|d| d.to_string()),
        });
        if self.follows_quote && s.market() == Market::CnA {
            let link_up = self.calendar_link_up();
            out["calendar"] = match source {
                HolidaySource::Calendar {
                    version,
                    sha256,
                    years,
                    as_of_us,
                    origin,
                    ..
                } => {
                    json!({ "version": version, "sha256": sha256, "years": years, "origin": origin.as_str(), "link_up": link_up, "as_of_us": as_of_us })
                }
                _ => {
                    json!({ "version": null, "sha256": null, "years": [], "origin": CalendarOrigin::File.as_str(), "link_up": link_up, "as_of_us": null })
                }
            };
        }
        out
    }
}

/// The calendar cached by the previous run, or `None` when there is none or it cannot be used
/// (logged).
fn cached_calendar(cache: &CalendarCache) -> Option<QuoteCalendar> {
    let snapshot = cache.load()?;
    info!(
        "account.calendar: loaded origin=cache version={} sha256={} years={:?} holidays={} provisional={} dir=\"{}\"",
        snapshot.version,
        snapshot.sha256,
        snapshot.years,
        snapshot.holidays.len(),
        snapshot.provisional.len(),
        cache.dir().display()
    );
    Some(QuoteCalendar {
        snapshot,
        origin: CalendarOrigin::Cache,
    })
}

/// Log the next release of a market (`account.queue: schedule.next`).
pub fn log_next_release(s: &MarketQueueSchedule, now: DateTime<Utc>) {
    let next = s
        .next_release_after(now)
        .map_or_else(|| "none".to_string(), |n| s.local_text(n.release_at));
    info!(
        "account.queue: schedule.next mkt={} at={next} windows={} lead.s={} holidays={} source={}",
        s.market(),
        s.windows_text().join(","),
        s.release_lead_s(),
        s.holiday_count(),
        s.holiday_source().as_str()
    );
}

/// Log of a market's schedule: its next release and whether its holidays cover the coming days.
fn log_schedule(s: &MarketQueueSchedule, now: DateTime<Utc>) {
    let mkt = s.market();
    log_next_release(s, now);
    match s.holiday_source() {
        HolidaySource::Missing(path) => warn!(
            "account.queue: holidays.missing mkt={mkt} path=\"{}\" rsn=\"only non-trading weekdays are closed\"",
            path.display()
        ),
        HolidaySource::Loaded { .. } if !s.holidays_cover(now, HOLIDAY_COVERAGE_DAYS) => {
            let last = s.last_holiday().map_or_else(|| "none".to_string(), |d| d.to_string());
            warn!("account.queue: holidays.coverage mkt={mkt} last={last} days={HOLIDAY_COVERAGE_DAYS} hint=\"add the coming year's holidays to the holiday file\"");
        }
        HolidaySource::Calendar { years, version, .. } if !s.holidays_cover(now, HOLIDAY_COVERAGE_DAYS) => {
            let year = s.coverage_horizon(now, HOLIDAY_COVERAGE_DAYS).year();
            warn!(
                "account.queue: holidays.coverage mkt={mkt} source=quote version={version} years={years:?} days={HOLIDAY_COVERAGE_DAYS} hint=\"kunlun-quote has not applied {year} yet\""
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::fa;
    use crate::queue::store::tests::queued;
    use crate::queue::store::{QueuedRecord, QUEUE_WAL_FILE};
    use crate::wal::{day_dir, replay, WalHandle, ORDER_WAL_FILE, ORDER_WAL_MAGIC};
    use chrono::TimeZone;
    use kunlun_common::cache_wal::WAL_HEADER_LEN;

    /// A Wednesday at 20:00 in Shanghai.
    fn wednesday_evening() -> DateTime<Utc> {
        chrono_tz::Asia::Shanghai
            .with_ymd_and_hms(2026, 11, 4, 20, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn config(data: &std::path::Path, enabled: bool, extra: &str) -> AccountConfig {
        let text = format!(
            "[account]\ndata_dir = \"{}\"\n\n[offhours_queue]\nenabled = {enabled}\n{extra}\n[offhours_queue.markets.cna]\nenabled = true\n\n{}",
            data.display().to_string().replace('\\', "/"),
            crate::config::tests::key_section()
        );
        AccountConfig::from_toml_str(&text).unwrap()
    }

    fn mem_cache() -> OrderCache {
        OrderCache::new(Arc::new(WalHandle::disabled("order", ORDER_WAL_MAGIC)))
    }

    fn day_cache(data: &std::path::Path, day: u32) -> (OrderCache, Arc<WalHandle>) {
        let wal = Arc::new(WalHandle::new(
            "order",
            ORDER_WAL_MAGIC,
            Some(day_dir(data, day).join(ORDER_WAL_FILE)),
            day,
        ));
        (OrderCache::new(wal.clone()), wal)
    }

    fn entry(order_id: u64, seq: u64) -> QueuedRecord {
        let mut q = queued(order_id, seq, unix_us(wednesday_evening()) + 3_600_000_000);
        q.order.account_wide = true;
        q
    }

    /// Files below `root`, as paths relative to it.
    fn files_under(root: &std::path::Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else {
                    out.push(p.strip_prefix(root).unwrap().display().to_string());
                }
            }
        }
        out
    }

    #[test]
    fn disabled_creates_nothing_and_enabled_only_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let q = OffHoursQueue::open(
            &config(&data, false, ""),
            fixed_clock(wednesday_evening()),
            &mem_cache(),
        )
        .unwrap();
        assert!(!q.is_enabled() && q.store().is_none());
        assert!(!data.exists(), "no file without the master switch");
        assert_eq!(q.record(QueueRecord::Queued(entry(1, 1))), Err(QueueError::Disabled));
        assert_eq!(q.alloc_seq(), None);

        let q = OffHoursQueue::open(&config(&data, true, ""), fixed_clock(wednesday_evening()), &mem_cache()).unwrap();
        let store = data.join("queue").join(QUEUE_WAL_FILE);
        assert_eq!(q.store().unwrap().path(), store);
        assert_eq!(
            files_under(&data),
            [std::path::Path::new("queue").join(QUEUE_WAL_FILE).display().to_string()]
        );
        assert_eq!(
            std::fs::metadata(&store).unwrap().len(),
            WAL_HEADER_LEN as u64,
            "the header and no record"
        );
        assert_eq!(
            q.open_stat(),
            &QueueOpenStat {
                bytes: WAL_HEADER_LEN as u64,
                ..QueueOpenStat::default()
            }
        );
    }

    #[test]
    fn the_summary_shows_the_next_release_even_with_the_switch_off() {
        let dir = tempfile::tempdir().unwrap();
        for enabled in [false, true] {
            let q = OffHoursQueue::open(
                &config(&dir.path().join("data"), enabled, ""),
                fixed_clock(wednesday_evening()),
                &mem_cache(),
            )
            .unwrap();
            let s = q.summary();
            assert_eq!(s["enabled"], enabled);
            let cna = &s["markets"]["cna"];
            assert_eq!(cna["next_release"], "2026-11-05T09:29:00+08:00");
            assert_eq!(cna["next_release_day"], 20_261_105);
            assert_eq!(cna["state"], if enabled { "queueing" } else { "disabled" });
            assert_eq!(cna["windows"], json!(["09:30:00-14:55:00"]));
            assert_eq!(cna["holidays"]["source"], "none");
            assert_eq!((cna["depth"].as_u64(), s["depth"].as_u64()), (Some(0), Some(0)));
            assert!(s["markets"].get("fx").is_none());
        }
        // Inside the direct interval: direct, or draining while entries wait.
        let at_ten = chrono_tz::Asia::Shanghai
            .with_ymd_and_hms(2026, 11, 5, 10, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        let q = OffHoursQueue::open(
            &config(&dir.path().join("data2"), true, ""),
            fixed_clock(at_ten),
            &mem_cache(),
        )
        .unwrap();
        assert_eq!(q.summary()["markets"]["cna"]["state"], "direct");
        q.record(QueueRecord::Queued(entry(1, 1))).unwrap();
        let s = q.summary();
        assert_eq!(
            (
                s["markets"]["cna"]["state"].as_str(),
                s["markets"]["cna"]["depth"].as_u64()
            ),
            (Some("draining"), Some(1))
        );
        assert_eq!(s["markets"]["cna"]["next_release"], "2026-11-06T09:29:00+08:00");
    }

    #[test]
    fn a_restart_across_the_trading_day_rollover_brings_the_entries_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let (d1, d2) = (20_261_104, 20_261_105);
        // Day D: two orders queued, one of them canceled; the order cache holds both.
        {
            let (cache, wal) = day_cache(&data, d1);
            let q = OffHoursQueue::open(&config(&data, true, ""), fixed_clock(wednesday_evening()), &cache).unwrap();
            for e in [entry(100, 1), entry(101, 2)] {
                cache.insert_new(e.order.clone());
                q.record(QueueRecord::Queued(e)).unwrap();
            }
            q.record(QueueRecord::Canceled(ClosedRecord {
                order_id: 101,
                reason: "client".to_string(),
                at_us: 5,
            }))
            .unwrap();
            cache.update(&fa(1), 101, |r| {
                r.ord_status = OrdStatus::Canceled;
                r.leaves_qty = 0;
                true
            });
            wal.fsync_if_dirty();
        }
        // Day D+1: the order cache starts empty in the next day's directory.
        let (cache, wal) = day_cache(&data, d2);
        let q = OffHoursQueue::open(&config(&data, true, ""), fixed_clock(wednesday_evening()), &cache).unwrap();
        let stat = q.open_stat().clone();
        assert_eq!(
            (stat.records, stat.live, stat.reconcile.inserted, stat.refused),
            (3, 1, 1, 0)
        );
        let back = cache.get(&fa(1), 100).unwrap();
        assert_eq!(
            (back.ord_status, back.route_endpoint, back.account_wide),
            (OrdStatus::PendingNew, 0, true)
        );
        assert!(cache.get(&fa(1), 101).is_none(), "a closed entry is not carried");
        wal.fsync_if_dirty();
        let recs = replay(&day_dir(&data, d2).join(ORDER_WAL_FILE), ORDER_WAL_MAGIC, d2).unwrap();
        let fresh = mem_cache();
        assert_eq!(
            fresh.restore(&recs).orders,
            1,
            "the entry is written into the new day's WAL"
        );
        assert!(fresh.get(&fa(1), 100).is_some());
        // The store keeps only the live entry, and its sequence continues.
        let (_, replayed) = QueueStore::open(data.join("queue").join(QUEUE_WAL_FILE), true).unwrap();
        assert_eq!(replayed.records.len(), 2, "the sequence mark and one entry");
        assert_eq!(q.alloc_seq(), Some(3));
        assert_eq!(q.max_order_id(), 100);
        // A second start inserts nothing more.
        let q = OffHoursQueue::open(&config(&data, true, ""), fixed_clock(wednesday_evening()), &cache).unwrap();
        assert_eq!(q.open_stat().reconcile, ReconcileStat::default());
        assert_eq!(q.depth(Market::CnA), 1);
    }

    #[test]
    fn releasing_entries_are_released_by_their_route_or_kept_for_the_resend() {
        let mut book = QueueBook::new();
        let cache = mem_cache();
        for e in [entry(1, 1), entry(2, 2)] {
            cache.insert_new(e.order.clone());
            book.apply(&QueueRecord::Queued(e)).unwrap();
        }
        for id in [1, 2] {
            book.apply(&QueueRecord::Releasing(ReleasingRecord {
                order_id: id,
                at_us: 9,
                ..ReleasingRecord::default()
            }))
            .unwrap();
        }
        cache.mark_forwarded(&fa(1), 1, 3).unwrap();
        let stat = reconcile(&mut book, &[], &cache, 10);
        assert_eq!(
            stat,
            ReconcileStat {
                released: 1,
                ..ReconcileStat::default()
            }
        );
        assert_eq!(book.state_of(1), None, "forwarded: released and out of the book");
        assert_eq!(
            book.state_of(2),
            Some(EntryState::Releasing),
            "not forwarded: left for the resend"
        );
        assert_eq!(cache.get(&fa(1), 2).unwrap().ord_status, OrdStatus::PendingNew);
    }

    #[test]
    fn the_cache_ahead_of_the_store_closes_entries() {
        let mut book = QueueBook::new();
        let cache = mem_cache();
        for e in [entry(1, 1), entry(2, 2), entry(3, 3), entry(4, 4)] {
            cache.insert_new(e.order.clone());
            book.apply(&QueueRecord::Queued(e)).unwrap();
        }
        // 1: forwarded although still queued in the store; 2: rejected before forwarding;
        // 3: expired; 4: open, untouched.
        cache.mark_forwarded(&fa(1), 1, 7).unwrap();
        cache.mark_rejected(&fa(1), 2, 6000).unwrap();
        cache.update(&fa(1), 3, |r| {
            r.ord_status = OrdStatus::Expired;
            true
        });
        let stat = reconcile(&mut book, &[], &cache, 10);
        assert_eq!(
            stat,
            ReconcileStat {
                released: 1,
                closed: 2,
                ..ReconcileStat::default()
            }
        );
        assert_eq!(book.len(), 1);
        assert_eq!(book.state_of(4), Some(EntryState::Queued));
    }

    #[test]
    fn closed_entries_correct_open_cache_records() {
        let cache = mem_cache();
        let records: Vec<QueueRecord> = vec![
            QueueRecord::Queued(entry(1, 1)),
            QueueRecord::Queued(entry(2, 2)),
            QueueRecord::Queued(entry(3, 3)),
            QueueRecord::Queued(entry(4, 4)),
            QueueRecord::Queued(entry(5, 5)),
            QueueRecord::Canceled(ClosedRecord {
                order_id: 1,
                reason: "client".to_string(),
                at_us: 1,
            }),
            QueueRecord::Expired(ClosedRecord {
                order_id: 2,
                reason: "not_released_in_window".to_string(),
                at_us: 1,
            }),
            QueueRecord::Releasing(ReleasingRecord {
                order_id: 3,
                at_us: 1,
                ..ReleasingRecord::default()
            }),
            QueueRecord::Rejected(RejectedRecord {
                order_id: 3,
                code: 5010,
                text: "release: risk".to_string(),
                at_us: 1,
            }),
            QueueRecord::Releasing(ReleasingRecord {
                order_id: 4,
                at_us: 1,
                ..ReleasingRecord::default()
            }),
            QueueRecord::Released(ReleasedRecord {
                order_id: 4,
                endpoint: 2,
                at_us: 1,
            }),
            QueueRecord::Canceled(ClosedRecord {
                order_id: 5,
                reason: "client".to_string(),
                at_us: 1,
            }),
        ];
        for r in &records {
            if let QueueRecord::Queued(q) = r {
                cache.insert_new(q.order.clone());
            }
        }
        // Order 5 is already closed in the cache: left alone.
        cache.update(&fa(1), 5, |r| {
            r.ord_status = OrdStatus::Canceled;
            r.leaves_qty = 0;
            true
        });
        let (mut book, restored) = QueueBook::restore(&records);
        assert_eq!(restored.closed.len(), 5);
        let stat = reconcile(&mut book, &restored.closed, &cache, 10);
        assert_eq!(
            stat,
            ReconcileStat {
                corrected: 4,
                ..ReconcileStat::default()
            }
        );
        let status = |id| {
            cache
                .get(&fa(1), id)
                .map(|r| (r.ord_status, r.leaves_qty, r.reject_code, r.route_endpoint))
                .unwrap()
        };
        assert_eq!(status(1), (OrdStatus::Canceled, 0, 0, 0));
        assert_eq!(status(2), (OrdStatus::Expired, 0, 0, 0));
        assert_eq!(status(3), (OrdStatus::Rejected, 0, 5010, 0));
        assert_eq!(status(4).0, OrdStatus::New);
        assert_eq!(status(4).3, 2);
    }

    fn date(y: i32, m: u32, d: u32) -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    /// A queue config following kunlun-quote's calendar, with `holidays` as the A-share holiday file.
    fn quote_config(data: &std::path::Path, holidays: &std::path::Path) -> AccountConfig {
        let slash = |p: &std::path::Path| p.display().to_string().replace('\\', "/");
        let text = format!(
            "[account]\ndata_dir = \"{}\"\n\n[offhours_queue]\nenabled = true\n\n[offhours_queue.markets.cna]\nenabled = true\nholidays_file = \"{}\"\n\n[calendar]\nsource = \"quote\"\n\n{}",
            slash(data),
            slash(holidays),
            crate::config::tests::key_section()
        );
        AccountConfig::from_toml_str(&text).unwrap()
    }

    fn snapshot(
        version: u64,
        years: Vec<i32>,
        holidays: Vec<chrono::NaiveDate>,
        provisional: Vec<chrono::NaiveDate>,
    ) -> CalendarSnapshot {
        CalendarSnapshot {
            market: "cna".into(),
            version,
            sha256: kunlun_common::market::trading_calendar::sha256_of(&holidays, &provisional),
            years,
            holidays,
            provisional,
            overrides: vec![],
            as_of_us: 1_793_930_112_000_000,
        }
    }

    /// kunlun-quote's calendar before the 2027 notice: 2026 applied, 2027-01-01 provisional.
    fn before_the_2027_notice() -> CalendarSnapshot {
        snapshot(
            3,
            vec![2026],
            vec![
                date(2026, 10, 1),
                date(2026, 10, 2),
                date(2026, 10, 5),
                date(2026, 10, 6),
                date(2026, 10, 7),
            ],
            vec![date(2027, 1, 1)],
        )
    }

    fn trading(q: &OffHoursQueue, d: chrono::NaiveDate) -> bool {
        q.schedule().get(Market::CnA).unwrap().is_trading_day(d)
    }

    #[test]
    fn the_queue_starts_from_the_cache_and_follows_quote_whatever_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let holidays = dir.path().join("holidays.txt");
        std::fs::write(&holidays, "2026-11-05\n2027-01-05\n").unwrap();
        let cfg = quote_config(&data, &holidays);

        // No cache: the holiday file alone.
        let q = OffHoursQueue::open(&cfg, fixed_clock(wednesday_evening()), &mem_cache()).unwrap();
        assert!(q.follows_quote_calendar());
        assert_eq!(q.calendar(), None);
        let h = q.summary()["markets"]["cna"]["holidays"].clone();
        assert_eq!((h["source"].as_str(), h["count"].as_u64()), (Some("loaded"), Some(2)));
        assert_eq!(
            h["calendar"],
            json!({ "version": null, "sha256": null, "years": [], "origin": "file", "link_up": false, "as_of_us": null })
        );
        assert!(!trading(&q, date(2026, 11, 5)));

        // A cache from the previous run decides at the next start.
        let v3 = before_the_2027_notice();
        CalendarCache::new(cfg.calendar_cache_dir()).store(&v3).unwrap();
        let q = OffHoursQueue::open(&cfg, fixed_clock(wednesday_evening()), &mem_cache()).unwrap();
        assert_eq!(
            q.calendar(),
            Some(QuoteCalendar {
                snapshot: v3.clone(),
                origin: CalendarOrigin::Cache
            })
        );
        assert_eq!(q.calendar_version(), Some(3));
        assert!(trading(&q, date(2026, 11, 5)), "2026 is the calendar's");
        assert!(!trading(&q, date(2027, 1, 1)), "provisional");
        assert!(!trading(&q, date(2027, 1, 5)), "the holiday file covers 2027");
        q.set_calendar_link(true);
        let h = q.summary()["markets"]["cna"]["holidays"].clone();
        assert_eq!((h["source"].as_str(), h["count"].as_u64()), (Some("quote"), Some(7)));
        assert!(
            h["path"].as_str().is_some_and(|p| p.ends_with("holidays.txt")),
            "the holiday file stays the fallback: {h}"
        );
        assert_eq!(
            h["calendar"],
            json!({ "version": 3, "sha256": v3.sha256, "years": [2026], "origin": "cache", "link_up": true, "as_of_us": 1_793_930_112_000_000i64 })
        );

        // kunlun-quote answers with a lower version (its calendar was rebuilt): it is used.
        let v1 = snapshot(1, vec![2026, 2027], vec![date(2026, 11, 5), date(2027, 1, 1)], vec![]);
        q.apply_calendar(&v1, CalendarOrigin::Quote);
        assert_eq!(
            q.calendar(),
            Some(QuoteCalendar {
                snapshot: v1,
                origin: CalendarOrigin::Quote
            })
        );
        assert!(!trading(&q, date(2026, 11, 5)));
        assert!(trading(&q, date(2026, 10, 7)));
        assert!(trading(&q, date(2027, 1, 5)), "2027 is the calendar's now");
        assert_eq!(q.summary()["markets"]["cna"]["holidays"]["calendar"]["origin"], "quote");

        // With the holiday file as the source the cache is not read and nothing shows a calendar.
        let file_cfg = AccountConfig {
            calendar: crate::config::CalendarSection::default(),
            ..cfg.clone()
        };
        let q = OffHoursQueue::open(&file_cfg, fixed_clock(wednesday_evening()), &mem_cache()).unwrap();
        assert!(!q.follows_quote_calendar());
        assert_eq!(q.calendar(), None);
        let h = q.summary()["markets"]["cna"]["holidays"].clone();
        assert_eq!(h["source"], "loaded");
        assert!(h.get("calendar").is_none());
        // An unusable cache counts as none.
        std::fs::write(
            CalendarCache::new(cfg.calendar_cache_dir()).snapshot_path(),
            "{ not a calendar",
        )
        .unwrap();
        let q = OffHoursQueue::open(&cfg, fixed_clock(wednesday_evening()), &mem_cache()).unwrap();
        assert_eq!(q.calendar(), None);
    }

    #[test]
    fn a_reload_reads_the_holiday_file_again_and_keeps_the_calendar() {
        let dir = tempfile::tempdir().unwrap();
        let holidays = dir.path().join("holidays.txt");
        std::fs::write(&holidays, "2027-01-05\n").unwrap();
        let q = OffHoursQueue::open(
            &quote_config(&dir.path().join("data"), &holidays),
            fixed_clock(wednesday_evening()),
            &mem_cache(),
        )
        .unwrap();
        q.apply_calendar(&before_the_2027_notice(), CalendarOrigin::Quote);
        assert!(!trading(&q, date(2027, 1, 1)) && !trading(&q, date(2027, 1, 5)));

        std::fs::write(&holidays, "2026-11-05\n2027-01-06\n").unwrap();
        let out = q.reload_holidays().unwrap();
        assert_eq!(
            (
                out["markets"]["cna"]["source"].as_str(),
                out["markets"]["cna"]["calendar"]["version"].as_u64()
            ),
            (Some("quote"), Some(3))
        );
        assert!(!trading(&q, date(2027, 1, 1)), "the calendar's provisional day stays");
        assert!(!trading(&q, date(2026, 10, 7)), "the calendar's dates stay");
        assert!(trading(&q, date(2026, 11, 5)), "2026 stays the calendar's");
        assert!(
            trading(&q, date(2027, 1, 5)) && !trading(&q, date(2027, 1, 6)),
            "2027 follows the file read again"
        );

        // A malformed file keeps the schedules in force; a calendar still applies to the dates
        // read last.
        std::fs::write(&holidays, "not a date\n").unwrap();
        assert!(matches!(q.reload_holidays(), Err(QueueAdminError::Failed(_))));
        assert!(!trading(&q, date(2027, 1, 6)));
        let applied = snapshot(
            4,
            vec![2026, 2027],
            vec![date(2026, 10, 7), date(2027, 1, 1), date(2027, 2, 8)],
            vec![],
        );
        q.apply_calendar(&applied, CalendarOrigin::Quote);
        assert!(trading(&q, date(2027, 1, 6)), "2027 is the calendar's now");
        assert!(!trading(&q, date(2027, 2, 8)));
        assert_eq!(q.calendar_version(), Some(4));
    }

    #[test]
    fn calendars_and_reloads_arriving_together_leave_the_latest_of_both() {
        let dir = tempfile::tempdir().unwrap();
        let holidays = dir.path().join("holidays.txt");
        std::fs::write(&holidays, "2027-03-02\n").unwrap();
        let q = OffHoursQueue::open(
            &quote_config(&dir.path().join("data"), &holidays),
            fixed_clock(wednesday_evening()),
            &mem_cache(),
        )
        .unwrap();
        const ROUNDS: u64 = 200;
        // Every calendar but the last closes 2026-11-19, the last one 2026-11-20; every holiday
        // file but the last closes 2027-03-02, the last one 2027-03-03.
        let calendar = |v: u64| {
            snapshot(
                v,
                vec![2026],
                vec![if v == ROUNDS {
                    date(2026, 11, 20)
                } else {
                    date(2026, 11, 19)
                }],
                vec![],
            )
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for v in 1..=ROUNDS {
                    q.apply_calendar(&calendar(v), CalendarOrigin::Quote);
                }
            });
            scope.spawn(|| {
                for i in 1..=ROUNDS {
                    std::fs::write(&holidays, if i == ROUNDS { "2027-03-03\n" } else { "2027-03-02\n" }).unwrap();
                    q.reload_holidays().unwrap();
                }
            });
        });
        assert_eq!(q.calendar_version(), Some(ROUNDS));
        assert!(
            !trading(&q, date(2026, 11, 20)) && trading(&q, date(2026, 11, 19)),
            "the last calendar"
        );
        assert!(
            !trading(&q, date(2027, 3, 3)) && trading(&q, date(2027, 3, 2)),
            "the last holiday file"
        );
        let cna = q.schedule().get(Market::CnA).unwrap().clone();
        let expected = QueueSchedule::build(&q.sources, q.calendar().as_ref()).unwrap();
        let expected = expected.get(Market::CnA).unwrap();
        assert_eq!(
            (cna.holiday_source(), cna.holiday_count()),
            (expected.holiday_source(), expected.holiday_count())
        );
    }

    #[test]
    fn records_are_checked_before_they_are_stored_and_the_store_compacts_itself() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let q = OffHoursQueue::open(
            &config(&data, true, "compact_bytes = 4096\n"),
            fixed_clock(wednesday_evening()),
            &mem_cache(),
        )
        .unwrap();
        let store = q.store().unwrap();
        q.record(QueueRecord::Queued(entry(1, 1))).unwrap();
        let bytes = store.len_bytes();
        let refused = q.record(QueueRecord::Released(ReleasedRecord {
            order_id: 1,
            endpoint: 1,
            at_us: 1,
        }));
        assert!(matches!(refused, Err(QueueError::Book(BookError::Transition { .. }))));
        assert_eq!(store.len_bytes(), bytes, "a refused record is not stored");
        // Queue and cancel until the store passes the threshold: it shrinks to the live entry.
        for id in 2..40 {
            q.record(QueueRecord::Queued(entry(id, id))).unwrap();
            let closed = q
                .record(QueueRecord::Canceled(ClosedRecord {
                    order_id: id,
                    reason: "client".to_string(),
                    at_us: 1,
                }))
                .unwrap();
            assert_eq!(closed.map(|e| e.state), Some(EntryState::Canceled));
            assert!(store.len_bytes() <= 4096 + 2048);
        }
        let (_, replayed) = QueueStore::open(store.path(), true).unwrap();
        let (book, _) = QueueBook::restore(&replayed.records);
        assert_eq!(book.entries().map(QueueEntry::order_id).collect::<Vec<_>>(), [1]);
        assert_eq!(q.compact().unwrap(), store.len_bytes());
    }
}
