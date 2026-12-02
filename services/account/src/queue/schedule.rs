//! Market schedule of the off-hours queue: direct windows, trading calendar, and time zone of
//! each market that enables the queue.
//!
//! Every function takes the instant it decides for and never reads the clock.
//!
//! A window `{ open, until }` (market local time) releases at `open - release_lead_s`. On a
//! trading day the window's direct interval is `[release, until)`:
//!
//! ```text
//!             release    open                          until
//! ── queue ───┼──────────┼────── direct interval ───────┼─── queue ── (next release)
//! ```
//!
//! | Instant `t` | [`MarketQueueSchedule::decide`] |
//! |---|---|
//! | Inside a direct interval and no queued order of the market waits (`draining = false`) | [`Decision::Direct`] |
//! | Inside a direct interval while queued orders still wait (`draining = true`) | [`Decision::Queue`] with that interval, already due, so the order joins the tail |
//! | Elsewhere | [`Decision::Queue`] with the next direct interval of a trading day |
//! | Next release more than `max_wait_days` after `t` | [`Decision::BeyondHorizon`] |
//!
//! - **Trading day**: a trading weekday of the market parameters that is not one of the market's
//!   holidays. The day of an instant is its local trading date; the queue takes only markets
//!   whose trading day is the calendar day (`day_cutoff = "00:00"`), so windows never cross a day.
//! - **Holidays**: the dates of the market's holiday file ([`HolidaySource::None`],
//!   [`HolidaySource::Missing`], [`HolidaySource::Loaded`]). When the queue follows kunlun-quote's
//!   trading calendar, the A-share holidays are that calendar merged with the holiday file
//!   ([`HolidaySource::Calendar`]): the calendar decides every year it covers (`years`), its
//!   provisional days are holidays too, and the holiday file supplies the dates of the other
//!   years only.
//! - **Coverage**: a schedule covers the year of a day when its calendar lists that year, or,
//!   without a calendar, when the holiday file lists a date of that year or later
//!   ([`MarketQueueSchedule::holidays_cover`]).
//! - **Local time**: windows are local times of the market time zone. An ambiguous local time
//!   (clocks set back) is its earlier instant; a skipped one (clocks set forward) moves forward
//!   by the length of the gap. Comparisons are between instants, never local times.
//! - Markets without a schedule always take the direct path.
//! - **Reload**: [`QueueSchedule::build`] reads the holiday files of its [`ScheduleSource`]s at
//!   each call and merges the calendar it is given; [`QueueSchedule::with_calendar`] gives the
//!   schedules another calendar (or none) with the holiday files read at their build. The queue
//!   swaps either result in while it runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Offset, SecondsFormat, TimeZone,
    Utc,
};
use chrono_tz::Tz;

use kunlun_common::market::trading_calendar::cache::{merge_with_fallback, CalendarOrigin};
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{HolidayCalendar, Market, MarketParams, TradingCalendar};

use crate::config::{AccountConfig, MarketQueueSection, ReplacePolicy};
use crate::util::date_key;

/// kunlun-quote's trading calendar as the queue uses it: the snapshot and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteCalendar {
    /// The A-share calendar of kunlun-quote.
    pub snapshot: CalendarSnapshot,
    /// `quote` (sent by kunlun-quote) or `cache` (read from the cache at startup).
    pub origin: CalendarOrigin,
}

/// One window in local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalWindow {
    release: NaiveTime,
    open: NaiveTime,
    until: NaiveTime,
}

/// The direct interval of one window on one trading day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseSlot {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: NaiveDate,
    /// Index of the window among the market's windows sorted by open time.
    pub window: usize,
    /// Release: the window's open minus the release lead.
    pub release_at: DateTime<Utc>,
    /// The window's open.
    pub open_at: DateTime<Utc>,
    /// End of the direct interval (exclusive).
    pub until_at: DateTime<Utc>,
}

impl ReleaseSlot {
    /// Whether `t` lies in the direct interval.
    pub fn contains(&self, t: DateTime<Utc>) -> bool {
        self.release_at <= t && t < self.until_at
    }

    /// Whether the release is due at `t`.
    pub fn is_due(&self, t: DateTime<Utc>) -> bool {
        self.release_at <= t
    }

    /// Trading day as `YYYYMMDD`.
    pub fn day_key(&self) -> u32 {
        date_key(self.day)
    }
}

/// Where an order goes at a given instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The intake path without the queue.
    Direct,
    /// The queue, released at the slot's release (at once when it is due).
    Queue(ReleaseSlot),
    /// Neither: the next release lies beyond `max_wait_days`.
    BeyondHorizon,
}

/// Where the holidays of a market come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HolidaySource {
    /// No holiday file configured.
    None,
    /// The configured file does not exist: no holidays.
    Missing(PathBuf),
    /// Read from the file.
    Loaded {
        /// File.
        path: PathBuf,
        /// Dates read.
        count: usize,
    },
    /// kunlun-quote's trading calendar, merged with the holiday file for the years it does not
    /// cover.
    Calendar {
        /// Version of the calendar.
        version: u64,
        /// `sha256` of the calendar.
        sha256: String,
        /// Years the calendar covers.
        years: Vec<i32>,
        /// When kunlun-quote produced the calendar (Unix microseconds).
        as_of_us: i64,
        /// `quote` or `cache`.
        origin: CalendarOrigin,
        /// The configured holiday file; `None` when the section names none.
        fallback: Option<PathBuf>,
    },
}

impl HolidaySource {
    /// Name used in the summary and the logs.
    pub fn as_str(&self) -> &'static str {
        match self {
            HolidaySource::None => "none",
            HolidaySource::Missing(_) => "missing",
            HolidaySource::Loaded { .. } => "loaded",
            HolidaySource::Calendar { .. } => "quote",
        }
    }

    /// The configured file.
    pub fn path(&self) -> Option<&Path> {
        match self {
            HolidaySource::None => None,
            HolidaySource::Missing(p) | HolidaySource::Loaded { path: p, .. } => Some(p),
            HolidaySource::Calendar { fallback, .. } => fallback.as_deref(),
        }
    }
}

/// Schedule of one market.
#[derive(Debug, Clone)]
pub struct MarketQueueSchedule {
    market: Market,
    params: MarketParams,
    tz: Tz,
    lead_s: u32,
    windows: Vec<LocalWindow>,
    /// Holidays in force.
    holidays: HolidayCalendar,
    source: HolidaySource,
    /// Holidays of the holiday file, kept to merge another calendar with.
    file: HolidayCalendar,
    file_source: HolidaySource,
    max_wait_days: u32,
    accept_market_orders: bool,
    replace: ReplacePolicy,
}

impl MarketQueueSchedule {
    /// Schedule of `params.market` from its queue section and the holidays of its holiday file
    /// (`source` tells where they were read from).
    pub fn new(
        params: MarketParams,
        section: &MarketQueueSection,
        holidays: HolidayCalendar,
        source: HolidaySource,
    ) -> Result<Self, String> {
        section.validate(params.market.as_str()).map_err(|e| e.to_string())?;
        if params.day_cutoff != NaiveTime::MIN {
            return Err(format!(
                "the trading day of {} must be the calendar day (day_cutoff = \"00:00\")",
                params.market
            ));
        }
        let tz = params.tz()?;
        let lead = Duration::seconds(i64::from(section.release_lead_s));
        let windows = section
            .sorted_windows()
            .into_iter()
            .map(|w| LocalWindow {
                release: w.open - lead,
                open: w.open,
                until: w.until,
            })
            .collect();
        Ok(Self {
            market: params.market,
            params,
            tz,
            lead_s: section.release_lead_s,
            windows,
            file: holidays.clone(),
            file_source: source.clone(),
            holidays,
            source,
            max_wait_days: section.max_wait_days,
            accept_market_orders: section.accept_market_orders,
            replace: section.replace,
        })
    }

    /// The same schedule with the holidays of `calendar` merged with the holiday file read at its
    /// build (A-share schedules only), or with the holiday file alone for `None` and for other
    /// markets.
    pub fn with_calendar(&self, calendar: Option<&QuoteCalendar>) -> Self {
        let mut s = self.clone();
        match calendar.filter(|_| self.market == Market::CnA) {
            Some(c) => {
                let snap = &c.snapshot;
                s.holidays = merge_with_fallback(Some(snap), &self.file);
                s.source = HolidaySource::Calendar {
                    version: snap.version,
                    sha256: snap.sha256.clone(),
                    years: snap.years.clone(),
                    as_of_us: snap.as_of_us,
                    origin: c.origin,
                    fallback: self.file_source.path().map(Path::to_path_buf),
                };
            }
            None => {
                s.holidays = self.file.clone();
                s.source = self.file_source.clone();
            }
        }
        s
    }

    /// Market.
    pub fn market(&self) -> Market {
        self.market
    }

    /// Market time zone.
    pub fn tz(&self) -> Tz {
        self.tz
    }

    /// Seconds between a release and its window's open.
    pub fn release_lead_s(&self) -> u32 {
        self.lead_s
    }

    /// Farthest release from an order's arrival (calendar days).
    pub fn max_wait_days(&self) -> u32 {
        self.max_wait_days
    }

    /// Whether day market orders may be queued.
    pub fn accepts_market_orders(&self) -> bool {
        self.accept_market_orders
    }

    /// Replace requests for queued orders.
    pub fn replace_policy(&self) -> ReplacePolicy {
        self.replace
    }

    /// Whether the market parameters support replace requests.
    pub fn replace_supported(&self) -> bool {
        self.params.replace_supported
    }

    /// Windows as `open-until` local times, sorted by open time.
    pub fn windows_text(&self) -> Vec<String> {
        self.windows
            .iter()
            .map(|w| format!("{}-{}", w.open.format("%H:%M:%S"), w.until.format("%H:%M:%S")))
            .collect()
    }

    /// Where the holidays come from.
    pub fn holiday_source(&self) -> &HolidaySource {
        &self.source
    }

    /// Number of holidays.
    pub fn holiday_count(&self) -> usize {
        self.holidays.holiday_count(self.market)
    }

    /// Latest holiday.
    pub fn last_holiday(&self) -> Option<NaiveDate> {
        self.holidays.last_holiday(self.market)
    }

    /// The day `days` after the day of `t`, whose year the holidays should cover.
    pub fn coverage_horizon(&self, t: DateTime<Utc>, days: u32) -> NaiveDate {
        self.day_of(t) + Duration::days(i64::from(days))
    }

    /// Whether the holidays cover the year of the day `days` after the day of `t`: with
    /// kunlun-quote's calendar, when the calendar lists that year; otherwise when the holiday
    /// file lists a date of that year or later (a file that lists no date of that year most
    /// likely lacks its holidays).
    pub fn holidays_cover(&self, t: DateTime<Utc>, days: u32) -> bool {
        let year = self.coverage_horizon(t, days).year();
        match &self.source {
            HolidaySource::Calendar { years, .. } => years.contains(&year),
            _ => self.last_holiday().is_some_and(|last| last.year() >= year),
        }
    }

    /// Trading day of `t` (its local date).
    pub fn day_of(&self, t: DateTime<Utc>) -> NaiveDate {
        self.params
            .trading_date_at_local(t.with_timezone(&self.tz).naive_local())
    }

    /// Whether `day` is a trading day: a trading weekday that is not a holiday.
    pub fn is_trading_day(&self, day: NaiveDate) -> bool {
        self.params.is_trading_weekday(day) && self.holidays.is_trading_day(self.market, day)
    }

    /// Direct interval of window `window` on `day`, whether or not `day` is a trading day.
    pub fn slot(&self, day: NaiveDate, window: usize) -> Option<ReleaseSlot> {
        let w = self.windows.get(window)?;
        Some(ReleaseSlot {
            market: self.market,
            day,
            window,
            release_at: local_instant(&self.tz, day.and_time(w.release)),
            open_at: local_instant(&self.tz, day.and_time(w.open)),
            until_at: local_instant(&self.tz, day.and_time(w.until)),
        })
    }

    /// Direct interval containing `t`, if `t` falls in one on a trading day.
    pub fn window_at(&self, t: DateTime<Utc>) -> Option<ReleaseSlot> {
        self.slot_containing(self.day_of(t), t)
    }

    /// Direct interval of a trading day `day` that contains `t`.
    pub fn slot_containing(&self, day: NaiveDate, t: DateTime<Utc>) -> Option<ReleaseSlot> {
        if !self.is_trading_day(day) {
            return None;
        }
        (0..self.windows.len())
            .filter_map(|i| self.slot(day, i))
            .find(|s| s.contains(t))
    }

    /// First direct interval of a trading day whose release is after `t`, looking at most
    /// `max_wait_days` days ahead.
    pub fn next_release_after(&self, t: DateTime<Utc>) -> Option<ReleaseSlot> {
        let mut day = self.day_of(t);
        for _ in 0..=self.max_wait_days {
            if self.is_trading_day(day) {
                if let Some(s) = (0..self.windows.len())
                    .filter_map(|i| self.slot(day, i))
                    .find(|s| s.release_at > t)
                {
                    return Some(s);
                }
            }
            day = day.succ_opt()?;
        }
        None
    }

    /// Where an order arriving at `t` goes; `draining` tells whether queued orders of the
    /// market still wait for release.
    pub fn decide(&self, t: DateTime<Utc>, draining: bool) -> Decision {
        if let Some(slot) = self.window_at(t) {
            return if draining {
                Decision::Queue(slot)
            } else {
                Decision::Direct
            };
        }
        match self.next_release_after(t) {
            Some(slot) if slot.release_at - t <= Duration::days(i64::from(self.max_wait_days)) => Decision::Queue(slot),
            _ => Decision::BeyondHorizon,
        }
    }

    /// `t` in the market time zone as RFC 3339 with whole seconds and the offset, as `YYYY-MM-DDTHH:MM:SS+08:00`.
    pub fn local_text(&self, t: DateTime<Utc>) -> String {
        t.with_timezone(&self.tz).to_rfc3339_opts(SecondsFormat::Secs, false)
    }
}

/// Instant of local time `local` in `tz`: the earlier one when ambiguous, shifted forward by the
/// gap when skipped.
fn local_instant(tz: &Tz, local: NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&local) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t.with_timezone(&Utc),
        LocalResult::None => {
            // The offset in force before the gap: a day earlier is outside any transition.
            let before = tz.offset_from_utc_datetime(&(local - Duration::days(1))).fix();
            Utc.from_utc_datetime(&(local - Duration::seconds(i64::from(before.local_minus_utc()))))
        }
    }
}

/// What the schedule of one market is built from: its parameters, its queue section, and its
/// holiday file resolved against the config file directory.
#[derive(Debug, Clone)]
pub struct ScheduleSource {
    /// Market parameters.
    pub params: MarketParams,
    /// `[offhours_queue.markets.<market>]`.
    pub section: MarketQueueSection,
    /// Holiday file; `None` when the section names none.
    pub holidays: Option<PathBuf>,
}

/// Schedules of the markets that enable the queue.
#[derive(Debug, Clone, Default)]
pub struct QueueSchedule {
    markets: BTreeMap<Market, MarketQueueSchedule>,
}

impl QueueSchedule {
    /// Schedules of the configuration's queue markets, with their holiday files read and no
    /// calendar; a malformed file is an error, a missing one means no holidays.
    pub fn load(cfg: &AccountConfig) -> Result<Self> {
        Self::build(&Self::sources(cfg), None)
    }

    /// Sources of the configuration's queue markets.
    pub fn sources(cfg: &AccountConfig) -> Vec<ScheduleSource> {
        cfg.queue_markets()
            .into_iter()
            .map(|(market, section)| ScheduleSource {
                params: cfg.market_params(market),
                section: section.clone(),
                holidays: cfg.queue_holidays_path(section),
            })
            .collect()
    }

    /// Schedules of `sources`, reading their holiday files at the call (a malformed file is an
    /// error, a missing one means no holidays) and merging `calendar` into the A-share schedule
    /// ([`MarketQueueSchedule::with_calendar`]).
    pub fn build(sources: &[ScheduleSource], calendar: Option<&QuoteCalendar>) -> Result<Self> {
        let mut out = Self::default();
        for src in sources {
            let market = src.params.market;
            let mut holidays = HolidayCalendar::new();
            let source = match &src.holidays {
                None => HolidaySource::None,
                Some(path) => {
                    let count = holidays
                        .load_file(market, path)
                        .map_err(|e| anyhow!("[offhours_queue.markets.{market}] holidays_file: {e}"))?;
                    if path.exists() {
                        HolidaySource::Loaded {
                            path: path.clone(),
                            count,
                        }
                    } else {
                        HolidaySource::Missing(path.clone())
                    }
                }
            };
            let schedule = MarketQueueSchedule::new(src.params.clone(), &src.section, holidays, source)
                .map_err(|e| anyhow!("[offhours_queue.markets.{market}] {e}"))?;
            out.insert(schedule.with_calendar(calendar));
        }
        Ok(out)
    }

    /// The same schedules with `calendar` (or none) merged into the A-share schedule; no file is
    /// read.
    pub fn with_calendar(&self, calendar: Option<&QuoteCalendar>) -> Self {
        Self {
            markets: self
                .markets
                .iter()
                .map(|(m, s)| (*m, s.with_calendar(calendar)))
                .collect(),
        }
    }

    /// Add or replace the schedule of a market.
    pub fn insert(&mut self, schedule: MarketQueueSchedule) {
        self.markets.insert(schedule.market(), schedule);
    }

    /// Schedule of a market.
    pub fn get(&self, market: Market) -> Option<&MarketQueueSchedule> {
        self.markets.get(&market)
    }

    /// All schedules, by market.
    pub fn iter(&self) -> impl Iterator<Item = &MarketQueueSchedule> {
        self.markets.values()
    }

    /// Whether no market enables the queue.
    pub fn is_empty(&self) -> bool {
        self.markets.is_empty()
    }

    /// [`MarketQueueSchedule::decide`] for `market`; [`Decision::Direct`] for a market without a schedule.
    pub fn decide(&self, market: Market, t: DateTime<Utc>, draining: bool) -> Decision {
        self.get(market).map_or(Decision::Direct, |s| s.decide(t, draining))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::QueueWindow;

    fn time(s: &str) -> NaiveTime {
        kunlun_common::market::params::hhmm::parse(s).unwrap()
    }

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    /// Instant of a Shanghai local time `YYYY-MM-DD HH:MM:SS[.fff]`.
    fn sh(s: &str) -> DateTime<Utc> {
        let local = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").unwrap();
        chrono_tz::Asia::Shanghai
            .from_local_datetime(&local)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    }

    fn section(windows: &[(&str, &str)], max_wait_days: u32) -> MarketQueueSection {
        MarketQueueSection {
            windows: windows
                .iter()
                .map(|(o, u)| QueueWindow {
                    open: time(o),
                    until: time(u),
                })
                .collect(),
            max_wait_days,
            ..MarketQueueSection::default()
        }
    }

    fn cna_with(windows: &[(&str, &str)], holidays: &[NaiveDate], max_wait_days: u32) -> MarketQueueSchedule {
        let mut cal = HolidayCalendar::new();
        for d in holidays {
            cal.add_holiday(Market::CnA, *d);
        }
        MarketQueueSchedule::new(
            MarketParams::cna_default(),
            &section(windows, max_wait_days),
            cal,
            HolidaySource::None,
        )
        .unwrap()
    }

    /// The A-share defaults with the National Day holidays of the dev holiday file.
    fn cna() -> MarketQueueSchedule {
        let national_day = [
            date(2026, 10, 1),
            date(2026, 10, 2),
            date(2026, 10, 5),
            date(2026, 10, 6),
            date(2026, 10, 7),
        ];
        cna_with(&[("09:30", "14:55")], &national_day, 15)
    }

    /// Expected decision: `None` for direct, the release's Shanghai local time otherwise.
    fn check(s: &MarketQueueSchedule, cases: &[(&str, Option<&str>)]) {
        for (now, expected) in cases {
            let got = s.decide(sh(now), false);
            match expected {
                None => assert_eq!(got, Decision::Direct, "{now}"),
                Some(release) => {
                    let Decision::Queue(slot) = got else {
                        panic!("{now}: expected the queue, got {got:?}");
                    };
                    assert_eq!(slot.release_at, sh(release), "{now}");
                    assert_eq!(
                        slot.day,
                        sh(release).with_timezone(&chrono_tz::Asia::Shanghai).date_naive(),
                        "{now}"
                    );
                    assert!(!slot.is_due(sh(now)), "{now}");
                }
            }
        }
    }

    #[test]
    fn a_shares_queue_outside_the_direct_interval_of_trading_days() {
        // The first case is a Wednesday evening.
        check(
            &cna(),
            &[
                ("2026-11-04 20:00:00", Some("2026-11-05 09:29:00")),
                ("2026-11-06 15:30:00", Some("2026-11-09 09:29:00")),
                ("2026-09-30 15:10:00", Some("2026-10-08 09:29:00")),
                ("2026-10-03 11:00:00", Some("2026-10-08 09:29:00")),
                ("2026-11-05 00:00:00", Some("2026-11-05 09:29:00")),
                ("2026-11-05 09:15:00", Some("2026-11-05 09:29:00")),
                ("2026-11-05 09:28:59.999", Some("2026-11-05 09:29:00")),
                ("2026-11-05 09:29:00", None),
                ("2026-11-05 09:30:00", None),
                ("2026-11-05 12:00:00", None),
                ("2026-11-05 14:54:59", None),
                ("2026-11-05 14:55:00", Some("2026-11-06 09:29:00")),
                ("2026-11-05 15:00:00", Some("2026-11-06 09:29:00")),
                ("2026-11-07 10:00:00", Some("2026-11-09 09:29:00")),
                ("2026-11-08 23:59:59", Some("2026-11-09 09:29:00")),
            ],
        );
    }

    #[test]
    fn a_split_window_releases_again_before_the_afternoon() {
        let s = cna_with(&[("13:00", "14:55"), ("09:30", "11:30")], &[], 15);
        assert_eq!(
            s.windows_text(),
            ["09:30:00-11:30:00", "13:00:00-14:55:00"],
            "sorted by open time"
        );
        check(
            &s,
            &[
                ("2026-11-05 11:29:59", None),
                ("2026-11-05 11:30:00", Some("2026-11-05 12:59:00")),
                ("2026-11-05 12:00:00", Some("2026-11-05 12:59:00")),
                ("2026-11-05 12:59:00", None),
                ("2026-11-05 14:55:00", Some("2026-11-06 09:29:00")),
            ],
        );
        let Decision::Queue(slot) = s.decide(sh("2026-11-05 12:00:00"), false) else {
            unreachable!()
        };
        assert_eq!(
            (slot.window, slot.open_at, slot.until_at),
            (1, sh("2026-11-05 13:00:00"), sh("2026-11-05 14:55:00"))
        );
    }

    #[test]
    fn draining_queues_inside_the_direct_interval_already_due() {
        let s = cna();
        for now in ["2026-11-05 09:29:00", "2026-11-05 10:00:00"] {
            let Decision::Queue(slot) = s.decide(sh(now), true) else {
                panic!("{now}: a draining market queues");
            };
            assert_eq!(slot.release_at, sh("2026-11-05 09:29:00"));
            assert!(slot.is_due(sh(now)));
            assert!(slot.contains(sh(now)));
            assert_eq!(slot.day_key(), 20_261_105);
        }
        // Outside the interval draining changes nothing.
        assert_eq!(
            s.decide(sh("2026-11-04 20:00:00"), true),
            s.decide(sh("2026-11-04 20:00:00"), false)
        );
    }

    #[test]
    fn window_at_and_next_release_after() {
        let s = cna();
        let inside = s.window_at(sh("2026-11-05 10:00:00")).unwrap();
        assert_eq!(
            (inside.release_at, inside.open_at, inside.until_at),
            (
                sh("2026-11-05 09:29:00"),
                sh("2026-11-05 09:30:00"),
                sh("2026-11-05 14:55:00")
            )
        );
        assert_eq!(s.window_at(sh("2026-11-05 09:28:59")), None);
        assert_eq!(s.window_at(sh("2026-11-07 10:00:00")), None, "Saturday");
        assert_eq!(s.window_at(sh("2026-10-05 10:00:00")), None, "holiday");
        // Inside the interval the next release is the next trading day's.
        assert_eq!(
            s.next_release_after(sh("2026-11-05 10:00:00")).unwrap().release_at,
            sh("2026-11-06 09:29:00")
        );
        assert_eq!(
            s.next_release_after(sh("2026-11-05 09:28:00")).unwrap().release_at,
            sh("2026-11-05 09:29:00")
        );
        assert!(s.is_trading_day(date(2026, 10, 8)));
        assert!(!s.is_trading_day(date(2026, 10, 7)));
        assert_eq!(s.local_text(sh("2026-11-05 09:29:00")), "2026-11-05T09:29:00+08:00");
    }

    #[test]
    fn releases_beyond_the_horizon_are_refused() {
        // Friday 15:30 to Monday 09:29 is 2 days 18 hours.
        let s = cna_with(&[("09:30", "14:55")], &[], 2);
        assert_eq!(s.decide(sh("2026-11-06 15:30:00"), false), Decision::BeyondHorizon);
        assert!(matches!(s.decide(sh("2026-11-04 20:00:00"), false), Decision::Queue(_)));
        // On a holiday Wednesday with a one-day horizon: exactly one day before Thursday's
        // release still queues, one second earlier does not.
        let s = cna_with(&[("09:30", "14:55")], &[date(2026, 11, 4)], 1);
        let Decision::Queue(thu) = s.decide(sh("2026-11-04 09:29:00"), false) else {
            unreachable!()
        };
        assert_eq!(thu.release_at, sh("2026-11-05 09:29:00"));
        assert_eq!(s.decide(sh("2026-11-04 09:28:59"), false), Decision::BeyondHorizon);
        // A closure longer than the horizon: no release found at all.
        let closed: Vec<NaiveDate> = (0..30).map(|i| date(2026, 11, 9) + Duration::days(i)).collect();
        let s = cna_with(&[("09:30", "14:55")], &closed, 15);
        assert_eq!(s.decide(sh("2026-11-06 15:30:00"), false), Decision::BeyondHorizon);
        assert_eq!(s.next_release_after(sh("2026-11-06 15:30:00")), None);
    }

    #[test]
    fn the_dev_holiday_file_drives_the_national_day_release() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/quote/cna_holidays.txt");
        let mut cal = HolidayCalendar::new();
        let n = cal.load_file(Market::CnA, &path).unwrap();
        assert!(n > 0);
        let s = MarketQueueSchedule::new(
            MarketParams::cna_default(),
            &MarketQueueSection::default(),
            cal,
            HolidaySource::Loaded { path, count: n },
        )
        .unwrap();
        check(&s, &[("2026-09-30 15:10:00", Some("2026-10-08 09:29:00"))]);
        assert_eq!(s.holiday_count(), n);
        assert_eq!(s.last_holiday(), Some(date(2026, 10, 7)));
        assert!(s.holidays_cover(sh("2026-11-04 12:00:00"), 30));
        assert!(
            !s.holidays_cover(sh("2026-12-15 12:00:00"), 30),
            "the file lists no date of the next year"
        );
        assert_eq!(s.holiday_source().as_str(), "loaded");
    }

    #[test]
    fn new_york_time_crosses_the_end_of_daylight_saving() {
        // A market on New York time whose trading day is the calendar day. Daylight saving time
        // ends on the first Sunday of November at 02:00 EDT (clocks go back to 01:00 EST).
        let params = MarketParams {
            market: Market::Fx,
            day_cutoff: NaiveTime::MIN,
            ..MarketParams::fx_default()
        };
        let utc = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap().and_utc();
        let s = MarketQueueSchedule::new(
            params.clone(),
            &section(&[("09:30", "16:00")], 15),
            HolidayCalendar::new(),
            HolidaySource::None,
        )
        .unwrap();
        // Thursday 18:00 EDT: Friday 09:29 EDT (13:29 UTC).
        let Decision::Queue(fri) = s.decide(utc("2026-10-29 22:00:00"), false) else {
            unreachable!()
        };
        assert_eq!(
            (fri.release_at, s.local_text(fri.release_at)),
            (utc("2026-10-30 13:29:00"), "2026-10-30T09:29:00-04:00".to_string())
        );
        // Friday 18:00 EDT: Monday 09:29 EST (14:29 UTC).
        let Decision::Queue(mon) = s.decide(utc("2026-10-30 22:00:00"), false) else {
            unreachable!()
        };
        assert_eq!(
            (mon.release_at, s.local_text(mon.release_at)),
            (utc("2026-11-02 14:29:00"), "2026-11-02T09:29:00-05:00".to_string())
        );
        assert_eq!(mon.until_at, utc("2026-11-02 21:00:00"));
        assert_eq!(s.decide(utc("2026-11-02 14:29:00"), false), Decision::Direct);
        assert_eq!(
            s.decide(utc("2026-11-02 13:29:00"), false),
            Decision::Queue(mon),
            "09:29 EDT would be 08:29 EST"
        );

        // Every day, a window inside the repeated hour: the release 01:29 is ambiguous and takes
        // its first instant; the second 01:15 (06:15 UTC) is already inside the interval.
        let daily = MarketParams {
            trading_weekdays: (1..=7).collect(),
            ..params
        };
        let s = MarketQueueSchedule::new(
            daily,
            &section(&[("01:30", "03:00")], 15),
            HolidayCalendar::new(),
            HolidaySource::None,
        )
        .unwrap();
        let slot = s.slot(date(2026, 11, 1), 0).unwrap();
        assert_eq!(
            (slot.release_at, slot.until_at),
            (utc("2026-11-01 05:29:00"), utc("2026-11-01 08:00:00"))
        );
        assert_eq!(s.decide(utc("2026-11-01 06:15:00"), false), Decision::Direct);
        assert_eq!(s.decide(utc("2026-11-01 05:15:00"), false), Decision::Queue(slot));
    }

    #[test]
    fn a_skipped_local_time_moves_forward_by_the_gap() {
        // Daylight saving time starts on the second Sunday of March at 02:00 EST (clocks go to 03:00 EDT).
        let tz = chrono_tz::America::New_York;
        let local = date(2027, 3, 14).and_time(time("02:30"));
        assert_eq!(
            local_instant(&tz, local),
            NaiveDateTime::parse_from_str("2027-03-14 07:30:00", "%Y-%m-%d %H:%M:%S")
                .unwrap()
                .and_utc()
        );
    }

    #[test]
    fn a_release_belongs_to_the_interval_of_its_day() {
        let s = cna();
        let slot = s.slot_containing(date(2026, 11, 5), sh("2026-11-05 09:29:00")).unwrap();
        assert_eq!(
            (slot.release_at, slot.until_at),
            (sh("2026-11-05 09:29:00"), sh("2026-11-05 14:55:00"))
        );
        assert_eq!(
            s.slot_containing(date(2026, 11, 5), sh("2026-11-05 10:14:00")),
            Some(slot),
            "a later release inside the interval"
        );
        assert_eq!(s.slot_containing(date(2026, 11, 5), sh("2026-11-05 14:55:00")), None);
        assert_eq!(
            s.slot_containing(date(2026, 10, 5), sh("2026-10-05 09:29:00")),
            None,
            "holiday"
        );
        assert!(!s.accepts_market_orders());
        assert_eq!(s.replace_policy(), ReplacePolicy::FollowMarket);
        assert!(!s.replace_supported());
    }

    #[test]
    fn markets_without_a_schedule_go_direct() {
        let mut all = QueueSchedule::default();
        assert!(all.is_empty());
        all.insert(cna());
        assert_eq!(
            all.decide(Market::Fx, sh("2026-11-04 20:00:00"), false),
            Decision::Direct
        );
        assert!(matches!(
            all.decide(Market::CnA, sh("2026-11-04 20:00:00"), false),
            Decision::Queue(_)
        ));
        assert_eq!(all.iter().count(), 1);
    }

    fn snapshot(
        version: u64,
        years: Vec<i32>,
        holidays: Vec<NaiveDate>,
        provisional: Vec<NaiveDate>,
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

    fn quote(snapshot: CalendarSnapshot) -> QuoteCalendar {
        QuoteCalendar {
            snapshot,
            origin: CalendarOrigin::Quote,
        }
    }

    /// kunlun-quote's calendar before the 2027 notice: 2025 and 2026 applied (New Year's Day and
    /// the National Day week here), 2027-01-01 (a Friday) provisional.
    fn before_the_2027_notice() -> CalendarSnapshot {
        let holidays = vec![
            date(2025, 1, 1),
            date(2026, 1, 1),
            date(2026, 10, 1),
            date(2026, 10, 2),
            date(2026, 10, 5),
            date(2026, 10, 6),
            date(2026, 10, 7),
        ];
        snapshot(3, vec![2025, 2026], holidays, vec![date(2027, 1, 1)])
    }

    #[test]
    fn the_calendar_decides_its_years_and_the_holiday_file_the_others() {
        let mut file = HolidayCalendar::new();
        file.add_holiday(Market::CnA, date(2026, 11, 5));
        file.add_holiday(Market::CnA, date(2027, 1, 5));
        let path = PathBuf::from("holidays.txt");
        let s = MarketQueueSchedule::new(
            MarketParams::cna_default(),
            &section(&[("09:30", "14:55")], 15),
            file,
            HolidaySource::Loaded {
                path: path.clone(),
                count: 2,
            },
        )
        .unwrap();
        let merged = s.with_calendar(Some(&quote(before_the_2027_notice())));
        assert!(
            merged.is_trading_day(date(2026, 11, 5)),
            "2026 is the calendar's: the file's 2026 date no longer counts"
        );
        assert!(!merged.is_trading_day(date(2026, 10, 7)));
        assert!(
            !merged.is_trading_day(date(2027, 1, 5)),
            "2027 is not covered: the holiday file's date counts"
        );
        assert!(!merged.is_trading_day(date(2027, 1, 1)), "provisional");
        check(
            &merged,
            &[
                ("2026-11-04 20:00:00", Some("2026-11-05 09:29:00")),
                ("2027-01-04 20:00:00", Some("2027-01-06 09:29:00")),
            ],
        );
        assert_eq!(
            merged.holiday_count(),
            9,
            "seven calendar dates, the provisional day, and the file's 2027 date"
        );
        assert_eq!(
            merged.holiday_source(),
            &HolidaySource::Calendar {
                version: 3,
                sha256: before_the_2027_notice().sha256,
                years: vec![2025, 2026],
                as_of_us: 1_793_930_112_000_000,
                origin: CalendarOrigin::Quote,
                fallback: Some(path.clone()),
            }
        );
        assert_eq!(
            (merged.holiday_source().as_str(), merged.holiday_source().path()),
            ("quote", Some(path.as_path()))
        );
        // Without a calendar: the holiday file alone again.
        let back = merged.with_calendar(None);
        assert!(!back.is_trading_day(date(2026, 11, 5)));
        assert!(back.is_trading_day(date(2027, 1, 1)));
        assert_eq!(back.holiday_source(), s.holiday_source());
        // A calendar never reaches another market.
        let fx_params = MarketParams {
            market: Market::Fx,
            day_cutoff: NaiveTime::MIN,
            ..MarketParams::fx_default()
        };
        let fx = MarketQueueSchedule::new(
            fx_params,
            &section(&[("09:30", "16:00")], 15),
            HolidayCalendar::new(),
            HolidaySource::None,
        )
        .unwrap();
        let fx = fx.with_calendar(Some(&quote(before_the_2027_notice())));
        assert_eq!((fx.holiday_source(), fx.holiday_count()), (&HolidaySource::None, 0));
    }

    #[test]
    fn a_provisional_new_years_day_is_no_release_day() {
        let plain = cna_with(&[("09:30", "14:55")], &[], 15);
        // The holiday file alone does not know 2027: New Year's Day would release at 09:29.
        check(&plain, &[("2026-12-31 20:00:00", Some("2027-01-01 09:29:00"))]);
        let s = plain.with_calendar(Some(&quote(before_the_2027_notice())));
        check(
            &s,
            &[
                ("2026-12-31 20:00:00", Some("2027-01-04 09:29:00")),
                ("2027-01-01 09:00:00", Some("2027-01-04 09:29:00")),
                ("2027-01-01 09:29:00", Some("2027-01-04 09:29:00")),
                ("2027-01-01 10:00:00", Some("2027-01-04 09:29:00")),
            ],
        );
        assert_eq!(
            s.window_at(sh("2027-01-01 09:29:00")),
            None,
            "no direct interval on the provisional day"
        );
        assert_eq!(s.slot_containing(date(2027, 1, 1), sh("2027-01-01 09:29:00")), None);
        // Once kunlun-quote applies 2027 without a provisional day, its notice decides.
        let applied = snapshot(
            4,
            vec![2025, 2026, 2027],
            vec![date(2027, 1, 1), date(2027, 2, 8)],
            vec![],
        );
        let s = s.with_calendar(Some(&quote(applied)));
        check(
            &s,
            &[
                ("2026-12-31 20:00:00", Some("2027-01-04 09:29:00")),
                ("2027-02-05 20:00:00", Some("2027-02-09 09:29:00")),
            ],
        );
    }

    #[test]
    fn coverage_follows_the_years_of_the_calendar() {
        let mut file = HolidayCalendar::new();
        file.add_holiday(Market::CnA, date(2027, 2, 8));
        let s = MarketQueueSchedule::new(
            MarketParams::cna_default(),
            &section(&[("09:30", "14:55")], 15),
            file,
            HolidaySource::None,
        )
        .unwrap();
        // The holiday file alone: its last date decides.
        assert!(s.holidays_cover(sh("2026-12-15 12:00:00"), 30));
        let s = s.with_calendar(Some(&quote(before_the_2027_notice())));
        assert!(
            s.holidays_cover(sh("2026-12-01 12:00:00"), 30),
            "the horizon 2026-12-31 is in 2026"
        );
        assert_eq!(s.coverage_horizon(sh("2026-12-02 12:00:00"), 30), date(2027, 1, 1));
        assert!(
            !s.holidays_cover(sh("2026-12-02 12:00:00"), 30),
            "from 12-02 the horizon is in 2027, which kunlun-quote has not applied"
        );
        assert!(
            !s.holidays_cover(sh("2026-12-31 12:00:00"), 30),
            "neither the provisional day nor the file's 2027 date counts"
        );
        let applied = snapshot(4, vec![2025, 2026, 2027], vec![date(2027, 1, 1)], vec![]);
        assert!(s
            .with_calendar(Some(&quote(applied)))
            .holidays_cover(sh("2026-12-02 12:00:00"), 30));
    }

    #[test]
    fn build_merges_the_calendar_and_with_calendar_reads_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("holidays.txt");
        std::fs::write(&path, "2026-11-05\n2027-02-08\n").unwrap();
        let src = ScheduleSource {
            params: MarketParams::cna_default(),
            section: MarketQueueSection::default(),
            holidays: Some(path.clone()),
        };
        let all = QueueSchedule::build(std::slice::from_ref(&src), Some(&quote(before_the_2027_notice()))).unwrap();
        let cna = all.get(Market::CnA).unwrap();
        assert!(cna.is_trading_day(date(2026, 11, 5)));
        assert!(!cna.is_trading_day(date(2027, 2, 8)));
        assert!(!cna.is_trading_day(date(2027, 1, 1)));
        assert_eq!(cna.holiday_source().as_str(), "quote");
        // The file changes: another calendar keeps the dates read at the build.
        std::fs::write(&path, "2027-02-09\n").unwrap();
        let swapped = all.with_calendar(None);
        let cna = swapped.get(Market::CnA).unwrap();
        assert!(!cna.is_trading_day(date(2026, 11, 5)));
        assert!(cna.is_trading_day(date(2027, 2, 9)));
        assert_eq!(
            cna.holiday_source(),
            &HolidaySource::Loaded {
                path: path.clone(),
                count: 2
            }
        );
        // A build reads it again.
        let rebuilt = QueueSchedule::build(&[src], None).unwrap();
        assert!(!rebuilt.get(Market::CnA).unwrap().is_trading_day(date(2027, 2, 9)));
    }

    #[test]
    fn schedules_refuse_invalid_sections() {
        let params = MarketParams::cna_default();
        let bad = section(&[("09:30", "11:30"), ("11:00", "14:55")], 15);
        assert!(
            MarketQueueSchedule::new(params.clone(), &bad, HolidayCalendar::new(), HolidaySource::None)
                .unwrap_err()
                .contains("overlaps")
        );
        let fx = MarketParams::fx_default();
        let err = MarketQueueSchedule::new(
            fx,
            &section(&[("09:30", "16:00")], 15),
            HolidayCalendar::new(),
            HolidaySource::None,
        )
        .unwrap_err();
        assert!(err.contains("day_cutoff"), "{err}");
    }
}
