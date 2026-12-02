//! Sequence arithmetic: gap detection, wraparound checks, and range size.
//!
//! Duplicate packets, out-of-order packets, and wraparound can resemble loss in a
//! sequence stream. Raw subtraction can incorrectly report billions of missing
//! messages. These pure functions centralize the checks so market-data receivers
//! and measurement tools use the same criteria and produce comparable counts.
//!
//! Allocated sequence ranges use inclusive length (`end - start + 1`). Reversed
//! endpoints or overflow are configuration errors, not values to absorb silently.
//! A computed length of zero would break downstream calculations for remaining
//! capacity, refill thresholds, and start offsets far from the faulty setting.
//!
//! The stateful deduplication window belongs elsewhere because it maintains a ring
//! of marks and a high-water mark rather than performing pure arithmetic.

/// Sequence range derivation error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    /// Reversed endpoints: `end < start` cannot form an inclusive range.
    Inverted {
        /// Inclusive range start.
        start: u64,
        /// Inclusive range end.
        end: u64,
    },
    /// Range size exceeds `u64` (only possible for `[0, u64::MAX]`).
    TooLarge {
        /// Inclusive range start.
        start: u64,
        /// Inclusive range end.
        end: u64,
    },
}

impl std::fmt::Display for RangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RangeError::Inverted { start, end } => write!(f, "reversed range endpoints: start={} end={}", start, end),
            RangeError::TooLarge { start, end } => write!(f, "range size exceeds u64: start={} end={}", start, end),
        }
    }
}

impl std::error::Error for RangeError {}

/// Size of the inclusive sequence range `[start, end]`.
///
/// Reversed endpoints return [`RangeError::Inverted`]; overflow returns
/// [`RangeError::TooLarge`]. Neither is replaced with a saturated value:
/// `saturating_sub` followed by unchecked `+ 1` would turn a reversed range into
/// length one or the entire `u64` range into length zero, both appearing valid downstream.
pub fn range_size(start: u64, end: u64) -> Result<u64, RangeError> {
    let span = end.checked_sub(start).ok_or(RangeError::Inverted { start, end })?;
    span.checked_add(1).ok_or(RangeError::TooLarge { start, end })
}

/// Detects only forward sequence gaps (`curr > prev + 1`); otherwise returns `None`.
///
/// Sequence streams can fail to increase for reasons other than loss; direct
/// `wrapping_sub` would report billions of missing messages:
/// - `curr == prev`: Duplicate from active/standby mirroring or retransmission.
/// - Valid wraparound: Sequence returns to zero near its maximum (see [`is_wrap`]).
/// - `curr < prev`: Out-of-order, delayed, or standby-retransmitted old sequence.
/// - `curr == prev + 1`: Normal continuity.
///
/// Returns `Some(curr - prev - 1)` only when `curr > prev + 1`.
///
/// Uses `checked_sub` from `curr` rather than adding to `prev`. The difference is
/// the desired result, and subtraction avoids relying on guard order to prevent
/// addition overflow.
pub fn detect_gap(prev: u32, curr: u32) -> Option<u32> {
    if is_wrap(prev, curr) {
        return None;
    }
    // checked_sub returns None for curr <= prev (duplicate or out of order).
    // A difference of one means continuity; subtracting one yields zero, filtered out.
    let advance = curr.checked_sub(prev)?;
    advance.checked_sub(1).filter(|gap| *gap > 0)
}

/// Treats a sequence near its maximum followed by a value below 100 as valid wraparound.
pub fn is_wrap(prev: u32, curr: u32) -> bool {
    prev >= 99_999_990 && curr < 100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_size_counts_both_ends() {
        assert_eq!(range_size(0, 0), Ok(1));
        assert_eq!(range_size(10, 19), Ok(10));
        assert_eq!(range_size(1_000, 1_000), Ok(1));
    }

    #[test]
    fn range_size_rejects_inverted_endpoints() {
        // saturating_sub followed by unchecked +1 would hide a reversed range as length one.
        assert_eq!(
            range_size(2_000, 1_000),
            Err(RangeError::Inverted {
                start: 2_000,
                end: 1_000
            })
        );
    }

    #[test]
    fn range_size_rejects_whole_u64_domain() {
        // Unchecked +1 wraps to zero, breaking refill thresholds and start offsets.
        assert_eq!(
            range_size(0, u64::MAX),
            Err(RangeError::TooLarge {
                start: 0,
                end: u64::MAX
            })
        );
    }

    #[test]
    fn range_size_handles_the_largest_representable_span() {
        assert_eq!(range_size(1, u64::MAX), Ok(u64::MAX));
    }

    #[test]
    fn detect_gap_only_reports_forward_holes() {
        assert_eq!(detect_gap(100, 101), None);
        assert_eq!(detect_gap(100, 102), Some(1));
        assert_eq!(detect_gap(100, 105), Some(4));
        assert_eq!(detect_gap(100, 100), None);
        assert_eq!(detect_gap(105, 100), None);
    }

    #[test]
    fn detect_gap_recognises_wrap() {
        assert_eq!(detect_gap(99_999_999, 0), None);
        assert_eq!(detect_gap(99_999_991, 1), None);
    }

    #[test]
    fn detect_gap_is_total_at_the_type_boundary() {
        // No guard-order dependency: prev at the type maximum must not overflow.
        assert_eq!(detect_gap(u32::MAX, u32::MAX), None);
        assert_eq!(detect_gap(u32::MAX - 1, u32::MAX), None);
        assert_eq!(detect_gap(0, u32::MAX), Some(u32::MAX - 1));
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Reversed endpoints and the full u64 range return their specific errors;
        /// other ranges return their exact sizes.
        #[test]
        fn range_size_is_exact_or_reports_why_not(start in any::<u64>(), end in any::<u64>()) {
            let span = u128::from(end).checked_sub(u128::from(start));
            match (range_size(start, end), span) {
                (Ok(size), Some(s)) => {
                    prop_assert_eq!(u128::from(size), s.saturating_add(1));
                }
                (Err(RangeError::Inverted { .. }), None) => {}
                (Err(RangeError::TooLarge { .. }), Some(s)) => {
                    prop_assert_eq!(s, u128::from(u64::MAX));
                }
                (got, expected) => {
                    prop_assert!(false, "unexpected pairing: {:?} / {:?}", got, expected);
                }
            }
        }

        /// Gap detection returns an exact `Some` only for a true forward gap.
        ///
        /// Duplicates, out-of-order packets, and valid wraparound return `None`:
        /// none is packet loss, although raw subtraction would report billions.
        #[test]
        fn detect_gap_reports_only_genuine_forward_holes(
            prev in any::<u32>(),
            curr in any::<u32>()
        ) {
            let forward = u64::from(curr) > u64::from(prev).saturating_add(1);
            let expected = if is_wrap(prev, curr) || !forward {
                None
            } else {
                Some(curr.saturating_sub(prev).saturating_sub(1))
            };
            prop_assert_eq!(detect_gap(prev, curr), expected);
        }

        /// Continuity and duplicates never count as loss.
        #[test]
        fn consecutive_and_duplicate_are_never_gaps(prev in any::<u32>()) {
            prop_assert_eq!(detect_gap(prev, prev), None);
            prop_assert_eq!(detect_gap(prev, prev.saturating_add(1)), None);
        }
    }
}
