//! The A-share trading day as the clock shows it, in Shanghai time: which part of the day a moment
//! is in, how long until lunch and the close, and the moment of a time of day. Pure: every function
//! takes the time as an argument.

use chrono::{Datelike, NaiveDate, Timelike, Weekday};
use kunlun_client::{utc_to_market_local, Market};

/// 09:15, the call auction opens.
pub const PRE_OPEN_MIN: u32 = 9 * 60 + 15;
/// 09:30, the morning session opens.
pub const OPEN_MIN: u32 = 9 * 60 + 30;
/// 11:30, the morning session closes.
pub const LUNCH_MIN: u32 = 11 * 60 + 30;
/// 13:00, the afternoon session opens.
pub const AFTERNOON_MIN: u32 = 13 * 60;
/// 15:00, the market closes.
pub const CLOSE_MIN: u32 = 15 * 60;

/// The offset of Shanghai time from UTC, in seconds.
const SHANGHAI_OFFSET_S: i32 = 8 * 3600;

/// A part of the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Before the call auction
    Before0915,
    /// The call auction, 09:15 to 09:30
    PreOpen,
    /// The morning session, 09:30 to 11:30
    Morning,
    /// The lunch break
    Lunch,
    /// The afternoon session, 13:00 to 15:00
    Afternoon,
    /// After the close
    After,
}

/// The minute of the Shanghai day at `now_us` (0 to 1439).
fn minute_of(now_us: u64) -> Option<u32> {
    let local = utc_to_market_local(Market::CnA, i64::try_from(now_us).ok()?)?;
    Some(local.hour() * 60 + local.minute())
}

/// Seconds since the Shanghai midnight at `now_us`.
fn second_of(now_us: u64) -> Option<u32> {
    let local = utc_to_market_local(Market::CnA, i64::try_from(now_us).ok()?)?;
    Some(local.num_seconds_from_midnight())
}

/// The part of the day `now_us` is in. The minutes the sessions close in belong to them, as in the
/// chart's time axis (09:30 to 11:30 and 13:00 to 15:00).
pub fn phase_of(now_us: u64) -> Phase {
    let Some(m) = minute_of(now_us) else {
        return Phase::After;
    };
    match m {
        m if m < PRE_OPEN_MIN => Phase::Before0915,
        m if m < OPEN_MIN => Phase::PreOpen,
        m if m <= LUNCH_MIN => Phase::Morning,
        m if m < AFTERNOON_MIN => Phase::Lunch,
        m if m <= CLOSE_MIN => Phase::Afternoon,
        _ => Phase::After,
    }
}

/// Whether `now_us` is on a weekday.
pub fn is_weekday(now_us: u64) -> bool {
    i64::try_from(now_us)
        .ok()
        .and_then(|us| utc_to_market_local(Market::CnA, us))
        .is_some_and(|l| !matches!(l.weekday(), Weekday::Sat | Weekday::Sun))
}

/// Whether a market session is open at `now_us`: a weekday in the morning or the afternoon session.
/// Holidays are the server's to tell.
pub fn in_session(now_us: u64) -> bool {
    is_weekday(now_us) && matches!(phase_of(now_us), Phase::Morning | Phase::Afternoon)
}

/// The moment of `hhmm` (hour, minute) on the Shanghai day `day` (`YYYYMMDD`), in unix microseconds.
pub fn slot_time_us(day: u32, hhmm: (u8, u8)) -> Option<u64> {
    let date = NaiveDate::from_ymd_opt(i32::try_from(day / 10_000).ok()?, day / 100 % 100, day % 100)?;
    let local = date.and_hms_opt(u32::from(hhmm.0), u32::from(hhmm.1), 0)?;
    let utc = local.and_utc().timestamp_micros() - i64::from(SHANGHAI_OFFSET_S) * 1_000_000;
    u64::try_from(utc).ok()
}

/// Seconds until the morning session closes, while it is open.
pub fn secs_to_lunch(now_us: u64) -> Option<u64> {
    if phase_of(now_us) != Phase::Morning {
        return None;
    }
    u64::from(LUNCH_MIN * 60).checked_sub(u64::from(second_of(now_us)?))
}

/// Seconds until the market closes, while the afternoon session is open.
pub fn secs_to_close(now_us: u64) -> Option<u64> {
    if phase_of(now_us) != Phase::Afternoon {
        return None;
    }
    u64::from(CLOSE_MIN * 60).checked_sub(u64::from(second_of(now_us)?))
}

/// The time of day at `now_us` as `HH:MM`.
pub fn hhmm(now_us: u64) -> String {
    match minute_of(now_us) {
        Some(m) => format!("{:02}:{:02}", m / 60, m % 60),
        None => "--:--".to_string(),
    }
}

/// Weekdays after `from` up to and including `to` (both `YYYYMMDD`); the holidays are not known.
pub fn weekdays_between(from: u32, to: u32) -> u32 {
    let date = |d: u32| NaiveDate::from_ymd_opt(i32::try_from(d / 10_000).ok()?, d / 100 % 100, d % 100);
    let (Some(mut a), Some(b)) = (date(from), date(to)) else {
        return 0;
    };
    let mut n = 0;
    while a < b {
        a = a.succ_opt().unwrap_or(b);
        if !matches!(a.weekday(), Weekday::Sat | Weekday::Sun) {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Wednesday.
    const DAY: u32 = 20_261_209;

    fn at(h: u8, m: u8) -> u64 {
        slot_time_us(DAY, (h, m)).expect("a valid time")
    }

    #[test]
    fn the_phases_follow_the_chart_axis_of_the_exchange() {
        let cases = [
            ((9, 14), Phase::Before0915),
            ((9, 15), Phase::PreOpen),
            ((9, 29), Phase::PreOpen),
            ((9, 30), Phase::Morning),
            ((11, 30), Phase::Morning),
            ((11, 31), Phase::Lunch),
            ((12, 59), Phase::Lunch),
            ((13, 0), Phase::Afternoon),
            ((15, 0), Phase::Afternoon),
            ((15, 1), Phase::After),
        ];
        for ((h, m), phase) in cases {
            assert_eq!(phase_of(at(h, m)), phase, "{h}:{m:02}");
        }
        assert!(in_session(at(10, 0)) && in_session(at(14, 59)));
        assert!(!in_session(at(12, 0)) && !in_session(at(9, 20)) && !in_session(at(15, 5)));
    }

    #[test]
    fn a_weekend_has_no_session() {
        let saturday = slot_time_us(20_261_212, (10, 0)).unwrap();
        assert!(!in_session(saturday));
        assert!(!is_weekday(saturday));
    }

    #[test]
    fn the_time_to_lunch_and_to_the_close_count_down_inside_their_sessions() {
        assert_eq!(secs_to_lunch(at(10, 17)), Some(73 * 60));
        assert_eq!(secs_to_lunch(at(13, 5)), None);
        assert_eq!(secs_to_close(at(14, 50)), Some(10 * 60));
        assert_eq!(secs_to_close(at(10, 0)), None);
    }

    #[test]
    fn a_slot_time_is_the_shanghai_time_of_day_and_prints_back() {
        assert_eq!(hhmm(at(9, 35)), "09:35");
        assert_eq!(hhmm(at(15, 5)), "15:05");
        assert_eq!(slot_time_us(20_261_301, (1, 0)), None);
    }

    #[test]
    fn the_weekdays_between_two_days_skip_the_weekend() {
        // Friday to Monday is one weekday.
        assert_eq!(weekdays_between(20_261_211, 20_261_214), 1);
        assert_eq!(weekdays_between(20_261_209, 20_261_209), 0);
        assert_eq!(weekdays_between(20_261_209, 20_261_211), 2);
    }
}
