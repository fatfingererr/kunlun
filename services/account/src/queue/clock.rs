//! Time source of the off-hours queue.
//!
//! The queue reads the time only through a [`Clock`], so tests pin or move it with a
//! [`ManualClock`] without waiting for the wall clock.
//!
//! A process started with [`CLOCK_FILE_VAR`] naming a file reads the queue's time from that file
//! ([`file_clock`]): an RFC 3339 instant that stands still until the file changes. Integration
//! tests and manual checks move the queue through its schedule with it; every other clock of
//! the service (WAL days, ClOrdID days, timestamps) stays on the system clock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

/// Time source.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Environment variable naming the file of [`file_clock`]; unset, the queue uses the system clock.
pub const CLOCK_FILE_VAR: &str = "KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE";

/// The system clock.
pub fn system_clock() -> Clock {
    Arc::new(Utc::now)
}

/// A clock that always reads `t`.
pub fn fixed_clock(t: DateTime<Utc>) -> Clock {
    Arc::new(move || t)
}

/// A clock that reads the RFC 3339 instant held in `path` on every call. A file that is missing
/// or does not parse leaves the last reading; before the first good reading the clock is the
/// system clock.
pub fn file_clock(path: impl Into<PathBuf>) -> Clock {
    let path = path.into();
    let last: Mutex<Option<DateTime<Utc>>> = Mutex::new(None);
    Arc::new(move || {
        let mut last = last.lock();
        if let Some(t) = read_instant(&path) {
            *last = Some(t);
        }
        last.unwrap_or_else(Utc::now)
    })
}

fn read_instant(path: &Path) -> Option<DateTime<Utc>> {
    let text = std::fs::read_to_string(path).ok()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The queue's clock for this process: [`file_clock`] when [`CLOCK_FILE_VAR`] names a file,
/// with that file; the system clock otherwise.
pub fn clock_from_env() -> (Clock, Option<PathBuf>) {
    match std::env::var_os(CLOCK_FILE_VAR).filter(|v| !v.is_empty()) {
        Some(path) => {
            let path = PathBuf::from(path);
            (file_clock(path.clone()), Some(path))
        }
        None => (system_clock(), None),
    }
}

/// A clock set and moved by hand; clones share the same time.
#[derive(Debug, Clone)]
pub struct ManualClock {
    us: Arc<AtomicI64>,
}

impl ManualClock {
    /// Clock reading `t`.
    pub fn new(t: DateTime<Utc>) -> Self {
        Self {
            us: Arc::new(AtomicI64::new(t.timestamp_micros())),
        }
    }

    /// Current reading.
    pub fn now(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_micros(self.us.load(Ordering::Acquire)).unwrap_or_default()
    }

    /// Set the reading.
    pub fn set(&self, t: DateTime<Utc>) {
        self.us.store(t.timestamp_micros(), Ordering::Release);
    }

    /// Move the reading by `d` (backwards when negative).
    pub fn advance(&self, d: chrono::Duration) {
        let step = d.num_microseconds().unwrap_or(i64::MAX);
        self.us.fetch_add(step, Ordering::AcqRel);
    }

    /// [`Clock`] reading this clock.
    pub fn clock(&self) -> Clock {
        let me = self.clone();
        Arc::new(move || me.now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn manual_clock_is_shared_by_its_clones() {
        let t = Utc.with_ymd_and_hms(2026, 11, 4, 12, 0, 0).unwrap();
        let manual = ManualClock::new(t);
        let clock = manual.clock();
        assert_eq!(clock(), t);
        manual.advance(chrono::Duration::milliseconds(1_500));
        assert_eq!(clock(), t + chrono::Duration::milliseconds(1_500));
        manual.set(t);
        assert_eq!(clock(), t);
        assert_eq!(fixed_clock(t)(), t);
        assert!(system_clock()() > t - chrono::Duration::days(3650));
    }

    #[test]
    fn a_file_clock_reads_the_file_and_keeps_its_last_good_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clock.txt");
        let clock = file_clock(&path);
        let before = Utc::now();
        assert!(clock() >= before, "no file yet: the system clock");
        std::fs::write(&path, "2026-11-04T20:00:00+08:00\n").unwrap();
        let t = Utc.with_ymd_and_hms(2026, 11, 4, 12, 0, 0).unwrap();
        assert_eq!(clock(), t);
        assert_eq!(clock(), t, "the time stands still");
        std::fs::write(&path, "not a time").unwrap();
        assert_eq!(clock(), t, "a bad file keeps the last reading");
        std::fs::write(&path, "2026-11-05T01:29:00Z").unwrap();
        assert_eq!(clock(), t + chrono::Duration::minutes(809));
    }
}
