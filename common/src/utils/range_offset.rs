//! Computes a random offset within a numeric range, capped by a basis-point ratio.
//!
//! Used when a random starting point must be chosen within a contiguous numeric range:
//! for example, after sequence allocators such as reply_seq / order_seq acquire a new range,
//! they pick a random starting offset within it so that multiple instances do not all start
//! from the same position, spreading out hot spots.

use rand::Rng;

/// Computes a random initial offset (inclusive of 0) within a `[start, end]` range.
///
/// - `range_start` / `range_end`: closed-interval endpoints (inclusive), `end >= start`
/// - `max_offset_bp`: the offset cap as a fraction of the range size in basis points (`1 bp = 0.01%`); `0` returns 0
/// - Returns a random u64 in `0..=floor(range_size * max_offset_bp / 10000)`
///
/// Pure function (except for `thread_rng`); returns 0 directly when the range size is 0 or
/// the computed max_offset is 0.
///
/// Deriving the offset bound is the job of [`crate::calc::bounds::max_offset_for`]; this
/// function keeps only the random-sampling half - separating randomness from arithmetic so
/// the arithmetic half can be verified independently.
///
/// # Why the ratio uses basis points instead of a floating-point percentage
///
/// An allocator's range is a segment of the entire `u64` domain, and an `f64` mantissa has
/// only 53 bits: once the range grows large enough, the multiplication behind "0.01% of the
/// range" itself starts losing precision, and the computed bound no longer matches the
/// configured ratio on paper. Integer basis points are exact across the entire `u64` domain.
#[inline]
pub fn compute_initial_offset(range_start: u64, range_end: u64, max_offset_bp: u32) -> u64 {
    let max_offset = crate::calc::bounds::max_offset_for(range_start, range_end, max_offset_bp);
    if max_offset == 0 {
        return 0;
    }
    rand::thread_rng().gen_range(0..=max_offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_bp_returns_zero() {
        assert_eq!(compute_initial_offset(1000, 2000, 0), 0);
    }

    #[test]
    fn empty_range_returns_zero() {
        // start == end, range_size = 1, 1 bp (0.01%) of 1 = 0
        assert_eq!(compute_initial_offset(500, 500, 1), 0);
    }

    #[test]
    fn offset_within_bounds_for_small_ratio() {
        // 1000 entries * 100 bp (1%) = 10
        for _ in 0..50 {
            let off = compute_initial_offset(1000, 1999, 100);
            assert!(off <= 10, "off={off} out of expected 0..=10");
        }
    }

    #[test]
    fn offset_within_bounds_for_large_ratio() {
        // 1000 entries * 5000 bp (50%) = 500
        for _ in 0..50 {
            let off = compute_initial_offset(1000, 1999, 5000);
            assert!(off <= 500, "off={off} out of expected 0..=500");
        }
    }

    #[test]
    fn offset_never_exceeds_range_size() {
        // 10000 bp (100%) -> max offset = full range
        for _ in 0..20 {
            let off = compute_initial_offset(0, 99, 10_000);
            assert!(off <= 100);
        }
    }

    #[test]
    fn handles_huge_u64_range_without_panic() {
        // A range near u64::MAX should not overflow
        let _ = compute_initial_offset(0, u64::MAX, 10);
    }
}
