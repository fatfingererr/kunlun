//! Trading date conversion, call auction windows, and date rollover detection by market time zone.
//!
//! - [`trading_date_at`]: Determines the trading date of a UTC instant from the market
//!   time zone and rollover cutoff.
//! - [`CallAuctionWindows`]: Call auction intervals. The upstream gate accepts only
//!   Day limit orders during these intervals and rejects market, IOC, and FOK orders.
//! - [`MarketSessionState`]: Thread-safe trading date state for background workers
//!   that rotate WAL or journal files by trading date.
//!
//! The time zone and rollover cutoff come from configuration (see [`crate::market::MarketParams`]);
//! this module hardcodes neither.

use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;

use crate::market::{MarketParams, SessionKind};

/// Encodes a date as a `YYYYMMDD` u64 (for example, 2026-01-05 → 20260105).
#[inline]
pub fn yyyymmdd_u64(date: NaiveDate) -> u64 {
    (date.year() as u64) * 10_000 + (date.month() as u64) * 100 + (date.day() as u64)
}

/// Determines the trading date of `now_utc` in time zone `tz`.
///
/// At or after the cutoff, the trading date is the current local date; before it,
/// the trading date is the prior local date. The interval from one cutoff to the next
/// is one trading date. A 00:00 cutoff gives the calendar date.
///
/// This applies a backward-looking cutoff, such as for data directories partitioned
/// by trading date. If a market rolls into the *next* trading date at cutoff (for
/// example, FX at 17:00 New York time), use [`MarketParams::trading_date`] instead.
pub fn trading_date_at(now_utc: chrono::DateTime<Utc>, tz: Tz, cutoff: NaiveTime) -> u64 {
    let local = now_utc.with_timezone(&tz);
    let date = local.date_naive();
    if local.time() >= cutoff {
        yyyymmdd_u64(date)
    } else {
        yyyymmdd_u64(date.pred_opt().unwrap_or(date))
    }
}

/// Parses `HH:MM` into [`NaiveTime`], returning `None` on failure.
pub fn parse_hhmm(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

/// Call auction intervals in market local time, inclusive at start and exclusive at end.
///
/// An empty list disables the check, so [`CallAuctionWindows::contains_time`] always
/// returns `false`. Stored in `Arc<[..]>`; cloning only increments a reference count.
#[derive(Debug, Clone)]
pub struct CallAuctionWindows {
    windows: Arc<[(NaiveTime, NaiveTime)]>,
}

impl Default for CallAuctionWindows {
    /// Empty list that disables the check.
    fn default() -> Self {
        Self {
            windows: Arc::from(Vec::<(NaiveTime, NaiveTime)>::new()),
        }
    }
}

impl CallAuctionWindows {
    /// Parses a comma-separated list of `HH:MM-HH:MM` ranges, such as
    /// `"09:15-09:25,14:57-15:00"`.
    ///
    /// An empty string explicitly disables the check. Malformed, equal, or reversed
    /// endpoints return `Err`, allowing callers to keep the original value and warn
    /// instead of silently treating a bad configuration as disabled.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut windows: Vec<(NaiveTime, NaiveTime)> = Vec::new();
        for part in spec.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (raw_start, raw_end) = part
                .split_once('-')
                .ok_or_else(|| format!("window {part:?} has no '-' separator"))?;
            let start = parse_hhmm(raw_start).ok_or_else(|| format!("window {part:?} has an unparsable start time"))?;
            let end = parse_hhmm(raw_end).ok_or_else(|| format!("window {part:?} has an unparsable end time"))?;
            if start >= end {
                return Err(format!("window {part:?} does not start before it ends"));
            }
            windows.push((start, end));
        }
        Ok(Self {
            windows: Arc::from(windows),
        })
    }

    /// Extracts opening and closing call auction intervals from market parameters.
    pub fn from_params(params: &MarketParams) -> Self {
        let windows: Vec<(NaiveTime, NaiveTime)> = params
            .sessions
            .iter()
            .filter(|w| matches!(w.kind, SessionKind::OpeningAuction | SessionKind::ClosingAuction))
            .map(|w| (w.start, w.end))
            .collect();
        Self {
            windows: Arc::from(windows),
        }
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// Whether a local time falls in any call auction interval.
    pub fn contains_time(&self, t: NaiveTime) -> bool {
        self.windows.iter().any(|(start, end)| t >= *start && t < *end)
    }

    /// Checks the system clock's local time in `tz`.
    pub fn contains_now(&self, tz: Tz) -> bool {
        self.contains_time(Utc::now().with_timezone(&tz).time())
    }

    /// Reconstructs the configuration string for logs and configuration display.
    pub fn spec_string(&self) -> String {
        self.windows
            .iter()
            .map(|(start, end)| format!("{}-{}", start.format("%H:%M"), end.format("%H:%M")))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Trading date state for detecting rollover in background workers.
///
/// - `tz` and `cutoff`: Immutable after construction.
/// - `current_trading_date`: Trading date detected on the previous check.
/// - `clock_override`: Test-only current-time override; always `None` in production.
pub struct MarketSessionState {
    tz: Tz,
    cutoff: NaiveTime,
    cutoff_str: String,
    current_trading_date: Mutex<u64>,
    clock_override: Mutex<Option<chrono::DateTime<Utc>>>,
}

impl MarketSessionState {
    /// Creates state from a time zone, rollover cutoff, and its original string
    /// (such as `"08:00"` for logging).
    pub fn new(tz: Tz, cutoff: NaiveTime, cutoff_str: impl Into<String>) -> Self {
        let initial = trading_date_at(Utc::now(), tz, cutoff);
        Self {
            tz,
            cutoff,
            cutoff_str: cutoff_str.into(),
            current_trading_date: Mutex::new(initial),
            clock_override: Mutex::new(None),
        }
    }

    /// Currently recorded trading date (`YYYYMMDD`).
    pub fn current_trading_date(&self) -> u64 {
        *self.current_trading_date.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Original rollover cutoff string.
    pub fn cutoff_hhmm_str(&self) -> &str {
        &self.cutoff_str
    }

    /// Rollover cutoff time.
    pub fn cutoff(&self) -> NaiveTime {
        self.cutoff
    }

    /// Time zone.
    pub fn tz(&self) -> Tz {
        self.tz
    }

    fn now(&self) -> chrono::DateTime<Utc> {
        self.clock_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or_else(Utc::now)
    }

    /// Overrides the current time for tests; `None` restores the system clock.
    pub fn set_clock_override(&self, t: Option<chrono::DateTime<Utc>>) {
        *self.clock_override.lock().unwrap_or_else(|e| e.into_inner()) = t;
    }

    /// Detects trading date rollover at the cutoff, updates state, and returns
    /// `Some((old, new))` when a rollover occurs.
    pub fn check_trading_date_rollover(&self) -> Option<(u64, u64)> {
        let now_date = trading_date_at(self.now(), self.tz, self.cutoff);
        let mut cur = self.current_trading_date.lock().unwrap_or_else(|e| e.into_inner());
        if now_date != *cur {
            let old = *cur;
            *cur = now_date;
            Some((old, now_date))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn trading_date_respects_timezone_and_cutoff() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        // 2026-01-05 23:30 UTC is 2026-01-06 07:30 in Shanghai.
        let now = Utc.with_ymd_and_hms(2026, 1, 5, 23, 30, 0).unwrap();
        assert_eq!(trading_date_at(now, tz, t(8, 0)), 20260105);
        assert_eq!(trading_date_at(now, tz, t(0, 0)), 20260106);
        let ny: Tz = "America/New_York".parse().unwrap();
        assert_eq!(trading_date_at(now, ny, t(0, 0)), 20260105);
    }

    #[test]
    fn call_auction_windows_parse_and_match() {
        let w = CallAuctionWindows::parse("09:15-09:25, 14:57-15:00").unwrap();
        assert!(w.contains_time(t(9, 15)));
        assert!(!w.contains_time(t(9, 25)));
        assert!(w.contains_time(t(14, 58)));
        assert_eq!(w.spec_string(), "09:15-09:25,14:57-15:00");
        assert!(CallAuctionWindows::parse("").unwrap().is_empty());
        assert!(CallAuctionWindows::parse("09:25-09:15").is_err());
        assert!(CallAuctionWindows::parse("0915").is_err());
        assert!(!CallAuctionWindows::default().contains_time(t(9, 20)));
    }

    #[test]
    fn call_auction_windows_from_params() {
        let cna = CallAuctionWindows::from_params(&MarketParams::cna_default());
        assert_eq!(cna.spec_string(), "09:15-09:25,14:57-15:00");
        assert!(CallAuctionWindows::from_params(&MarketParams::fx_default()).is_empty());
    }

    #[test]
    fn rollover_detection() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let s = MarketSessionState::new(tz, t(0, 0), "00:00");
        s.set_clock_override(Some(Utc.with_ymd_and_hms(2026, 1, 5, 4, 0, 0).unwrap()));
        s.check_trading_date_rollover();
        assert_eq!(s.current_trading_date(), 20260105);
        assert_eq!(s.check_trading_date_rollover(), None);
        s.set_clock_override(Some(Utc.with_ymd_and_hms(2026, 1, 5, 16, 0, 0).unwrap()));
        assert_eq!(s.check_trading_date_rollover(), Some((20260105, 20260106)));
        assert_eq!(s.cutoff_hhmm_str(), "00:00");
        assert_eq!(s.tz(), tz);
    }
}
