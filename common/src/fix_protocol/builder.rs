//! Lightweight FIX 4.4 wire message builder and field lookup utilities.
//!
//! This module provides two pure wire-level functions:
//!
//! - [`build_fix_message`]: Assembles `(tag, value)` pairs into a complete FIX 4.4
//!   message with 8=FIX.4.4, 9=N, and 10=XXX. Ignores caller-supplied tags 8 and 9
//!   and computes body length and checksum itself. Returns `Vec<u8>` instead of a
//!   `String`, avoiding an unsafe string conversion.
//! - [`field_lookup_bytes`]: Scans raw bytes for a `tag=` prefix and returns
//!   `Some(String)` for the value or `None` if absent. It does not parse or validate
//!   the entire message, making it useful for one or two fields on the hot path.
//!
//! Both are pure data conversions without I/O, locks, chrono, or a runtime dependency.

/// FIX message field delimiter (SOH, 0x01).
const SOH: u8 = 0x01;

/// Builds complete FIX 4.4 wire bytes from `(tag, value)` pairs, including
/// `8=FIX.4.4`, `9=N`, and `10=XXX`.
///
/// Procedure:
/// 1. Append `<tag>=<value>\x01` in order, skipping caller-supplied tags 8 and 9.
/// 2. Measure body length from `35=` to before `10=` and write `9=N\x01`.
/// 3. Sum all preceding bytes modulo 256 and append `10=XXX\x01`. No search for
///    `10=` is needed, so a value containing that text cannot affect the checksum.
///
/// Returns `Vec<u8>` rather than a `String`, avoiding
/// `unsafe String::from_utf8_unchecked`.
pub fn build_fix_message(fields: &[(u32, &str)]) -> Vec<u8> {
    let mut body = Vec::with_capacity(256);
    for (tag, value) in fields {
        if *tag == 8 || *tag == 9 {
            continue;
        }
        body.extend_from_slice(tag.to_string().as_bytes());
        body.push(b'=');
        body.extend_from_slice(value.as_bytes());
        body.push(SOH);
    }
    let body_len = body.len();
    let body_len_str = body_len.to_string();

    let mut msg = Vec::with_capacity(body_len + 32);
    msg.extend_from_slice(b"8=FIX.4.4");
    msg.push(SOH);
    msg.extend_from_slice(b"9=");
    msg.extend_from_slice(body_len_str.as_bytes());
    msg.push(SOH);
    msg.extend_from_slice(&body);

    // Sum the entire prefix without searching for "10="; identical text in a value is harmless.
    let sum: u32 = msg.iter().map(|&b| u32::from(b)).sum();
    msg.extend_from_slice(b"10=");
    msg.extend_from_slice(format!("{:03}", sum % 256).as_bytes());
    msg.push(SOH);
    msg
}

/// Finds a tag value by linear scan of FIX wire bytes.
///
/// Search rules:
/// - Split `message` into `tag=value` fields at SOH delimiters.
/// - Return the value of the first field prefixed with `<target_tag>=`.
/// - Return `None` if absent or if UTF-8 decoding fails.
///
/// This pure function allocates no HashMap and does not validate message structure,
/// such as tags 8 and 10. It is suited to callers needing only a few fields on a
/// performance-sensitive path. For duplicate tags it returns the first, consistent
/// with FIX 4.4 header tags; use the full parser for repeating group fields.
pub fn field_lookup_bytes(message: &[u8], target_tag: u32) -> Option<String> {
    field_lookup_bytes_borrowed(message, target_tag).map(|s| s.to_string())
}

/// Same lookup as [`field_lookup_bytes`], but returns a borrowed `&str` to avoid
/// a hot-path heap allocation.
///
/// Builds the `"{tag}="` prefix in an 11-byte stack buffer (up to ten u32 digits
/// plus `'='`). Callers may choose whether to call `.to_owned()`. Returns `None`
/// when the field value is invalid UTF-8.
pub fn field_lookup_bytes_borrowed(message: &[u8], target_tag: u32) -> Option<&str> {
    let mut prefix_buf = [0u8; 11];
    let used = {
        use std::io::Write;
        let mut cursor: &mut [u8] = &mut prefix_buf[..];
        write!(cursor, "{}=", target_tag).ok()?;
        11 - cursor.len()
    };
    let prefix = &prefix_buf[..used];
    for field in message.split(|&b| b == SOH) {
        if field.starts_with(prefix) {
            return std::str::from_utf8(&field[prefix.len()..]).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_message_emits_begin_string_and_body_length() {
        let msg = build_fix_message(&[(35, "A"), (34, "1")]);
        let s = std::str::from_utf8(&msg).unwrap();
        assert!(s.starts_with("8=FIX.4.4\x01"));
        assert!(s.contains("\x019="));
        assert!(s.contains("\x0135=A\x01"));
        assert!(s.contains("\x0134=1\x01"));
    }

    #[test]
    fn build_message_emits_checksum_trailer() {
        let msg = build_fix_message(&[(35, "A")]);
        let s = std::str::from_utf8(&msg).unwrap();
        let pos = s.rfind("10=").unwrap();
        let trailer = &s[pos..];
        // "10=XXX\x01" is always seven bytes.
        assert_eq!(trailer.len(), 7);
        assert!(trailer.ends_with('\x01'));
    }

    #[test]
    fn build_message_skips_caller_supplied_tag8_and_tag9() {
        // Caller-supplied tags 8 and 9 are ignored; the builder computes them identically.
        let with = build_fix_message(&[(8, "FIX.4.4"), (9, "10"), (35, "A")]);
        let without = build_fix_message(&[(35, "A")]);
        assert_eq!(with, without);
    }

    #[test]
    fn build_message_body_length_matches_inner_segment() {
        let msg = build_fix_message(&[(35, "A"), (34, "1")]);
        // Parse body length and verify header, body, and trailer alignment.
        let s = std::str::from_utf8(&msg).unwrap();
        let body_len_start = s.find("9=").unwrap() + 2;
        let body_len_end = s[body_len_start..].find('\x01').unwrap() + body_len_start;
        let body_len: usize = s[body_len_start..body_len_end].parse().unwrap();
        let trailer_pos = s.rfind("10=").unwrap();
        let body_start = body_len_end + 1;
        assert_eq!(trailer_pos - body_start, body_len);
    }

    #[test]
    fn field_lookup_returns_value_for_present_tag() {
        let msg = b"8=FIX.4.4\x019=12\x0135=A\x0134=1\x0110=000\x01";
        assert_eq!(field_lookup_bytes(msg, 35), Some("A".to_string()));
        assert_eq!(field_lookup_bytes(msg, 34), Some("1".to_string()));
    }

    #[test]
    fn field_lookup_returns_none_for_missing_tag() {
        let msg = b"8=FIX.4.4\x019=12\x0135=A\x0134=1\x0110=000\x01";
        assert_eq!(field_lookup_bytes(msg, 99), None);
    }

    #[test]
    fn field_lookup_only_matches_full_tag_prefix() {
        // Tag 113 must not match tag 1; the prefix must end with `=`.
        let msg = b"8=FIX.4.4\x011=ACCT\x01113=TR\x0110=000\x01";
        assert_eq!(field_lookup_bytes(msg, 1), Some("ACCT".to_string()));
        assert_eq!(field_lookup_bytes(msg, 113), Some("TR".to_string()));
    }

    #[test]
    fn field_lookup_takes_first_occurrence() {
        let msg = b"8=FIX.4.4\x0158=first\x0158=second\x0110=000\x01";
        assert_eq!(field_lookup_bytes(msg, 58), Some("first".to_string()));
    }

    #[test]
    fn field_lookup_returns_none_on_invalid_utf8() {
        // A value containing 0xFF is invalid UTF-8; return None rather than panic.
        let msg = [b'8', b'=', b'X', SOH, b'9', b'9', b'=', 0xff, SOH];
        assert_eq!(field_lookup_bytes(&msg, 99), None);
    }

    #[test]
    fn field_lookup_empty_message_returns_none() {
        assert_eq!(field_lookup_bytes(b"", 1), None);
    }

    #[test]
    fn field_lookup_borrowed_returns_value_for_present_tag() {
        let msg = b"8=FIX.4.4\x019=12\x0135=A\x0134=1\x0110=000\x01";
        assert_eq!(field_lookup_bytes_borrowed(msg, 35), Some("A"));
        assert_eq!(field_lookup_bytes_borrowed(msg, 34), Some("1"));
    }

    #[test]
    fn field_lookup_borrowed_full_tag_prefix() {
        // Tag 113 must not match tag 1.
        let msg = b"8=FIX.4.4\x011=ACCT\x01113=TR\x0110=000\x01";
        assert_eq!(field_lookup_bytes_borrowed(msg, 1), Some("ACCT"));
        assert_eq!(field_lookup_bytes_borrowed(msg, 113), Some("TR"));
    }

    #[test]
    fn field_lookup_borrowed_takes_first_occurrence() {
        let msg = b"8=FIX.4.4\x0158=first\x0158=second\x0110=000\x01";
        assert_eq!(field_lookup_bytes_borrowed(msg, 58), Some("first"));
    }

    #[test]
    fn field_lookup_borrowed_returns_none_on_invalid_utf8() {
        let msg = [b'8', b'=', b'X', SOH, b'9', b'9', b'=', 0xff, SOH];
        assert_eq!(field_lookup_bytes_borrowed(&msg, 99), None);
    }

    #[test]
    fn field_lookup_borrowed_handles_large_tag_numbers() {
        // A multi-digit u32 tag (for example, 35001) still fits in the stack buffer.
        let msg = b"35001=ABC\x01";
        assert_eq!(field_lookup_bytes_borrowed(msg, 35001), Some("ABC"));
    }

    #[test]
    fn field_lookup_borrowed_handles_max_u32_tag() {
        // u32::MAX is ten digits; adding '=' exactly fills the 11-byte stack buffer.
        let msg = b"4294967295=Z\x01";
        assert_eq!(field_lookup_bytes_borrowed(msg, u32::MAX), Some("Z"));
    }

    #[test]
    fn build_and_lookup_round_trip() {
        let msg = build_fix_message(&[(35, "D"), (49, "ORD0001"), (56, "KUNLUN-ORD")]);
        assert_eq!(field_lookup_bytes(&msg, 35), Some("D".to_string()));
        assert_eq!(field_lookup_bytes(&msg, 49), Some("ORD0001".to_string()));
        assert_eq!(field_lookup_bytes(&msg, 56), Some("KUNLUN-ORD".to_string()));
    }
}
