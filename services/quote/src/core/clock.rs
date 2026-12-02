//! [`Clock`]: the wall clock every part of the service reads (UTC unix microseconds).
//!
//! The service decides everything by wall time: trading days, sessions, rounds, bar completion
//! (when the source sends no clock of its own) and freshness. [`Clock::system`] reads the
//! system time; [`Clock::starting_at`] starts at a chosen instant and advances with Tokio's
//! clock, so a test runtime with paused time can run a whole trading day in an instant;
//! [`Clock::file`] reads an instant from a file that only its writer moves (end-to-end tests of
//! a running process).
//!
//! Waiting is always by the difference to the target ([`Clock::sleep_until`]), capped at
//! [`MAX_SLEEP`] so that a change of the system time is noticed within that bound, and at
//! [`FILE_POLL`] for a file clock so that a moved file is noticed at once.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::DateTime;

/// Longest single sleep of [`Clock::sleep_until`].
pub const MAX_SLEEP: Duration = Duration::from_secs(60);

/// Longest single sleep of [`Clock::sleep_until`] on a [`Clock::file`].
pub const FILE_POLL: Duration = Duration::from_millis(200);

/// Wall clock of the service; clones share the source.
#[derive(Clone)]
pub struct Clock {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    max_sleep: Duration,
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Clock({})", self.now_us())
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

/// The system time in UTC unix microseconds.
pub fn system_now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

/// The RFC 3339 instant held in `path`, in UTC unix microseconds.
fn read_instant(path: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(path).ok()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|t| t.timestamp_micros())
}

impl Clock {
    /// The system time.
    pub fn system() -> Self {
        Self::from_fn(system_now_us)
    }

    /// A clock that reads `start_us` now and advances with Tokio's clock from here on (paused
    /// and advanced together with a test runtime). Must be called inside a Tokio runtime.
    pub fn starting_at(start_us: i64) -> Self {
        let base = tokio::time::Instant::now();
        Self::from_fn(move || {
            let elapsed = i64::try_from(base.elapsed().as_micros()).unwrap_or(i64::MAX);
            start_us.saturating_add(elapsed)
        })
    }

    /// A clock reading `f`.
    pub fn from_fn(f: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self {
            now: Arc::new(f),
            max_sleep: MAX_SLEEP,
        }
    }

    /// A clock that reads the RFC 3339 instant held in `path` on every call: it stands still
    /// until the file changes. A file that is missing or does not parse leaves the last reading;
    /// before the first good reading the clock is the system time. Its sleeps last at most
    /// [`FILE_POLL`].
    pub fn file(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let last: Mutex<Option<i64>> = Mutex::new(None);
        let now = move || {
            let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(t) = read_instant(&path) {
                *last = Some(t);
            }
            last.unwrap_or_else(system_now_us)
        };
        Self {
            now: Arc::new(now),
            max_sleep: FILE_POLL,
        }
    }

    /// Current time (UTC unix microseconds).
    pub fn now_us(&self) -> i64 {
        (self.now)()
    }

    /// Sleep until `target_us` by this clock, at most [`MAX_SLEEP`] ([`FILE_POLL`] for a
    /// [`Clock::file`]) at a time; returns at once when the target has passed. The caller
    /// re-reads the clock afterwards.
    pub async fn sleep_until(&self, target_us: i64) {
        let left = target_us.saturating_sub(self.now_us());
        if left <= 0 {
            return;
        }
        let d = Duration::from_micros(u64::try_from(left).unwrap_or(u64::MAX)).min(self.max_sleep);
        tokio::time::sleep(d).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_started_clock_follows_paused_time() {
        let c = Clock::starting_at(1_000_000);
        assert_eq!(c.now_us(), 1_000_000);
        c.sleep_until(4_000_000).await;
        assert_eq!(c.now_us(), 4_000_000);
        // A long wait is cut into pieces of at most MAX_SLEEP.
        c.sleep_until(4_000_000 + 600_000_000).await;
        assert_eq!(c.now_us(), 4_000_000 + 60_000_000);
        c.sleep_until(0).await;
        assert_eq!(c.now_us(), 64_000_000, "a past target returns at once");
    }

    #[test]
    fn system_and_fixed_clocks() {
        assert!(Clock::system().now_us() > 1_700_000_000_000_000);
        assert_eq!(Clock::from_fn(|| 7).now_us(), 7);
        assert!(format!("{:?}", Clock::from_fn(|| 7)).contains('7'));
    }

    #[tokio::test]
    async fn a_file_clock_stands_still_until_the_file_moves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clock.txt");
        let c = Clock::file(&path);
        assert!(c.now_us() > 1_700_000_000_000_000, "no file yet: the system time");
        // 2026-11-12 08:30 in Shanghai.
        std::fs::write(&path, "2026-11-12T08:30:00+08:00\n").unwrap();
        assert_eq!(c.now_us(), 1_794_443_400_000_000);
        std::fs::write(&path, "half written").unwrap();
        assert_eq!(c.now_us(), 1_794_443_400_000_000, "a bad file keeps the last reading");
        std::fs::write(&path, "2026-11-12T01:20:00Z").unwrap();
        assert_eq!(c.now_us(), 1_794_446_400_000_000);
        // A sleep towards a far target ends after FILE_POLL, so the next reading sees a moved file.
        let started = std::time::Instant::now();
        c.sleep_until(c.now_us() + 3_600_000_000).await;
        let slept = started.elapsed();
        assert!(slept >= FILE_POLL && slept < MAX_SLEEP, "{slept:?}");
    }
}
