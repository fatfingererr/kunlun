//! General-purpose log formatting helpers: hex / ASCII previews.
//!
//! Packet sniffing / diagnostic logging across services all need to turn
//! `&[u8]` into human-readable strings. This module centralizes:
//!
//! - [`format_hex`]: full-buffer lowercase hexadecimal string (bytes separated by spaces)
//! - [`format_ascii`]: full-buffer ASCII rendering (non-printable bytes replaced by `.`)
//! - [`printable_char`]: single byte -> printable char (non-printable becomes `.`)
//! - [`hex_preview`]: hex string truncated to `max` bytes, with a trailing `…` when over
//! - [`ascii_preview`]: the ASCII counterpart of hex_preview
//!
//! These functions assume no particular protocol; they are pure byte ->
//! printable text conversions.

/// Converts the entire buffer to a lowercase hexadecimal string with a single
/// space between bytes.
///
/// Example: `[0x01, 0x02, 0x03]` -> `"01 02 03"`.
pub fn format_hex(buf: &[u8]) -> String {
    buf.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
}

/// Emits printable ASCII bytes (0x20..=0x7e) as-is; all other bytes become `.`.
///
/// Example: `[b'A', 0x01, b'B']` -> `"A.B"`.
pub fn format_ascii(buf: &[u8]) -> String {
    buf.iter()
        .map(|&b| if (0x20..=0x7e).contains(&b) { b as char } else { '.' })
        .collect()
}

/// Printable character representation of a single byte. Printable ASCII is
/// returned unchanged; anything else becomes `.`.
pub fn printable_char(b: u8) -> char {
    if (0x20..=0x7e).contains(&b) {
        b as char
    } else {
        '.'
    }
}

/// Truncated hex preview: outputs the hex representation of at most `max`
/// bytes, appending `…` when the buffer is longer.
///
/// `max == 0` means "no truncation" and falls back to full-length
/// [`format_hex`] output.
pub fn hex_preview(buf: &[u8], max: usize) -> String {
    if max == 0 || buf.len() <= max {
        return format_hex(buf);
    }
    let head = format_hex(&buf[..max]);
    format!("{head} …")
}

/// Truncated ASCII preview: outputs the ASCII representation of at most `max`
/// bytes, appending `…` when the buffer is longer.
///
/// `max == 0` means "no truncation" and falls back to full-length
/// [`format_ascii`] output.
pub fn ascii_preview(buf: &[u8], max: usize) -> String {
    if max == 0 || buf.len() <= max {
        return format_ascii(buf);
    }
    let head = format_ascii(&buf[..max]);
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_hex_empty_buf_returns_empty_string() {
        assert_eq!(format_hex(&[]), "");
    }

    #[test]
    fn format_hex_single_byte() {
        assert_eq!(format_hex(&[0x0a]), "0a");
    }

    #[test]
    fn format_hex_multiple_bytes_joined_by_space() {
        assert_eq!(format_hex(&[0x01, 0xff, 0x10]), "01 ff 10");
    }

    #[test]
    fn format_ascii_printable_chars_pass_through() {
        assert_eq!(format_ascii(b"ABC123"), "ABC123");
    }

    #[test]
    fn format_ascii_non_printable_becomes_dot() {
        assert_eq!(format_ascii(&[b'A', 0x00, b'B', 0x7f, b'C']), "A.B.C");
    }

    #[test]
    fn format_ascii_empty_buf_returns_empty_string() {
        assert_eq!(format_ascii(&[]), "");
    }

    #[test]
    fn printable_char_handles_lower_bound() {
        assert_eq!(printable_char(0x20), ' ');
    }

    #[test]
    fn printable_char_handles_upper_bound() {
        assert_eq!(printable_char(0x7e), '~');
    }

    #[test]
    fn printable_char_replaces_below_space_with_dot() {
        assert_eq!(printable_char(0x1f), '.');
    }

    #[test]
    fn printable_char_replaces_del_with_dot() {
        assert_eq!(printable_char(0x7f), '.');
    }

    #[test]
    fn hex_preview_max_zero_means_no_truncation() {
        assert_eq!(hex_preview(&[1, 2, 3], 0), "01 02 03");
    }

    #[test]
    fn hex_preview_does_not_truncate_when_under_max() {
        assert_eq!(hex_preview(&[1, 2], 5), "01 02");
    }

    #[test]
    fn hex_preview_truncates_with_ellipsis_when_over_max() {
        assert_eq!(hex_preview(&[1, 2, 3, 4], 2), "01 02 …");
    }

    #[test]
    fn ascii_preview_truncates_with_ellipsis() {
        assert_eq!(ascii_preview(b"ABCDE", 3), "ABC…");
    }

    #[test]
    fn ascii_preview_no_truncation_when_under_max() {
        assert_eq!(ascii_preview(b"ABC", 5), "ABC");
    }
}
