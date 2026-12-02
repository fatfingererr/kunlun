//! Pure exponential backoff formulas.
//!
//! Calculating a delay for an attempt is independently testable arithmetic. The
//! caller decides how to wait (asynchronous sleep, spin, or scheduler handoff).
//! Keeping those separate allows tests of the curve's cap, monotonicity, and
//! overflow behavior without starting a runtime.
//!
//! The stateful backoff helper that tracks the next delay and sleeps lives elsewhere.
//!
//! # Multipliers use per-thousand units
//!
//! Configurable multipliers use integers scaled by [`MULTIPLIER_SCALE`] rather than
//! floats: 1.2x is `1200`. Backoff timing is observable externally; floating-point
//! results can vary in their last bit across platforms or optimization levels.
//! Fixed-point integer arithmetic makes each millisecond deterministic.
//!
//! # Platform assumption
//! Assumes a Tokio runtime on Linux. Roughly one-millisecond CFS scheduling error
//! can obscure the first five or six steps.

use std::time::Duration;

/// Fixed-point multiplier scale: `1000` is 1.0x; `1200` is 1.2x.
pub const MULTIPLIER_SCALE: u32 = 1_000;

/// Maximum iterations in one configurable-multiplier backoff call.
///
/// The curve stops early at its cap, so valid multipliers above 1.0 do not reach
/// this bound. If a multiplier is mistakenly set to 1.0 or less, the bound gives
/// a conservative result instead of a long empty loop.
pub const MAX_ATTEMPT: usize = 1_024;

/// Internal fixed-point precision: `2^FIXED_SHIFT` ticks per millisecond,
/// about one-millionth of a millisecond per tick.
///
/// # Why scale up
///
/// Repeated multiplication carries each truncation error forward. At millisecond
/// precision, a one-millisecond base would never grow (`1 × 1200 / 1000 = 1`).
/// Scaling to roughly one-millionth of a millisecond keeps accumulated error
/// well below one millisecond over dozens of steps.
///
/// # Why use a power-of-two scale
///
/// Scaling and restoration then use shifts rather than division. Integer division
/// is expensive in symbolic analysis; shifts are cheap. Choosing `2^20` over
/// `10^6` changes the curve only for impractical combinations of hundreds of
/// steps and a very large cap.
///
/// # Why the multiplier remains decimal
///
/// A per-thousand multiplier represents 1.2x as `1200`, whereas 1.2 repeats in
/// binary fixed point. Converting the multiplier to binary would make an otherwise
/// exact result such as `1.2³` one unit too low. The scale and multiplier therefore
/// intentionally use different representations.
const FIXED_SHIFT: u32 = 20;

/// Calculates the backoff in microseconds for a zero-based `attempt`.
///
/// - `base_us`: Delay for attempt zero, in microseconds.
/// - `cap_us`: Maximum delay, in microseconds.
/// - Formula: `min(base * 2^attempt, cap)`.
/// - Attempts above 20 are clamped to 20 to avoid an invalid large shift.
///
/// All curve arithmetic lives here; [`backoff_us_no_jitter`] only wraps the value
/// in a time type. Integer-level tests can check curve properties without also
/// modeling the standard library's seconds/nanoseconds Duration representation.
#[inline]
pub fn backoff_us_value(base_us: u64, cap_us: u64, attempt: usize) -> u64 {
    let exp = 1u64 << (attempt.min(20) as u32);
    base_us.saturating_mul(exp).min(cap_us)
}

/// Time-type wrapper around [`backoff_us_value`].
#[inline]
pub fn backoff_us_no_jitter(base_us: u64, cap_us: u64, attempt: usize) -> Duration {
    Duration::from_micros(backoff_us_value(base_us, cap_us, attempt))
}

/// Calculates the millisecond backoff for a zero-based `attempt` with a configurable multiplier.
///
/// - `base_ms`: Delay for attempt zero, in milliseconds.
/// - `cap_ms`: Maximum delay, in milliseconds.
/// - `multiplier_permille`: Per-thousand multiplier (1.2x → `1200`); should exceed
///   [`MULTIPLIER_SCALE`].
/// - Formula: `min(base_ms × (multiplier_permille / 1000)^attempt, cap_ms)`.
///
/// Unlike [`backoff_us_no_jitter`], this supports a multiplier other than two,
/// providing a smoother curve such as 1.2x for frequent early retries before
/// reaching delays measured in seconds.
///
/// Uses fixed-point integers throughout, producing the same millisecond curve
/// on every platform for the same parameters.
///
/// All curve arithmetic lives here; [`backoff_ms_with_multiplier`] is only a
/// time-type wrapper (see [`backoff_us_value`] for the separation rationale).
#[inline]
pub fn backoff_ms_value(base_ms: u64, cap_ms: u64, multiplier_permille: u32, attempt: usize) -> u64 {
    // Shifting a u64 left by 20 reaches at most 2^84, which fits in u128.
    let cap_scaled = u128::from(cap_ms) << FIXED_SHIFT;
    let multiplier = u128::from(multiplier_permille);
    let scale = u128::from(MULTIPLIER_SCALE);
    let mut value = u128::from(base_ms) << FIXED_SHIFT;

    for _ in 0..attempt.min(MAX_ATTEMPT) {
        if value >= cap_scaled {
            value = cap_scaled;
            break;
        }
        value = value.saturating_mul(multiplier).checked_div(scale).unwrap_or(0);
    }

    // Restoration shifts right. Since ms_scaled <= cap_scaled, the result fits u64;
    // try_from cannot fail here.
    let ms_scaled = value.min(cap_scaled);
    let ms = u64::try_from(ms_scaled >> FIXED_SHIFT).unwrap_or(u64::MAX);
    ms.min(cap_ms)
}

/// Time-type wrapper around [`backoff_ms_value`].
#[inline]
pub fn backoff_ms_with_multiplier(base_ms: u64, cap_ms: u64, multiplier_permille: u32, attempt: usize) -> Duration {
    Duration::from_millis(backoff_ms_value(base_ms, cap_ms, multiplier_permille, attempt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubling_curve_respects_cap() {
        let (base, cap) = (16u64, 100_000u64);
        assert_eq!(backoff_us_no_jitter(base, cap, 0).as_micros(), 16);
        assert_eq!(backoff_us_no_jitter(base, cap, 4).as_micros(), 256);
        assert_eq!(backoff_us_no_jitter(base, cap, 13).as_micros(), 100_000);
        assert_eq!(backoff_us_no_jitter(base, cap, 30).as_micros(), 100_000);
    }

    #[test]
    fn doubling_curve_is_total_at_usize_max() {
        assert_eq!(backoff_us_no_jitter(1, 1_000_000, usize::MAX).as_micros(), 1_000_000);
    }

    #[test]
    fn configurable_curve_grows_from_a_one_millisecond_base() {
        // A one-millisecond base is the strictest fixed-point test; coarse scaling would stall at one.
        let (base, cap, m) = (1u64, 1_500u64, 1_200u32);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 0).as_millis(), 1);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 4).as_millis(), 2);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 10).as_millis(), 6);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 20).as_millis(), 38);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 30).as_millis(), 237);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 38).as_millis(), 1_020);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 50).as_millis(), 1_500);
    }

    #[test]
    fn configurable_curve_handles_integral_multipliers_exactly() {
        let (base, cap, m) = (2u64, 10_000u64, 2_000u32);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 0).as_millis(), 2);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 1).as_millis(), 4);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 5).as_millis(), 64);
        assert_eq!(backoff_ms_with_multiplier(base, cap, m, 14).as_millis(), 10_000);
    }

    #[test]
    fn configurable_curve_is_exact_where_binary_floats_fall_short() {
        // 1000 × 1.2³ is exactly 1728; binary floating point can yield
        // 1.7279999999999998 and truncate the result to 1727.
        assert_eq!(backoff_ms_with_multiplier(1_000, 60_000, 1_200, 3).as_millis(), 1_728);
    }

    #[test]
    fn configurable_curve_is_monotonic_up_to_the_cap() {
        let mut prev = 0u128;
        for att in 0..60 {
            let cur = backoff_ms_with_multiplier(1, 1_500, 1_200, att).as_millis();
            assert!(cur >= prev, "att={att} cur={cur} prev={prev}");
            assert!(cur <= 1_500, "att={att} cur={cur}");
            prev = cur;
        }
    }

    #[test]
    fn configurable_curve_is_total_on_extreme_input() {
        assert_eq!(backoff_ms_with_multiplier(1, 1_000, 1_500, 200).as_millis(), 1_000);
        assert_eq!(backoff_ms_with_multiplier(0, 1_000, 2_000, 5).as_millis(), 0);
        assert_eq!(
            backoff_ms_with_multiplier(u64::MAX, u64::MAX, u32::MAX, usize::MAX).as_millis(),
            u64::MAX as u128
        );
        // A nongrowing multiplier converges without an empty loop.
        assert_eq!(
            backoff_ms_with_multiplier(10, 1_000, MULTIPLIER_SCALE, 1_000_000).as_millis(),
            10
        );
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// A doubling curve never exceeds its cap: min(base × 2^attempt, cap).
        #[test]
        fn doubling_never_exceeds_cap(
            base in any::<u64>(),
            cap in any::<u64>(),
            attempt in any::<usize>()
        ) {
            prop_assert!(backoff_us_no_jitter(base, cap, attempt).as_micros() <= u128::from(cap));
        }

        /// A doubling curve is nondecreasing; delays do not fluctuate downward.
        #[test]
        fn doubling_is_monotonic(
            base in any::<u64>(),
            cap in any::<u64>(),
            attempt in 0usize..4_096
        ) {
            let a = backoff_us_no_jitter(base, cap, attempt);
            let b = backoff_us_no_jitter(base, cap, attempt.saturating_add(1));
            prop_assert!(a <= b);
        }

        /// Arbitrarily large attempts cannot overflow a shift because of `attempt.min(20)`.
        #[test]
        fn shift_clamp_is_effective(base in any::<u64>(), cap in any::<u64>(), attempt in any::<usize>()) {
            prop_assert!(1u64.checked_shl(attempt.min(20) as u32).is_some());
            let _ = backoff_us_no_jitter(base, cap, attempt);
        }

        /// Fixed-point multiplication for a configurable curve does not overflow or exceed the cap.
        #[test]
        fn fixed_point_never_exceeds_cap(
            base_ms in any::<u64>(),
            cap_ms in any::<u64>(),
            multiplier in any::<u32>(),
            attempt in 0usize..2_048
        ) {
            let d = backoff_ms_with_multiplier(base_ms, cap_ms, multiplier, attempt);
            prop_assert!(d.as_millis() <= u128::from(cap_ms));
        }

        /// A configurable curve is also nondecreasing when its multiplier grows.
        #[test]
        fn fixed_point_is_monotonic_for_growing_multipliers(
            base_ms in 0u64..1_000_000,
            cap_ms in 0u64..10_000_000,
            multiplier in MULTIPLIER_SCALE..=100_000u32,
            attempt in 0usize..256
        ) {
            let a = backoff_ms_with_multiplier(base_ms, cap_ms, multiplier, attempt);
            let b = backoff_ms_with_multiplier(base_ms, cap_ms, multiplier, attempt.saturating_add(1));
            prop_assert!(a <= b);
        }

        /// Backoff is reproducible: identical inputs produce identical outputs for diagnostics.
        #[test]
        fn backoff_is_deterministic(
            base in any::<u64>(),
            cap in any::<u64>(),
            multiplier in any::<u32>(),
            attempt in 0usize..2_048
        ) {
            prop_assert_eq!(
                backoff_us_no_jitter(base, cap, attempt),
                backoff_us_no_jitter(base, cap, attempt)
            );
            prop_assert_eq!(
                backoff_ms_with_multiplier(base, cap, multiplier, attempt),
                backoff_ms_with_multiplier(base, cap, multiplier, attempt)
            );
        }
    }
}
