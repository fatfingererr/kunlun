//! Retry schedule of writes, and the clock and jitter source behind it.
//!
//! A write answered with a code the error catalog marks retriable (E6100 `store_unavailable`,
//! E6102 `position_unavailable`, …), or whose answer was lost with the connection, is sent again
//! with the same JSON `request_id` and the same parameters. Retry `n` (from 1) waits
//!
//! ```text
//! max(retry_after_ms, min(initial × 2^(n−1), cap) × (1 + jitter × spread))      spread ∈ [−1, 1]
//! ```
//!
//! which with the defaults (1 s, 15 s, ±20 %) is about 1 s, 2 s, 4 s, 8 s, 15 s, 15 s, …; a write
//! still not done `max` after it was first submitted stops retrying (`timed_out`). At most
//! `queue` writes wait for a retry at once; beyond that a new write fails at once with
//! [`crate::Error::QueueFull`] ("system paused, try later").
//!
//! | Variable | Field | Default |
//! |---|---|---|
//! | `KUNLUN_MANAGER_RETRY_MAX_MS` | [`RetryPolicy::max_ms`] | 600000 |
//! | `KUNLUN_MANAGER_RETRY_CAP_MS` | [`RetryPolicy::cap_ms`] | 15000 |
//! | `KUNLUN_MANAGER_RETRY_QUEUE` | [`RetryPolicy::queue`] | 20 |
//!
//! Times come from a [`Clock`] (Unix milliseconds) and the point inside the jitter band from a
//! [`Jitter`]; both are injectable so the schedule can be tested without waiting.

use std::sync::atomic::{AtomicI64, Ordering};

use serde::{Deserialize, Serialize};

/// Variable overriding [`RetryPolicy::max_ms`].
pub const ENV_RETRY_MAX_MS: &str = "KUNLUN_MANAGER_RETRY_MAX_MS";
/// Variable overriding [`RetryPolicy::cap_ms`].
pub const ENV_RETRY_CAP_MS: &str = "KUNLUN_MANAGER_RETRY_CAP_MS";
/// Variable overriding [`RetryPolicy::queue`].
pub const ENV_RETRY_QUEUE: &str = "KUNLUN_MANAGER_RETRY_QUEUE";

/// Retry schedule of writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetryPolicy {
    /// Wait before the first retry, before jitter (default 1000).
    pub initial_ms: u64,
    /// Upper bound of the exponential part (default 15000).
    pub cap_ms: u64,
    /// Total time from the first submission after which a write stops retrying (default 600000).
    pub max_ms: u64,
    /// Most writes waiting for a retry at once (default 20).
    pub queue: usize,
    /// Relative spread of a wait, `0.0 ..= 1.0` (default 0.2, i.e. ±20 %).
    pub jitter: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            initial_ms: 1_000,
            cap_ms: 15_000,
            max_ms: 600_000,
            queue: 20,
            jitter: 0.2,
        }
    }
}

impl RetryPolicy {
    /// The defaults with the overrides of the process environment.
    pub fn from_env() -> Result<Self, String> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// The defaults with the overrides `var` returns (an unset or blank variable keeps the
    /// default); a value that is not a positive integer is an error naming the variable.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut p = Self::default();
        let read = |name: &str| -> Result<Option<u64>, String> {
            match var(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
                None => Ok(None),
                Some(v) => match v.parse::<u64>() {
                    Ok(n) if n > 0 => Ok(Some(n)),
                    _ => Err(format!("{name} must be a positive integer, got {v:?}")),
                },
            }
        };
        if let Some(v) = read(ENV_RETRY_MAX_MS)? {
            p.max_ms = v;
        }
        if let Some(v) = read(ENV_RETRY_CAP_MS)? {
            p.cap_ms = v;
        }
        if let Some(v) = read(ENV_RETRY_QUEUE)? {
            p.queue = usize::try_from(v).map_err(|_| format!("{ENV_RETRY_QUEUE} is too large"))?;
        }
        p.validate()?;
        Ok(p)
    }

    /// Checks that every bound is positive and the jitter a fraction.
    pub fn validate(&self) -> Result<(), String> {
        if self.initial_ms == 0 || self.cap_ms == 0 || self.max_ms == 0 || self.queue == 0 {
            return Err("retry initial_ms, cap_ms, max_ms and queue must be greater than 0".into());
        }
        if !(0.0..=1.0).contains(&self.jitter) {
            return Err(format!("retry jitter must be in 0.0..=1.0, got {}", self.jitter));
        }
        Ok(())
    }

    /// Wait in milliseconds before retry `retry` (from 1) after an answer that suggested
    /// `retry_after_ms`; `spread` in `−1.0 ..= 1.0` selects the point inside the jitter band.
    pub fn delay_ms(&self, retry: u32, retry_after_ms: Option<u64>, spread: f64) -> u64 {
        let exp = retry.saturating_sub(1).min(62);
        let base = self.initial_ms.saturating_mul(1u64 << exp).min(self.cap_ms) as f64;
        let jitter = if self.jitter.is_finite() {
            self.jitter.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let spread = if spread.is_finite() {
            spread.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let jittered = (base * (1.0 + jitter * spread)).round().max(0.0) as u64;
        jittered.max(retry_after_ms.unwrap_or(0))
    }
}

/// Source of the current time.
pub trait Clock: Send + Sync + 'static {
    /// Current time, Unix milliseconds.
    fn now_ms(&self) -> i64;
}

/// The system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

/// A clock that moves only when told to (tests, replays).
#[derive(Debug, Default)]
pub struct ManualClock(AtomicI64);

impl ManualClock {
    /// A clock standing at `now_ms`.
    pub fn new(now_ms: i64) -> Self {
        Self(AtomicI64::new(now_ms))
    }

    /// Moves the clock forward by `ms`.
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }

    /// Sets the clock to `now_ms`.
    pub fn set(&self, now_ms: i64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Source of the point inside the jitter band.
pub trait Jitter: Send + Sync + 'static {
    /// A value in `−1.0 ..= 1.0`.
    fn spread(&self) -> f64;
}

/// Uniformly random spread.
#[derive(Debug, Clone, Copy, Default)]
pub struct RandomJitter;

impl Jitter for RandomJitter {
    fn spread(&self) -> f64 {
        rand::random::<f64>() * 2.0 - 1.0
    }
}

/// Always the same spread (tests).
#[derive(Debug, Clone, Copy, Default)]
pub struct FixedJitter(pub f64);

impl Jitter for FixedJitter {
    fn spread(&self) -> f64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schedule_doubles_from_one_second_and_caps_at_fifteen() {
        let p = RetryPolicy::default();
        let waits: Vec<u64> = (1..=7).map(|n| p.delay_ms(n, None, 0.0)).collect();
        assert_eq!(waits, [1_000, 2_000, 4_000, 8_000, 15_000, 15_000, 15_000]);
        assert_eq!(p.delay_ms(u32::MAX, None, 0.0), 15_000);
        // Roughly 45 retries fit the ten minutes.
        let mut t = 0u64;
        let mut n = 0u32;
        while t + p.delay_ms(n + 1, None, 0.0) <= p.max_ms {
            n += 1;
            t += p.delay_ms(n, None, 0.0);
        }
        assert!((42..=46).contains(&n), "{n} retries in ten minutes");
    }

    #[test]
    fn jitter_stays_inside_twenty_percent_after_the_cap() {
        let p = RetryPolicy::default();
        assert_eq!(p.delay_ms(1, None, -1.0), 800);
        assert_eq!(p.delay_ms(1, None, 1.0), 1_200);
        assert_eq!(p.delay_ms(9, None, 1.0), 18_000, "the cap applies before the jitter");
        assert_eq!(p.delay_ms(9, None, -1.0), 12_000);
        assert_eq!(p.delay_ms(1, None, 7.0), 1_200, "spread is clamped");
        for _ in 0..500 {
            let d = p.delay_ms(3, None, RandomJitter.spread());
            assert!((3_200..=4_800).contains(&d), "{d}");
        }
    }

    #[test]
    fn retry_after_is_a_floor() {
        let p = RetryPolicy::default();
        assert_eq!(p.delay_ms(1, Some(10_000), 0.0), 10_000);
        assert_eq!(
            p.delay_ms(5, Some(1_000), 0.0),
            15_000,
            "a shorter suggestion does not shorten the wait"
        );
        assert_eq!(p.delay_ms(1, Some(500), -1.0), 800);
    }

    #[test]
    fn environment_overrides_and_their_errors() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |n: &str| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string())
        };
        assert_eq!(RetryPolicy::from_vars(|_| None).unwrap(), RetryPolicy::default());
        let p = RetryPolicy::from_vars(vars(&[
            (ENV_RETRY_MAX_MS, "60000"),
            (ENV_RETRY_CAP_MS, " 5000 "),
            (ENV_RETRY_QUEUE, "3"),
        ]))
        .unwrap();
        assert_eq!((p.max_ms, p.cap_ms, p.queue, p.initial_ms), (60_000, 5_000, 3, 1_000));
        assert_eq!(
            RetryPolicy::from_vars(vars(&[(ENV_RETRY_QUEUE, "")])).unwrap().queue,
            20,
            "blank keeps the default"
        );
        for bad in ["0", "-1", "ten", "1.5"] {
            let pairs: &'static [(&'static str, &'static str)] = Box::leak(Box::new([(ENV_RETRY_CAP_MS, bad)]));
            let err = RetryPolicy::from_vars(vars(pairs)).unwrap_err();
            assert!(err.contains(ENV_RETRY_CAP_MS), "{err}");
        }
    }

    #[test]
    fn the_manual_clock_moves_only_when_told() {
        let c = ManualClock::new(1_000);
        assert_eq!(c.now_ms(), 1_000);
        c.advance(250);
        assert_eq!(c.now_ms(), 1_250);
        c.set(5);
        assert_eq!(c.now_ms(), 5);
        assert!(SystemClock.now_ms() > 1_700_000_000_000);
        assert_eq!(FixedJitter(0.5).spread(), 0.5);
    }
}
