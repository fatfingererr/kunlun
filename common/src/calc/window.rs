//! Time window alignment and retry-after calculations.
//!
//! Fixed-window rate limiting requires two calculations: align an instant to the window
//! start (`now - now % interval`), and determine the time remaining until the next window.
//! Centralizing this arithmetic avoids duplicated implementations with inconsistent
//! handling of zero intervals, subtraction underflow, and truncating `u64` to `u32`.
//!
//! Time is always passed as an argument. This module does not read the clock, which
//! would make calculations nonreproducible.
//!
//! The window length uses [`NonZeroU64`]: a zero-length window is meaningless, and the
//! type prevents division by zero without requiring repeated checks at call sites.

use std::num::NonZeroU64;

use crate::calc::bounds::{div_nz, rem_nz};

/// Aligns an instant to the start of its fixed window.
///
/// Returns `now_ms - (now_ms % interval_ms)`, the latest window boundary no later than
/// `now_ms`. Every instant in the same window aligns to that value, which determines
/// when a fixed-window counter rolls over.
pub fn window_start_ms(now_ms: u64, interval_ms: NonZeroU64) -> u64 {
    now_ms.saturating_sub(rem_nz(now_ms, interval_ms))
}

/// Index of the window containing the current instant, counted from the epoch.
///
/// This and [`window_start_ms`] represent the same window: the index is useful as a key,
/// while the start time is useful for direct comparisons.
pub fn window_index(now_ms: u64, interval_ms: NonZeroU64) -> u64 {
    div_nz(now_ms, interval_ms)
}

/// Milliseconds until the current window ends, with a minimum of **1**.
///
/// - `window_start_ms`: Start of the current window, usually from [`window_start_ms`]
///   or a stored counter value.
/// - `interval_ms`: Window length.
/// - `now_ms`: Current instant.
///
/// Calculates `(window_start + interval) - now`, saturating subtraction at zero and
/// capping values above `u32` at `u32::MAX` before applying the minimum of one.
///
/// # Why the minimum is one
///
/// This value is sent to clients as a retry delay. Returning zero would tell a client
/// to retry immediately, turning rate limiting into a busy loop at the client's maximum
/// request rate.
pub fn retry_after_ms(window_start_ms: u64, interval_ms: NonZeroU64, now_ms: u64) -> u32 {
    let window_end = window_start_ms.saturating_add(interval_ms.get());
    let remaining = window_end.saturating_sub(now_ms);
    let clamped = u32::try_from(remaining).unwrap_or(u32::MAX);
    clamped.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::bounds::nz64;

    const SEC: NonZeroU64 = nz64(1_000);

    #[test]
    fn window_start_aligns_to_the_boundary() {
        assert_eq!(window_start_ms(0, SEC), 0);
        assert_eq!(window_start_ms(1, SEC), 0);
        assert_eq!(window_start_ms(999, SEC), 0);
        assert_eq!(window_start_ms(1_000, SEC), 1_000);
        assert_eq!(window_start_ms(1_999, SEC), 1_000);
    }

    #[test]
    fn window_start_is_idempotent() {
        for now in [0u64, 1, 999, 1_000, 123_456_789, u64::MAX] {
            let s = window_start_ms(now, SEC);
            assert_eq!(window_start_ms(s, SEC), s, "now={now}");
        }
    }

    #[test]
    fn window_index_matches_window_start() {
        for now in [0u64, 1, 999, 1_000, 5_500, u64::MAX] {
            assert_eq!(
                window_index(now, SEC).saturating_mul(SEC.get()),
                window_start_ms(now, SEC),
                "now={now}"
            );
        }
    }

    #[test]
    fn retry_after_counts_down_to_the_next_window() {
        assert_eq!(retry_after_ms(1_000, SEC, 1_000), 1_000);
        assert_eq!(retry_after_ms(1_000, SEC, 1_500), 500);
        assert_eq!(retry_after_ms(1_000, SEC, 1_999), 1);
    }

    #[test]
    fn retry_after_is_never_zero() {
        // Return one even after the window has passed; never request an immediate retry.
        assert_eq!(retry_after_ms(1_000, SEC, 2_000), 1);
        assert_eq!(retry_after_ms(1_000, SEC, u64::MAX), 1);
        assert_eq!(retry_after_ms(0, SEC, 0), 1_000);
    }

    #[test]
    fn retry_after_saturates_instead_of_truncating() {
        // A direct `as u32` would truncate to the low 32 bits and understate the delay.
        let huge = nz64(u64::from(u32::MAX).saturating_add(10));
        assert_eq!(retry_after_ms(0, huge, 0), u32::MAX);
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use crate::calc::bounds::nz64;
    use proptest::prelude::*;

    proptest! {
        /// Window alignment is an idempotent projection: no later than the input,
        /// and less than one window length away.
        #[test]
        fn window_start_is_an_idempotent_alignment(
            now in any::<u64>(),
            interval in 1u64..=86_400_000
        ) {
            let iv = nz64(interval);
            let s = window_start_ms(now, iv);
            prop_assert!(s <= now);
            prop_assert_eq!(window_start_ms(s, iv), s);
            prop_assert!(now.saturating_sub(s) < interval);
        }

        /// Window index and start time are two representations of the same window.
        #[test]
        fn window_index_matches_window_start(
            now in any::<u64>(),
            interval in 1u64..=86_400_000
        ) {
            let iv = nz64(interval);
            prop_assert_eq!(
                window_index(now, iv).saturating_mul(interval),
                window_start_ms(now, iv)
            );
        }

        /// Retry-after is at least one (no immediate retry) and at most the window length.
        #[test]
        fn retry_after_is_between_one_and_the_interval(
            start in any::<u64>(),
            interval in 1u64..=86_400_000,
            elapsed in any::<u64>()
        ) {
            let iv = nz64(interval);
            let now = start.saturating_add(elapsed);
            let r = retry_after_ms(start, iv, now);
            prop_assert!(r >= 1);
            prop_assert!(u64::from(r) <= interval);
        }

        /// A window length above u32 saturates instead of truncating to a shorter delay.
        #[test]
        fn retry_after_saturates_instead_of_truncating(
            interval in 4_294_967_296u64..=u64::MAX
        ) {
            prop_assert_eq!(retry_after_ms(0, nz64(interval), 0), u32::MAX);
        }
    }
}
