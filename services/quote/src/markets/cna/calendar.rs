//! A-share trading days: weekdays of `[markets.cna] trading_weekdays` that are not holidays,
//! plus the detection of an unlisted holiday from the source's answers.
//!
//! - The holidays come from the service's trading calendar ([`crate::calendar`]) and change
//!   while the service runs: they are a [`SwappableCalendar`] that the calendar replaces as a
//!   whole, and every clone of a [`CnaCalendar`] sees a replacement at once. With
//!   `[calendar] enabled = false` they come from the holiday file alone (one `YYYY-MM-DD` per
//!   line, `#` starts a comment, shared with the order service; a missing file means no
//!   holidays).
//! - Detection ([`looks_closed`]) covers a holiday the calendar does not list: on a trading day
//!   after `holiday_probe_after`, when the first `holiday_probe_n` successful answers all have
//!   their newest bar on an earlier day, the day is judged closed (the service then announces
//!   `non_trading_day` and stops fetching until the next day).

use std::path::Path;

use chrono::{Datelike, NaiveDate, NaiveTime};
use kunlun_common::market::{HolidayCalendar, Market, SwappableCalendar, TradingCalendar};

/// Days searched for a neighbouring trading day.
const MAX_DAYS: u32 = 60;

/// Trading days of the A-share market; clones share the holidays.
#[derive(Debug, Clone, Default)]
pub struct CnaCalendar {
    weekdays: Vec<u8>,
    holidays: SwappableCalendar,
}

impl CnaCalendar {
    /// Calendar of ISO `weekdays` (1 = Monday) without holidays.
    pub fn new(weekdays: &[u8]) -> Self {
        Self {
            weekdays: weekdays.to_vec(),
            holidays: SwappableCalendar::default(),
        }
    }

    /// Calendar of ISO `weekdays` with the A-share holidays of `holidays`, shared with it: a
    /// replacement through any clone of `holidays` applies here at once.
    pub fn shared(weekdays: &[u8], holidays: SwappableCalendar) -> Self {
        Self {
            weekdays: weekdays.to_vec(),
            holidays,
        }
    }

    /// Add the holidays of a file (one `YYYY-MM-DD` per line); a missing file adds none. Returns
    /// the number of holidays read.
    pub fn load_holidays(&mut self, path: &Path) -> Result<usize, String> {
        let mut cal = HolidayCalendar::clone(&self.holidays.load());
        let n = cal.load_file(Market::CnA, path)?;
        self.holidays.replace(cal);
        Ok(n)
    }

    /// Add the holidays of a text (one `YYYY-MM-DD` per line).
    pub fn parse_holidays(&mut self, text: &str) -> Result<usize, String> {
        let mut cal = HolidayCalendar::clone(&self.holidays.load());
        let n = cal.parse_into(Market::CnA, text)?;
        self.holidays.replace(cal);
        Ok(n)
    }

    /// Replace the holidays as a whole (every clone sees them at once).
    pub fn replace(&self, holidays: HolidayCalendar) {
        self.holidays.replace(holidays);
    }

    /// The holidays, shared with every clone.
    pub fn holidays(&self) -> &SwappableCalendar {
        &self.holidays
    }

    /// Number of holidays known.
    pub fn holiday_count(&self) -> usize {
        self.holidays.load().holiday_count(Market::CnA)
    }

    /// Whether `day` is a trading day.
    pub fn is_trading_day(&self, day: NaiveDate) -> bool {
        let iso = u8::try_from(day.weekday().number_from_monday()).unwrap_or(0);
        self.weekdays.contains(&iso) && self.holidays.is_trading_day(Market::CnA, day)
    }

    /// The first trading day after `day`.
    pub fn next_trading_day(&self, day: NaiveDate) -> Option<NaiveDate> {
        let mut d = day;
        for _ in 0..MAX_DAYS {
            d = d.succ_opt()?;
            if self.is_trading_day(d) {
                return Some(d);
            }
        }
        None
    }

    /// The last trading day before `day`.
    pub fn prev_trading_day(&self, day: NaiveDate) -> Option<NaiveDate> {
        let mut d = day;
        for _ in 0..MAX_DAYS {
            d = d.pred_opt()?;
            if self.is_trading_day(d) {
                return Some(d);
            }
        }
        None
    }
}

/// Whether `today`, a trading day by the calendar, looks closed: the time is at or after
/// `probe_after` and each of the first `n` successful answers of the day has its newest bar on an
/// earlier day (`newest_bar_days` in the order the answers arrived).
pub fn looks_closed(
    today: NaiveDate,
    now: NaiveTime,
    probe_after: NaiveTime,
    newest_bar_days: &[NaiveDate],
    n: usize,
) -> bool {
    n > 0 && now >= probe_after && newest_bar_days.len() >= n && newest_bar_days[..n].iter().all(|d| *d < today)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn weekdays_and_holidays() {
        let mut cal = CnaCalendar::new(&[1, 2, 3, 4, 5]);
        assert_eq!(
            cal.parse_holidays("# National Day\n2026-10-01\n2026-10-02\n2026-10-05\n2026-10-06\n2026-10-07\n")
                .unwrap(),
            5
        );
        assert_eq!(cal.holiday_count(), 5);
        assert!(cal.is_trading_day(d(2026, 11, 2)), "Monday");
        assert!(!cal.is_trading_day(d(2026, 10, 31)), "Saturday");
        assert!(!cal.is_trading_day(d(2026, 10, 1)), "holiday");
        assert_eq!(cal.next_trading_day(d(2026, 9, 30)), Some(d(2026, 10, 8)));
        assert_eq!(cal.prev_trading_day(d(2026, 10, 8)), Some(d(2026, 9, 30)));
        assert_eq!(cal.next_trading_day(d(2026, 10, 30)), Some(d(2026, 11, 2)));
        assert!(cal.parse_holidays("2026/10/01").is_err());
        let none = CnaCalendar::new(&[]);
        assert_eq!(none.next_trading_day(d(2026, 1, 1)), None);
    }

    #[test]
    fn replaced_holidays_apply_to_every_clone_at_once() {
        let mut cal = CnaCalendar::new(&[1, 2, 3, 4, 5]);
        cal.parse_holidays("2026-10-01\n").unwrap();
        let module_copy = cal.clone();
        let shared = CnaCalendar::shared(&[1, 2, 3, 4, 5], cal.holidays().clone());
        assert!(!module_copy.is_trading_day(d(2026, 10, 1)));
        assert!(module_copy.is_trading_day(d(2027, 1, 1)), "a Friday");
        let mut next = HolidayCalendar::new();
        next.add_holiday(Market::CnA, d(2027, 1, 1));
        shared.replace(next);
        for c in [&cal, &module_copy, &shared] {
            assert!(c.is_trading_day(d(2026, 10, 1)));
            assert!(!c.is_trading_day(d(2027, 1, 1)));
            assert_eq!(c.holiday_count(), 1);
        }
        assert_eq!(module_copy.next_trading_day(d(2026, 12, 31)), Some(d(2027, 1, 4)));
        // Holidays added later go to the shared calendar as well.
        cal.parse_holidays("2027-01-04\n").unwrap();
        assert!(!shared.is_trading_day(d(2027, 1, 4)));
        assert_eq!(shared.holiday_count(), 2);
    }

    #[test]
    fn missing_holiday_file_means_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut cal = CnaCalendar::new(&[1, 2, 3, 4, 5]);
        assert_eq!(cal.load_holidays(&dir.path().join("cna_holidays.txt")).unwrap(), 0);
        let path = dir.path().join("h.txt");
        std::fs::write(&path, "2026-01-01\n").unwrap();
        assert_eq!(cal.load_holidays(&path).unwrap(), 1);
        assert!(!cal.is_trading_day(d(2026, 1, 1)));
    }

    #[test]
    fn detection_of_an_unlisted_holiday() {
        let today = d(2026, 10, 1);
        let stale = [d(2026, 9, 30), d(2026, 9, 30), d(2026, 9, 30)];
        assert!(looks_closed(today, t(9, 45), t(9, 45), &stale, 3));
        assert!(!looks_closed(today, t(9, 44), t(9, 45), &stale, 3), "too early");
        assert!(
            !looks_closed(today, t(10, 0), t(9, 45), &stale[..2], 3),
            "not enough answers"
        );
        assert!(
            !looks_closed(today, t(10, 0), t(9, 45), &[d(2026, 9, 30), today, d(2026, 9, 30)], 3),
            "one fresh bar is enough"
        );
        assert!(!looks_closed(today, t(10, 0), t(9, 45), &stale, 0));
    }
}
