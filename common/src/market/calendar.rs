//! Trading calendar and trading session interfaces.
//!
//! - [`TradingCalendar`]: whether a given day is a trading day for a market (handles holidays).
//! - [`TradingSession`]: which session phase a market is in at a given moment.
//!
//! The default implementations [`AlwaysOpen`]/[`AlwaysOpenSession`] are always open, so the
//! engine and services keep working without calendar configuration; [`HolidayCalendar`] reads
//! a holiday file with one `YYYY-MM-DD` per line; [`SwappableCalendar`] is a holiday calendar
//! replaced as a whole while in use (the trading calendar kunlun-quote distributes);
//! `ScheduledSession` (`timezone` feature) combines the session table of
//! [`super::MarketParams`] with the calendar.
//!
//! The calendar only affects order acceptance; it never stops the whole process from starting.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use arc_swap::ArcSwap;
use chrono::NaiveDate;

use super::Market;

/// Session phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionPhase {
    /// Market closed
    Closed,
    /// Opening auction
    OpeningAuction,
    /// Continuous trading
    Continuous,
    /// Closing auction
    ClosingAuction,
}

impl SessionPhase {
    /// Whether orders are accepted (both auction and continuous trading phases accept orders).
    pub const fn accepts_orders(self) -> bool {
        !matches!(self, SessionPhase::Closed)
    }
}

/// Trading calendar.
pub trait TradingCalendar: Send + Sync {
    /// Whether the given date is a trading day for the market.
    fn is_trading_day(&self, market: Market, date: NaiveDate) -> bool;
}

/// Trading session.
pub trait TradingSession: Send + Sync {
    /// Session phase at the given UTC instant.
    fn phase(&self, market: Market, now: chrono::DateTime<chrono::Utc>) -> SessionPhase;

    /// Whether orders are accepted.
    fn accepts_orders(&self, market: Market, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.phase(market, now).accepts_orders()
    }
}

/// Every day is a trading day.
#[derive(Debug, Clone, Copy, Default)]
pub struct AlwaysOpen;

impl TradingCalendar for AlwaysOpen {
    fn is_trading_day(&self, _market: Market, _date: NaiveDate) -> bool {
        true
    }
}

/// Always in the continuous trading phase.
#[derive(Debug, Clone, Copy, Default)]
pub struct AlwaysOpenSession;

impl TradingSession for AlwaysOpenSession {
    fn phase(&self, _market: Market, _now: chrono::DateTime<chrono::Utc>) -> SessionPhase {
        SessionPhase::Continuous
    }
}

/// Determines trading days from a holiday list; dates not listed are trading days
/// (weekday restrictions are handled by the session-phase logic).
#[derive(Debug, Clone, Default)]
pub struct HolidayCalendar {
    holidays: HashMap<Market, BTreeSet<NaiveDate>>,
}

impl HolidayCalendar {
    /// Empty calendar.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a holiday.
    pub fn add_holiday(&mut self, market: Market, date: NaiveDate) {
        self.holidays.entry(market).or_default().insert(date);
    }

    /// Load from text content: one `YYYY-MM-DD` per line; text after `#` is a comment;
    /// blank lines are skipped.
    pub fn parse_into(&mut self, market: Market, text: &str) -> Result<usize, String> {
        let mut count = 0;
        for (lineno, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let date = NaiveDate::parse_from_str(line, "%Y-%m-%d")
                .map_err(|e| format!("line {}: date {line:?} is malformed: {e}", lineno + 1))?;
            self.add_holiday(market, date);
            count += 1;
        }
        Ok(count)
    }

    /// Load from a file; a missing file means no holidays.
    pub fn load_file(&mut self, market: Market, path: impl AsRef<Path>) -> Result<usize, String> {
        let path = path.as_ref();
        match std::fs::read_to_string(path) {
            Ok(text) => self.parse_into(market, &text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(format!("failed to read calendar {}: {e}", path.display())),
        }
    }

    /// Number of holidays for the given market.
    pub fn holiday_count(&self, market: Market) -> usize {
        self.holidays.get(&market).map_or(0, BTreeSet::len)
    }

    /// Latest holiday of the given market.
    pub fn last_holiday(&self, market: Market) -> Option<NaiveDate> {
        self.holidays.get(&market).and_then(|set| set.last().copied())
    }

    /// Every holiday of the given market, ascending.
    pub fn dates(&self, market: Market) -> Vec<NaiveDate> {
        self.holidays
            .get(&market)
            .map_or_else(Vec::new, |set| set.iter().copied().collect())
    }
}

impl TradingCalendar for HolidayCalendar {
    fn is_trading_day(&self, market: Market, date: NaiveDate) -> bool {
        !self.holidays.get(&market).is_some_and(|set| set.contains(&date))
    }
}

/// A [`HolidayCalendar`] replaced as a whole while in use.
///
/// Clones share one calendar: a [`SwappableCalendar::replace`] through any clone is seen by
/// every other one. Readers take the current calendar without locking (`ArcSwap`), and each
/// [`TradingCalendar::is_trading_day`] call reads it once, so a check never mixes two calendars.
#[derive(Clone)]
pub struct SwappableCalendar {
    current: Arc<ArcSwap<HolidayCalendar>>,
}

impl std::fmt::Debug for SwappableCalendar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cal = self.current.load();
        f.debug_struct("SwappableCalendar")
            .field("cna_holidays", &cal.holiday_count(Market::CnA))
            .field("fx_holidays", &cal.holiday_count(Market::Fx))
            .finish()
    }
}

impl Default for SwappableCalendar {
    fn default() -> Self {
        Self::new(HolidayCalendar::new())
    }
}

impl SwappableCalendar {
    /// A calendar starting with `calendar`.
    pub fn new(calendar: HolidayCalendar) -> Self {
        Self {
            current: Arc::new(ArcSwap::from_pointee(calendar)),
        }
    }

    /// Replaces the calendar of every clone at once; returns the previous one.
    pub fn replace(&self, calendar: HolidayCalendar) -> Arc<HolidayCalendar> {
        self.current.swap(Arc::new(calendar))
    }

    /// The calendar in use.
    pub fn load(&self) -> Arc<HolidayCalendar> {
        self.current.load_full()
    }
}

impl TradingCalendar for SwappableCalendar {
    fn is_trading_day(&self, market: Market, date: NaiveDate) -> bool {
        self.current.load().is_trading_day(market, date)
    }
}

/// Determines session phases from the market parameters' timezone, day-rollover time,
/// trading weekdays, and session table, combined with the trading calendar.
#[cfg(feature = "timezone")]
pub struct ScheduledSession {
    params: HashMap<Market, super::MarketParams>,
    calendar: std::sync::Arc<dyn TradingCalendar>,
}

#[cfg(feature = "timezone")]
impl ScheduledSession {
    /// Create; markets without parameters are always treated as closed.
    pub fn new(
        params: impl IntoIterator<Item = super::MarketParams>,
        calendar: std::sync::Arc<dyn TradingCalendar>,
    ) -> Self {
        Self {
            params: params.into_iter().map(|p| (p.market, p)).collect(),
            calendar,
        }
    }
}

#[cfg(feature = "timezone")]
impl TradingSession for ScheduledSession {
    fn phase(&self, market: Market, now: chrono::DateTime<chrono::Utc>) -> SessionPhase {
        let Some(p) = self.params.get(&market) else {
            return SessionPhase::Closed;
        };
        let Ok(local) = p.local_time(now) else {
            return SessionPhase::Closed;
        };
        if !self.calendar.is_trading_day(market, p.trading_date_at_local(local)) {
            return SessionPhase::Closed;
        }
        p.session_phase_at_local(local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn always_open_defaults() {
        assert!(AlwaysOpen.is_trading_day(Market::Fx, d(2026, 1, 1)));
        let now = chrono::Utc::now();
        assert_eq!(AlwaysOpenSession.phase(Market::CnA, now), SessionPhase::Continuous);
        assert!(AlwaysOpenSession.accepts_orders(Market::Fx, now));
        assert!(!SessionPhase::Closed.accepts_orders());
    }

    #[test]
    fn holiday_calendar_parses_lines() {
        let mut cal = HolidayCalendar::new();
        let n = cal
            .parse_into(Market::CnA, "# holiday\n2026-01-01\n\n2026-02-17  # note\n")
            .unwrap();
        assert_eq!(n, 2);
        assert_eq!(cal.holiday_count(Market::CnA), 2);
        assert_eq!(cal.last_holiday(Market::CnA), Some(d(2026, 2, 17)));
        assert_eq!(cal.last_holiday(Market::Fx), None);
        assert!(!cal.is_trading_day(Market::CnA, d(2026, 1, 1)));
        assert!(cal.is_trading_day(Market::Fx, d(2026, 1, 1)));
        assert!(cal.is_trading_day(Market::CnA, d(2026, 1, 2)));
        assert!(cal.parse_into(Market::CnA, "2026/01/01").is_err());
    }

    #[test]
    fn holiday_calendar_missing_file_is_empty() {
        let mut cal = HolidayCalendar::new();
        assert_eq!(cal.load_file(Market::Fx, "./no/such/calendar.txt").unwrap(), 0);
    }

    #[test]
    fn holiday_calendar_lists_dates_in_order() {
        let mut cal = HolidayCalendar::new();
        cal.add_holiday(Market::CnA, d(2027, 1, 1));
        cal.add_holiday(Market::CnA, d(2026, 10, 7));
        cal.add_holiday(Market::CnA, d(2026, 10, 7));
        cal.add_holiday(Market::Fx, d(2026, 12, 25));
        assert_eq!(cal.dates(Market::CnA), vec![d(2026, 10, 7), d(2027, 1, 1)]);
        assert_eq!(cal.dates(Market::Fx), vec![d(2026, 12, 25)]);
        assert!(HolidayCalendar::new().dates(Market::CnA).is_empty());
    }

    #[test]
    fn swappable_calendar_replacement_is_seen_by_every_clone() {
        let mut first = HolidayCalendar::new();
        first.add_holiday(Market::CnA, d(2026, 10, 7));
        let cal = SwappableCalendar::new(first);
        let shared = cal.clone();
        let as_trait: std::sync::Arc<dyn TradingCalendar> = std::sync::Arc::new(cal.clone());
        assert!(!shared.is_trading_day(Market::CnA, d(2026, 10, 7)));
        assert!(shared.is_trading_day(Market::CnA, d(2027, 1, 1)));
        let mut second = HolidayCalendar::new();
        second.add_holiday(Market::CnA, d(2027, 1, 1));
        let previous = cal.replace(second);
        assert_eq!(previous.dates(Market::CnA), vec![d(2026, 10, 7)]);
        // Every clone and every trait object sees the new calendar at once.
        assert!(shared.is_trading_day(Market::CnA, d(2026, 10, 7)));
        assert!(!shared.is_trading_day(Market::CnA, d(2027, 1, 1)));
        assert!(!as_trait.is_trading_day(Market::CnA, d(2027, 1, 1)));
        assert_eq!(shared.load().dates(Market::CnA), vec![d(2027, 1, 1)]);
        assert!(format!("{shared:?}").contains("cna_holidays: 1"));
        assert!(SwappableCalendar::default().is_trading_day(Market::CnA, d(2027, 1, 1)));
    }

    #[cfg(feature = "timezone")]
    #[test]
    fn scheduled_session_respects_holidays() {
        use chrono::TimeZone;
        let mut cal = HolidayCalendar::new();
        cal.add_holiday(Market::CnA, d(2026, 1, 5));
        let s = ScheduledSession::new([super::super::MarketParams::cna_default()], std::sync::Arc::new(cal));
        let holiday = chrono::Utc.with_ymd_and_hms(2026, 1, 5, 2, 0, 0).unwrap();
        let normal = chrono::Utc.with_ymd_and_hms(2026, 1, 6, 2, 0, 0).unwrap();
        assert_eq!(s.phase(Market::CnA, holiday), SessionPhase::Closed);
        assert_eq!(s.phase(Market::CnA, normal), SessionPhase::Continuous);
        assert_eq!(s.phase(Market::Fx, normal), SessionPhase::Closed);
    }
}
