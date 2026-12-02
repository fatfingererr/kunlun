//! Generic "magic + CRC32 + payload" envelope format for callers that need append-only
//! persistence (e.g. the reply service's pending_fix_queue.bin records).
//!
//! ## Frame format
//! ```text
//! [magic N bytes][crc32 4B BE][payload ...]
//! ```
//! - `magic` is a fixed identifier specified by the caller (6-8 bytes with a version suffix recommended)
//! - `crc32` is the CRC32 of the payload (big-endian 4 bytes)
//! - `payload` is the caller-serialized business bytes
//!
//! This module does not handle payload serialization/deserialization; the caller manages the payload schema itself.
//!
//! ## Suitable scenarios
//! - Append-only record files (each record is independent and can be verified record by record if the disk is corrupted)
//! - Formats written by multiple processes without interference (pure bytes, no cross-record references)
//!
//! ## Unsuitable scenarios
//! - Persistence requiring schema migration (use rkyv / bincode + version field instead)
//! - Formats requiring random access within records

/// Wraps the payload into one record of bytes using the caller-provided `magic` + CRC32.
///
/// `magic` is generally fixed (e.g. `b"CFPFQv1\0"`); the caller maintains versioning.
/// The magic length is not validated (even an empty magic is allowed).
pub fn frame_with_magic_and_crc32(magic: &[u8], payload: &[u8]) -> Vec<u8> {
    let crc = crc32fast::hash(payload);
    let mut out = Vec::with_capacity(magic.len() + 4 + payload.len());
    out.extend_from_slice(magic);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Classification of unframing errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnframeError {
    /// The overall bytes are too short to even hold magic + crc
    TooShort { expected_min: usize, actual: usize },
    /// The leading magic does not match
    MagicMismatch,
    /// The payload's CRC32 does not match the one recorded in the frame
    CrcMismatch { expected: u32, actual: u32 },
}

impl std::fmt::Display for UnframeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort { expected_min, actual } => {
                write!(f, "frame too short: expected >= {expected_min}, got {actual}")
            }
            Self::MagicMismatch => f.write_str("magic mismatch"),
            Self::CrcMismatch { expected, actual } => {
                write!(f, "crc mismatch: expected {expected:#010x}, actual {actual:#010x}")
            }
        }
    }
}

impl std::error::Error for UnframeError {}

/// Verifies and returns the payload bytes inside `frame` (borrowed slice).
///
/// On failure, returns the corresponding [`UnframeError`] by error category.
pub fn verify_and_unwrap<'a>(magic: &[u8], frame: &'a [u8]) -> Result<&'a [u8], UnframeError> {
    let header_len = magic.len() + 4;
    if frame.len() < header_len {
        return Err(UnframeError::TooShort {
            expected_min: header_len,
            actual: frame.len(),
        });
    }
    if &frame[..magic.len()] != magic {
        return Err(UnframeError::MagicMismatch);
    }
    let crc_stored = u32::from_be_bytes([
        frame[magic.len()],
        frame[magic.len() + 1],
        frame[magic.len() + 2],
        frame[magic.len() + 3],
    ]);
    let payload = &frame[header_len..];
    let crc_actual = crc32fast::hash(payload);
    if crc_stored != crc_actual {
        return Err(UnframeError::CrcMismatch {
            expected: crc_stored,
            actual: crc_actual,
        });
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAGIC: &[u8; 8] = b"TEST_v1\0";

    #[test]
    fn round_trip_basic() {
        let payload = b"hello, world";
        let frame = frame_with_magic_and_crc32(MAGIC, payload);
        let got = verify_and_unwrap(MAGIC, &frame).expect("unwrap ok");
        assert_eq!(got, payload);
    }

    #[test]
    fn round_trip_empty_payload() {
        let frame = frame_with_magic_and_crc32(MAGIC, b"");
        assert_eq!(verify_and_unwrap(MAGIC, &frame), Ok(&b""[..]));
    }

    #[test]
    fn round_trip_large_payload() {
        let payload = vec![0xab_u8; 10_000];
        let frame = frame_with_magic_and_crc32(MAGIC, &payload);
        let got = verify_and_unwrap(MAGIC, &frame).expect("unwrap ok");
        assert_eq!(got, &payload[..]);
    }

    #[test]
    fn detects_too_short_frame() {
        let frame = vec![0u8; 5]; // < magic(8) + crc(4) = 12
        let err = verify_and_unwrap(MAGIC, &frame).unwrap_err();
        assert!(matches!(err, UnframeError::TooShort { .. }));
    }

    #[test]
    fn detects_magic_mismatch() {
        let mut frame = frame_with_magic_and_crc32(MAGIC, b"abc");
        frame[0] = 0xff;
        assert_eq!(verify_and_unwrap(MAGIC, &frame), Err(UnframeError::MagicMismatch));
    }

    #[test]
    fn detects_crc_mismatch_when_payload_tampered() {
        let mut frame = frame_with_magic_and_crc32(MAGIC, b"abc");
        // Flip a payload byte
        let len = frame.len();
        frame[len - 1] ^= 0x01;
        let err = verify_and_unwrap(MAGIC, &frame).unwrap_err();
        assert!(matches!(err, UnframeError::CrcMismatch { .. }));
    }

    #[test]
    fn works_with_custom_magic_length() {
        let small_magic = b"X";
        let frame = frame_with_magic_and_crc32(small_magic, b"data");
        assert_eq!(verify_and_unwrap(small_magic, &frame), Ok(&b"data"[..]));
    }
}
