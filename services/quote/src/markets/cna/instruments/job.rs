//! [`InstrumentJob`]: when the instrument master is fetched ([`next`], pure) and one attempt
//! from the sources to the published version ([`InstrumentJob::fetch_now`] and the schedule).
//!
//! # Schedule (local time of `[markets.cna] timezone`)
//!
//! | When | What |
//! |---|---|
//! | the day starts (and at startup) | the day's header: `pending` on a trading day, `non_trading` otherwise (an existing header is kept); a ready or failed header of the day is taken over |
//! | `fetch_at` on a trading day, or at once when the service starts later without a version | the first version: pre-open before the opening auction (computed limits unless the source already serves the new day), the source's values afterwards (`confirmed` from `confirm_at` on) |
//! | after a failed attempt | again after `retry_minutes` (1, 2, 4, 8, 15, then every 15 minutes) |
//! | `confirm_at` with a version that is not confirmed | the confirmation with the primary source's values (never the fallback) |
//! | `deadline` | no more attempts: a day without a version turns `failed` (the newest ready day stays in use), a confirmation that never succeeded leaves the pre-open version |
//! | a day that does not trade | nothing until the next day |
//! | `industries_at` on a trading day, with a source of the industries | the industries are read when they were not read since the service started or `industries_days` days ago; a reading that fails waits for the next trading day |
//!
//! # One attempt
//!
//! 1. Count the attempt on the day's header (`attempts`, `started_us`).
//! 2. Collect every board from the primary source; when its breaker opens (or is open) a
//!    pre-open attempt collects from the fallback instead.
//! 3. Read the day's ex-dividend list (a failure is logged; the version goes on without it).
//! 4. Normalize ([`super::normalize`]) and check: at least `min_rows` rows, every board, limits
//!    around their base; a failed check fails the attempt. A row count far from the previous
//!    ready day's (`max_change_pct`) is logged and counted only.
//! 5. Give every row its industry (below).
//! 6. Count the differences against the day's current version (`mismatch`), publish in one
//!    transaction, delete what is older than the newest `keep_days` ready days, push
//!    `MarketEvent::Instruments` to the subscribers that declared `instruments`.
//!
//! A failed attempt records its error on the header. One attempt runs at a time; a manual fetch
//! waits for a scheduled one in progress.
//!
//! # Industries
//!
//! The lists of the master name an industry or not, depending on the source that answered, so a
//! version never loses what an earlier one knew: a row without an industry takes the one of the
//! newest ready version. With a source of the industries ([`IndustrySource`]) its classification is
//! the one that counts, whatever the list says, so that one master never mixes two; the list's own
//! stands in only for a code the classification does not have.
//!
//! The industries are read apart from the attempts, after `deadline`: some 170 requests at the pace
//! of `min_interval_ms`, which would delay a pre-open version by minutes. A reading that covers less
//! than [`MIN_COVER_PCT`] percent of the newest ready version is not taken. One that changes an
//! industry of that version publishes it again as its next revision, all else as it was, and every
//! later version has the industries from the start.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use chrono_tz::Tz;
use kunlun_common::instrument::{day_number, DayStatus, InstrumentPhase, InstrumentsHead, INSTRUMENT_MARKET};
use kunlun_common::quote::sub::MarketEvent;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use super::normalize::{self, Context, Skipped};
use super::source::{
    collect, collect_industries, ExdivRow, ExdivSource, IndustrySource, JitterFn, Pacer, PageSource, Recorder,
};
use crate::calendar::schedule::{local_time, utc_us};
use crate::config::InstrumentsConfig;
use crate::core::clock::Clock;
use crate::markets::cna::breaker::{Breaker, BreakerState};
use crate::markets::cna::calendar::CnaCalendar;
use crate::metrics::{Gauge, QuoteMetrics};
use crate::store::instruments::{DayRow, InstrumentRecord, Publication};
use crate::store::Store;

/// Least share (percent) of the newest ready version's rows a reading of the industries covers.
pub const MIN_COVER_PCT: usize = 80;
/// Headers shown by the administration view besides the kept days.
const VIEW_EXTRA_DAYS: usize = 7;

/// What the job knows about the current day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayState {
    /// The day (local).
    pub day: NaiveDate,
    /// Whether the market trades that day.
    pub trading: bool,
    /// The day's published revision and its phase.
    pub ready: Option<(u32, InstrumentPhase)>,
    /// Failed attempts of the pending step (the first version, then the confirmation).
    pub failures: u32,
    /// When the pending step is tried again.
    pub next_try: Option<NaiveDateTime>,
    /// The confirmation is done (or a manual fetch took its place).
    pub confirm_done: bool,
    /// The first version gave up (the day is `failed`).
    pub gave_up: bool,
    /// The confirmation gave up.
    pub confirm_gave_up: bool,
}

impl DayState {
    /// A day without any attempt.
    pub fn new(day: NaiveDate, trading: bool) -> Self {
        Self {
            day,
            trading,
            ready: None,
            failures: 0,
            next_try: None,
            confirm_done: false,
            gave_up: false,
            confirm_gave_up: false,
        }
    }
}

/// The next thing to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Nothing until this local time.
    Sleep(NaiveDateTime),
    /// An attempt now; `confirm` takes the source's values from the primary alone.
    Fetch {
        /// A confirmation (or a first version from `confirm_at` on).
        confirm: bool,
    },
    /// The deadline passed: give up the pending step.
    GiveUp {
        /// The confirmation (else the first version).
        confirm: bool,
    },
}

/// What to do at local time `now` of `st.day` (see the module documentation).
pub fn next(st: &DayState, now: NaiveDateTime, cfg: &InstrumentsConfig) -> Next {
    let midnight = st.day.succ_opt().unwrap_or(st.day).and_time(NaiveTime::MIN);
    let at = |t: NaiveTime| st.day.and_time(t);
    if !st.trading {
        return Next::Sleep(midnight);
    }
    if now < at(cfg.fetch_at) {
        return Next::Sleep(at(cfg.fetch_at));
    }
    let deadline = at(cfg.deadline);
    let retry = |confirm: bool| match st.next_try {
        Some(n) if now < n => Next::Sleep(n.min(deadline)),
        _ => Next::Fetch { confirm },
    };
    match st.ready {
        None if st.gave_up => Next::Sleep(midnight),
        None if now >= deadline => Next::GiveUp { confirm: false },
        None => retry(cfg.confirm_at.is_some_and(|c| now >= at(c))),
        Some((_, phase)) => {
            let Some(confirm_at) = cfg.confirm_at else {
                return Next::Sleep(midnight);
            };
            if phase == InstrumentPhase::Confirmed || st.confirm_done || st.confirm_gave_up {
                return Next::Sleep(midnight);
            }
            if now < at(confirm_at) {
                return Next::Sleep(at(confirm_at));
            }
            if now >= deadline {
                return Next::GiveUp { confirm: true };
            }
            retry(true)
        }
    }
}

/// When the industries are read on the day `st`: at `industries_at` of a trading day, unless they
/// were `read` less than `industries_days` days ago or the day was `tried` already. `None` when not
/// on this day.
pub fn industries_due(
    st: &DayState,
    read: Option<NaiveDate>,
    tried: Option<NaiveDate>,
    cfg: &InstrumentsConfig,
) -> Option<NaiveDateTime> {
    let fresh = read.is_some_and(|d| (st.day - d).num_days() < i64::from(cfg.industries_days));
    if !st.trading || fresh || tried == Some(st.day) {
        return None;
    }
    Some(st.day.and_time(cfg.industries_at))
}

/// Gives every row of `records` its industry: the one `known` has for its code or its own, whichever
/// counts first (`known_first`), and the other when there is none. Returns how many rows changed.
pub fn put_industries(records: &mut [InstrumentRecord], known: &BTreeMap<String, String>, known_first: bool) -> usize {
    let mut changed = 0;
    for r in records {
        let row = &mut r.row;
        let found = known.get(&row.symbol);
        let next = match (&row.industry, found) {
            (Some(own), Some(_)) if !known_first => Some(own.clone()),
            (own, found) => found.cloned().or_else(|| own.clone()),
        };
        if next != row.industry {
            row.industry = next;
            changed += 1;
        }
    }
    changed
}

/// What a reading of the industries brought.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndustriesReport {
    /// Source.
    pub source: String,
    /// Codes with an industry.
    pub codes: usize,
    /// The day whose version they were put into; `None` without a ready day.
    pub trading_day: Option<u32>,
    /// The revision published for it; `None` when nothing changed.
    pub rev: Option<u32>,
    /// Rows whose industry changed.
    pub changed: usize,
}

/// What an attempt published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Published {
    /// Trading day.
    pub trading_day: u32,
    /// Revision.
    pub rev: u32,
    /// Phase.
    pub phase: InstrumentPhase,
    /// Rows.
    pub rows: u32,
    /// Source of the rows.
    pub source: String,
    /// The fallback took the primary's place.
    pub fallback: bool,
    /// Rows whose limits kunlun computed.
    pub limit_computed: u32,
    /// Differences against the version it replaced.
    pub mismatch: u32,
    /// The pre-open list already was the source's list of the new day.
    pub rolled: bool,
    /// Ex-dividend entries of the day; `None` when the list could not be read.
    pub exdiv: Option<usize>,
    /// Rows dropped as delisted.
    pub delisted: u32,
    /// Rows dropped as malformed or repeated.
    pub dropped: u32,
    /// Rows deleted by the retention.
    pub retained_rows: u64,
}

/// The last attempt, for the administration view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttemptReport {
    /// Trading day.
    pub trading_day: u32,
    /// `preopen`, `confirm` or `manual`.
    pub kind: &'static str,
    /// Start (UTC microseconds).
    pub started_us: i64,
    /// End.
    pub finished_us: i64,
    /// What was published.
    pub published: Option<Published>,
    /// Why it failed.
    pub error: Option<String>,
}

/// Why a manual fetch was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchRefused {
    /// Today does not trade and `force` was not given.
    NotTradingDay(u32),
    /// The attempt failed.
    Failed(String),
}

/// Everything the job is built from.
pub struct JobParts {
    /// `[markets.cna.instruments]`.
    pub cfg: InstrumentsConfig,
    /// Time zone of the market.
    pub tz: Tz,
    /// Start of the first session (the opening auction): from then on the sources serve the day.
    pub opening: NaiveTime,
    /// Trading days.
    pub calendar: CnaCalendar,
    /// The store.
    pub store: Store,
    /// Wall clock.
    pub clock: Clock,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
    /// The event queue of the push hub; `None` pushes nothing.
    pub events: Option<mpsc::Sender<MarketEvent>>,
    /// Primary source.
    pub primary: Arc<dyn PageSource>,
    /// Fallback of pre-open attempts.
    pub fallback: Option<Arc<dyn PageSource>>,
    /// Ex-dividend list.
    pub exdiv: Option<Arc<dyn ExdivSource>>,
    /// Industries of the shares.
    pub industries: Option<Arc<dyn IndustrySource>>,
    /// Jitter of the request pace.
    pub jitter: JitterFn,
}

struct JobState {
    day: Option<DayState>,
    head: Option<DayRow>,
    last: Option<AttemptReport>,
    next_us: Option<i64>,
    last_error: Option<String>,
    /// The industries read last; `None` before the first reading of this run
    industries: Option<Arc<BTreeMap<String, String>>>,
    industries_read: Option<NaiveDate>,
    industries_tried: Option<NaiveDate>,
    industries_last: Option<Result<IndustriesReport, String>>,
}

/// The daily instrument master of A-shares.
pub struct InstrumentJob {
    cfg: InstrumentsConfig,
    tz: Tz,
    opening: NaiveTime,
    calendar: CnaCalendar,
    store: Store,
    clock: Clock,
    metrics: Arc<QuoteMetrics>,
    events: Option<mpsc::Sender<MarketEvent>>,
    primary: Arc<dyn PageSource>,
    fallback: Option<Arc<dyn PageSource>>,
    exdiv: Option<Arc<dyn ExdivSource>>,
    industries: Option<Arc<dyn IndustrySource>>,
    pacer: Pacer,
    breaker: Mutex<Breaker>,
    state: Mutex<JobState>,
    run: tokio::sync::Mutex<()>,
    wake: Notify,
}

impl InstrumentJob {
    /// The job of `parts`; nothing runs until [`InstrumentJob::spawn`] or a call.
    pub fn new(parts: JobParts) -> Arc<Self> {
        let breaker = Breaker::new(&parts.cfg.breaker.breaker_config());
        Arc::new(Self {
            pacer: Pacer::new(parts.cfg.min_interval_ms, parts.cfg.jitter_pct, parts.jitter.clone()),
            cfg: parts.cfg,
            tz: parts.tz,
            opening: parts.opening,
            calendar: parts.calendar,
            store: parts.store,
            clock: parts.clock,
            metrics: parts.metrics,
            events: parts.events,
            primary: parts.primary,
            fallback: parts.fallback,
            exdiv: parts.exdiv,
            industries: parts.industries,
            breaker: Mutex::new(breaker),
            state: Mutex::new(JobState {
                day: None,
                head: None,
                last: None,
                next_us: None,
                last_error: None,
                industries: None,
                industries_read: None,
                industries_tried: None,
                industries_last: None,
            }),
            run: tokio::sync::Mutex::new(()),
            wake: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn breaker(&self) -> MutexGuard<'_, Breaker> {
        self.breaker.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The configuration.
    pub fn cfg(&self) -> &InstrumentsConfig {
        &self.cfg
    }

    /// Local time of `us`.
    pub fn local(&self, us: i64) -> NaiveDateTime {
        local_time(&self.tz, us)
    }

    /// Today (local).
    pub fn today(&self) -> NaiveDate {
        self.local(self.clock.now_us()).date()
    }

    /// The state of the current day; `None` before the first [`InstrumentJob::poll`].
    pub fn day_state(&self) -> Option<DayState> {
        self.lock().day.clone()
    }

    /// The last attempt.
    pub fn last_attempt(&self) -> Option<AttemptReport> {
        self.lock().last.clone()
    }

    /// Start `day`: write its header unless it has one, and take over a version or a failure
    /// the store already has for it.
    pub async fn start_day(&self, day: NaiveDate) {
        let trading = self.calendar.is_trading_day(day);
        let d = day_number(day);
        let status = if trading {
            DayStatus::Pending
        } else {
            DayStatus::NonTrading
        };
        let now = self.clock.now_us();
        let mut st = DayState::new(day, trading);
        match self.store.instrument_day_start(INSTRUMENT_MARKET, d, status, now).await {
            Ok(true) => info!("quote.instruments: day.start day={d} status={status}"),
            Ok(false) => {}
            Err(e) => warn!(
                "quote.instruments: day.start.failed day={d} err=\"{}\" hint=\"the first attempt writes the header\"",
                e.replace('"', "'")
            ),
        }
        let head = match self.store.instrument_day(INSTRUMENT_MARKET, d).await {
            Ok(h) => h,
            Err(e) => {
                warn!(
                    "quote.instruments: day.read.failed day={d} err=\"{}\"",
                    e.replace('"', "'")
                );
                None
            }
        };
        if let Some(h) = &head {
            match h.status {
                DayStatus::Ready => {
                    st.ready = h.phase.map(|p| (h.rev, p));
                    st.confirm_done = h.phase == Some(InstrumentPhase::Confirmed);
                }
                DayStatus::Failed => st.gave_up = true,
                DayStatus::Pending | DayStatus::NonTrading => {}
            }
        }
        let mut g = self.lock();
        g.day = Some(st);
        g.head = head;
        g.last_error = None;
    }

    /// Do what is due now and return when to look again (UTC microseconds): the day start, an
    /// attempt, giving up at the deadline, or reading the industries.
    pub async fn poll(&self) -> i64 {
        let now = self.clock.now_us();
        let local = self.local(now);
        let current = self.lock().day.as_ref().map(|s| s.day);
        if current != Some(local.date()) {
            self.start_day(local.date()).await;
        }
        let (st, due) = {
            let g = self.lock();
            let Some(st) = g.day.clone() else {
                return now;
            };
            let due = self
                .industries
                .as_ref()
                .and_then(|_| industries_due(&st, g.industries_read, g.industries_tried, &self.cfg));
            (st, due)
        };
        match next(&st, local, &self.cfg) {
            Next::Sleep(_) if due.is_some_and(|t| local >= t) => {
                self.lock().industries_tried = Some(st.day);
                let _ = self.read_industries().await;
                self.clock.now_us()
            }
            Next::Sleep(at) => {
                let at = due.map_or(at, |t| t.min(at));
                let at_us = utc_us(&self.tz, at);
                self.lock().next_us = Some(at_us);
                at_us
            }
            Next::Fetch { confirm } => {
                self.scheduled(st.day, confirm).await;
                self.clock.now_us()
            }
            Next::GiveUp { confirm } => {
                self.give_up(st.day, confirm).await;
                self.clock.now_us()
            }
        }
    }

    async fn scheduled(&self, day: NaiveDate, confirm: bool) {
        let kind = if confirm { "confirm" } else { "preopen" };
        let result = self.attempt(day, confirm, false, kind).await;
        let now = self.local(self.clock.now_us());
        let mut g = self.lock();
        let Some(st) = g.day.as_mut().filter(|s| s.day == day) else {
            return;
        };
        match result {
            Ok(p) => {
                st.ready = Some((p.rev, p.phase));
                st.failures = 0;
                st.next_try = None;
                st.confirm_done |= confirm;
            }
            Err(e) => {
                st.failures += 1;
                let wait = self.cfg.retry_after_min(st.failures);
                st.next_try = Some(now + chrono::Duration::minutes(i64::from(wait)));
                g.last_error = Some(e);
            }
        }
    }

    async fn give_up(&self, day: NaiveDate, confirm: bool) {
        let d = day_number(day);
        let last = self
            .lock()
            .last_error
            .clone()
            .unwrap_or_else(|| "no attempt succeeded".into());
        let what = if confirm { "confirmation" } else { "fetch" };
        let text = format!("{what} gave up at {}: {last}", self.cfg.deadline.format("%H:%M"));
        if let Err(e) = self
            .store
            .instrument_failure(INSTRUMENT_MARKET, d, &text, !confirm, self.clock.now_us())
            .await
        {
            warn!(
                "quote.instruments: give_up.write.failed day={d} err=\"{}\"",
                e.replace('"', "'")
            );
        }
        self.metrics
            .instrument_gave_up
            .inc(&[("step", if confirm { "confirm" } else { "preopen" })]);
        warn!(
            "quote.instruments: gave_up day={d} step={} err=\"{}\" hint=\"{}\"",
            if confirm { "confirm" } else { "preopen" },
            last.replace('"', "'"),
            if confirm {
                "the pre-open version stays in use"
            } else {
                "the newest ready day stays in use; POST /admin/instruments/fetch fetches by hand"
            }
        );
        let head = self.store.instrument_day(INSTRUMENT_MARKET, d).await.ok().flatten();
        let mut g = self.lock();
        if let Some(st) = g.day.as_mut().filter(|s| s.day == day) {
            if confirm {
                st.confirm_gave_up = true;
            } else {
                st.gave_up = true;
            }
        }
        if head.is_some() {
            g.head = head;
        }
    }

    /// Fetch now by hand (`phase=preopen|confirm`): today's version with the phase `manual`. A
    /// day that does not trade needs `force`. Waits for an attempt in progress.
    pub async fn fetch_now(&self, confirm: bool, force: bool) -> Result<Published, FetchRefused> {
        let day = self.today();
        if self.lock().day.as_ref().map(|s| s.day) != Some(day) {
            self.start_day(day).await;
        }
        if !force && !self.calendar.is_trading_day(day) {
            return Err(FetchRefused::NotTradingDay(day_number(day)));
        }
        let result = self.attempt(day, confirm, true, "manual").await;
        if let Ok(p) = &result {
            let mut g = self.lock();
            if let Some(st) = g.day.as_mut().filter(|s| s.day == day) {
                st.ready = Some((p.rev, p.phase));
                st.gave_up = false;
                st.failures = 0;
                st.next_try = None;
                st.confirm_done |= confirm;
            }
        }
        self.wake.notify_one();
        result.map_err(FetchRefused::Failed)
    }

    /// Reads the industries now and puts them into the newest ready version (see the module
    /// documentation). An error names why nothing was taken; the log says the same.
    pub async fn read_industries(&self) -> Result<IndustriesReport, String> {
        let Some(src) = self.industries.clone() else {
            return Err("industries = \"none\": there is no source of the industries".into());
        };
        let started = self.clock.now_us();
        info!("quote.instruments: industries.start source={}", src.name());
        let result = self.read_industries_from(&*src).await;
        let ms = (self.clock.now_us() - started) / 1_000;
        match &result {
            Ok(r) => info!(
                "quote.instruments: industries.read source={} codes={} day={} rev={} changed={} e.ms={ms}",
                r.source,
                r.codes,
                r.trading_day.map_or_else(|| "-".to_string(), |d| d.to_string()),
                r.rev.map_or_else(|| "-".to_string(), |v| v.to_string()),
                r.changed
            ),
            Err(e) => warn!(
                "quote.instruments: industries.failed source={} err=\"{}\" e.ms={ms} hint=\"the industries known stay in use\"",
                src.name(),
                e.replace('"', "'")
            ),
        }
        let name = if result.is_ok() { "read" } else { "failed" };
        self.metrics
            .instrument_industries
            .inc(&[("source", src.name()), ("result", name)]);
        self.lock().industries_last = Some(result.clone());
        result
    }

    async fn read_industries_from(&self, src: &dyn IndustrySource) -> Result<IndustriesReport, String> {
        let rec = Recorder {
            store: Some(self.store.clone()),
            metrics: self.metrics.clone(),
            clock: self.clock.clone(),
        };
        let mut breaker = Breaker::new(&self.cfg.breaker.breaker_config());
        let found = collect_industries(src, &mut breaker, &self.pacer, &rec)
            .await
            .map_err(|e| e.reason().to_string())?;
        // From here on no attempt publishes in between.
        let _one = self.run.lock().await;
        let mut report = IndustriesReport {
            source: src.name().to_string(),
            codes: found.len(),
            trading_day: None,
            rev: None,
            changed: 0,
        };
        let head = self.newest_ready().await?;
        let mut rows = match &head {
            Some(h) => {
                self.store
                    .instrument_rows(h.trading_day, Some(h.rev), "", usize::MAX)
                    .await?
            }
            None => Vec::new(),
        };
        let covered = rows.iter().filter(|r| found.contains_key(&r.row.symbol)).count();
        if found.is_empty() || covered * 100 < rows.len() * MIN_COVER_PCT {
            return Err(format!(
                "{} codes cover {covered} of {} rows; at least {MIN_COVER_PCT} % are required",
                found.len(),
                rows.len()
            ));
        }
        report.changed = put_industries(&mut rows, &found, true);
        {
            let mut g = self.lock();
            g.industries = Some(Arc::new(found));
            g.industries_read = Some(self.today());
        }
        let Some(head) = head else {
            return Ok(report);
        };
        report.trading_day = Some(head.trading_day);
        let (Some(phase), true) = (head.phase, report.changed > 0) else {
            return Ok(report);
        };
        let publication = Publication {
            market: INSTRUMENT_MARKET,
            trading_day: head.trading_day,
            phase,
            source: head.source.clone().unwrap_or_default(),
            rows,
            mismatch: head.mismatch_count,
            at_us: self.clock.now_us(),
        };
        let header = self.store.instrument_publish(&publication).await?;
        report.rev = Some(header.rev);
        {
            let mut g = self.lock();
            if let Some(st) = g
                .day
                .as_mut()
                .filter(|s| day_number(s.day) == header.trading_day && s.ready.is_some())
            {
                st.ready = Some((header.rev, phase));
                g.head = Some(header.clone());
            }
        }
        self.push(&header);
        Ok(report)
    }

    /// The header of the newest ready day.
    async fn newest_ready(&self) -> Result<Option<DayRow>, String> {
        let heads = self.heads().await?;
        Ok(heads.into_iter().find(|h| h.status == DayStatus::Ready))
    }

    /// The newest headers, newest first.
    async fn heads(&self) -> Result<Vec<DayRow>, String> {
        let kept = usize::try_from(self.cfg.keep_days).unwrap_or(3);
        self.store
            .instrument_days(INSTRUMENT_MARKET, kept + VIEW_EXTRA_DAYS)
            .await
    }

    /// The industries known before a version is published: those read last, else those of the
    /// newest ready version among `heads`.
    async fn known_industries(&self, heads: &[DayRow]) -> Result<Arc<BTreeMap<String, String>>, String> {
        if let Some(known) = self.lock().industries.clone() {
            return Ok(known);
        }
        let Some(h) = heads.iter().find(|h| h.status == DayStatus::Ready) else {
            return Ok(Arc::default());
        };
        let rows = self
            .store
            .instrument_rows(h.trading_day, Some(h.rev), "", usize::MAX)
            .await?;
        let named = rows.into_iter().filter_map(|r| Some((r.row.symbol, r.row.industry?)));
        Ok(Arc::new(named.collect()))
    }

    async fn exdiv_of(&self, day: NaiveDate, rec: &Recorder) -> Option<BTreeMap<String, ExdivRow>> {
        let src = self.exdiv.as_ref()?;
        self.pacer.wait().await;
        let started = self.clock.now_us();
        match src.day(day).await {
            Ok(rows) => {
                let elapsed = u32::try_from((self.clock.now_us() - started).max(0) / 1_000).unwrap_or(u32::MAX);
                rec.row(src.name(), "exdiv", started, "ok", 200, elapsed, rows.len(), None);
                info!(
                    "quote.instruments: exdiv day={} source={} rows={}",
                    day_number(day),
                    src.name(),
                    rows.len()
                );
                Some(rows.into_iter().map(|r| (r.symbol.clone(), r)).collect())
            }
            Err(e) => {
                rec.row(src.name(), "exdiv", started, "anomaly", 0, 0, 0, Some(e.clone()));
                warn!("quote.instruments: exdiv.failed day={} source={} err=\"{}\" hint=\"limits computed today are not corrected for ex-dates\"", day_number(day), src.name(), e.replace('"', "'"));
                None
            }
        }
    }

    async fn attempt(
        &self,
        day: NaiveDate,
        confirm: bool,
        manual: bool,
        kind: &'static str,
    ) -> Result<Published, String> {
        let _one = self.run.lock().await;
        let started = self.clock.now_us();
        let d = day_number(day);
        info!("quote.instruments: start day={d} kind={kind} confirm={confirm}");
        let result = self.attempt_inner(day, confirm, manual, started).await;
        let finished = self.clock.now_us();
        match &result {
            Ok(p) => {
                self.metrics
                    .instrument_fetch
                    .inc(&[("source", p.source.as_str()), ("result", "published")]);
                info!(
                    "quote.instruments: published day={d} rev={} phase={} rows={} source={} fallback={} computed={} mismatch={} rolled={} exdiv={} delisted={} dropped={} e.ms={}",
                    p.rev,
                    p.phase,
                    p.rows,
                    p.source,
                    p.fallback,
                    p.limit_computed,
                    p.mismatch,
                    p.rolled,
                    p.exdiv.map_or_else(|| "failed".to_string(), |n| n.to_string()),
                    p.delisted,
                    p.dropped,
                    (finished - started) / 1_000
                );
                if p.mismatch > 0 {
                    warn!("quote.instruments: mismatch day={d} rev={} count={} hint=\"the confirmation differs from the version it replaced\"", p.rev, p.mismatch);
                }
            }
            Err(e) => {
                self.metrics
                    .instrument_fetch
                    .inc(&[("source", self.primary.name()), ("result", "failed")]);
                warn!(
                    "quote.instruments: failed day={d} kind={kind} err=\"{}\"",
                    e.replace('"', "'")
                );
                if let Err(w) = self
                    .store
                    .instrument_failure(INSTRUMENT_MARKET, d, e, false, finished)
                    .await
                {
                    warn!(
                        "quote.instruments: failure.write.failed day={d} err=\"{}\"",
                        w.replace('"', "'")
                    );
                }
            }
        }
        let head = self.store.instrument_day(INSTRUMENT_MARKET, d).await.ok().flatten();
        let mut g = self.lock();
        if head.is_some() && g.day.as_ref().is_some_and(|s| s.day == day) {
            g.head = head;
        }
        if let Err(e) = &result {
            g.last_error = Some(e.clone());
        }
        g.last = Some(AttemptReport {
            trading_day: d,
            kind,
            started_us: started,
            finished_us: finished,
            published: result.as_ref().ok().cloned(),
            error: result.as_ref().err().cloned(),
        });
        result
    }

    async fn attempt_inner(
        &self,
        day: NaiveDate,
        confirm: bool,
        manual: bool,
        started: i64,
    ) -> Result<Published, String> {
        let d = day_number(day);
        self.store.instrument_attempt(INSTRUMENT_MARKET, d, started).await?;
        let local = self.local(started);
        let after_open = local.date() > day || (local.date() == day && local.time() >= self.opening);
        let rec = Recorder {
            store: Some(self.store.clone()),
            metrics: self.metrics.clone(),
            clock: self.clock.clone(),
        };
        let mut breaker = self.breaker().clone();
        let primary = collect(&*self.primary, &self.cfg.boards, &mut breaker, &self.pacer, &rec).await;
        *self.breaker() = breaker;
        let (raw, source, fallback) = match primary {
            Ok(rows) => (rows, self.primary.name(), false),
            Err(e) => match (&self.fallback, confirm) {
                (Some(fb), false) => {
                    warn!(
                        "quote.instruments: fallback day={d} from={} to={} reason=\"{}\"",
                        self.primary.name(),
                        fb.name(),
                        e.reason().replace('"', "'")
                    );
                    self.metrics.instrument_fallback.inc(&[("to", fb.name())]);
                    let mut fb_breaker = Breaker::new(&self.cfg.breaker.breaker_config());
                    match collect(&**fb, &self.cfg.boards, &mut fb_breaker, &self.pacer, &rec).await {
                        Ok(rows) => (rows, fb.name(), true),
                        Err(e2) => {
                            return Err(format!("{}; fallback: {}", e.reason(), e2.reason()));
                        }
                    }
                }
                _ => {
                    return Err(e.reason().to_string());
                }
            },
        };
        let exdiv = self.exdiv_of(day, &rec).await;
        let empty = BTreeMap::new();
        let rolled = !confirm && !after_open && normalize::rolled(&raw, self.cfg.rolled_cleared_pct);
        let use_source = confirm || after_open || rolled;
        let mut normalized = {
            let calendar = self.calendar.clone();
            let is_trading = move |x: NaiveDate| calendar.is_trading_day(x);
            let ctx = Context {
                day,
                use_source,
                source,
                limits: &self.cfg.limits,
                suspended_codes: &self.cfg.suspended_codes,
                exdiv: exdiv.as_ref().unwrap_or(&empty),
                is_trading_day: &is_trading,
            };
            normalize::normalize(raw, &ctx)
        };
        log_skipped(d, &normalized.skipped);
        normalize::validate(&normalized.records, &self.cfg.boards, self.cfg.min_rows)?;
        let n = u32::try_from(normalized.records.len()).unwrap_or(u32::MAX);
        let heads = self.heads().await?;
        let known = self.known_industries(&heads).await?;
        put_industries(&mut normalized.records, &known, self.industries.is_some());
        if let Some(prev) = heads.iter().find(|h| h.status == DayStatus::Ready && h.trading_day < d) {
            let diff = u64::from(n.abs_diff(prev.row_count));
            if diff * 100 > u64::from(self.cfg.max_change_pct) * u64::from(prev.row_count.max(1)) {
                QuoteMetrics::inc(&self.metrics.instrument_row_change);
                warn!("quote.instruments: rows.changed day={d} rows={n} previous.day={} previous.rows={} max_change_pct={} hint=\"published anyway\"", prev.trading_day, prev.row_count, self.cfg.max_change_pct);
            }
        }
        let mismatch = match heads
            .iter()
            .find(|h| h.trading_day == d && h.status == DayStatus::Ready)
        {
            Some(cur) => {
                let old = self.store.instrument_rows(d, Some(cur.rev), "", usize::MAX).await?;
                normalize::mismatch(&old, &normalized.records)
            }
            None => 0,
        };
        let phase = if manual {
            InstrumentPhase::Manual
        } else if confirm {
            InstrumentPhase::Confirmed
        } else {
            InstrumentPhase::Preopen
        };
        let publication = Publication {
            market: INSTRUMENT_MARKET,
            trading_day: d,
            phase,
            source: source.to_string(),
            rows: normalized.records,
            mismatch,
            at_us: self.clock.now_us(),
        };
        let header = self.store.instrument_publish(&publication).await?;
        let retained = match self
            .store
            .instrument_retain(INSTRUMENT_MARKET, self.cfg.keep_days)
            .await
        {
            Ok(r) => {
                if r.rows + r.days > 0 {
                    info!(
                        "quote.instruments: retained kept_from={} rows.deleted={} days.deleted={}",
                        r.kept_from.unwrap_or(0),
                        r.rows,
                        r.days
                    );
                }
                r.rows
            }
            Err(e) => {
                warn!("quote.instruments: retain.failed err=\"{}\"", e.replace('"', "'"));
                0
            }
        };
        self.push(&header);
        Ok(Published {
            trading_day: d,
            rev: header.rev,
            phase,
            rows: header.row_count,
            source: source.to_string(),
            fallback,
            limit_computed: header.limit_computed,
            mismatch,
            rolled,
            exdiv: exdiv.map(|m| m.len()),
            delisted: normalized.skipped.delisted,
            dropped: normalized.skipped.malformed + normalized.skipped.duplicate,
            retained_rows: retained,
        })
    }

    fn push(&self, h: &DayRow) {
        let Some(events) = &self.events else {
            return;
        };
        let Some(phase) = h.phase else {
            return;
        };
        let head = InstrumentsHead {
            market: h.market,
            trading_day: h.trading_day,
            rev: h.rev,
            phase,
            rows: h.row_count,
            published_us: h.published_us.unwrap_or(h.updated_us),
            limit_computed: h.limit_computed,
            mismatch: h.mismatch_count,
        };
        if let Err(e) = events.try_send(MarketEvent::instruments(head)) {
            warn!(
                "quote.instruments: event.dropped day={} rev={} err=\"{e}\"",
                h.trading_day, h.rev
            );
        }
    }

    /// Run the schedule until `stop` turns `true`.
    pub fn spawn(self: Arc<Self>, mut stop: watch::Receiver<bool>) -> JoinHandle<()> {
        info!(
            "quote.instruments: started fetch_at={} confirm_at={} deadline={} boards={} source={} fallback={} exdiv={} industries={} keep_days={}",
            self.cfg.fetch_at.format("%H:%M"),
            self.cfg.confirm_at.map_or_else(|| "-".to_string(), |c| c.format("%H:%M").to_string()),
            self.cfg.deadline.format("%H:%M"),
            self.cfg.boards.iter().map(|b| b.as_str()).collect::<Vec<_>>().join(","),
            self.primary.name(),
            self.fallback.as_ref().map_or("-", |f| f.name()),
            self.exdiv.as_ref().map_or("-", |e| e.name()),
            self.industries.as_ref().map_or_else(
                || "-".to_string(),
                |i| format!("{}@{}", i.name(), self.cfg.industries_at.format("%H:%M"))
            ),
            self.cfg.keep_days
        );
        tokio::spawn(async move {
            loop {
                if *stop.borrow() {
                    return;
                }
                let at = self.poll().await;
                if at > self.clock.now_us() {
                    tokio::select! {
                        () = self.clock.sleep_until(at) => {}
                        () = self.wake.notified() => {}
                        _ = stop.changed() => {}
                    }
                }
            }
        })
    }

    /// Gauges for `/metrics`.
    pub fn gauges(&self) -> Vec<Gauge> {
        let g = self.lock();
        let mut out = vec![Gauge::new("instrument_enabled", &[], 1)];
        let breaker_open = i64::from(self.breaker().state() != BreakerState::Closed);
        out.push(Gauge::new("instrument_breaker_open", &[], breaker_open));
        if let Some(h) = &g.head {
            let n = |v: u32| i64::from(v);
            out.push(Gauge::new("instrument_day_status", &[], i64::from(h.status.as_u8())));
            out.push(Gauge::new("instrument_attempts", &[], n(h.attempts)));
            out.push(Gauge::new("instrument_computed_rows", &[], n(h.limit_computed)));
            out.push(Gauge::new("instrument_mismatch", &[], n(h.mismatch_count)));
            out.push(Gauge::new(
                "instrument_name_outside_gb2312",
                &[],
                n(h.name_outside_gb2312),
            ));
            out.push(Gauge::new(
                "instrument_last_publish_us",
                &[],
                h.published_us.unwrap_or(0),
            ));
            for b in &self.cfg.boards {
                out.push(Gauge::new(
                    "instrument_rows",
                    &[("board", b.as_str())],
                    n(h.board_counts.get(b.as_str()).copied().unwrap_or(0)),
                ));
            }
        }
        out
    }

    /// The administration view: schedule, today's state, the breaker, the last attempt and the
    /// stored days.
    pub async fn view(&self) -> Value {
        let now = self.clock.now_us();
        let days = match self.heads().await {
            Ok(rows) => json!(rows.iter().map(DayRow::view).collect::<Vec<_>>()),
            Err(e) => json!({ "error": e }),
        };
        let (st, last, next_us, last_error, industries) = {
            let g = self.lock();
            let industries = self.industries.as_ref().map(|src| {
                json!({
                    "source": src.name(),
                    "at": self.cfg.industries_at.format("%H:%M").to_string(),
                    "days": self.cfg.industries_days,
                    "read_on": g.industries_read.map(day_number),
                    "codes": g.industries.as_ref().map(|i| i.len()),
                    "last": g.industries_last.as_ref().map(|r| match r {
                        Ok(report) => json!(report),
                        Err(e) => json!({ "error": e }),
                    }),
                })
            });
            (
                g.day.clone(),
                g.last.clone(),
                g.next_us,
                g.last_error.clone(),
                industries,
            )
        };
        let b = self.breaker().clone();
        let breaker = match b.state() {
            BreakerState::Closed => json!({ "state": "closed", "trips": b.trips() }),
            BreakerState::HalfOpen => json!({ "state": "half_open", "trips": b.trips(), "reason": b.last_reason() }),
            BreakerState::Open { until_us } => {
                json!({ "state": "open", "until_us": until_us, "trips": b.trips(), "reason": b.last_reason() })
            }
        };
        json!({
            "market": "cna",
            "enabled": true,
            "as_of_us": now,
            "timezone": self.tz.name(),
            "schedule": {
                "fetch_at": self.cfg.fetch_at.format("%H:%M").to_string(),
                "confirm_at": self.cfg.confirm_at.map(|c| c.format("%H:%M").to_string()),
                "deadline": self.cfg.deadline.format("%H:%M").to_string(),
                "retry_minutes": self.cfg.retry_minutes,
            },
            "boards": self.cfg.boards.iter().map(|b| b.as_str()).collect::<Vec<_>>(),
            "source": self.primary.name(),
            "fallback": self.fallback.as_ref().map(|f| f.name()),
            "exdiv": self.exdiv.as_ref().map(|e| e.name()),
            "industries": industries,
            "keep_days": self.cfg.keep_days,
            "today": st.as_ref().map(|s| json!({
                "trading_day": day_number(s.day),
                "trading": s.trading,
                "rev": s.ready.map(|r| r.0),
                "phase": s.ready.map(|r| r.1),
                "failures": s.failures,
                "next_try": s.next_try.map(|t| t.format("%H:%M:%S").to_string()),
                "confirm_done": s.confirm_done,
                "gave_up": s.gave_up,
                "confirm_gave_up": s.confirm_gave_up,
            })),
            "next_run_us": next_us,
            "last_error": last_error,
            "breaker": breaker,
            "last_attempt": last,
            "days": days,
        })
    }
}

fn log_skipped(day: u32, s: &Skipped) {
    if s.malformed + s.duplicate + s.bad_price > 0 || !s.unknown_status.is_empty() {
        let unknown: Vec<String> = s.unknown_status.iter().map(|(k, v)| format!("{k}:{v}")).collect();
        warn!(
            "quote.instruments: rows.skipped day={day} malformed={} duplicate={} bad_price={} unknown_status=\"{}\" hint=\"unknown trading status values count as normal\"",
            s.malformed,
            s.duplicate,
            s.bad_price,
            unknown.join(",")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 12).unwrap()
    }

    fn at(h: u32, m: u32) -> NaiveDateTime {
        d().and_hms_opt(h, m, 0).unwrap()
    }

    fn cfg() -> InstrumentsConfig {
        InstrumentsConfig {
            enabled: true,
            ..InstrumentsConfig::default()
        }
    }

    fn midnight() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, 13)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
    }

    #[test]
    fn the_first_version_comes_at_fetch_at_or_at_once_later() {
        let st = DayState::new(d(), true);
        assert_eq!(next(&st, at(0, 0), &cfg()), Next::Sleep(at(8, 0)));
        assert_eq!(next(&st, at(7, 59), &cfg()), Next::Sleep(at(8, 0)));
        assert_eq!(next(&st, at(8, 0), &cfg()), Next::Fetch { confirm: false });
        // A start after fetch_at without a version fetches at once; from confirm_at on with the
        // source's values.
        assert_eq!(next(&st, at(8, 47), &cfg()), Next::Fetch { confirm: false });
        assert_eq!(next(&st, at(9, 20), &cfg()), Next::Fetch { confirm: true });
        assert_eq!(next(&st, at(14, 59), &cfg()), Next::Fetch { confirm: true });
        // Without a confirmation the first version is always a pre-open one.
        let no_confirm = InstrumentsConfig {
            confirm_at: None,
            ..cfg()
        };
        assert_eq!(next(&st, at(11, 0), &no_confirm), Next::Fetch { confirm: false });
    }

    #[test]
    fn failures_retry_until_the_deadline() {
        let mut st = DayState::new(d(), true);
        st.failures = 1;
        st.next_try = Some(at(8, 1));
        assert_eq!(next(&st, at(8, 0), &cfg()), Next::Sleep(at(8, 1)));
        assert_eq!(next(&st, at(8, 1), &cfg()), Next::Fetch { confirm: false });
        st.next_try = Some(at(15, 10));
        assert_eq!(
            next(&st, at(14, 50), &cfg()),
            Next::Sleep(at(15, 0)),
            "never sleeps past the deadline"
        );
        assert_eq!(next(&st, at(15, 0), &cfg()), Next::GiveUp { confirm: false });
        st.gave_up = true;
        assert_eq!(next(&st, at(15, 0), &cfg()), Next::Sleep(midnight()));
        // The waits: 1, 2, 4, 8, 15 minutes, then 15.
        assert_eq!(
            (1..=7).map(|n| cfg().retry_after_min(n)).collect::<Vec<_>>(),
            [1, 2, 4, 8, 15, 15, 15]
        );
    }

    #[test]
    fn the_confirmation_follows_a_preopen_version() {
        let mut st = DayState::new(d(), true);
        st.ready = Some((1, InstrumentPhase::Preopen));
        assert_eq!(next(&st, at(8, 2), &cfg()), Next::Sleep(at(9, 20)));
        assert_eq!(next(&st, at(9, 20), &cfg()), Next::Fetch { confirm: true });
        st.failures = 2;
        st.next_try = Some(at(9, 23));
        assert_eq!(next(&st, at(9, 21), &cfg()), Next::Sleep(at(9, 23)));
        assert_eq!(next(&st, at(15, 0), &cfg()), Next::GiveUp { confirm: true });
        st.confirm_gave_up = true;
        assert_eq!(
            next(&st, at(15, 0), &cfg()),
            Next::Sleep(midnight()),
            "the pre-open version stays"
        );
        // Done: confirmed, or confirmed by hand; a manual version is confirmed later.
        let mut done = DayState::new(d(), true);
        done.ready = Some((2, InstrumentPhase::Confirmed));
        assert_eq!(next(&done, at(9, 30), &cfg()), Next::Sleep(midnight()));
        done.ready = Some((3, InstrumentPhase::Manual));
        assert_eq!(next(&done, at(9, 30), &cfg()), Next::Fetch { confirm: true });
        done.confirm_done = true;
        assert_eq!(next(&done, at(9, 30), &cfg()), Next::Sleep(midnight()));
        // Without a confirmation a version ends the day.
        let no_confirm = InstrumentsConfig {
            confirm_at: None,
            ..cfg()
        };
        assert_eq!(next(&st, at(9, 30), &no_confirm), Next::Sleep(midnight()));
    }

    #[test]
    fn the_industries_are_read_after_the_close_and_again_after_their_days() {
        let st = DayState::new(d(), true);
        let before = |days: i64| Some(d() - chrono::Duration::days(days));
        assert_eq!(industries_due(&st, None, None, &cfg()), Some(at(16, 30)), "first run");
        assert_eq!(industries_due(&st, before(6), None, &cfg()), None);
        assert_eq!(industries_due(&st, before(7), None, &cfg()), Some(at(16, 30)));
        assert_eq!(industries_due(&st, None, Some(d()), &cfg()), None, "once a day");
        assert_eq!(industries_due(&st, None, before(1), &cfg()), Some(at(16, 30)));
        assert_eq!(industries_due(&DayState::new(d(), false), None, None, &cfg()), None);
    }

    #[test]
    fn a_row_takes_the_industry_known_for_its_code() {
        let record = |symbol: &str, industry: Option<&str>| InstrumentRecord {
            row: kunlun_common::instrument::InstrumentRow {
                symbol: symbol.into(),
                exchange: 1,
                board: 1,
                name: "x".into(),
                status: 1,
                flags: kunlun_common::instrument::Flags::NONE,
                prev_close_m: None,
                limit_up_m: None,
                limit_down_m: None,
                limit_source: 1,
                limit_pct: None,
                min_qty: 100,
                qty_step: 100,
                list_date: None,
                total_shares: None,
                float_shares: None,
                industry: industry.map(str::to_string),
            },
            px_scale: 2,
            source: "sina".into(),
        };
        let rows = || {
            vec![
                record("000001", None),
                record("600000", Some("银行Ⅱ")),
                record("600519", Some("白酒Ⅱ")),
                record("688981", None),
            ]
        };
        let known = BTreeMap::from([
            ("000001".to_string(), "银行·股份制银行".to_string()),
            ("600000".to_string(), "银行·股份制银行".to_string()),
        ]);
        let industries = |rows: &[InstrumentRecord]| -> Vec<Option<String>> {
            rows.iter().map(|r| r.row.industry.clone()).collect()
        };
        let some = |s: &str| Some(s.to_string());
        // A classification of its own counts first; the list's own stands in where it has none.
        let mut with = rows();
        assert_eq!(put_industries(&mut with, &known, true), 2);
        assert_eq!(
            industries(&with),
            [some("银行·股份制银行"), some("银行·股份制银行"), some("白酒Ⅱ"), None]
        );
        assert_eq!(put_industries(&mut with, &known, true), 0, "nothing left to change");
        // Without one, what an earlier version knew only fills what the list leaves out.
        let mut without = rows();
        assert_eq!(put_industries(&mut without, &known, false), 1);
        assert_eq!(
            industries(&without),
            [some("银行·股份制银行"), some("银行Ⅱ"), some("白酒Ⅱ"), None]
        );
    }

    #[test]
    fn days_that_do_not_trade_wait_for_the_next() {
        let st = DayState::new(d(), false);
        for t in [at(0, 0), at(8, 0), at(9, 20), at(15, 0)] {
            assert_eq!(next(&st, t, &cfg()), Next::Sleep(midnight()));
        }
        // Other times of the configuration.
        let late = InstrumentsConfig {
            fetch_at: NaiveTime::from_hms_opt(8, 30, 0).unwrap(),
            confirm_at: NaiveTime::from_hms_opt(9, 40, 0),
            ..cfg()
        };
        let st = DayState::new(d(), true);
        assert_eq!(next(&st, at(8, 10), &late), Next::Sleep(at(8, 30)));
        assert_eq!(next(&st, at(9, 30), &late), Next::Fetch { confirm: false });
    }
}
