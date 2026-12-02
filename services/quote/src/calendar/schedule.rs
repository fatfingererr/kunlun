//! When the trading calendar's crawler runs. Pure: the times are parameters, in the local time
//! of `[markets.cna] timezone` (Shanghai).
//!
//! | [`Trigger`] | When |
//! |---|---|
//! | `monthly` | Day `run_day` of every month at `run_at` |
//! | `december_daily` | Every day at `run_at` from day `december_daily_from` of December until next year has an applied version; also every day of a year that has none (so on into January) |
//! | `startup` | Once, `startup_delay_s` after the start, when this year has no applied version or, from November on, next year has none ([`startup_due`]) |
//! | `retry` | After a failed run: 2, 4, 8 and 16 minutes later (each ±20 %), at most [`MAX_RETRIES`] times; then the next scheduled run waits ([`backoff`]) |
//! | `manual` | `POST /admin/calendar/check` |
//!
//! A startup or retry run that falls on a trading day between 09:00 and 15:30 waits until 15:30
//! ([`defer_out_of_session`]). Scheduled runs (`run_at`, 20:30 by default) and manual runs are
//! never moved.

use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use chrono_tz::Tz;

use crate::config::CalendarConfig;

/// Most retries after a failed run.
pub const MAX_RETRIES: u32 = 4;
/// Wait before the first retry; each further retry waits twice as long.
pub const FIRST_BACKOFF: Duration = Duration::from_secs(120);
/// Share by which a retry's wait moves at random (either way).
pub const BACKOFF_JITTER: f64 = 0.2;
/// Days searched for the next scheduled run (every month has its `run_day`).
const MAX_SEARCH_DAYS: u32 = 400;

/// What starts a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// The monthly run
    Monthly,
    /// The daily run while next year (or this year) has no applied version
    DecemberDaily,
    /// The run after the start
    Startup,
    /// `POST /admin/calendar/check`
    Manual,
    /// A retry after a failed run
    Retry,
}

impl Trigger {
    /// Literal of `last_run.trigger`: `monthly`, `december_daily`, `startup`, `manual`, `retry`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Trigger::Monthly => "monthly",
            Trigger::DecemberDaily => "december_daily",
            Trigger::Startup => "startup",
            Trigger::Manual => "manual",
            Trigger::Retry => "retry",
        }
    }
}

fn hm(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN)
}

/// The part of a trading day startup and retry runs keep out of: 09:00 to 15:30.
pub fn session_window() -> (NaiveTime, NaiveTime) {
    (hm(9, 0), hm(15, 30))
}

/// The scheduled run of `day`, if any; `applied` tells whether a year has an applied version.
pub fn scheduled_on(day: NaiveDate, cfg: &CalendarConfig, applied: &dyn Fn(i32) -> bool) -> Option<Trigger> {
    if day.day() == cfg.run_day {
        return Some(Trigger::Monthly);
    }
    let december = day.month() == 12 && day.day() >= cfg.december_daily_from && !applied(day.year() + 1);
    (december || !applied(day.year())).then_some(Trigger::DecemberDaily)
}

/// The first scheduled run strictly after `after`.
pub fn next_slot(
    after: NaiveDateTime,
    cfg: &CalendarConfig,
    applied: &dyn Fn(i32) -> bool,
) -> (NaiveDateTime, Trigger) {
    let mut day = after.date();
    for _ in 0..MAX_SEARCH_DAYS {
        let at = day.and_time(cfg.run_at);
        if at > after {
            if let Some(t) = scheduled_on(day, cfg, applied) {
                return (at, t);
            }
        }
        let Some(next) = day.succ_opt() else {
            break;
        };
        day = next;
    }
    (after + chrono::Duration::days(1), Trigger::Monthly)
}

/// Whether the start calls for a run: this year has no applied version, or it is November or
/// December and next year has none.
pub fn startup_due(today: NaiveDate, applied: &dyn Fn(i32) -> bool) -> bool {
    !applied(today.year()) || (today.month() >= 11 && !applied(today.year() + 1))
}

/// `t`, or 15:30 of its day when `t` is on a trading day between 09:00 and 15:30.
pub fn defer_out_of_session(t: NaiveDateTime, is_trading_day: &dyn Fn(NaiveDate) -> bool) -> NaiveDateTime {
    let (from, to) = session_window();
    if is_trading_day(t.date()) && t.time() >= from && t.time() < to {
        t.date().and_time(to)
    } else {
        t
    }
}

/// Wait before retry `attempt` (1 to [`MAX_RETRIES`]): 2, 4, 8 or 16 minutes, moved by
/// `jitter` (-1 to 1) times [`BACKOFF_JITTER`].
pub fn backoff(attempt: u32, jitter: f64) -> Duration {
    let step = attempt.clamp(1, MAX_RETRIES) - 1;
    let base = FIRST_BACKOFF.as_secs_f64() * f64::from(1_u32 << step);
    Duration::from_secs_f64(base * (1.0 + BACKOFF_JITTER * jitter.clamp(-1.0, 1.0)))
}

/// A random jitter for [`backoff`], from -1 to 1.
pub fn random_jitter() -> f64 {
    rand::random::<f64>() * 2.0 - 1.0
}

/// Local time of `us` (UTC unix microseconds) in `tz`.
pub fn local_time(tz: &Tz, us: i64) -> NaiveDateTime {
    DateTime::from_timestamp_micros(us).map_or(NaiveDateTime::MIN, |t| t.with_timezone(tz).naive_local())
}

/// UTC unix microseconds of the local time `local` in `tz` (a local time that does not exist is
/// taken an hour later).
pub fn utc_us(tz: &Tz, local: NaiveDateTime) -> i64 {
    tz.from_local_datetime(&local)
        .earliest()
        .or_else(|| tz.from_local_datetime(&(local + chrono::Duration::hours(1))).earliest())
        .map_or(i64::MAX, |t| t.timestamp_micros())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_time(hm(h, mi))
    }

    fn cfg() -> CalendarConfig {
        CalendarConfig::default()
    }

    /// The years with an applied version.
    fn years(list: &'static [i32]) -> impl Fn(i32) -> bool {
        move |y| list.contains(&y)
    }

    #[test]
    fn the_next_scheduled_run() {
        let only_2026 = years(&[2026]);
        let cases = [
            (at(2026, 11, 6, 10, 0), at(2026, 12, 1, 20, 30), Trigger::Monthly),
            (
                at(2026, 12, 1, 20, 30),
                at(2026, 12, 10, 20, 30),
                Trigger::DecemberDaily,
            ),
            (at(2026, 12, 3, 9, 0), at(2026, 12, 10, 20, 30), Trigger::DecemberDaily),
            (
                at(2026, 12, 10, 21, 0),
                at(2026, 12, 11, 20, 30),
                Trigger::DecemberDaily,
            ),
            (at(2026, 12, 31, 21, 0), at(2027, 1, 1, 20, 30), Trigger::Monthly),
            // 2027 still has no applied version: every day of January.
            (at(2027, 1, 2, 10, 0), at(2027, 1, 2, 20, 30), Trigger::DecemberDaily),
            (at(2027, 1, 2, 20, 30), at(2027, 1, 3, 20, 30), Trigger::DecemberDaily),
        ];
        for (after, expected, trigger) in cases {
            assert_eq!(
                next_slot(after, &cfg(), &only_2026),
                (expected, trigger),
                "after {after}"
            );
        }
        // 2027 applied on 23 December: the next run is the monthly one of January.
        assert_eq!(
            next_slot(at(2026, 12, 23, 21, 0), &cfg(), &years(&[2026, 2027])),
            (at(2027, 1, 1, 20, 30), Trigger::Monthly)
        );
        assert_eq!(
            next_slot(at(2027, 1, 2, 10, 0), &cfg(), &years(&[2026, 2027])),
            (at(2027, 2, 1, 20, 30), Trigger::Monthly)
        );
        // Another run day, time and December start.
        let other = CalendarConfig {
            run_day: 15,
            run_at: hm(21, 0),
            december_daily_from: 20,
            ..cfg()
        };
        assert_eq!(
            next_slot(at(2026, 11, 6, 10, 0), &other, &only_2026),
            (at(2026, 11, 15, 21, 0), Trigger::Monthly)
        );
        assert_eq!(
            next_slot(at(2026, 12, 15, 21, 0), &other, &only_2026),
            (at(2026, 12, 20, 21, 0), Trigger::DecemberDaily)
        );
    }

    #[test]
    fn the_startup_run() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert!(startup_due(d(6, 1), &years(&[])), "this year missing");
        assert!(
            !startup_due(d(10, 31), &years(&[2026])),
            "before November next year is not needed"
        );
        assert!(
            startup_due(d(11, 1), &years(&[2026])),
            "from November next year is needed"
        );
        assert!(!startup_due(d(12, 20), &years(&[2026, 2027])), "both years applied");
    }

    #[test]
    fn startup_and_retry_runs_keep_out_of_the_session() {
        // Monday 2026-11-09 is a trading day, Saturday 2026-11-14 is not.
        let trading = |d: NaiveDate| d.weekday().number_from_monday() <= 5;
        assert_eq!(
            defer_out_of_session(at(2026, 11, 9, 10, 0), &trading),
            at(2026, 11, 9, 15, 30)
        );
        assert_eq!(
            defer_out_of_session(at(2026, 11, 9, 9, 0), &trading),
            at(2026, 11, 9, 15, 30)
        );
        assert_eq!(
            defer_out_of_session(at(2026, 11, 9, 8, 59), &trading),
            at(2026, 11, 9, 8, 59)
        );
        assert_eq!(
            defer_out_of_session(at(2026, 11, 9, 15, 30), &trading),
            at(2026, 11, 9, 15, 30)
        );
        assert_eq!(
            defer_out_of_session(at(2026, 11, 14, 10, 0), &trading),
            at(2026, 11, 14, 10, 0),
            "a Saturday"
        );
        assert_eq!(
            defer_out_of_session(at(2026, 10, 1, 10, 0), &|d| trading(d)
                && d != at(2026, 10, 1, 0, 0).date()),
            at(2026, 10, 1, 10, 0),
            "a holiday"
        );
    }

    #[test]
    fn retries_back_off() {
        let minutes: Vec<u64> = (1..=MAX_RETRIES).map(|a| backoff(a, 0.0).as_secs() / 60).collect();
        assert_eq!(minutes, [2, 4, 8, 16]);
        assert_eq!(backoff(1, 1.0), Duration::from_secs(144));
        assert_eq!(backoff(1, -1.0), Duration::from_secs(96));
        assert_eq!(
            backoff(4, 5.0),
            Duration::from_secs(1_152),
            "the jitter is at most 20 %"
        );
        assert_eq!(
            backoff(9, 0.0),
            backoff(MAX_RETRIES, 0.0),
            "no longer than the last step"
        );
        for _ in 0..100 {
            let j = random_jitter();
            assert!((-1.0..=1.0).contains(&j));
        }
        let names: Vec<&str> = [
            Trigger::Monthly,
            Trigger::DecemberDaily,
            Trigger::Startup,
            Trigger::Manual,
            Trigger::Retry,
        ]
        .iter()
        .map(|t| t.as_str())
        .collect();
        assert_eq!(names, ["monthly", "december_daily", "startup", "manual", "retry"]);
    }

    #[test]
    fn local_and_utc_times() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let local = at(2026, 12, 1, 20, 30);
        let us = utc_us(&tz, local);
        assert_eq!(
            us,
            chrono::Utc
                .with_ymd_and_hms(2026, 12, 1, 12, 30, 0)
                .unwrap()
                .timestamp_micros()
        );
        assert_eq!(local_time(&tz, us), local);
    }
}
