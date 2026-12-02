//! General exponential backoff: public pure-function formulas and a stateful backoff helper.
//!
//! The `min(base * 2^attempt, cap)` formula and its configurable-multiplier variant
//! are implemented in [`crate::calc::backoff`] and re-exported here. The stateful
//! [`ExponentialBackoff`] remains here because it sleeps through the Tokio runtime.
//!
//! # Platform assumption
//! Assumes callers run on a Tokio runtime on Linux. CFS scheduling error of roughly
//! one millisecond can obscure the first five or six backoff steps.

use tokio::time::Duration;

pub use crate::calc::backoff::{backoff_ms_with_multiplier, backoff_us_no_jitter};

/// Stateful exponential backoff that tracks the next wait duration.
///
/// Unlike the pure [`backoff_us_no_jitter`] and [`backoff_ms_with_multiplier`] functions,
/// which calculate a duration for an attempt, this type packages a retry loop's
/// backoff step as `sleep_and_advance().await`. Callers need not each write
/// `let mut backoff_secs = 1u64; ... backoff_secs = (backoff_secs * 2).min(MAX);`
/// and risk inconsistent behavior.
///
/// ## Typical use
///
/// ```ignore
/// use std::time::Duration;
/// use kunlun_common::backoff::ExponentialBackoff;
///
/// let mut backoff = ExponentialBackoff::new(
///     Duration::from_secs(1),
///     Duration::from_secs(128),
/// );
/// for attempt in 1..=max_retries {
///     match try_op().await {
///         Ok(()) => return Ok(()),
///         Err(e) if attempt == max_retries => return Err(e),
///         Err(_) => backoff.sleep_and_advance().await,
///     }
/// }
/// ```
pub struct ExponentialBackoff {
    current: Duration,
    max: Duration,
    factor: u32,
}

impl ExponentialBackoff {
    /// Constructs with the default factor of two. If `initial > max`, starts at `max`.
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self {
            current: initial.min(max),
            max,
            factor: 2,
        }
    }

    /// Constructs with a custom factor. Values below two produce linear or no growth.
    pub fn with_factor(initial: Duration, max: Duration, factor: u32) -> Self {
        Self {
            current: initial.min(max),
            max,
            factor,
        }
    }

    /// Returns the current wait duration without advancing, for logs or metrics.
    pub fn current(&self) -> Duration {
        self.current
    }

    /// Maximum duration.
    pub fn max(&self) -> Duration {
        self.max
    }

    /// Sleeps asynchronously for the current duration, then multiplies the next wait
    /// by `factor`, capped at `max`.
    pub async fn sleep_and_advance(&mut self) {
        tokio::time::sleep(self.current).await;
        self.advance();
    }

    /// Advances synchronously without sleeping, for callers that handle sleep themselves.
    pub fn advance(&mut self) {
        let next = self.current.saturating_mul(self.factor);
        self.current = next.min(self.max);
    }

    /// Resets to the specified initial duration, often after success so the next failure starts low.
    pub fn reset_to(&mut self, initial: Duration) {
        self.current = initial.min(self.max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_curve_base16_cap100k() {
        let base = 16;
        let cap = 100_000;
        assert_eq!(backoff_us_no_jitter(base, cap, 0).as_micros(), 16);
        assert_eq!(backoff_us_no_jitter(base, cap, 4).as_micros(), 256);
        // 16 * 2^13 = 131,072, triggering the cap.
        assert_eq!(backoff_us_no_jitter(base, cap, 13).as_micros(), 100_000);
        // A very large attempt is clamped to 20 and still respects the cap.
        assert_eq!(backoff_us_no_jitter(base, cap, 30).as_micros(), 100_000);
    }

    #[test]
    fn test_curve_base10_cap500k() {
        let base = 10;
        let cap = 500_000;
        assert_eq!(backoff_us_no_jitter(base, cap, 0).as_micros(), 10);
        assert_eq!(backoff_us_no_jitter(base, cap, 1).as_micros(), 20);
        assert_eq!(backoff_us_no_jitter(base, cap, 2).as_micros(), 40);
        // 10 * 2^16 = 655,360, triggering the cap.
        assert_eq!(backoff_us_no_jitter(base, cap, 16).as_micros(), 500_000);
    }

    #[test]
    fn test_attempt_clamp_against_overflow() {
        // Even at usize::MAX, the shift is clamped to 20 and does not panic.
        let dur = backoff_us_no_jitter(1, 1_000_000, usize::MAX);
        assert!(dur.as_micros() <= 1_000_000);
    }

    #[test]
    fn test_multiplier_curve_base1_cap1500_mult1_2() {
        // Matches the default retry curve for reply lookup.
        let base = 1;
        let cap = 1_500;
        let m = 1_200; // Per-thousand multiplier: 1.2x.
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 0).as_millis(), 1);
        // 1 * 1.2^10 ≈ 6.19 → 6
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 10).as_millis(), 6);
        // A large enough attempt triggers the cap.
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 50).as_millis(), 1500);
    }

    #[test]
    fn test_multiplier_curve_base2_mult2() {
        let base = 2;
        let cap = 10_000;
        let m = 2_000; // Per-thousand multiplier: 2.0x.
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 0).as_millis(), 2);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 1).as_millis(), 4);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 5).as_millis(), 64);
        // 2 * 2^14 = 32,768, triggering the cap.
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 14).as_millis(), 10_000);
    }

    #[test]
    fn test_multiplier_curve_cap_clamps_immediately_for_huge_attempt() {
        // Iterations remain bounded for a huge attempt, and the result respects the cap.
        let dur = backoff_ms_with_multiplier(1, 1_000, 1_500, 200);
        assert!(dur.as_millis() <= 1_000);
    }

    #[test]
    fn test_multiplier_curve_zero_base_stays_zero() {
        let dur = backoff_ms_with_multiplier(0, 1_000, 2_000, 5);
        assert_eq!(dur.as_millis(), 0);
    }

    // ============================================================
    // ExponentialBackoff (stateful) tests
    // ============================================================

    #[test]
    fn exp_new_with_initial_below_max() {
        let b = ExponentialBackoff::new(Duration::from_secs(1), Duration::from_secs(128));
        assert_eq!(b.current(), Duration::from_secs(1));
        assert_eq!(b.max(), Duration::from_secs(128));
    }

    #[test]
    fn exp_new_clamps_initial_to_max() {
        let b = ExponentialBackoff::new(Duration::from_secs(200), Duration::from_secs(128));
        assert_eq!(b.current(), Duration::from_secs(128));
    }

    #[test]
    fn exp_advance_doubles_until_max() {
        let mut b = ExponentialBackoff::new(Duration::from_secs(1), Duration::from_secs(8));
        let mut seq = vec![b.current().as_secs()];
        for _ in 0..5 {
            b.advance();
            seq.push(b.current().as_secs());
        }
        // 1, 2, 4, 8, 8, 8: once capped, remain at the maximum.
        assert_eq!(seq, vec![1, 2, 4, 8, 8, 8]);
    }

    #[test]
    fn exp_with_factor_three_triples() {
        let mut b = ExponentialBackoff::with_factor(Duration::from_secs(1), Duration::from_secs(100), 3);
        b.advance();
        assert_eq!(b.current(), Duration::from_secs(3));
        b.advance();
        assert_eq!(b.current(), Duration::from_secs(9));
        b.advance();
        assert_eq!(b.current(), Duration::from_secs(27));
        b.advance();
        assert_eq!(b.current(), Duration::from_secs(81));
        b.advance();
        // 81 * 3 = 243 > 100, so cap at 100.
        assert_eq!(b.current(), Duration::from_secs(100));
    }

    #[test]
    fn exp_reset_to_restores_initial() {
        let mut b = ExponentialBackoff::new(Duration::from_secs(1), Duration::from_secs(32));
        b.advance();
        b.advance();
        b.advance();
        assert_eq!(b.current(), Duration::from_secs(8));
        b.reset_to(Duration::from_secs(2));
        assert_eq!(b.current(), Duration::from_secs(2));
    }

    #[test]
    fn exp_reset_to_clamps_to_max() {
        let mut b = ExponentialBackoff::new(Duration::from_secs(1), Duration::from_secs(10));
        b.reset_to(Duration::from_secs(50));
        assert_eq!(b.current(), Duration::from_secs(10));
    }

    #[test]
    fn exp_saturating_mul_avoids_overflow() {
        // Doubling a Duration near u64::MAX with saturating_mul does not panic.
        let mut b = ExponentialBackoff::new(Duration::from_secs(1), Duration::MAX);
        for _ in 0..200 {
            b.advance();
        }
        assert!(b.current() >= Duration::from_secs(1));
    }
}
