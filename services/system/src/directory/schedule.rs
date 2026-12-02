//! When the daily publication is due.
//!
//! `[directory] publish_times` are local times of `[directory] timezone`, every day of the week.
//! A time slot is due once its instant has passed and no full publication (scheduled, catch-up or
//! manual) was made since that instant. It is published `scheduled` within [`ON_TIME`] of the
//! slot and `catch_up` later: after kunlun-system started late, or after kunlun-data came back
//! (no publication is made while the store cannot write). Without `catchup_on_start`, slots
//! before kunlun-system started are not due.
//!
//! Only the newest past slot counts: after a day without kunlun-data, one catch-up publication
//! covers every missed slot.

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use kunlun_common::directory::PublishReason;
use kunlun_common::market::params::hhmm;

/// A slot published this late or less is `scheduled`; later it is `catch_up`.
pub const ON_TIME: i64 = 60_000_000;

/// The publish times of every day.
#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    tz: Tz,
    times: Vec<NaiveTime>,
}

/// A due slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    /// The slot's instant (UTC microseconds).
    pub slot_us: i64,
    /// `scheduled` or `catch_up`.
    pub reason: PublishReason,
}

fn to_us(t: DateTime<Utc>) -> i64 {
    t.timestamp_micros()
}

impl Schedule {
    /// Publish `times` (`HH:MM`, at least one) in the IANA zone `timezone`.
    pub fn new(timezone: &str, times: &[String]) -> Result<Self, String> {
        let tz: Tz = timezone.parse().map_err(|e| format!("timezone {timezone:?}: {e}"))?;
        let mut parsed = times
            .iter()
            .map(|t| hhmm::parse(t).map_err(|e| format!("publish time {t:?}: {e}")))
            .collect::<Result<Vec<_>, _>>()?;
        parsed.sort();
        parsed.dedup();
        if parsed.is_empty() {
            return Err("publish_times must name at least one time".into());
        }
        Ok(Self { tz, times: parsed })
    }

    /// The time zone's name.
    pub fn timezone(&self) -> &'static str {
        self.tz.name()
    }

    /// The publish times (`HH:MM`).
    pub fn times(&self) -> Vec<String> {
        self.times.iter().map(|t| t.format("%H:%M").to_string()).collect()
    }

    /// The instant of `time` on local `date`; `None` for a local time that does not exist.
    fn instant(&self, date: NaiveDate, time: NaiveTime) -> Option<i64> {
        let local = self.tz.from_local_datetime(&date.and_time(time));
        local.earliest().map(|t| to_us(t.with_timezone(&Utc)))
    }

    fn local_date(&self, now_us: i64) -> NaiveDate {
        DateTime::<Utc>::from_timestamp_micros(now_us)
            .unwrap_or_default()
            .with_timezone(&self.tz)
            .date_naive()
    }

    /// The newest slot at or before `now_us`.
    pub fn last_slot(&self, now_us: i64) -> Option<i64> {
        let today = self.local_date(now_us);
        for day in 0..=2 {
            let date = today - ChronoDuration::days(day);
            if let Some(t) = self
                .times
                .iter()
                .rev()
                .filter_map(|t| self.instant(date, *t))
                .find(|t| *t <= now_us)
            {
                return Some(t);
            }
        }
        None
    }

    /// The first slot after `now_us`.
    pub fn next_slot(&self, now_us: i64) -> Option<i64> {
        let today = self.local_date(now_us);
        (0..=2)
            .flat_map(|day| {
                let date = today + ChronoDuration::days(day);
                self.times.iter().filter_map(move |t| self.instant(date, *t))
            })
            .find(|t| *t > now_us)
    }

    /// The slot due at `now_us`, given the newest full publication and the earliest slot that
    /// counts (`floor_us`: the start time without `catchup_on_start`).
    pub fn due(&self, now_us: i64, last_full_us: Option<i64>, floor_us: i64) -> Option<Due> {
        let slot = self.last_slot(now_us)?;
        if slot < floor_us || last_full_us.is_some_and(|t| t >= slot) {
            return None;
        }
        let reason = if now_us - slot <= ON_TIME {
            PublishReason::Scheduled
        } else {
            PublishReason::CatchUp
        };
        Some(Due { slot_us: slot, reason })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTC microseconds of a Shanghai wall-clock time (UTC+8).
    fn sh(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        let t = chrono_tz::Asia::Shanghai.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap();
        to_us(t.with_timezone(&Utc))
    }

    fn eight() -> Schedule {
        Schedule::new("Asia/Shanghai", &["08:00".into()]).unwrap()
    }

    #[test]
    fn slots_are_local_times_every_day() {
        let s = eight();
        assert_eq!(s.last_slot(sh(2026, 11, 4, 8, 0, 0)), Some(sh(2026, 11, 4, 8, 0, 0)));
        assert_eq!(s.last_slot(sh(2026, 11, 4, 7, 59, 59)), Some(sh(2026, 11, 3, 8, 0, 0)));
        assert_eq!(s.next_slot(sh(2026, 11, 4, 8, 0, 0)), Some(sh(2026, 11, 5, 8, 0, 0)));
        // A Saturday is a day like any other.
        assert_eq!(s.last_slot(sh(2026, 11, 7, 9, 0, 0)), Some(sh(2026, 11, 7, 8, 0, 0)));
        // 08:00 Shanghai is 00:00 UTC.
        assert_eq!(sh(2026, 11, 4, 8, 0, 0), 1_793_750_400_000_000);
        let two = Schedule::new("Asia/Shanghai", &["15:40".into(), "08:00".into(), "08:00".into()]).unwrap();
        assert_eq!(two.times.len(), 2);
        assert_eq!(
            two.last_slot(sh(2026, 11, 4, 16, 0, 0)),
            Some(sh(2026, 11, 4, 15, 40, 0))
        );
        assert_eq!(
            two.next_slot(sh(2026, 11, 4, 9, 0, 0)),
            Some(sh(2026, 11, 4, 15, 40, 0))
        );
        assert!(Schedule::new("Mars/Base", &["08:00".into()]).is_err());
        assert!(Schedule::new("Asia/Shanghai", &["8 o'clock".into()]).is_err());
        assert!(Schedule::new("Asia/Shanghai", &[]).is_err());
    }

    #[test]
    fn due_slots_are_scheduled_on_time_and_caught_up_later() {
        let s = eight();
        let slot = sh(2026, 11, 4, 8, 0, 0);
        let yesterday = sh(2026, 11, 3, 8, 0, 30);
        // Before 08:00 with yesterday's publication done: nothing due.
        assert_eq!(s.due(sh(2026, 11, 4, 7, 59, 0), Some(yesterday), i64::MIN), None);
        // At 08:00:01: scheduled.
        assert_eq!(
            s.due(slot + 1_000_000, Some(yesterday), i64::MIN),
            Some(Due {
                slot_us: slot,
                reason: PublishReason::Scheduled
            })
        );
        // Published at 08:00:02: done for the day.
        assert_eq!(s.due(sh(2026, 11, 4, 12, 0, 0), Some(slot + 2_000_000), i64::MIN), None);
        // kunlun-data was down from 07:58 to 08:03: caught up at 08:03.
        assert_eq!(
            s.due(sh(2026, 11, 4, 8, 3, 0), Some(yesterday), i64::MIN),
            Some(Due {
                slot_us: slot,
                reason: PublishReason::CatchUp
            })
        );
        // A manual publication at 08:01 covers the slot.
        assert_eq!(
            s.due(sh(2026, 11, 4, 8, 3, 0), Some(sh(2026, 11, 4, 8, 1, 0)), i64::MIN),
            None
        );
        // Never published: catch up at start.
        assert_eq!(
            s.due(sh(2026, 11, 4, 10, 0, 0), None, i64::MIN).map(|d| d.reason),
            Some(PublishReason::CatchUp)
        );
        // Without catchup_on_start, slots before the start are not due, later ones are.
        let start = sh(2026, 11, 4, 10, 0, 0);
        assert_eq!(s.due(sh(2026, 11, 4, 10, 0, 1), None, start), None);
        assert_eq!(
            s.due(sh(2026, 11, 5, 8, 0, 5), None, start).map(|d| d.reason),
            Some(PublishReason::Scheduled)
        );
        // A security publication does not count as the day's publication (callers pass the
        // newest full one): a missed slot after two days is one catch-up.
        assert_eq!(
            s.due(sh(2026, 11, 6, 9, 0, 0), Some(yesterday), i64::MIN),
            Some(Due {
                slot_us: sh(2026, 11, 6, 8, 0, 0),
                reason: PublishReason::CatchUp
            })
        );
    }
}
