//! When an announcement shows: one window (`once`) or one window a day (`daily`), in the time zone
//! kunlun-system is configured with (`[directory] timezone`, Asia/Shanghai).
//!
//! | Rule | Request ([`ScheduleRequest`]) | Stored ([`Schedule`]) | Windows |
//! |---|---|---|---|
//! | `once` | `start_us` or `start_local` (`HH:MM`, its next occurrence) or now; `minutes` (0 = instant, at most [`MAX_ONCE_MINUTES`]) or `until_us` | `start_us`, `end_us` (none for an instant one) | `[start, end)` |
//! | `daily` | `at` (`HH:MM`), `minutes` (0 = an instant one every day, at most [`MAX_DAILY_MINUTES`]), `from` (default today), `to` (default `from` + 365 days, at most [`MAX_DAILY_SPAN_DAYS`] after `from`), `days` (`all` or `weekdays`) | the same, resolved | every date `d` from `from` to `to` that `days` takes: `[d at, d at + minutes)` |
//!
//! An occurrence is named by its local date (`occ`, `YYYY-MM-DD`); a one-time window has none.
//! A local time that does not exist on a date (a daylight-saving gap) is taken one hour later; one
//! that exists twice is its earlier instant. An occurrence never reaches into the next one.

use serde::{Deserialize, Serialize};

#[cfg(feature = "timezone")]
use super::{Refusal, MAX_DAILY_MINUTES, MAX_DAILY_SPAN_DAYS, MAX_ONCE_MINUTES};

/// Dates a daily rule takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Days {
    /// Every date.
    #[default]
    All,
    /// Monday to Friday (holidays included).
    Weekdays,
}

impl Days {
    /// Text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Days::All => "all",
            Days::Weekdays => "weekdays",
        }
    }

    /// A rule of the request: `all` or `weekdays`.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "all" => Ok(Days::All),
            "weekdays" => Ok(Days::Weekdays),
            "trading_days" => Err("days trading_days is not supported yet; use all or weekdays".into()),
            other => Err(format!("days {other:?} is not all or weekdays")),
        }
    }

    /// Whether the rule takes `date`.
    pub fn includes(self, date: chrono::NaiveDate) -> bool {
        use chrono::Datelike;
        match self {
            Days::All => true,
            Days::Weekdays => date.weekday().number_from_monday() <= 5,
        }
    }
}

/// The time rule of an announcement as kunlun-system keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    /// One window, or one instant without an end.
    Once {
        /// Start (UTC microseconds).
        start_us: i64,
        /// End (UTC microseconds); none for an instant announcement.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_us: Option<i64>,
    },
    /// One window a day.
    Daily {
        /// Local start time `HH:MM`.
        at: String,
        /// Minutes of each window; 0 for an instant announcement every day.
        minutes: u32,
        /// First local date `YYYY-MM-DD`.
        from: String,
        /// Last local date `YYYY-MM-DD`.
        to: String,
        /// Dates taken.
        days: Days,
    },
}

/// One window of an announcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// Start (UTC microseconds).
    pub start_us: i64,
    /// End (UTC microseconds); none for an instant announcement.
    #[serde(default)]
    pub end_us: Option<i64>,
    /// Local date of a daily occurrence; none for a one-time window.
    #[serde(default)]
    pub occ: Option<String>,
}

impl Window {
    /// Whether `t` is in `[start, end)`.
    pub fn contains(&self, t: i64) -> bool {
        self.start_us <= t && self.end_us.is_some_and(|e| t < e)
    }
}

impl Schedule {
    /// Whether it is instant: sent once at its start (each day for a daily one), never held in
    /// a window.
    pub fn is_flash(&self) -> bool {
        match self {
            Schedule::Once { end_us, .. } => end_us.is_none(),
            Schedule::Daily { minutes, .. } => *minutes == 0,
        }
    }

    /// Whether it repeats every day.
    pub fn is_daily(&self) -> bool {
        matches!(self, Schedule::Daily { .. })
    }
}

/// How a request gives the time rule (`POST /admin/announcements`, `schedule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleRequest {
    /// One window or one instant.
    Once {
        /// Start (UTC microseconds); absent for now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_us: Option<i64>,
        /// Start as a local time `HH:MM`: its next occurrence (today when still ahead, else
        /// tomorrow); instead of `start_us`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_local: Option<String>,
        /// Length; absent or 0 (without `until_us`) for an instant announcement.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minutes: Option<u32>,
        /// End (UTC microseconds); instead of `minutes`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_us: Option<i64>,
    },
    /// One window a day.
    Daily {
        /// Local start time `HH:MM`.
        at: String,
        /// Minutes of each window; 0 for an instant announcement every day.
        #[serde(default)]
        minutes: u32,
        /// First local date; absent for today.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        /// Last local date; absent for `from` + 365 days.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        /// `all` (default) or `weekdays`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<String>,
    },
}

#[cfg(feature = "timezone")]
mod tz_rules {
    use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
    use chrono_tz::Tz;

    use super::*;

    /// Tolerance for a start a little in the past (clock differences between the shell and
    /// kunlun-system).
    const PAST_START_TOLERANCE_US: i64 = 60_000_000;
    const MINUTE_US: i64 = 60_000_000;

    /// The local date of `us` in `tz`.
    pub fn local_date(tz: Tz, us: i64) -> NaiveDate {
        DateTime::<Utc>::from_timestamp_micros(us)
            .unwrap_or_default()
            .with_timezone(&tz)
            .date_naive()
    }

    /// The instant of local `date` `time` in `tz`: the earlier one when it repeats, one hour later
    /// when it does not exist.
    pub fn local_instant(tz: Tz, date: NaiveDate, time: NaiveTime) -> i64 {
        let at = NaiveDateTime::new(date, time);
        tz.from_local_datetime(&at)
            .earliest()
            .or_else(|| tz.from_local_datetime(&(at + Duration::hours(1))).earliest())
            .map(|t| t.with_timezone(&Utc).timestamp_micros())
            .unwrap_or_else(|| at.and_utc().timestamp_micros())
    }

    fn hhmm(what: &str, s: &str) -> Result<NaiveTime, Refusal> {
        if s.len() != 5 {
            return Err(Refusal::new(
                "bad_schedule",
                format!("{what} {s:?} is not a time HH:MM"),
            ));
        }
        NaiveTime::parse_from_str(s, "%H:%M")
            .map_err(|_| Refusal::new("bad_schedule", format!("{what} {s:?} is not a time HH:MM")))
    }

    fn date(what: &str, s: &str) -> Result<NaiveDate, Refusal> {
        if s.len() != 10 {
            return Err(Refusal::new(
                "bad_schedule",
                format!("{what} {s:?} is not a date YYYY-MM-DD"),
            ));
        }
        NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map_err(|_| Refusal::new("bad_schedule", format!("{what} {s:?} is not a date YYYY-MM-DD")))
    }

    /// The resolved fields of a daily rule.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DailyRule {
        /// Local start time.
        pub at: NaiveTime,
        /// Minutes of each window (0: instant).
        pub minutes: u32,
        /// First date.
        pub from: NaiveDate,
        /// Last date.
        pub to: NaiveDate,
        /// Dates taken.
        pub days: Days,
    }

    impl DailyRule {
        /// The occurrence of `d` (none when the rule does not take `d`); its end never passes the
        /// start of the next day's occurrence.
        pub fn occurrence(&self, tz: Tz, d: NaiveDate) -> Option<Window> {
            if d < self.from || d > self.to || !self.days.includes(d) {
                return None;
            }
            let start = local_instant(tz, d, self.at);
            let end = (self.minutes > 0).then(|| {
                let end = start + i64::from(self.minutes) * MINUTE_US;
                let next = d.succ_opt().map(|n| local_instant(tz, n, self.at)).unwrap_or(i64::MAX);
                end.min(next)
            });
            Some(Window {
                start_us: start,
                end_us: end,
                occ: Some(d.format("%Y-%m-%d").to_string()),
            })
        }
    }

    impl Schedule {
        /// The fields of a daily rule; none for a one-time rule (or a stored one that does not
        /// parse).
        pub fn daily_rule(&self) -> Option<DailyRule> {
            match self {
                Schedule::Daily {
                    at,
                    minutes,
                    from,
                    to,
                    days,
                } => {
                    let at = NaiveTime::parse_from_str(at, "%H:%M").ok()?;
                    let from = NaiveDate::parse_from_str(from, "%Y-%m-%d").ok()?;
                    let to = NaiveDate::parse_from_str(to, "%Y-%m-%d").ok()?;
                    Some(DailyRule {
                        at,
                        minutes: *minutes,
                        from,
                        to,
                        days: *days,
                    })
                }
                Schedule::Once { .. } => None,
            }
        }

        /// The window that holds `t`; none for an instant rule and between windows.
        pub fn window_at(&self, tz: Tz, t: i64) -> Option<Window> {
            match self {
                Schedule::Once {
                    start_us,
                    end_us: Some(end),
                } => (*start_us <= t && t < *end).then_some(Window {
                    start_us: *start_us,
                    end_us: Some(*end),
                    occ: None,
                }),
                Schedule::Once { end_us: None, .. } => None,
                Schedule::Daily { .. } => {
                    let rule = self.daily_rule()?;
                    let today = local_date(tz, t);
                    // A window that started yesterday may still be open.
                    [today.pred_opt(), Some(today)]
                        .into_iter()
                        .flatten()
                        .filter_map(|d| rule.occurrence(tz, d))
                        .find(|w| w.contains(t))
                }
            }
        }

        /// The windows (instants for an instant rule) that start in `(after, upto]`, in order.
        pub fn starts_between(&self, tz: Tz, after: i64, upto: i64) -> Vec<Window> {
            if upto <= after {
                return Vec::new();
            }
            match self {
                Schedule::Once { start_us, end_us } => {
                    if after < *start_us && *start_us <= upto {
                        vec![Window {
                            start_us: *start_us,
                            end_us: *end_us,
                            occ: None,
                        }]
                    } else {
                        Vec::new()
                    }
                }
                Schedule::Daily { .. } => {
                    let Some(rule) = self.daily_rule() else {
                        return Vec::new();
                    };
                    let first = local_date(tz, after).pred_opt().unwrap_or(rule.from).max(rule.from);
                    let last = local_date(tz, upto).succ_opt().unwrap_or(rule.to).min(rule.to);
                    let mut out = Vec::new();
                    let mut d = first;
                    while d <= last {
                        if let Some(w) = rule.occurrence(tz, d) {
                            if after < w.start_us && w.start_us <= upto {
                                out.push(w);
                            }
                        }
                        match d.succ_opt() {
                            Some(n) => d = n,
                            None => break,
                        }
                    }
                    out
                }
            }
        }

        /// The first window (or instant) that starts after `t`.
        pub fn next_start(&self, tz: Tz, t: i64) -> Option<Window> {
            match self {
                Schedule::Once { start_us, end_us } => (*start_us > t).then_some(Window {
                    start_us: *start_us,
                    end_us: *end_us,
                    occ: None,
                }),
                Schedule::Daily { .. } => {
                    let rule = self.daily_rule()?;
                    let mut d = local_date(tz, t).pred_opt()?.max(rule.from);
                    while d <= rule.to {
                        if let Some(w) = rule.occurrence(tz, d) {
                            if w.start_us > t {
                                return Some(w);
                            }
                        }
                        d = d.succ_opt()?;
                    }
                    None
                }
            }
        }

        /// The last window (or instant) of the rule.
        pub fn last_window(&self, tz: Tz) -> Option<Window> {
            match self {
                Schedule::Once { start_us, end_us } => Some(Window {
                    start_us: *start_us,
                    end_us: *end_us,
                    occ: None,
                }),
                Schedule::Daily { .. } => {
                    let rule = self.daily_rule()?;
                    let mut d = rule.to;
                    loop {
                        if let Some(w) = rule.occurrence(tz, d) {
                            return Some(w);
                        }
                        if d <= rule.from {
                            return None;
                        }
                        d = d.pred_opt()?;
                    }
                }
            }
        }

        /// When the rule has nothing left: the end of its last window, or its last instant.
        pub fn final_us(&self, tz: Tz) -> Option<i64> {
            self.last_window(tz).map(|w| w.end_us.unwrap_or(w.start_us))
        }

        /// The window now, else the next one, else the last one.
        pub fn shown_window(&self, tz: Tz, now: i64) -> Option<Window> {
            self.window_at(tz, now)
                .or_else(|| self.next_start(tz, now))
                .or_else(|| self.last_window(tz))
        }
    }

    impl ScheduleRequest {
        /// The stored rule of the request at `now` in `tz`, or why it is refused (`bad_schedule`):
        /// both `minutes` and `until_us`, an end not after the start or already past, a one-time
        /// window over [`MAX_ONCE_MINUTES`], a start more than a minute in the past for an instant
        /// one, a daily window over [`MAX_DAILY_MINUTES`], `to` before `from` or more than
        /// [`MAX_DAILY_SPAN_DAYS`] after it, `trading_days`, a daily rule without an occurrence
        /// still ahead.
        pub fn resolve(&self, tz: Tz, now: i64) -> Result<Schedule, Refusal> {
            let bad = |m: String| Refusal::new("bad_schedule", m);
            match self {
                ScheduleRequest::Once {
                    start_us,
                    start_local,
                    minutes,
                    until_us,
                } => {
                    let start = match (start_us, start_local) {
                        (Some(_), Some(_)) => return Err(bad("give start_us or start_local, not both".into())),
                        (Some(s), None) => *s,
                        (None, Some(l)) => {
                            let at = hhmm("start", l)?;
                            let today = local_instant(tz, local_date(tz, now), at);
                            if today >= now {
                                today
                            } else {
                                local_date(tz, now)
                                    .succ_opt()
                                    .map_or(today, |d| local_instant(tz, d, at))
                            }
                        }
                        (None, None) => now,
                    };
                    let end = match (minutes, until_us) {
                        (Some(m), Some(_)) if *m > 0 => return Err(bad("give minutes or until, not both".into())),
                        (_, Some(u)) => Some(*u),
                        (Some(m), None) if *m > 0 => {
                            if *m > MAX_ONCE_MINUTES {
                                return Err(bad(format!("minutes {m} is more than {MAX_ONCE_MINUTES} (seven days)")));
                            }
                            Some(start + i64::from(*m) * MINUTE_US)
                        }
                        _ => None,
                    };
                    match end {
                        Some(e) if e <= start => Err(bad("the end is not after the start".into())),
                        Some(e) if e <= now => Err(bad("the end has already passed".into())),
                        Some(e) if e - start > i64::from(MAX_ONCE_MINUTES) * MINUTE_US => Err(bad(format!(
                            "the window is longer than {MAX_ONCE_MINUTES} minutes (seven days)"
                        ))),
                        None if start < now - PAST_START_TOLERANCE_US => {
                            Err(bad("an instant announcement cannot start in the past".into()))
                        }
                        _ => Ok(Schedule::Once {
                            start_us: start,
                            end_us: end,
                        }),
                    }
                }
                ScheduleRequest::Daily {
                    at,
                    minutes,
                    from,
                    to,
                    days,
                } => {
                    hhmm("at", at)?;
                    if *minutes > MAX_DAILY_MINUTES {
                        return Err(bad(format!("minutes {minutes} is more than {MAX_DAILY_MINUTES} (a daily window cannot reach into the next day)")));
                    }
                    let days = match days.as_deref() {
                        None => Days::All,
                        Some(d) => Days::parse(d).map_err(bad)?,
                    };
                    let today = local_date(tz, now);
                    let from = match from {
                        Some(f) => date("from", f)?,
                        None => today,
                    };
                    let to = match to {
                        Some(t) => date("to", t)?,
                        None => from + Duration::days(MAX_DAILY_SPAN_DAYS - 1),
                    };
                    if to < from {
                        return Err(bad(format!("to {to} is before from {from}")));
                    }
                    if (to - from).num_days() > MAX_DAILY_SPAN_DAYS {
                        return Err(bad(format!(
                            "to {to} is more than {MAX_DAILY_SPAN_DAYS} days after from {from}"
                        )));
                    }
                    let s = Schedule::Daily {
                        at: at.clone(),
                        minutes: *minutes,
                        from: from.format("%Y-%m-%d").to_string(),
                        to: to.format("%Y-%m-%d").to_string(),
                        days,
                    };
                    let ahead = s.window_at(tz, now).is_some() || s.next_start(tz, now).is_some();
                    if !ahead {
                        return Err(bad("the daily rule has no occurrence left".into()));
                    }
                    Ok(s)
                }
            }
        }
    }
}

#[cfg(feature = "timezone")]
pub use tz_rules::{local_date, local_instant, DailyRule};
