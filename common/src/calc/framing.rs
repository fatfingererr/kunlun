//! FIX framing: locate SOH, parse BodyLength, and extract CheckSum.
//!
//! FIX 4.4 includes a length mechanism (tag 9 BodyLength), so message content defines
//! frame boundaries without outer framing. This module contains pure functions for
//! recognizing those boundaries from bytes. They return structured results without
//! I/O or parser state.
//!
//! # Errors use a concrete enum
//!
//! Failures return [`FramingError`] instead of a generic error wrapper. Validation
//! tools can enumerate each failure branch, and upstream callers can respond
//! differently to a missing tag, incomplete data, or invalid encoding. Callers that
//! need a generic error can convert at their own boundary.

/// FIX delimiter (SOH = Start of Header, ASCII 0x01).
pub const FIX_SOH: u8 = 0x01;

/// Fixed CheckSum field width (`"10=XXX\x01"` is seven bytes with three digits).
pub const CHECKSUM_VALUE_LEN: usize = 3;

/// FIX framing error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramingError {
    /// BodyLength field does not have the `"9=..."` form.
    BodyLengthMalformed,
    /// BodyLength value is not valid UTF-8.
    BodyLengthNotUtf8,
    /// BodyLength value is not a valid decimal number.
    BodyLengthNotNumeric,
    /// CheckSum tag (`"10="`) is missing from the message.
    ChecksumTagMissing,
    /// CheckSum tag is present but fewer than three value digits follow.
    ChecksumTruncated,
    /// CheckSum value is not valid UTF-8.
    ChecksumNotUtf8,
}

impl std::fmt::Display for FramingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FramingError::BodyLengthMalformed => write!(f, "invalid BodyLength field format"),
            FramingError::BodyLengthNotUtf8 => write!(f, "BodyLength value is not valid UTF-8"),
            FramingError::BodyLengthNotNumeric => write!(f, "BodyLength value is not a valid number"),
            FramingError::ChecksumTagMissing => write!(f, "CheckSum tag (10=) not found"),
            FramingError::ChecksumTruncated => write!(f, "incomplete CheckSum data"),
            FramingError::ChecksumNotUtf8 => write!(f, "CheckSum value is not valid UTF-8"),
        }
    }
}

impl std::error::Error for FramingError {}

/// Detects a FIX frame.
///
/// Checks whether the first two bytes are `"8="` (BeginString tag).
pub fn is_fix_packet(data: &[u8]) -> bool {
    data.len() >= 2 && data[0] == b'8' && data[1] == b'='
}

/// Finds the next SOH from `start` and returns the position **after** it (the next field start).
///
/// Returns `None` if there is no SOH or `start` is beyond `data`. Returning the
/// position after SOH lets callers use it directly as the next cursor without
/// adding one at every call site.
pub fn find_soh(data: &[u8], start: usize) -> Option<usize> {
    let rest = data.get(start..)?;
    let pos = rest.iter().position(|&b| b == FIX_SOH)?;
    start.checked_add(pos)?.checked_add(1)
}

/// Parses a BodyLength field value.
///
/// Input format is `"9=123"` without the trailing SOH.
pub fn parse_body_length(field: &[u8]) -> Result<usize, FramingError> {
    if field.len() < 3 || field[0] != b'9' || field[1] != b'=' {
        return Err(FramingError::BodyLengthMalformed);
    }
    let value_bytes = field.get(2..).ok_or(FramingError::BodyLengthMalformed)?;
    let value_str = std::str::from_utf8(value_bytes).map_err(|_| FramingError::BodyLengthNotUtf8)?;
    value_str
        .parse::<usize>()
        .map_err(|_| FramingError::BodyLengthNotNumeric)
}

/// Checks for a leading CheckSum tag (`"10="`).
pub fn is_checksum_tag(data: &[u8]) -> bool {
    data.len() >= 3 && data[0] == b'1' && data[1] == b'0' && data[2] == b'='
}

/// Extracts the three-digit CheckSum value from a complete FIX message.
pub fn extract_checksum(data: &[u8]) -> Result<String, FramingError> {
    let pos = data
        .windows(3)
        .position(|w| w == b"10=")
        .ok_or(FramingError::ChecksumTagMissing)?;
    let start = pos.checked_add(3).ok_or(FramingError::ChecksumTruncated)?;
    let end = start
        .checked_add(CHECKSUM_VALUE_LEN)
        .ok_or(FramingError::ChecksumTruncated)?;
    let bytes = data.get(start..end).ok_or(FramingError::ChecksumTruncated)?;
    let text = std::str::from_utf8(bytes).map_err(|_| FramingError::ChecksumNotUtf8)?;
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_fix_packets() {
        assert!(is_fix_packet(b"8=FIX.4.4\x019=100\x01"));
        assert!(!is_fix_packet(b"102..."));
        assert!(!is_fix_packet(b"7"));
        assert!(!is_fix_packet(b""));
    }

    #[test]
    fn find_soh_returns_the_next_field_start() {
        let data = b"8=FIX.4.4\x019=100\x01";
        assert_eq!(find_soh(data, 0), Some(10));
        assert_eq!(find_soh(data, 10), Some(16));
        assert_eq!(find_soh(data, 16), None);
    }

    #[test]
    fn find_soh_is_total_on_out_of_range_start() {
        let data = b"8=FIX.4.4\x01";
        assert_eq!(find_soh(data, data.len()), None);
        assert_eq!(find_soh(data, usize::MAX), None);
    }

    #[test]
    fn parse_body_length_reads_the_value() {
        assert_eq!(parse_body_length(b"9=123"), Ok(123));
        assert_eq!(parse_body_length(b"9=5"), Ok(5));
    }

    #[test]
    fn parse_body_length_reports_each_failure_kind() {
        assert_eq!(parse_body_length(b"10=123"), Err(FramingError::BodyLengthMalformed));
        assert_eq!(parse_body_length(b"9="), Err(FramingError::BodyLengthMalformed));
        assert_eq!(parse_body_length(b"9=abc"), Err(FramingError::BodyLengthNotNumeric));
        assert_eq!(
            parse_body_length(&[b'9', b'=', 0xff]),
            Err(FramingError::BodyLengthNotUtf8)
        );
    }

    #[test]
    fn recognises_checksum_tag() {
        assert!(is_checksum_tag(b"10=123\x01"));
        assert!(!is_checksum_tag(b"9=100\x01"));
        assert!(!is_checksum_tag(b"1"));
    }

    #[test]
    fn extract_checksum_reads_three_digits() {
        assert_eq!(extract_checksum(b"8=FIX.4.4\x0110=123\x01").as_deref(), Ok("123"));
        assert_eq!(extract_checksum(b"10=001\x01").as_deref(), Ok("001"));
    }

    #[test]
    fn extract_checksum_reports_each_failure_kind() {
        assert_eq!(
            extract_checksum(b"8=FIX.4.4\x01"),
            Err(FramingError::ChecksumTagMissing)
        );
        assert_eq!(extract_checksum(b"10=12"), Err(FramingError::ChecksumTruncated));
        assert_eq!(
            extract_checksum(&[b'1', b'0', b'=', 0xff, 0xfe, 0xfd]),
            Err(FramingError::ChecksumNotUtf8)
        );
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// SOH search is defined for any input and start, and its result is in bounds.
        ///
        /// The result is after SOH, so `data.len()` is a valid upper bound.
        #[test]
        fn find_soh_is_total_and_in_bounds(
            data in prop::collection::vec(any::<u8>(), 0..64),
            start in any::<usize>()
        ) {
            if let Some(pos) = find_soh(&data, start) {
                prop_assert!(pos > start);
                prop_assert!(pos <= data.len());
                prop_assert_eq!(data.get(pos.saturating_sub(1)).copied(), Some(FIX_SOH));
            }
        }

        /// The result identifies the first SOH after `start`, with none skipped.
        #[test]
        fn find_soh_returns_the_first_one(
            data in prop::collection::vec(any::<u8>(), 0..64),
            start in 0usize..64
        ) {
            if let Some(pos) = find_soh(&data, start) {
                let scanned = data.get(start..pos.saturating_sub(1));
                prop_assert!(scanned.is_some_and(|s| s.iter().all(|b| *b != FIX_SOH)));
            } else {
                let rest = data.get(start..).unwrap_or(&[]);
                prop_assert!(rest.iter().all(|b| *b != FIX_SOH));
            }
        }

        /// BodyLength parsing is defined for any input: a value or a specific error.
        #[test]
        fn parse_body_length_is_total(field in prop::collection::vec(any::<u8>(), 0..32)) {
            let _ = parse_body_length(&field);
        }

        /// A well-formed BodyLength field decodes to its decimal value.
        #[test]
        fn parse_body_length_reads_plain_values(v in 0usize..1_000_000) {
            let field = format!("9={}", v);
            prop_assert_eq!(parse_body_length(field.as_bytes()), Ok(v));
        }

        /// CheckSum extraction is defined for any input and returns three digits on success.
        #[test]
        fn extract_checksum_is_total(data in prop::collection::vec(any::<u8>(), 0..64)) {
            if let Ok(text) = extract_checksum(&data) {
                prop_assert_eq!(text.len(), CHECKSUM_VALUE_LEN);
            }
        }

        /// Both tag checks inspect only the prefix and are defined for any input.
        #[test]
        fn tag_predicates_are_total(data in prop::collection::vec(any::<u8>(), 0..8)) {
            prop_assert_eq!(
                is_fix_packet(&data),
                data.first() == Some(&b'8') && data.get(1) == Some(&b'=')
            );
            prop_assert_eq!(
                is_checksum_tag(&data),
                data.first() == Some(&b'1')
                    && data.get(1) == Some(&b'0')
                    && data.get(2) == Some(&b'=')
            );
        }
    }
}
