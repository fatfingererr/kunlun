//! Time source of the tasks.
//!
//! The evaluation schedule, the evaluation day and every "today" of the task operations (the
//! deadline check, `judged_from`, `days_left`) read the time through a [`Clock`]; the times the
//! rows record (`created_us`, `at_us`, `ended_us`) are the store's.
//!
//! A process started with [`CLOCK_FILE_VAR`] naming a file reads the tasks' time from that file
//! ([`file_clock`]): an RFC 3339 instant that stands still until the file changes. End-to-end
//! tests move the evaluation through its days with it; tests in one process inject a
//! [`ManualClock`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use kunlun_common::task::TaskDay;

/// Time source: UTC unix microseconds.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Environment variable naming the file of [`file_clock`]; unset, the tasks use the system clock.
pub const CLOCK_FILE_VAR: &str = "KUNLUN_SYSTEM_TASKS_CLOCK_FILE";

/// The system clock.
pub fn system_clock() -> Clock {
    Arc::new(crate::store::actor::now_us)
}

fn read_instant(path: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(path).ok()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|t| t.with_timezone(&Utc).timestamp_micros())
}

/// A clock that reads the RFC 3339 instant held in `path` on every call. A file that is missing
/// or does not parse leaves the last reading; before the first good reading the clock is the
/// system clock.
pub fn file_clock(path: impl Into<PathBuf>) -> Clock {
    let path = path.into();
    let last: Mutex<Option<i64>> = Mutex::new(None);
    Arc::new(move || {
        let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = read_instant(&path) {
            *last = Some(t);
        }
        last.unwrap_or_else(crate::store::actor::now_us)
    })
}

/// The tasks' clock of this process and its description (`system` or `file:<path>`):
/// [`file_clock`] when [`CLOCK_FILE_VAR`] names a file, the system clock otherwise.
pub fn clock_from_env() -> (Clock, String) {
    match std::env::var_os(CLOCK_FILE_VAR).filter(|v| !v.is_empty()) {
        Some(path) => {
            let path = PathBuf::from(path);
            let label = format!("file:{}", path.display());
            (file_clock(path), label)
        }
        None => (system_clock(), "system".to_string()),
    }
}

/// A clock set and moved by hand; clones share the same time.
#[derive(Debug, Clone)]
pub struct ManualClock {
    us: Arc<AtomicI64>,
}

impl ManualClock {
    /// A clock reading `us`.
    pub fn new(us: i64) -> Self {
        Self {
            us: Arc::new(AtomicI64::new(us)),
        }
    }

    /// Current reading.
    pub fn now_us(&self) -> i64 {
        self.us.load(Ordering::Acquire)
    }

    /// Sets the reading.
    pub fn set(&self, us: i64) {
        self.us.store(us, Ordering::Release);
    }

    /// Moves the reading by `us` (backwards when negative).
    pub fn advance(&self, us: i64) {
        self.us.fetch_add(us, Ordering::AcqRel);
    }

    /// A [`Clock`] reading this clock.
    pub fn clock(&self) -> Clock {
        let me = self.clone();
        Arc::new(move || me.now_us())
    }
}

/// The date of `us` in `tz`.
pub fn day_of(tz: Tz, us: i64) -> Option<TaskDay> {
    let t = DateTime::<Utc>::from_timestamp_micros(us)?;
    TaskDay::from_date(t.with_timezone(&tz).date_naive())
}

/// The instant `at` on local `day` in `tz` (the earliest one when the local time repeats).
pub fn instant_of(tz: Tz, day: TaskDay, at: NaiveTime) -> Option<i64> {
    tz.from_local_datetime(&day.date().and_time(at))
        .earliest()
        .map(|t| t.with_timezone(&Utc).timestamp_micros())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SH: Tz = chrono_tz::Asia::Shanghai;

    #[test]
    fn days_and_instants_are_local() {
        // 2026-11-12 00:00 UTC is 08:00 in Shanghai.
        let eight = 1_794_441_600_000_000;
        let day: TaskDay = "2026-11-12".parse().unwrap();
        assert_eq!(day_of(SH, eight), Some(day));
        assert_eq!(
            day_of(SH, eight - 8 * 3_600_000_000 - 1).map(|d| d.to_string()),
            Some("2026-11-11".into())
        );
        assert_eq!(
            instant_of(SH, day, NaiveTime::from_hms_opt(8, 0, 0).unwrap()),
            Some(eight)
        );
    }

    #[test]
    fn manual_and_file_clocks() {
        let m = ManualClock::new(5);
        let c = m.clock();
        m.advance(10);
        assert_eq!(c(), 15);
        m.set(3);
        assert_eq!(c(), 3);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clock.txt");
        let f = file_clock(&path);
        assert!(f() > 1_700_000_000_000_000, "no file yet: the system clock");
        std::fs::write(&path, "2026-11-12T08:00:00+08:00\n").unwrap();
        assert_eq!(f(), 1_794_441_600_000_000);
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(f(), 1_794_441_600_000_000, "a bad file keeps the last reading");
    }
}
