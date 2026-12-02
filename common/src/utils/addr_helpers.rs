//! Helpers for bind address strings such as `"host:port"` / `"[ipv6]:port"`.
//!
//! Provides small string-splitting functions shared across services, avoiding an
//! error-prone splitter being rewritten in every service.

/// Extracts the port segment from a `bind_addr` string, e.g. `"127.0.0.1:9999"` -> `"9999"`.
///
/// Rules:
/// - Splits on the last `:` (compatible with both `"host:port"` and `"[::1]:port"`)
/// - Falls back to `"0"` when the split fails or the last segment is empty, so the caller
///   never receives an empty string
///
/// Note: `"".rsplit(':').next()` returns `Some("")` rather than `None` in Rust, so a plain
/// `unwrap_or("0")` cannot cover the empty-string case; this function explicitly takes the
/// "0" path on `is_empty()`.
pub fn bind_port_from_addr(bind_addr: &str) -> String {
    let last = bind_addr.rsplit(':').next().unwrap_or("");
    if last.is_empty() {
        "0".to_string()
    } else {
        last.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_with_port_returns_port_string() {
        assert_eq!(bind_port_from_addr("127.0.0.1:9999"), "9999");
        assert_eq!(bind_port_from_addr("0.0.0.0:1"), "1");
    }

    #[test]
    fn no_colon_returns_full_string() {
        // When there is no colon, rsplit still yields the whole string; in that case the
        // whole string is returned. The caller should already have validated the format.
        assert_eq!(bind_port_from_addr("127.0.0.1"), "127.0.0.1");
    }

    #[test]
    fn empty_input_falls_back_to_zero() {
        assert_eq!(bind_port_from_addr(""), "0");
    }

    #[test]
    fn trailing_colon_falls_back_to_zero() {
        assert_eq!(bind_port_from_addr("host:"), "0");
    }

    #[test]
    fn ipv6_bracketed_picks_last_colon_segment() {
        // Full IPv6 parsing is not expected; only the last segment is split off
        assert_eq!(bind_port_from_addr("[::1]:8080"), "8080");
    }

    #[test]
    fn multiple_colons_returns_last_segment() {
        assert_eq!(bind_port_from_addr("a:b:c:42"), "42");
    }
}
