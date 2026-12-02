//! The trading calendar of the target day ([`PositionCalendar`]) and where it comes from.
//!
//! | `[calendar] source` | Calendar |
//! |---|---|
//! | `file` (default) | `[targets] holidays_file`, or the trading weekdays alone when it is empty |
//! | `quote` | kunlun-quote's A-share calendar for the years it covers, the holiday file for the others |
//!
//! With `source = "quote"` the calendar arrives over K18 ([`crate::quote`]): pushed to the
//! subscription, which declares the `calendar` feature (`[quote] source = "subscribe"`), or carried
//! by the answer of the first `0x14` query and of the first one every
//! [`CALENDAR_REFRESH_US`](crate::quote::client::CALENDAR_REFRESH_US) after it (`"service"`).
//! Until kunlun-quote answers, the calendar cached by the last run stands in for it:
//!
//! | Situation | Calendar | Origin |
//! |---|---|---|
//! | kunlun-quote sent a calendar | that calendar merged with the holiday file | `quote` |
//! | no calendar from kunlun-quote yet, a valid cache | the cached calendar merged the same way | `cache` |
//! | neither, a holiday file | the holiday file alone | `file` |
//! | neither, no holiday file | the trading weekdays alone | `weekdays` |
//!
//! A calendar from kunlun-quote is used whatever its version (a version below the one in use is
//! logged as `version.regressed`); its provisional days (1 January of a year without a published
//! calendar) are holidays like the others ([`merge_with_fallback`]). It replaces the calendar as a
//! whole ([`SwappableCalendar`]), so the next target change decides its day with it, and is
//! written to `{[position] data_dir}/{[calendar] cache_dir}/cna.json` with
//! `cna_holidays.generated.txt` next to it. kunlun-quote sends no calendar while it has none
//! (version 0); the cache or the holiday file then stays in use.
//!
//! The same calendar says whether a trading day of the engine is a trading day of its market
//! ([`PositionCalendar::is_trading_day`]): the `session` of the total, fund, and account rows.
//!
//! Log events (target `position.calendar`): `loaded`, `applied`, `unchanged`, `version.regressed`,
//! `invalid`, `ignored`, `cache.write.failed`, `unsupported`, `no.link`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::NaiveDate;
use kunlun_common::market::trading_calendar::cache::{merge_with_fallback, CalendarCache};
use kunlun_common::market::trading_calendar::{ymd, CalendarSnapshot};
use kunlun_common::market::{HolidayCalendar, Market, MarketParams, SwappableCalendar};
use serde_json::{json, Value};
use tracing::{debug, info, warn};

use crate::config::CalendarSourceKind;
use crate::engine::day::{date_key, key_date};
use crate::metrics::PositionMetrics;

/// Read the A-share holidays of `file` (one `YYYY-MM-DD` per line); the file must exist.
pub fn read_holiday_file(file: &Path) -> Result<HolidayCalendar, String> {
    if !file.is_file() {
        return Err(format!("{}: no such file", file.display()));
    }
    let mut cal = HolidayCalendar::new();
    cal.load_file(Market::CnA, file)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(cal)
}

/// Where the trading days of the target day come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalendarOrigin {
    /// Trading weekdays only: no holiday file, no calendar of kunlun-quote.
    #[default]
    Weekdays,
    /// `[targets] holidays_file`.
    File,
    /// The calendar of kunlun-quote cached by an earlier run, with the holiday file.
    Cache,
    /// The calendar kunlun-quote sent, with the holiday file.
    Quote,
}

impl CalendarOrigin {
    /// Text form: `weekdays`, `file`, `cache`, `quote`.
    pub const fn as_str(self) -> &'static str {
        match self {
            CalendarOrigin::Weekdays => "weekdays",
            CalendarOrigin::File => "file",
            CalendarOrigin::Cache => "cache",
            CalendarOrigin::Quote => "quote",
        }
    }
}

impl std::fmt::Display for CalendarOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How kunlun-quote's calendar reaches the service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalendarLinkKind {
    /// It does not: `[calendar] source = "file"`, or no `[quote]` connection to carry it.
    #[default]
    None,
    /// Pushed to the K18 subscription, which declares the `calendar` feature.
    Subscribe,
    /// Carried by the answers of `0x14` queries that ask for it.
    Service,
}

impl CalendarLinkKind {
    /// Text form: `none`, `subscribe`, `service`.
    pub const fn as_str(self) -> &'static str {
        match self {
            CalendarLinkKind::None => "none",
            CalendarLinkKind::Subscribe => "subscribe",
            CalendarLinkKind::Service => "service",
        }
    }
}

/// What the calendar in use took from a calendar of kunlun-quote.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotInfo {
    version: u64,
    sha256: String,
    years: Vec<i32>,
    provisional: Vec<NaiveDate>,
    as_of_us: i64,
}

impl SnapshotInfo {
    fn of(s: &CalendarSnapshot) -> Self {
        Self {
            version: s.version,
            sha256: s.sha256.clone(),
            years: s.years.clone(),
            provisional: s.provisional.clone(),
            as_of_us: s.as_of_us,
        }
    }
}

/// What changes while the service runs.
#[derive(Debug, Default)]
struct State {
    origin: CalendarOrigin,
    /// The calendar of kunlun-quote in use (sent, or cached); `None` while the holiday file or the
    /// trading weekdays alone decide.
    snapshot: Option<SnapshotInfo>,
    link: CalendarLinkKind,
    /// A `0x14` answer that was asked for the calendar carried none (logged once until a calendar
    /// arrives).
    unsupported: bool,
    metrics: Option<Arc<PositionMetrics>>,
}

/// The trading calendar of the target day, shared by the engine (which reads it), the quote
/// source (which hands it kunlun-quote's calendars), and the administration interface.
#[derive(Debug)]
pub struct PositionCalendar {
    cal: SwappableCalendar,
    /// The holidays of `[targets] holidays_file` (none without one).
    fallback: HolidayCalendar,
    file: Option<PathBuf>,
    /// The cache of kunlun-quote's calendar; `Some` exactly with `[calendar] source = "quote"`.
    cache: Option<CalendarCache>,
    state: Mutex<State>,
}

impl Default for PositionCalendar {
    fn default() -> Self {
        Self::weekdays()
    }
}

impl PositionCalendar {
    /// The trading weekdays alone (`[calendar] source = "file"` without a holiday file).
    pub fn weekdays() -> Self {
        Self {
            cal: SwappableCalendar::default(),
            fallback: HolidayCalendar::new(),
            file: None,
            cache: None,
            state: Mutex::new(State::default()),
        }
    }

    /// The holidays of `file` alone (`[calendar] source = "file"`).
    pub fn from_file(file: &Path, holidays: HolidayCalendar) -> Self {
        Self {
            cal: SwappableCalendar::new(holidays.clone()),
            fallback: holidays,
            file: Some(file.to_path_buf()),
            cache: None,
            state: Mutex::new(State {
                origin: CalendarOrigin::File,
                ..State::default()
            }),
        }
    }

    /// The calendar at startup, from the holiday file `fallback` (path and holidays) and, with
    /// `cache` (`[calendar] source = "quote"`), the calendar cached there merged with it.
    pub fn start(fallback: Option<(PathBuf, HolidayCalendar)>, cache: Option<CalendarCache>) -> Self {
        let (file, holidays) = match fallback {
            Some((path, holidays)) => (Some(path), holidays),
            None => (None, HolidayCalendar::new()),
        };
        let base = if file.is_some() {
            CalendarOrigin::File
        } else {
            CalendarOrigin::Weekdays
        };
        let cached = cache.as_ref().and_then(CalendarCache::load);
        let state = State {
            origin: if cached.is_some() { CalendarOrigin::Cache } else { base },
            snapshot: cached.as_ref().map(SnapshotInfo::of),
            ..State::default()
        };
        let cal = Self {
            cal: SwappableCalendar::new(merge_with_fallback(cached.as_ref(), &holidays)),
            fallback: holidays,
            file,
            cache,
            state: Mutex::new(state),
        };
        let file_text = cal
            .file
            .as_ref()
            .map_or_else(|| "-".to_string(), |p| p.display().to_string());
        match (&cal.cache, &cached) {
            (Some(c), Some(s)) =>
                info!(
                    "position.calendar: loaded source=quote origin=cache version={} sha256={} years={:?} holidays={} file=\"{file_text}\" dir=\"{}\"",
                    s.version,
                    s.sha256,
                    s.years,
                    cal.holiday_count(),
                    c.dir().display()
                ),
            (Some(c), None) =>
                info!(
                    "position.calendar: loaded source=quote origin={base} version=- holidays={} file=\"{file_text}\" dir=\"{}\" rsn=\"no cached calendar: the {} until kunlun-quote answers\"",
                    cal.holiday_count(),
                    c.dir().display(),
                    if base == CalendarOrigin::File { "holiday file is used" } else { "trading weekdays alone decide" }
                ),
            (None, _) => info!("position.calendar: loaded source=file origin={base} holidays={} file=\"{file_text}\"", cal.holiday_count()),
        }
        cal
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `[calendar] source`.
    pub fn source(&self) -> CalendarSourceKind {
        if self.cache.is_some() {
            CalendarSourceKind::Quote
        } else {
            CalendarSourceKind::File
        }
    }

    /// The calendar every target-day decision reads; clones see every calendar applied later.
    pub fn calendar(&self) -> &SwappableCalendar {
        &self.cal
    }

    /// Whether `day` (`YYYYMMDD`) is a trading day of the market of `params` by the calendar in
    /// use: a trading weekday of the market that the calendar does not list as a holiday
    /// ([`super::day::is_trading_day`]); `None` for a key that is not a date.
    pub fn is_trading_day(&self, params: &MarketParams, day: u32) -> Option<bool> {
        key_date(day).map(|d| super::day::is_trading_day(params, &self.cal, d))
    }

    /// Where the calendar in use came from.
    pub fn origin(&self) -> CalendarOrigin {
        self.state().origin
    }

    /// Version of kunlun-quote's calendar in use (sent or cached); `None` without one.
    pub fn version(&self) -> Option<u64> {
        self.state().snapshot.as_ref().map(|s| s.version)
    }

    /// Years kunlun-quote's calendar in use covers.
    pub fn years(&self) -> Vec<i32> {
        self.state()
            .snapshot
            .as_ref()
            .map(|s| s.years.clone())
            .unwrap_or_default()
    }

    /// How kunlun-quote's calendar reaches the service.
    pub fn link(&self) -> CalendarLinkKind {
        self.state().link
    }

    /// Record how kunlun-quote's calendar reaches the service.
    pub fn set_link(&self, link: CalendarLinkKind) {
        self.state().link = link;
    }

    /// Keep the `calendar_version` gauge of `metrics` equal to the version in use.
    pub fn attach_metrics(&self, metrics: Arc<PositionMetrics>) {
        let mut st = self.state();
        PositionMetrics::set(&metrics.calendar_version, st.snapshot.as_ref().map_or(0, |s| s.version));
        st.metrics = Some(metrics);
    }

    /// A-share holidays in use.
    fn holiday_count(&self) -> usize {
        self.cal.load().holiday_count(Market::CnA)
    }

    /// Use `snapshot` from kunlun-quote: merged with the holiday file it replaces the calendar
    /// whatever its version, then it is cached. Returns whether the calendar was replaced: a
    /// snapshot that fails its checks is ignored, one equal to the calendar in use changes
    /// nothing, and so does any with `[calendar] source = "file"`.
    pub fn apply(&self, snapshot: &CalendarSnapshot) -> bool {
        let Some(cache) = &self.cache else {
            debug!(
                "position.calendar: ignored version={} rsn=\"[calendar] source is not quote\"",
                snapshot.version
            );
            return false;
        };
        if let Err(e) = snapshot.validate() {
            warn!(
                "position.calendar: invalid version={} err=\"{}\" rsn=\"the calendar in use is kept\"",
                snapshot.version,
                e.replace('"', "'")
            );
            return false;
        }
        let mut st = self.state();
        st.unsupported = false;
        let current = st.snapshot.as_ref();
        if st.origin == CalendarOrigin::Quote
            && current.is_some_and(|s| s.version == snapshot.version && s.sha256 == snapshot.sha256)
        {
            debug!(
                "position.calendar: unchanged version={} sha256={}",
                snapshot.version, snapshot.sha256
            );
            return false;
        }
        if let Some(from) = current.filter(|s| snapshot.version < s.version) {
            warn!(
                "position.calendar: version.regressed from={} from.origin={} to={} rsn=\"kunlun-quote's calendar is used whatever its version\" hint=\"its calendar was rebuilt\"",
                from.version,
                st.origin,
                snapshot.version
            );
        }
        self.cal.replace(merge_with_fallback(Some(snapshot), &self.fallback));
        st.origin = CalendarOrigin::Quote;
        st.snapshot = Some(SnapshotInfo::of(snapshot));
        if let Some(m) = &st.metrics {
            PositionMetrics::set(&m.calendar_version, snapshot.version);
        }
        if let Err(e) = cache.store(snapshot) {
            warn!(
                "position.calendar: cache.write.failed dir=\"{}\" err=\"{e}\" rsn=\"a restart uses the previous cache or the holiday file until kunlun-quote answers\"",
                cache.dir().display()
            );
        }
        info!(
            "position.calendar: applied version={} sha256={} years={:?} holidays={} provisional={} in.use={} origin=quote",
            snapshot.version,
            snapshot.sha256,
            snapshot.years,
            snapshot.holidays.len(),
            snapshot.provisional.len(),
            self.holiday_count()
        );
        true
    }

    /// A `0x14` answer that was asked for the calendar carried none: kunlun-quote does not serve
    /// it, or has none yet. Logged once until a calendar arrives.
    pub fn no_calendar_answered(&self) {
        let mut st = self.state();
        if !st.unsupported {
            st.unsupported = true;
            info!(
                "position.calendar: unsupported origin={} rsn=\"the answer carries no calendar\" hint=\"kunlun-quote does not serve the calendar; the cache and the holiday file are used\"",
                st.origin
            );
        }
    }

    /// State for `/admin/targets`.
    pub fn status(&self) -> Value {
        let cal = self.cal.load();
        let st = self.state();
        let snap = st.snapshot.as_ref();
        json!({
            "source": self.source().as_str(),
            "origin": st.origin.as_str(),
            "link": st.link.as_str(),
            "version": snap.map(|s| s.version),
            "sha256": snap.map(|s| s.sha256.clone()),
            "years": snap.map(|s| s.years.clone()).unwrap_or_default(),
            "provisional": snap.map(|s| s.provisional.iter().map(|d| d.format(ymd::FORMAT).to_string()).collect::<Vec<_>>()).unwrap_or_default(),
            "as_of_us": snap.map(|s| s.as_of_us),
            "holidays_file": self.file.as_ref().map(|p| p.display().to_string()),
            "cache_dir": self.cache.as_ref().map(|c| c.dir().display().to_string()),
            "holidays": cal.holiday_count(Market::CnA),
            "last_holiday": cal.last_holiday(Market::CnA).map(date_key),
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use kunlun_common::market::trading_calendar::sha256_of;
    use kunlun_common::market::{MarketParams, TradingCalendar};

    use super::*;
    use crate::targets::TargetCalendar;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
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
            sha256: sha256_of(&holidays, &provisional),
            years,
            holidays,
            provisional,
            overrides: vec![],
            as_of_us: 1_793_930_112_000_000,
        }
    }

    fn at(rfc3339: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Utc)
    }

    /// The holiday file of the tests: 2026-11-11 (a Wednesday) and 2027-01-04.
    fn file() -> (PathBuf, HolidayCalendar) {
        let mut h = HolidayCalendar::new();
        h.add_holiday(Market::CnA, d(2026, 11, 11));
        h.add_holiday(Market::CnA, d(2027, 1, 4));
        (PathBuf::from("cna_holidays.txt"), h)
    }

    #[test]
    fn the_cache_then_quote_whatever_its_version_over_the_holiday_file() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = CalendarCache::new(tmp.path().join("calendar"));
        let metrics = Arc::new(PositionMetrics::default());

        // No cache: the holiday file alone.
        let cal = PositionCalendar::start(Some(file()), Some(cache.clone()));
        cal.attach_metrics(metrics.clone());
        assert_eq!(
            (cal.source(), cal.origin(), cal.version()),
            (CalendarSourceKind::Quote, CalendarOrigin::File, None)
        );
        assert!(!cal.calendar().is_trading_day(Market::CnA, d(2026, 11, 11)));
        assert_eq!(PositionMetrics::get(&metrics.calendar_version), 0);

        // kunlun-quote's calendar decides 2026 (the 11th trades, the 12th does not); the holiday
        // file still decides 2027. It is cached.
        let v5 = snapshot(5, vec![2026], vec![d(2026, 11, 12)], vec![]);
        assert!(cal.apply(&v5));
        assert_eq!(
            (cal.origin(), cal.version(), cal.years()),
            (CalendarOrigin::Quote, Some(5), vec![2026])
        );
        assert!(cal.calendar().is_trading_day(Market::CnA, d(2026, 11, 11)));
        assert!(!cal.calendar().is_trading_day(Market::CnA, d(2026, 11, 12)));
        assert!(!cal.calendar().is_trading_day(Market::CnA, d(2027, 1, 4)));
        assert_eq!(cache.read(), Ok(Some(v5.clone())));
        assert_eq!(PositionMetrics::get(&metrics.calendar_version), 5);
        // The same calendar again changes nothing; a broken one is ignored.
        assert!(!cal.apply(&v5));
        let broken = CalendarSnapshot {
            sha256: v5.sha256.clone(),
            ..snapshot(6, vec![2026], vec![d(2026, 11, 13)], vec![])
        };
        assert!(!cal.apply(&broken));
        assert_eq!(cal.version(), Some(5));

        // A restart starts from the cache; kunlun-quote's calendar wins even with a lower version.
        let restarted = PositionCalendar::start(Some(file()), Some(cache.clone()));
        assert_eq!(
            (restarted.origin(), restarted.version()),
            (CalendarOrigin::Cache, Some(5))
        );
        assert!(!restarted.calendar().is_trading_day(Market::CnA, d(2026, 11, 12)));
        let v2 = snapshot(2, vec![2026], vec![d(2026, 11, 13)], vec![]);
        assert!(restarted.apply(&v2));
        assert_eq!(
            (restarted.origin(), restarted.version()),
            (CalendarOrigin::Quote, Some(2))
        );
        assert!(restarted.calendar().is_trading_day(Market::CnA, d(2026, 11, 12)));
        assert!(!restarted.calendar().is_trading_day(Market::CnA, d(2026, 11, 13)));
        assert_eq!(cache.read(), Ok(Some(v2)));
        let st = restarted.status();
        assert_eq!(
            (
                st["source"].as_str(),
                st["origin"].as_str(),
                st["version"].as_u64(),
                st["link"].as_str()
            ),
            (Some("quote"), Some("quote"), Some(2), Some("none"))
        );
        assert_eq!(st["years"], json!([2026]));

        // With [calendar] source = "file" nothing of kunlun-quote is read or used.
        let file_only = PositionCalendar::start(Some(file()), None);
        assert_eq!(
            (file_only.source(), file_only.origin(), file_only.version()),
            (CalendarSourceKind::File, CalendarOrigin::File, None)
        );
        assert!(!file_only.apply(&v5));
        assert!(!file_only.calendar().is_trading_day(Market::CnA, d(2026, 11, 11)));
        assert_eq!(PositionCalendar::start(None, None).origin(), CalendarOrigin::Weekdays);
    }

    #[test]
    fn trading_days_are_trading_weekdays_without_a_holiday() {
        let p = MarketParams::cna_default();
        // The holiday file lists Wednesday 2026-11-11.
        let cal = PositionCalendar::start(Some(file()), None);
        assert_eq!(cal.is_trading_day(&p, 20261110), Some(true), "a Tuesday");
        assert_eq!(cal.is_trading_day(&p, 20261111), Some(false), "a holiday");
        assert_eq!(
            (cal.is_trading_day(&p, 20261114), cal.is_trading_day(&p, 20261115)),
            (Some(false), Some(false)),
            "a weekend"
        );
        assert_eq!(cal.is_trading_day(&p, 20261340), None, "not a date");
        // The trading weekdays alone; and a market that trades every day.
        let weekdays = PositionCalendar::weekdays();
        assert_eq!(
            (
                weekdays.is_trading_day(&p, 20261111),
                weekdays.is_trading_day(&p, 20261114)
            ),
            (Some(true), Some(false))
        );
        let mut every_day = p.clone();
        every_day.trading_weekdays = vec![1, 2, 3, 4, 5, 6, 7];
        assert_eq!(cal.is_trading_day(&every_day, 20261114), Some(true));
        // A calendar of kunlun-quote applied later decides from then on.
        let tmp = tempfile::tempdir().unwrap();
        let quote = PositionCalendar::start(None, Some(CalendarCache::new(tmp.path().join("calendar"))));
        assert_eq!(quote.is_trading_day(&p, 20261112), Some(true));
        assert!(quote.apply(&snapshot(1, vec![2026], vec![d(2026, 11, 12)], vec![])));
        assert_eq!(quote.is_trading_day(&p, 20261112), Some(false));
    }

    #[test]
    fn a_provisional_new_year_is_a_holiday() {
        // 2027 has no published calendar yet: its 1 January (a Friday) is provisional.
        let tmp = tempfile::tempdir().unwrap();
        let cal = PositionCalendar::start(None, Some(CalendarCache::new(tmp.path().join("calendar"))));
        let s = snapshot(3, vec![2026], vec![d(2026, 10, 1)], vec![d(2027, 1, 1)]);
        assert!(cal.apply(&s));
        assert!(!cal.calendar().is_trading_day(Market::CnA, d(2027, 1, 1)));
        // Thursday 2026-12-31 after the close: the next trading day is Monday 2027-01-04.
        let target = TargetCalendar::from(cal);
        assert_eq!(
            target.rule_day(at("2026-12-31T07:30:00Z"), &MarketParams::cna_default()),
            20270104
        );
        assert_eq!(target.status()["provisional"], json!(["2027-01-01"]));
    }

    #[test]
    fn a_new_calendar_moves_the_target_day_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let target = TargetCalendar::from(PositionCalendar::start(
            None,
            Some(CalendarCache::new(tmp.path().join("calendar"))),
        ));
        let p = MarketParams::cna_default();
        // Tuesday 2026-11-10 16:00 Shanghai: Wednesday.
        let evening = at("2026-11-10T08:00:00Z");
        assert_eq!(target.rule_day(evening, &p), 20261111);
        // kunlun-quote publishes Wednesday as a holiday: the same change now gets Thursday.
        assert!(target
            .shared()
            .apply(&snapshot(1, vec![2026], vec![d(2026, 11, 11)], vec![])));
        assert_eq!(target.rule_day(evening, &p), 20261112);
        assert_eq!(target.effective_day(evening, &p, Some(20261110)), 20261112);
        assert_eq!(target.origin(), CalendarOrigin::Quote);
    }

    #[test]
    fn answers_without_a_calendar_are_noted_once() {
        let tmp = tempfile::tempdir().unwrap();
        let cal = PositionCalendar::start(Some(file()), Some(CalendarCache::new(tmp.path().join("calendar"))));
        cal.no_calendar_answered();
        cal.no_calendar_answered();
        assert!(cal.state().unsupported);
        assert!(cal.apply(&snapshot(1, vec![2026], vec![], vec![])));
        assert!(!cal.state().unsupported, "a calendar ends it");
        cal.set_link(CalendarLinkKind::Service);
        assert_eq!(
            (cal.link(), cal.status()["link"].as_str()),
            (CalendarLinkKind::Service, Some("service"))
        );
    }
}
