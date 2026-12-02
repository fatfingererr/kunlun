//! Simple single-line CSV log parsing helper
//!
//! In several services, every line of a .log file is a fixed set of
//! comma-separated fields (timestamp / range / svc_name, etc.). This helper
//! provides a shared pure function for "split fields + guarantee at least N
//! fields", letting the caller `match` on the fields directly and parse types
//! afterwards.
//!
//! ## Design notes
//!
//! - **Split with `splitn(expected_min, ',')`**: preserves cases where the last
//!   field (such as service_name) may itself contain `,` (the remainder stays
//!   in the last field)
//! - **Empty / whitespace-only lines return `None`**: decided by the caller
//!   after trimming
//! - **No field type parsing**: pure string splitting; the caller performs
//!   `parse::<u64>()` and similar itself

/// Splits a single CSV line into `expected_min` fields (comma-separated, with
/// the last field retaining all remaining content)
///
/// Returns `Some(Vec<&str>)` when the trimmed line is non-empty and yields at
/// least `expected_min` fields; returns `None` for empty lines or too few
/// fields.
pub fn parse_simple_csv_fields(line: &str, expected_min: usize) -> Option<Vec<&str>> {
    if expected_min == 0 {
        return None;
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.splitn(expected_min, ',').collect();
    if parts.len() < expected_min {
        return None;
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_returns_none_for_empty_line() {
        assert!(parse_simple_csv_fields("", 4).is_none());
        assert!(parse_simple_csv_fields("   \t  ", 4).is_none());
    }

    #[test]
    fn parse_returns_none_when_not_enough_fields() {
        assert!(parse_simple_csv_fields("only,two", 4).is_none());
        assert!(parse_simple_csv_fields("a,b,c", 4).is_none());
    }

    #[test]
    fn parse_returns_exact_count_when_enough_fields() {
        let fields = parse_simple_csv_fields("a,b,c,d", 4).unwrap();
        assert_eq!(fields, vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn parse_keeps_trailing_fields_in_last_slot_via_splitn() {
        let fields = parse_simple_csv_fields("a,b,c,d,e,f", 4).unwrap();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0], "a");
        assert_eq!(fields[1], "b");
        assert_eq!(fields[2], "c");
        assert_eq!(fields[3], "d,e,f");
    }

    #[test]
    fn parse_trims_surrounding_whitespace_on_line() {
        let fields = parse_simple_csv_fields("  a,b,c,d  \n", 4).unwrap();
        assert_eq!(fields, vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn parse_zero_expected_min_returns_none() {
        // Defensive: callers should not pass 0; this function should still
        // reliably return None instead of panicking
        assert!(parse_simple_csv_fields("a,b", 0).is_none());
    }
}
