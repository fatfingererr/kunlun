//! Range and offset arithmetic: nonzero division, ceiling division, range bounds,
//! and bitmap index conversion.
//!
//! These small calculations were repeated at call sites where mistakes could cause
//! underflow or overflow. Named functions provide explicit, testable preconditions;
//! scattered `+1` or `(a + b - 1) / b` expressions obscure intent.
//!
//! # Types prevent division by zero
//!
//! Every divisor for division or remainder is [`NonZeroU64`] or [`NonZeroUsize`].
//! Their construction invariant prevents a zero divisor and the resulting panic.
//! This is enforced by the compiler rather than relying on callers to remember
//! an `interval != 0` check.
//!
//! # Ratios use basis points
//!
//! Ratio parameters use integer basis points (one ten-thousandth, [`BP_PER_UNIT`])
//! rather than floating-point percentages. A float has only 53 bits of significand,
//! so ratios of large `u64` ranges lose precision; sequence allocation can cover
//! the entire `u64` domain.

use std::num::{NonZeroU64, NonZeroUsize};

/// Basis point denominator: `10_000 bp = 100%`.
pub const BP_PER_UNIT: u32 = 10_000;

/// Constructs [`NonZeroU64`] from a compile-time constant.
///
/// Zero falls back to [`NonZeroU64::MIN`] (one). Callers pass literal constants,
/// so this establishes the nonzero invariant where constants are declared; the
/// fallback should not occur in practice.
pub const fn nz64(value: u64) -> NonZeroU64 {
    match NonZeroU64::new(value) {
        Some(n) => n,
        None => NonZeroU64::MIN,
    }
}

/// Constructs [`NonZeroUsize`] from a compile-time constant, like [`nz64`].
pub const fn nz_usize(value: usize) -> NonZeroUsize {
    match NonZeroUsize::new(value) {
        Some(n) => n,
        None => NonZeroUsize::MIN,
    }
}

/// Divides integers with a nonzero divisor, rounding down.
///
/// The divisor type proves division by zero is impossible, so the function is
/// defined for every input without panicking.
pub const fn div_nz(a: u64, b: NonZeroU64) -> u64 {
    match a.checked_div(b.get()) {
        Some(v) => v,
        None => 0,
    }
}

/// Computes a remainder with a nonzero divisor.
///
/// The divisor type proves division by zero is impossible, so the function is
/// defined for every input without panicking.
pub const fn rem_nz(a: u64, b: NonZeroU64) -> u64 {
    match a.checked_rem(b.get()) {
        Some(v) => v,
        None => 0,
    }
}

/// `usize` version of [`div_nz`].
pub const fn div_nz_usize(a: usize, b: NonZeroUsize) -> usize {
    match a.checked_div(b.get()) {
        Some(v) => v,
        None => 0,
    }
}

/// `usize` version of [`rem_nz`].
pub const fn rem_nz_usize(a: usize, b: NonZeroUsize) -> usize {
    match a.checked_rem(b.get()) {
        Some(v) => v,
        None => 0,
    }
}

/// Ceiling integer division: `ceil(a / b)`.
///
/// Uses the standard library's `div_ceil` to avoid intermediate overflow.
/// The common manual form `(a + b - 1) / b` overflows when `a` approaches its
/// type maximum.
pub fn div_ceil(a: u64, b: NonZeroU64) -> u64 {
    a.div_ceil(b.get())
}

/// Computes the maximum offset within the inclusive range `[range_start, range_end]`
/// from a basis-point cap.
///
/// - `range_start` / `range_end`: Inclusive endpoints. If end precedes start,
///   treat the range as a single point.
/// - `pct_bp`: Maximum offset as basis points of range size (`1 bp = 0.01%`);
///   zero returns zero.
/// - Returns `floor(range_size × pct_bp / 10000)`, the inclusive upper offset bound.
///
/// The intermediate product uses `u128`, avoiding overflow and precision loss even
/// near `u64::MAX` and 100%. Results above `u64` saturate at `u64::MAX`.
///
/// This derives only an upper bound; it **does not sample randomly**. Callers that
/// need a random point in `0..=upper_bound` supply their own random source, keeping
/// arithmetic independently testable.
pub fn max_offset_for(range_start: u64, range_end: u64, pct_bp: u32) -> u64 {
    if pct_bp == 0 {
        return 0;
    }
    let range_size = u128::from(range_end.saturating_sub(range_start).saturating_add(1));
    let scaled = range_size.saturating_mul(u128::from(pct_bp));
    let offset = scaled.checked_div(u128::from(BP_PER_UNIT)).unwrap_or(0);
    u64::try_from(offset).unwrap_or(u64::MAX)
}

/// Bitmap index to one-based sequence: `word_idx × bits_per_word + bit_idx + 1`.
///
/// A bitmap often tracks both occupied positions and sequence numbers, which differ
/// by one. Centralizing the conversion avoids omitting or duplicating `+1`.
/// Returns `None` on overflow.
pub fn bitmap_ordinal(word_idx: usize, bit_idx: usize, bits_per_word: usize) -> Option<usize> {
    word_idx
        .checked_mul(bits_per_word)?
        .checked_add(bit_idx)?
        .checked_add(1)
}

/// Converts a one-based sequence to bitmap `(word_idx, bit_idx)`; zero has no bit
/// and returns `None`.
pub fn bitmap_position(ordinal: usize, bits_per_word: NonZeroUsize) -> Option<(usize, usize)> {
    let idx = ordinal.checked_sub(1)?;
    Some((div_nz_usize(idx, bits_per_word), rem_nz_usize(idx, bits_per_word)))
}

/// Number of words needed for `bit_count` bits, rounding up a partial word.
pub fn words_for_bits(bit_count: usize, bits_per_word: NonZeroUsize) -> usize {
    bit_count.div_ceil(bits_per_word.get())
}

#[cfg(test)]
mod tests {
    use super::*;

    const W64: NonZeroUsize = nz_usize(64);

    #[test]
    fn nz_helpers_never_yield_zero() {
        assert_eq!(nz64(7).get(), 7);
        assert_eq!(nz64(0).get(), 1);
        assert_eq!(nz_usize(9).get(), 9);
        assert_eq!(nz_usize(0).get(), 1);
    }

    #[test]
    fn div_and_rem_follow_integer_semantics() {
        assert_eq!(div_nz(7, nz64(2)), 3);
        assert_eq!(rem_nz(7, nz64(2)), 1);
        assert_eq!(div_nz(u64::MAX, nz64(1)), u64::MAX);
        assert_eq!(rem_nz(0, nz64(5)), 0);
    }

    #[test]
    fn div_ceil_rounds_up_without_overflowing() {
        assert_eq!(div_ceil(0, nz64(10)), 0);
        assert_eq!(div_ceil(1, nz64(10)), 1);
        assert_eq!(div_ceil(10, nz64(10)), 1);
        assert_eq!(div_ceil(11, nz64(10)), 2);
        // The manual (a + b - 1) / b form would overflow here.
        assert_eq!(div_ceil(u64::MAX, nz64(2)), (u64::MAX / 2) + 1);
    }

    #[test]
    fn max_offset_zero_bp_is_zero() {
        assert_eq!(max_offset_for(1_000, 2_000, 0), 0);
    }

    #[test]
    fn max_offset_matches_basis_point_definition() {
        // 1,000 entries × 100 bp (1%) = 10.
        assert_eq!(max_offset_for(1_000, 1_999, 100), 10);
        // 1,000 entries × 5,000 bp (50%) = 500.
        assert_eq!(max_offset_for(1_000, 1_999, 5_000), 500);
        // 100 entries × 10,000 bp (100%) = 100.
        assert_eq!(max_offset_for(0, 99, 10_000), 100);
        // A single-point range × 1 bp (0.01%) = 0.
        assert_eq!(max_offset_for(500, 500, 1), 0);
    }

    #[test]
    fn max_offset_is_exact_on_huge_ranges() {
        // Integer arithmetic stays exact across u64: 2^63 × 1 bp equals 2^63 / 10,000.
        // Floating-point arithmetic loses precision here due to its 53-bit significand.
        let size: u64 = 1 << 63;
        assert_eq!(max_offset_for(0, size - 1, 1), size / 10_000);
        // A range near u64::MAX must neither panic nor overflow.
        assert_eq!(max_offset_for(0, u64::MAX, 10_000), u64::MAX);
    }

    #[test]
    fn bitmap_index_round_trips() {
        assert_eq!(bitmap_ordinal(0, 0, 64), Some(1));
        assert_eq!(bitmap_ordinal(1, 0, 64), Some(65));
        assert_eq!(bitmap_ordinal(2, 3, 64), Some(132));
        assert_eq!(bitmap_position(1, W64), Some((0, 0)));
        assert_eq!(bitmap_position(65, W64), Some((1, 0)));
        assert_eq!(bitmap_position(132, W64), Some((2, 3)));
        assert_eq!(bitmap_position(0, W64), None);
    }

    #[test]
    fn bitmap_ordinal_reports_overflow() {
        assert_eq!(bitmap_ordinal(usize::MAX, 0, 64), None);
        assert_eq!(bitmap_ordinal(0, usize::MAX, 64), None);
    }

    #[test]
    fn words_for_bits_rounds_up() {
        assert_eq!(words_for_bits(0, W64), 0);
        assert_eq!(words_for_bits(1, W64), 1);
        assert_eq!(words_for_bits(64, W64), 1);
        assert_eq!(words_for_bits(65, W64), 2);
        assert_eq!(words_for_bits(100, W64), 2);
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Nonzero constructors never produce zero, excluding division by zero at the type level.
        #[test]
        fn nz_helpers_never_yield_zero(v in any::<u64>(), w in any::<usize>()) {
            prop_assert!(nz64(v).get() > 0);
            prop_assert!(nz_usize(w).get() > 0);
        }

        /// Division and remainder follow integer semantics across the full domain.
        #[test]
        fn div_and_rem_follow_integer_semantics(a in any::<u64>(), b in 1u64..=u64::MAX) {
            let d = nz64(b);
            prop_assert!(rem_nz(a, d) < b);
            prop_assert_eq!(div_nz(a, d).saturating_mul(b).saturating_add(rem_nz(a, d)), a);
        }

        /// The `usize` versions follow the same integer semantics.
        #[test]
        fn usize_div_and_rem_follow_integer_semantics(a in any::<usize>(), b in 1usize..=usize::MAX) {
            let d = nz_usize(b);
            prop_assert!(rem_nz_usize(a, d) < b);
            prop_assert_eq!(
                div_nz_usize(a, d).saturating_mul(b).saturating_add(rem_nz_usize(a, d)),
                a
            );
        }

        /// Ceiling division is correct without intermediate overflow; the manual
        /// (a + b - 1) / b form would overflow during addition here.
        #[test]
        fn div_ceil_is_exact(a in any::<u64>(), b in 1u64..=u64::MAX) {
            let expect = u128::from(a).div_ceil(u128::from(b));
            prop_assert_eq!(u128::from(div_ceil(a, nz64(b))), expect);
        }

        /// The upper offset bound never exceeds range size when the ratio is at most 100%.
        #[test]
        fn max_offset_never_exceeds_the_range(
            start in any::<u64>(),
            end in any::<u64>(),
            bp in 0u32..=BP_PER_UNIT
        ) {
            let size = end.saturating_sub(start).saturating_add(1);
            prop_assert!(max_offset_for(start, end, bp) <= size);
        }

        /// Bitmap indexes and sequence numbers are inverse conversions.
        #[test]
        fn bitmap_index_round_trips(word in 0usize..1_000_000, bit in 0usize..64) {
            let w = nz_usize(64);
            if let Some(ordinal) = bitmap_ordinal(word, bit, 64) {
                prop_assert_eq!(bitmap_position(ordinal, w), Some((word, bit)));
            }
        }

        /// Sequence zero has no corresponding bit, and index conversion never panics.
        #[test]
        fn bitmap_position_is_total(ordinal in any::<usize>(), bits in 1usize..=1_024) {
            let w = nz_usize(bits);
            prop_assert_eq!(bitmap_position(0, w), None);
            let _ = bitmap_position(ordinal, w);
        }

        /// Word count holds all bits without allocating more than one extra word.
        #[test]
        fn words_for_bits_rounds_up(bits in 0usize..1_000_000, per in 1usize..=1_024) {
            let w = nz_usize(per);
            let words = words_for_bits(bits, w);
            prop_assert!(words.saturating_mul(per) >= bits);
            prop_assert!(words.saturating_mul(per) < bits.saturating_add(per));
        }
    }
}
