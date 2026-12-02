//! The A-share trading calendar kept by kunlun-quote (`[calendar] enabled = true`).
//!
//! | Module | Contents |
//! |---|---|
//! | [`state`] | The state rebuilt from the store's rows: the versions of each year, the emergency changes, the effective calendar, the status views |
//! | [`fetch`] | The HTTP client of the exchange sites and the fetch rows |
//! | [`crawler`] | One run of the crawler (list, notices, SZSE months, decisions) and the task that schedules the runs |
//! | [`schedule`] | When the runs happen: monthly, daily in December, at startup, retries with backoff, out of the trading session |
//! | [`alerts`] | The alerts in force |
//! | [`admin`] | `/admin/calendar` of the admin interface: the status, and the administrator's checks, decisions, emergency changes and imports |
//! | this module | [`CalendarService`]: loading, the import of the holiday file, changes of the effective calendar and their effects, the status with the crawler's state and the alerts |
//!
//! # Start ([`CalendarService::start`])
//!
//! 1. Read the rows ([`Store::calendar_rows`]) and rebuild the [`CalendarState`].
//! 2. Number the effective calendar: the largest `calendar_version` of the rows. When the
//!    service's own snapshot file (`{[quote] data_dir}/calendar/cna.json`) holds that version or a
//!    later one, its version is kept when the calendar is the same, and raised by one otherwise.
//! 3. Import the holiday file (`[markets.cna] holidays_file`): each of its years without an applied
//!    version gets a version with `source = file`, `status = applied`, `decided_by = auto`,
//!    `reason = bootstrap` (its weekdays only; a year without a weekday is skipped). A year that
//!    has an applied version is left as it is (`quote.calendar: file.ignored`). The import of a
//!    year that breaks the checks of a date list (V1, V4–V6) is logged
//!    (`quote.calendar: file.year.suspect`) and done anyway.
//! 4. Serve the effective calendar: the A-share holidays the market module uses become the
//!    snapshot merged with the holiday file for the years the snapshot does not cover
//!    ([`merge_with_fallback`]), and the snapshot files are written ([`CalendarCache`]).
//!
//! When the rows cannot be read (the store buffers because MySQL is unreachable, or the read
//! fails), the service serves its own snapshot file, or the holiday file alone when there is
//! none, records nothing, and reads the rows again every [`MAINTAIN_EVERY`] until it can; it then
//! continues with step 2 (`quote.calendar: rows.unavailable`, then `quote.calendar: loaded`).
//!
//! # Changes
//!
//! A change of the effective calendar is a change of its dates (`sha256`), of the years with an
//! applied version, or of the emergency changes in force. It raises `calendar_version` by one;
//! the rows that caused it record the new version (rows that change nothing record 0). Its
//! effects, in order: the market module's holidays are replaced (a trading day that became a
//! holiday ends its fetching, see [`CnaModule::calendar_changed`]), the snapshot files are
//! rewritten, the module's notices and `MarketEvent::Calendar` go to the event queue. A new local
//! day (of `[markets.cna] timezone`) can shift the provisional days; the daily check applies that
//! change too (recorded in the snapshot file only, since no row causes it).
//!
//! Rows are queued for the store and never waited for: the state in memory takes effect at
//! once, and a row the primary cannot take is buffered and replayed (every row has a natural
//! key, so a replay writes nothing twice). Every write ([`CalendarService::commit_with`]) builds
//! its rows from the state under the same lock that records them, so the crawler and the
//! administrator never decide on a state the other has just changed.
//!
//! # Distribution
//!
//! | To | How |
//! |---|---|
//! | Subscribers declaring the `calendar` feature (order over K19, account over K30) | every control answer carries [`CalendarService::served`] (read after the answer's push number); each change is pushed as `MarketEvent::Calendar` to those subscribers alone |
//! | `0x14` queries with `calendar: true` | the answer carries [`CalendarService::served`] |
//! | `0x1A` admin queries (`calendar_status`, K31) | [`CalendarService::status`] with [`StatusScope::Recent`]; read only, never starts a crawl |
//!
//! A calendar without a version (no row, no holiday file and no snapshot file yet) is not
//! served: the answers leave it out, so a consumer keeps its own cache or holiday file.
//!
//! # Crawl
//!
//! With `[calendar] crawl = true` the schedule task ([`CalendarService::spawn_crawler`]) runs
//! the crawler ([`crawler`]) at the times of [`schedule`]; one run at a time. The status
//! ([`CalendarService::status`]) carries the last run, the next run, the retry and the alerts
//! ([`alerts`]); these live in memory only, so after a restart they start empty until the next
//! run (the fetch rows stay in `fetches`). Each alert is logged once a day per level
//! (`quote.calendar: alert event=… level=…`).

pub mod admin;
pub mod alerts;
pub mod crawler;
pub mod fetch;
pub mod schedule;
pub mod state;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate};
use chrono_tz::Tz;
use kunlun_common::market::trading_calendar::cache::{merge_with_fallback, CalendarCache};
use kunlun_common::market::trading_calendar::validate::{check_dates, diff, summarize, CrossCheck};
use kunlun_common::market::trading_calendar::{
    is_weekday, sha256_of, CalendarSnapshot, RevisionSource, CALENDAR_MARKET,
};
use kunlun_common::market::{HolidayCalendar, Market, SwappableCalendar};
use kunlun_common::quote::admin::{AlertView, CalendarStatus, MAX_STATUS_ALERTS};
use kunlun_common::quote::sub::MarketEvent;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::config::CalendarConfig;
use crate::core::clock::Clock;
use crate::markets::cna::CnaModule;
use crate::metrics::{Gauge, QuoteMetrics};
use crate::store::rows::{CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow};
use crate::store::{CalendarRows, Store};
use alerts::{LEVEL_ERROR, LEVEL_WARN};
use crawler::CrawlState;
use fetch::Fetcher;
use state::{
    same_calendar, CalendarState, RevisionStatus, StatusScope, DECIDED_BY_AUTO, REASON_BOOTSTRAP, RECENT_FETCHES,
};

/// Interval of the maintenance task: the reading of rows that could not be read, and the check
/// for a new day.
pub const MAINTAIN_EVERY: Duration = Duration::from_secs(10);

/// What [`CalendarService::start`] needs.
pub struct CalendarParts {
    /// `[calendar]`.
    pub cfg: CalendarConfig,
    /// Time zone of `[markets.cna]` (the calendar's days).
    pub tz: Tz,
    /// The store.
    pub store: Store,
    /// Wall clock.
    pub clock: Clock,
    /// The A-share holidays the market module uses; replaced on every change.
    pub calendar: SwappableCalendar,
    /// The holiday file: imported at start, and used for the years the calendar does not cover.
    pub fallback: HolidayCalendar,
    /// Directory of the snapshot files (`{[quote] data_dir}/calendar`).
    pub dir: PathBuf,
    /// Counters (`calendar_fetch_total`).
    pub metrics: Arc<QuoteMetrics>,
}

/// Why [`CalendarService::commit_with`] recorded nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitError<E> {
    /// The calendar's rows are not loaded
    NotLoaded(String),
    /// The builder refused
    Refused(E),
}

struct Inner {
    state: CalendarState,
    snapshot: CalendarSnapshot,
    /// Local day the snapshot was computed for.
    day: NaiveDate,
    /// Why the rows are not loaded; `None` once they are.
    load_error: Option<String>,
}

/// Where the effects of a change go once the service runs.
struct Links {
    cna: Arc<CnaModule>,
    events: mpsc::WeakSender<MarketEvent>,
}

/// The trading calendar of the service (see the module documentation); shared with `Arc`.
pub struct CalendarService {
    cfg: CalendarConfig,
    tz: Tz,
    store: Store,
    clock: Clock,
    calendar: SwappableCalendar,
    fallback: HolidayCalendar,
    cache: CalendarCache,
    inner: Mutex<Inner>,
    links: OnceLock<Links>,
    metrics: Arc<QuoteMetrics>,
    /// The HTTP client; `None` with `[calendar] crawl = false`.
    fetcher: Option<Fetcher>,
    /// The crawler's state between runs (locked after `inner` when both are needed).
    crawl: Mutex<CrawlState>,
    /// Held by the run in progress.
    running: tokio::sync::Mutex<()>,
    /// Wakes the schedule task when its next run may have moved.
    wake: Notify,
}

impl std::fmt::Debug for CalendarService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        f.debug_struct("CalendarService")
            .field("version", &inner.snapshot.version)
            .field("years", &inner.snapshot.years)
            .field("loaded", &inner.load_error.is_none())
            .finish()
    }
}

/// The local day of `us` in `tz`.
fn local_day(tz: &Tz, us: i64) -> NaiveDate {
    DateTime::from_timestamp_micros(us).map_or(NaiveDate::MIN, |t| t.with_timezone(tz).date_naive())
}

fn list<T: ToString>(items: &[T]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}

/// The snapshot to start from: the rows' largest version, or the version of `cached` (the
/// service's own snapshot file) when it is that one or later, raised by one when the calendar
/// differs. The time is when that version took effect.
pub fn base_snapshot(
    state: &CalendarState,
    cached: Option<&CalendarSnapshot>,
    today: NaiveDate,
    provisional_new_year: bool,
    now_us: i64,
) -> CalendarSnapshot {
    let rows_version = state.version();
    let fresh = state.snapshot(
        today,
        provisional_new_year,
        rows_version,
        state.version_time(rows_version).unwrap_or(now_us),
    );
    match cached {
        Some(c) if c.version > 0 && c.version >= rows_version => {
            if same_calendar(c, &fresh) {
                CalendarSnapshot {
                    version: c.version,
                    as_of_us: c.as_of_us,
                    ..fresh
                }
            } else {
                CalendarSnapshot {
                    version: c.version + 1,
                    as_of_us: now_us,
                    ..fresh
                }
            }
        }
        _ => fresh,
    }
}

/// The versions the import of the holiday `file` adds to `state` at `now_us` (see the module
/// documentation, step 3).
pub fn bootstrap_rows(state: &CalendarState, file: &HolidayCalendar, now_us: i64) -> Vec<CalendarRevisionRow> {
    let mut by_year: BTreeMap<i32, Vec<NaiveDate>> = BTreeMap::new();
    for d in file.dates(Market::CnA) {
        by_year.entry(d.year()).or_default().push(d);
    }
    let mut out = Vec::new();
    for (year, dates) in by_year {
        let weekdays: Vec<NaiveDate> = dates.iter().copied().filter(|d| is_weekday(*d)).collect();
        if let Some(applied) = state.applied(year) {
            info!(
                "quote.calendar: file.ignored year={year} same={} applied.revision={} applied.source={} hint=\"the calendar has an applied version\"",
                applied.holidays == weekdays,
                applied.revision,
                applied.source
            );
            continue;
        }
        if weekdays.is_empty() {
            warn!("quote.calendar: file.year.skipped year={year} dates={} hint=\"the holiday file lists no weekday of this year\"", dates.len());
            continue;
        }
        let violations = check_dates(year, &dates);
        if !violations.is_empty() {
            warn!(
                "quote.calendar: file.year.suspect year={year} violations=\"{}\" hint=\"imported as it is; the crawler compares it with the SSE notice\"",
                summarize(&violations).replace('"', "'")
            );
        }
        let set: BTreeSet<NaiveDate> = weekdays.iter().copied().collect();
        let revision = state.next_revision(year);
        info!(
            "quote.calendar: file.imported year={year} revision={revision} holidays={} weekend.dropped={}",
            weekdays.len(),
            dates.len() - weekdays.len()
        );
        out.push(CalendarRevisionRow {
            market: CALENDAR_MARKET.into(),
            year,
            revision,
            status: RevisionStatus::Applied.as_str().into(),
            source: RevisionSource::File.as_str().into(),
            source_url: String::new(),
            notice_title: String::new(),
            notice_date: 0,
            content_sha256: sha256_of(&weekdays, &[]),
            weekend_closures: Vec::new(),
            cross_check: CrossCheck::Skipped.as_str().into(),
            diff: diff(&set, &BTreeSet::new()),
            replaced_source: String::new(),
            reason: REASON_BOOTSTRAP.into(),
            decided_by: DECIDED_BY_AUTO.into(),
            calendar_version: 0,
            created_us: now_us,
            decided_us: now_us,
            holidays: weekdays,
        });
    }
    out
}

impl CalendarService {
    /// Load the calendar and serve it (see the module documentation).
    pub async fn start(parts: CalendarParts) -> Arc<Self> {
        let now = parts.clock.now_us();
        let today = local_day(&parts.tz, now);
        let placeholder = CalendarState::default().snapshot(today, parts.cfg.provisional_new_year, 0, now);
        let fetcher = if parts.cfg.crawl {
            match Fetcher::new(&parts.cfg, parts.clock.clone()) {
                Ok(f) => Some(f),
                Err(e) => {
                    error!("quote.calendar: crawler.unavailable err=\"{}\" hint=\"the calendar is served without crawling\"", e.replace('"', "'"));
                    None
                }
            }
        } else {
            None
        };
        let svc = Arc::new(Self {
            tz: parts.tz,
            store: parts.store,
            clock: parts.clock,
            calendar: parts.calendar,
            fallback: parts.fallback,
            cache: CalendarCache::new(parts.dir),
            inner: Mutex::new(Inner {
                state: CalendarState::default(),
                snapshot: placeholder,
                day: today,
                load_error: Some("not read yet".into()),
            }),
            links: OnceLock::new(),
            metrics: parts.metrics,
            fetcher,
            crawl: Mutex::new(CrawlState::new(now)),
            running: tokio::sync::Mutex::new(()),
            wake: Notify::new(),
            cfg: parts.cfg,
        });
        match svc.store.calendar_rows(RECENT_FETCHES).await {
            Ok(rows) => svc.install(rows),
            Err(e) => svc.degrade(&e),
        }
        svc
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn crawl_lock(&self) -> MutexGuard<'_, CrawlState> {
        self.crawl.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether the crawler fetches the exchange sites (`[calendar] crawl = true`).
    pub fn crawls(&self) -> bool {
        self.fetcher.is_some()
    }

    fn now_and_today(&self) -> (i64, NaiveDate) {
        let now = self.clock.now_us();
        (now, local_day(&self.tz, now))
    }

    /// `[calendar]`.
    pub fn config(&self) -> &CalendarConfig {
        &self.cfg
    }

    /// Today in the time zone of `[markets.cna]`.
    pub fn today(&self) -> NaiveDate {
        self.now_and_today().1
    }

    /// Connect the effects of later changes: the market module and the event queue (to the push
    /// hub). Before this, a change replaces the holidays and writes the snapshot files only.
    pub fn attach(&self, cna: Arc<CnaModule>, events: &mpsc::Sender<MarketEvent>) {
        let _ = self.links.set(Links {
            cna,
            events: events.downgrade(),
        });
    }

    /// Whether the rows are loaded (see the module documentation).
    pub fn loaded(&self) -> bool {
        self.lock().load_error.is_none()
    }

    /// The effective calendar served now.
    pub fn snapshot(&self) -> CalendarSnapshot {
        self.lock().snapshot.clone()
    }

    /// The effective calendar for subscribers and queries (see the module documentation,
    /// "Distribution"); `None` while it has no version.
    pub fn served(&self) -> Option<CalendarSnapshot> {
        let inner = self.lock();
        (inner.snapshot.version > 0).then(|| inner.snapshot.clone())
    }

    /// The alerts in force at `now` (`today` is its local day).
    fn alerts_of(&self, inner: &Inner, c: &CrawlState, today: NaiveDate, now: i64) -> Vec<AlertView> {
        alerts::compute(&inner.state, &inner.snapshot, &c.findings, &self.tz, today, now)
    }

    /// The status of `inner` with the crawler's fields: the last run, the next run (with
    /// crawling), the retry and the alerts.
    fn status_of(&self, inner: &Inner, now: i64, today: NaiveDate, scope: StatusScope) -> CalendarStatus {
        let mut s = inner.state.status(&inner.snapshot, today, now, scope);
        let c = self.crawl_lock();
        s.last_run = c.last_run.clone();
        if self.crawls() {
            s.next_run_us = Some(self.due_of(&inner.state, &c, now).0);
            s.retry = c.retry;
        }
        s.alerts = self.alerts_of(inner, &c, today, now);
        if scope == StatusScope::Recent {
            s.alerts.truncate(MAX_STATUS_ALERTS);
        }
        s
    }

    /// The status of the calendar, read now.
    pub fn status(&self, scope: StatusScope) -> CalendarStatus {
        let (now, today) = self.now_and_today();
        let inner = self.lock();
        self.status_of(&inner, now, today, scope)
    }

    /// `GET /admin/calendar`: the status with every year ([`StatusScope::All`]), the newest
    /// requests (`fetches`), whether the rows are loaded (`loaded`, `load_error`) and whether the
    /// crawler fetches (`crawl`).
    pub fn admin_view(&self) -> Value {
        let (now, today) = self.now_and_today();
        let inner = self.lock();
        let status = self.status_of(&inner, now, today, StatusScope::All);
        let mut v = serde_json::to_value(&status).unwrap_or_else(|_| json!({}));
        v["fetches"] = json!(inner.state.fetches().collect::<Vec<_>>());
        v["loaded"] = json!(inner.load_error.is_none());
        v["load_error"] = json!(inner.load_error);
        v["crawl"] = json!(self.crawls());
        v
    }

    /// Gauges for `/metrics`: `calendar_version`, `calendar_year_applied{year}` (last year, this
    /// year, next year and every year with a version), `calendar_next_year_applied`,
    /// `calendar_pending`, `calendar_alerts{level}` (`warn` and `error`).
    pub fn gauges(&self) -> Vec<Gauge> {
        let (now, today) = self.now_and_today();
        let inner = self.lock();
        let y = today.year();
        let mut out = vec![Gauge::new(
            "calendar_version",
            &[],
            i64::try_from(inner.snapshot.version).unwrap_or(i64::MAX),
        )];
        let years: BTreeSet<i32> = (y - 1..=y + 1).chain(inner.state.years()).collect();
        for year in years {
            let label = year.to_string();
            out.push(Gauge::new(
                "calendar_year_applied",
                &[("year", label.as_str())],
                i64::from(inner.state.applied(year).is_some()),
            ));
        }
        out.push(Gauge::new(
            "calendar_next_year_applied",
            &[],
            i64::from(inner.state.applied(y + 1).is_some()),
        ));
        out.push(Gauge::new(
            "calendar_pending",
            &[],
            i64::try_from(inner.state.pending().len()).unwrap_or(i64::MAX),
        ));
        let alerts = self.alerts_of(&inner, &self.crawl_lock(), today, now);
        for level in [LEVEL_WARN, LEVEL_ERROR] {
            let n = alerts.iter().filter(|a| a.level == level).count();
            out.push(Gauge::new(
                "calendar_alerts",
                &[("level", level)],
                i64::try_from(n).unwrap_or(i64::MAX),
            ));
        }
        out
    }

    /// Log every alert in force once a day per level (`quote.calendar: alert …`).
    pub fn log_alerts(&self) {
        let (now, today) = self.now_and_today();
        let inner = self.lock();
        let mut c = self.crawl_lock();
        for a in self.alerts_of(&inner, &c, today, now) {
            let mark = (today, a.level.clone());
            if c.logged.get(&a.event) == Some(&mark) {
                continue;
            }
            let detail = a.detail.replace('"', "'");
            match a.level.as_str() {
                LEVEL_ERROR => error!(
                    "quote.calendar: alert event={} level={} since_us={} detail=\"{detail}\"",
                    a.event, a.level, a.since_us
                ),
                LEVEL_WARN => warn!(
                    "quote.calendar: alert event={} level={} since_us={} detail=\"{detail}\"",
                    a.event, a.level, a.since_us
                ),
                _ => info!(
                    "quote.calendar: alert event={} level={} since_us={} detail=\"{detail}\"",
                    a.event, a.level, a.since_us
                ),
            }
            c.logged.insert(a.event, mark);
        }
    }

    /// Record `revisions` and `overrides` (their `calendar_version` is set here) and apply the
    /// change they make to the effective calendar; returns whether it changed. Refused while the
    /// rows are not loaded.
    pub fn commit(
        &self,
        revisions: Vec<CalendarRevisionRow>,
        overrides: Vec<CalendarOverrideRow>,
        cause: &str,
    ) -> Result<bool, String> {
        self.commit_with(cause, |_, _, _| {
            Ok::<_, std::convert::Infallible>((revisions, overrides, ()))
        })
        .map(|(changed, ())| changed)
        .map_err(|e| match e {
            CommitError::NotLoaded(e) => e,
            CommitError::Refused(never) => match never {},
        })
    }

    /// Build rows from the state with `build(state, today, now_us)` and record them as
    /// [`CalendarService::commit`] does, under one lock; returns whether the effective calendar
    /// changed and what `build` returned besides the rows. Refused while the rows are not loaded.
    pub fn commit_with<T, E>(
        &self,
        cause: &str,
        build: impl FnOnce(
            &CalendarState,
            NaiveDate,
            i64,
        ) -> Result<(Vec<CalendarRevisionRow>, Vec<CalendarOverrideRow>, T), E>,
    ) -> Result<(bool, T), CommitError<E>> {
        let (now, today) = self.now_and_today();
        let mut inner = self.lock();
        if let Some(e) = &inner.load_error {
            return Err(CommitError::NotLoaded(format!(
                "the calendar's rows are not loaded: {e}"
            )));
        }
        let (revisions, overrides, out) = build(&inner.state, today, now).map_err(CommitError::Refused)?;
        let changed = self.record(&mut inner, revisions, overrides, now, today, cause);
        if changed {
            self.publish(&inner, true);
        }
        drop(inner);
        self.wake.notify_one();
        Ok((changed, out))
    }

    /// Record one request of the crawler.
    pub fn record_fetch(&self, row: CalendarFetchRow) {
        self.store.calendar_fetch(row.clone());
        self.lock().state.insert_fetch(row);
    }

    /// Recompute the effective calendar for a new local day; returns whether it changed.
    pub fn refresh(&self) -> bool {
        let (now, today) = self.now_and_today();
        let mut inner = self.lock();
        if inner.load_error.is_some() || inner.day == today {
            return false;
        }
        inner.day = today;
        let fresh = inner
            .state
            .snapshot(today, self.cfg.provisional_new_year, inner.snapshot.version, now);
        if same_calendar(&fresh, &inner.snapshot) {
            return false;
        }
        inner.snapshot = CalendarSnapshot {
            version: inner.snapshot.version + 1,
            as_of_us: now,
            ..fresh
        };
        Self::log_change(&inner.snapshot, "new_day");
        self.publish(&inner, true);
        true
    }

    /// Read the rows when they are not loaded, and serve them (steps 2 to 4 of the start);
    /// `Ok(false)` when they were loaded already, `Err` when they still cannot be read.
    pub async fn reload(&self) -> Result<bool, String> {
        if self.loaded() {
            return Ok(false);
        }
        let rows = self.store.calendar_rows(RECENT_FETCHES).await?;
        if self.loaded() {
            return Ok(false);
        }
        self.install(rows);
        Ok(true)
    }

    /// Run the maintenance task until aborted: every [`MAINTAIN_EVERY`], read the rows when they
    /// are not loaded ([`CalendarService::reload`]), otherwise check for a new day
    /// ([`CalendarService::refresh`]); then log the alerts not logged today
    /// ([`CalendarService::log_alerts`]).
    pub fn spawn(self: Arc<Self>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(MAINTAIN_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                if self.loaded() {
                    self.refresh();
                } else if let Err(e) = self.reload().await {
                    debug!("quote.calendar: rows.unavailable err=\"{}\"", e.replace('"', "'"));
                }
                self.log_alerts();
            }
        })
    }

    /// Take the rows as the state, number the calendar, import the holiday file and serve the
    /// result (steps 2 to 4).
    fn install(&self, rows: CalendarRows) {
        let (now, today) = self.now_and_today();
        let mut inner = self.lock();
        let served = inner.snapshot.clone();
        let (revisions, overrides) = (rows.revisions.len(), rows.overrides.len());
        let state = CalendarState::from_rows(rows);
        let cached = self.cache.load();
        inner.snapshot = base_snapshot(&state, cached.as_ref(), today, self.cfg.provisional_new_year, now);
        inner.state = state;
        inner.day = today;
        inner.load_error = None;
        let imported = bootstrap_rows(&inner.state, &self.fallback, now);
        let years: Vec<i32> = imported.iter().map(|r| r.year).collect();
        if !imported.is_empty() {
            self.record(&mut inner, imported, Vec::new(), now, today, "bootstrap");
        }
        let changed = !same_calendar(&served, &inner.snapshot) || served.version != inner.snapshot.version;
        self.publish(&inner, changed);
        let s = &inner.snapshot;
        info!(
            "quote.calendar: loaded version={} sha256={} years=[{}] holidays={} provisional=[{}] overrides={} rows.revisions={revisions} rows.overrides={overrides} imported=[{}]",
            s.version,
            s.sha256,
            list(&s.years),
            s.holidays.len(),
            list(&s.provisional),
            s.overrides.len(),
            list(&years)
        );
    }

    /// Serve the service's own snapshot file, or the holiday file alone, while the rows cannot be
    /// read.
    fn degrade(&self, reason: &str) {
        let (now, today) = self.now_and_today();
        let mut inner = self.lock();
        let cached = self.cache.load();
        let serving = if cached.is_some() {
            "snapshot_file"
        } else {
            "holiday_file"
        };
        inner.snapshot =
            cached.unwrap_or_else(|| CalendarState::default().snapshot(today, self.cfg.provisional_new_year, 0, now));
        inner.day = today;
        inner.load_error = Some(reason.to_string());
        self.publish(&inner, false);
        warn!(
            "quote.calendar: rows.unavailable err=\"{}\" serving={serving} version={} hint=\"the stored calendar is read again every {} s; nothing is recorded until then\"",
            reason.replace('"', "'"),
            inner.snapshot.version,
            MAINTAIN_EVERY.as_secs()
        );
    }

    /// Add rows to the state and the store; a change of the effective calendar raises the version
    /// (recorded on the rows) and becomes the snapshot. Returns whether it changed.
    fn record(
        &self,
        inner: &mut Inner,
        mut revisions: Vec<CalendarRevisionRow>,
        mut overrides: Vec<CalendarOverrideRow>,
        now_us: i64,
        today: NaiveDate,
        cause: &str,
    ) -> bool {
        let mut next = inner.state.clone();
        for r in &revisions {
            next.insert_revision(r.clone());
        }
        for o in &overrides {
            next.insert_override(o.clone());
        }
        let fresh = next.snapshot(today, self.cfg.provisional_new_year, inner.snapshot.version, now_us);
        let changed = !same_calendar(&fresh, &inner.snapshot);
        let version = if changed { inner.snapshot.version + 1 } else { 0 };
        for r in &mut revisions {
            r.calendar_version = version;
        }
        for o in &mut overrides {
            o.calendar_version = version;
        }
        for r in revisions {
            self.store.calendar_revision(r.clone());
            inner.state.insert_revision(r);
        }
        for o in overrides {
            self.store.calendar_override(o.clone());
            inner.state.insert_override(o);
        }
        inner.day = today;
        if changed {
            inner.snapshot = CalendarSnapshot {
                version,
                as_of_us: now_us,
                ..fresh
            };
            Self::log_change(&inner.snapshot, cause);
        }
        changed
    }

    fn log_change(s: &CalendarSnapshot, cause: &str) {
        info!(
            "quote.calendar: changed version={} sha256={} years=[{}] holidays={} provisional=[{}] overrides={} cause={cause}",
            s.version,
            s.sha256,
            list(&s.years),
            s.holidays.len(),
            list(&s.provisional),
            s.overrides.len()
        );
    }

    /// Serve `inner.snapshot`: replace the market module's holidays, write the snapshot files
    /// (not while the rows are not loaded), and with `notify` hand the module's notices and the
    /// calendar event to the event queue.
    fn publish(&self, inner: &Inner, notify: bool) {
        let snap = &inner.snapshot;
        self.calendar.replace(merge_with_fallback(Some(snap), &self.fallback));
        if inner.load_error.is_none() && self.cache.read().ok().flatten().as_ref() != Some(snap) {
            if let Err(e) = self.cache.store(snap) {
                warn!(
                    "quote.calendar: snapshot.write.failed dir=\"{}\" err=\"{}\"",
                    self.cache.dir().display(),
                    e.to_string().replace('"', "'")
                );
            }
        }
        if !notify {
            return;
        }
        let Some(links) = self.links.get() else {
            return;
        };
        let events = links.cna.calendar_changed();
        let Some(tx) = links.events.upgrade() else {
            return;
        };
        for ev in events
            .into_iter()
            .chain(std::iter::once(MarketEvent::calendar(snap.clone())))
        {
            if let Err(e) = tx.try_send(ev) {
                warn!("quote.calendar: event.dropped version={} err=\"{e}\"", snap.version);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn file(dates: &[NaiveDate]) -> HolidayCalendar {
        let mut f = HolidayCalendar::new();
        for x in dates {
            f.add_holiday(Market::CnA, *x);
        }
        f
    }

    #[test]
    fn the_holiday_file_import_takes_each_year_without_an_applied_version() {
        // 2026-01-03 and 2028-01-01 are Saturdays.
        let f = file(&[d(2026, 1, 1), d(2026, 1, 3), d(2027, 1, 1), d(2028, 1, 1)]);
        let mut state = CalendarState::default();
        let rejected = CalendarRevisionRow {
            status: RevisionStatus::Rejected.as_str().into(),
            ..bootstrap_rows(&state, &file(&[d(2027, 1, 1)]), 1).remove(0)
        };
        state.insert_revision(rejected);
        let rows = bootstrap_rows(&state, &f, 7);
        let got: Vec<(i32, u32, Vec<NaiveDate>)> =
            rows.iter().map(|r| (r.year, r.revision, r.holidays.clone())).collect();
        assert_eq!(
            got,
            vec![(2026, 1, vec![d(2026, 1, 1)]), (2027, 2, vec![d(2027, 1, 1)])],
            "weekends dropped; a year without a weekday skipped; the next number"
        );
        let r = &rows[0];
        assert_eq!(
            (
                r.status.as_str(),
                r.source.as_str(),
                r.reason.as_str(),
                r.decided_by.as_str(),
                r.cross_check.as_str()
            ),
            ("applied", "file", "bootstrap", "auto", "skipped")
        );
        assert_eq!(
            (r.created_us, r.decided_us, r.calendar_version, r.diff.added.clone()),
            (7, 7, 0, vec![d(2026, 1, 1)])
        );
        assert_eq!(r.content_sha256, sha256_of(&[d(2026, 1, 1)], &[]));
        // Imported once: the years now have an applied version.
        for r in rows {
            state.insert_revision(r);
        }
        assert!(bootstrap_rows(&state, &f, 8).is_empty());
        assert!(
            bootstrap_rows(&CalendarState::default(), &HolidayCalendar::new(), 9).is_empty(),
            "no holiday file"
        );
    }

    #[test]
    fn the_start_version_comes_from_the_rows_or_the_snapshot_file() {
        let today = d(2026, 11, 9);
        let mut state = CalendarState::default();
        for mut r in bootstrap_rows(&state, &file(&[d(2026, 1, 1)]), 100) {
            r.calendar_version = 3;
            state.insert_revision(r);
        }
        let from_rows = base_snapshot(&state, None, today, true, 999);
        assert_eq!(
            (from_rows.version, from_rows.as_of_us, from_rows.years.clone()),
            (3, 100, vec![2026])
        );
        let same = CalendarSnapshot {
            version: 5,
            as_of_us: 500,
            ..from_rows.clone()
        };
        assert_eq!(
            base_snapshot(&state, Some(&same), today, true, 999),
            same,
            "the snapshot file's version"
        );
        let other = CalendarSnapshot {
            version: 5,
            as_of_us: 500,
            ..base_snapshot(&state, None, today, false, 1)
        };
        let raised = base_snapshot(&state, Some(&other), today, true, 999);
        assert_eq!(
            (raised.version, raised.as_of_us, raised.provisional.clone()),
            (6, 999, vec![d(2027, 1, 1)]),
            "a different calendar: one more"
        );
        let older = CalendarSnapshot { version: 2, ..other };
        assert_eq!(
            base_snapshot(&state, Some(&older), today, true, 999),
            from_rows,
            "an older snapshot file is ignored"
        );
        let empty = base_snapshot(&CalendarState::default(), None, today, true, 999);
        assert_eq!(
            (empty.version, empty.as_of_us, empty.provisional.clone()),
            (0, 999, vec![d(2026, 1, 1), d(2027, 1, 1)])
        );
    }
}
