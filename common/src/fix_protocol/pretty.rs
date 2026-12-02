//! FIX 4.4 wire structure validation, log-friendly formatting, and frame boundary detection.
//!
//! Three functions support FIX session logs and debugging:
//! - `is_valid_fix_44`: O(n) structural check without computing the checksum or parsing tags,
//!   allowing an early exit on the hot path.
//! - `pretty_fix`: Converts SOH to `|` and nonprintable ASCII to `\xNN` for a FIX decoder.
//! - `find_frame_end`: Finds a complete frame boundary in a TCP read buffer so the
//!   reader task can extract one wire frame in zero-framing mode.

/// FIX SOH delimiter.
const SOH: u8 = 0x01;

/// Checks whether a FIX wire frame has a valid structure.
///
/// Rules (low-cost checks without calculating the checksum):
/// - Starts with `8=FIX.4.4\x01`.
/// - Ends with `\x0110=NNN\x01` (eight bytes: SOH, three-digit checksum field, SOH).
/// - Contains at least one `\x0135=` (tag 35 MsgType) between them.
pub fn is_valid_fix_44(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"8=FIX.4.4\x01") {
        return false;
    }
    if bytes.len() < 8 {
        return false;
    }
    let tail8 = &bytes[bytes.len() - 8..];
    if !tail8.starts_with(b"\x0110=") || tail8[tail8.len() - 1] != SOH {
        return false;
    }
    bytes.windows(4).any(|w| w == b"\x0135=")
}

/// Converts FIX bytes to a string suitable for pasting into a FIX decoder.
///
/// - SOH (0x01) → `|`
/// - Printable ASCII (0x20..=0x7e) retains its character.
/// - Other bytes become `\xNN` with two lowercase hexadecimal digits.
pub fn pretty_fix(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len());
    for &b in bytes {
        if b == SOH {
            s.push('|');
        } else if (0x20..=0x7e).contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("\\x{:02x}", b));
        }
    }
    s
}

/// Formats FIX bytes as one log line, replacing SOH with spaces and decoding
/// non-ASCII bytes lossily.
///
/// Output format: `[YYYY-MM-DDTHH:MM:SS.ffffff] [INFO] FIX <ascii_with_soh_replaced_by_space>\n`.
///
/// Uses one preallocated `String` and pushes characters individually, avoiding
/// intermediate allocations from `from_utf8_lossy + replace + format!`. Suitable
/// for a log writer used on every FIX message.
///
/// `received_at_us` is a Unix timestamp in microseconds. Output always uses UTC,
/// matching the FIX log's UTC-date rotation; an out-of-range value uses the current time.
pub fn format_fix_log_line(received_at_us: u64, raw_fix: &[u8]) -> String {
    use chrono::{DateTime, Utc};

    let dt: DateTime<Utc> = DateTime::<Utc>::from_timestamp_micros(received_at_us as i64).unwrap_or_else(Utc::now);
    let ts = dt.format("%Y-%m-%dT%H:%M:%S%.6f");

    // Estimate: timestamp ~26 chars + " [INFO] FIX " 12 chars + body + "\n".
    let mut out = String::with_capacity(26 + 12 + raw_fix.len() + 1);
    use std::fmt::Write;
    let _ = write!(out, "[{}] [INFO] FIX ", ts);

    let cleaned = String::from_utf8_lossy(raw_fix);
    let trimmed = cleaned.trim();
    for ch in trimmed.chars() {
        out.push(if ch == '\x01' { ' ' } else { ch });
    }
    out.push('\n');
    out
}

/// Finds the end index of a FIX frame in the buffer, including the trailing SOH byte.
///
/// Uses `rposition` to find the last `10=` checksum tag, then finds the next SOH
/// and returns its index in the original buffer.
///
/// This only locates a frame boundary; it does not validate the 9=/35= sequence
/// before `10=`. Callers should use `is_valid_fix_44` for structural validation.
pub fn find_frame_end(buf: &[u8]) -> Option<usize> {
    let tag = b"10=";
    let pos = buf.windows(tag.len()).rposition(|w| w == tag)?;
    buf[pos..].iter().position(|&b| b == SOH).map(|p| p + pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_valid_fix_44_accepts_well_formed_frame() {
        let frame = b"8=FIX.4.4\x019=12\x0135=A\x0134=1\x0110=000\x01";
        assert!(is_valid_fix_44(frame));
    }

    #[test]
    fn is_valid_fix_44_rejects_wrong_prefix() {
        let bad = b"8=FIX.4.2\x019=12\x0135=A\x0110=000\x01";
        assert!(!is_valid_fix_44(bad));
    }

    #[test]
    fn is_valid_fix_44_rejects_missing_msg_type() {
        let bad = b"8=FIX.4.4\x019=12\x0134=1\x0110=000\x01";
        assert!(!is_valid_fix_44(bad));
    }

    #[test]
    fn is_valid_fix_44_rejects_missing_checksum_trailer() {
        let bad = b"8=FIX.4.4\x019=12\x0135=A\x0134=1\x01";
        assert!(!is_valid_fix_44(bad));
    }

    #[test]
    fn is_valid_fix_44_rejects_short_input() {
        assert!(!is_valid_fix_44(b""));
        assert!(!is_valid_fix_44(b"8=FIX.4.4"));
    }

    #[test]
    fn pretty_fix_replaces_soh_with_pipe() {
        let raw = b"8=FIX.4.4\x0135=A\x0134=1\x01";
        assert_eq!(pretty_fix(raw), "8=FIX.4.4|35=A|34=1|");
    }

    #[test]
    fn pretty_fix_escapes_non_printable_bytes() {
        let raw = [0x01u8, 0xff, b'A', 0x00];
        assert_eq!(pretty_fix(&raw), "|\\xffA\\x00");
    }

    #[test]
    fn pretty_fix_keeps_printable_ascii_intact() {
        let raw = b"hello 123 ()";
        assert_eq!(pretty_fix(raw), "hello 123 ()");
    }

    #[test]
    fn pretty_fix_handles_empty_input() {
        assert_eq!(pretty_fix(b""), "");
    }

    #[test]
    fn find_frame_end_locates_trailing_soh() {
        let buf = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        let end = find_frame_end(buf).unwrap();
        // Should point to the final SOH byte.
        assert_eq!(end, buf.len() - 1);
        assert_eq!(buf[end], SOH);
    }

    #[test]
    fn find_frame_end_returns_none_without_checksum_tag() {
        let buf = b"no 10= here";
        assert!(find_frame_end(buf).is_none());
    }

    #[test]
    fn find_frame_end_finds_latest_when_buffer_has_multiple_frames() {
        // Two concatenated frames.
        let buf = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x018=FIX.4.4\x019=5\x0135=0\x0110=161\x01";
        let end = find_frame_end(buf).unwrap();
        // rposition finds the last 10=, so this returns the last SOH index.
        assert_eq!(end, buf.len() - 1);
    }

    #[test]
    fn find_frame_end_returns_none_when_checksum_tag_lacks_terminator() {
        let buf = b"8=FIX.4.4\x019=5\x0135=A\x0110=163";
        assert!(find_frame_end(buf).is_none());
    }

    #[test]
    fn format_fix_log_line_replaces_soh_with_space() {
        let raw = b"8=FIX.4.4\x0135=A\x0134=1\x01";
        let line = format_fix_log_line(0, raw);
        assert!(line.contains("8=FIX.4.4 35=A 34=1"));
        assert!(line.ends_with('\n'));
        assert!(line.starts_with('['));
        assert!(line.contains("[INFO] FIX "));
    }

    #[test]
    fn format_fix_log_line_trims_outer_whitespace() {
        let raw = b"  8=FIX.4.4\x01  ";
        let line = format_fix_log_line(0, raw);
        // Leading and trailing whitespace should be trimmed.
        assert!(line.contains("FIX 8=FIX.4.4 \n") || line.contains("FIX 8=FIX.4.4\n"));
    }

    #[test]
    fn format_fix_log_line_handles_empty_fix() {
        let line = format_fix_log_line(0, b"");
        assert!(line.starts_with('['));
        assert!(line.ends_with("FIX \n"));
    }

    #[test]
    fn format_fix_log_line_preserves_ascii_payload() {
        let raw = b"hello\x01world";
        let line = format_fix_log_line(0, raw);
        assert!(line.contains("hello world"));
    }

    #[test]
    fn format_fix_log_line_falls_back_for_invalid_utf8() {
        // from_utf8_lossy converts 0xFF to the U+FFFD replacement character.
        let raw = b"X\x01\xff";
        let line = format_fix_log_line(0, raw);
        // Does not panic, and the output includes U+FFFD.
        assert!(line.contains("X "));
        assert!(line.contains('\u{FFFD}'));
    }
}
