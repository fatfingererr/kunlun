//! Comma-separated `ip:port` address list parsing (shared by multi-endpoint settings such as heartbeat destinations and instrument-file push targets).

use std::net::SocketAddr;
use tracing::{info, warn};

/// Parse a comma-separated `ip:port` string into an address list, validating and
/// logging each entry.
///
/// - `value`: the config value; outer quotes are optional.
/// - `field_name`: the config field name, used for the `name=` tag in logs.
///
/// Per-entry rule: an entry is valid only if it parses as a `SocketAddr` with a
/// non-zero port. IPv4 is written as `127.0.0.1:9999`; IPv6 requires brackets, as
/// `[::1]:9999`; hostnames are not accepted.
///
/// An invalid entry is logged as a `cfg.parse.invalid` WARN and skipped, while the
/// remaining valid addresses are collected as usual — one typo must not keep the whole
/// service from starting; the cost is covered by the runtime WARN and the config
/// audit's cross-check. Duplicate addresses keep only the first occurrence and log an
/// INFO (not an error): multiple logical endpoints may share the same address on the
/// same machine (for example, one entry each for FX and A-shares), and after
/// deduplication the peer receives only one connection or one push.
///
/// The returned strings are the canonical `SocketAddr` representation and can be
/// handed directly to `TcpStream::connect`. Empty strings, pure whitespace, and empty
/// segments (including a trailing comma) are always skipped, so `""` means an empty
/// list.
pub fn parse_addr_list(value: &str, field_name: &str) -> Vec<String> {
    let cleaned = value.trim().trim_matches('"').trim_matches('\'');
    let mut out: Vec<String> = Vec::new();

    for part in cleaned.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let addr = match parse_one(part) {
            Ok(addr) => addr.to_string(),
            Err(err) => {
                warn!("common.cfg: cfg.parse.invalid name={field_name} val={part:?} err=\"{err}\"");
                continue;
            }
        };
        if out.contains(&addr) {
            info!("common.cfg: cfg.parse.duplicate name={field_name} val={addr}");
            continue;
        }
        info!("common.cfg: cfg.loaded name={field_name} addr={addr}");
        out.push(addr);
    }

    out
}

/// Validation of a single `ip:port` segment.
fn parse_one(part: &str) -> Result<SocketAddr, &'static str> {
    let addr = part.parse::<SocketAddr>().map_err(|_| "not an ip:port address")?;
    if addr.port() == 0 {
        return Err("port must not be 0");
    }
    Ok(addr)
}

#[cfg(test)]
mod tests {
    use super::parse_addr_list;

    #[test]
    fn splits_trims_and_keeps_order() {
        let v = parse_addr_list(" 192.0.2.1:9999 , 192.0.2.2:9990 ", "t");
        assert_eq!(v, vec!["192.0.2.1:9999", "192.0.2.2:9990"]);
    }

    #[test]
    fn outer_quotes_are_accepted() {
        assert_eq!(parse_addr_list("\"192.0.2.1:9999\"", "t"), vec!["192.0.2.1:9999"]);
    }

    #[test]
    fn empty_value_and_empty_parts_yield_nothing() {
        assert!(parse_addr_list("", "t").is_empty());
        assert!(parse_addr_list("   ", "t").is_empty());
        assert_eq!(parse_addr_list("192.0.2.1:9999,", "t"), vec!["192.0.2.1:9999"]);
        assert_eq!(parse_addr_list(",,192.0.2.1:9999,,", "t"), vec!["192.0.2.1:9999"]);
    }

    /// One invalid entry sandwiched between valid addresses: only that entry is skipped
    #[test]
    fn invalid_entry_is_skipped_and_others_kept() {
        let v = parse_addr_list("192.0.2.1:9999,192.0.2.x:9990,192.0.2.3:9991", "t");
        assert_eq!(v, vec!["192.0.2.1:9999", "192.0.2.3:9991"]);
    }

    #[test]
    fn all_invalid_yields_empty() {
        assert!(parse_addr_list("nope,192.0.2.1,192.0.2.1:", "t").is_empty());
    }

    #[test]
    fn missing_or_out_of_range_port_is_invalid() {
        assert!(parse_addr_list("192.0.2.1", "t").is_empty());
        assert!(parse_addr_list("192.0.2.1:", "t").is_empty());
        assert!(parse_addr_list("192.0.2.1:0", "t").is_empty());
        assert!(parse_addr_list("192.0.2.1:65536", "t").is_empty());
    }

    #[test]
    fn hostnames_are_not_accepted() {
        assert!(parse_addr_list("localhost:9999", "t").is_empty());
        assert!(parse_addr_list("order01:9999", "t").is_empty());
    }

    #[test]
    fn ipv6_requires_brackets() {
        assert_eq!(parse_addr_list("[::1]:9999", "t"), vec!["[::1]:9999"]);
        assert!(parse_addr_list("::1:9999", "t").is_empty());
    }

    /// Duplicate addresses keep only the first occurrence; entries that normalize to
    /// the same address also count as duplicates
    #[test]
    fn duplicates_are_dropped_keeping_first() {
        let v = parse_addr_list("192.0.2.2:9990,192.0.2.1:9999,192.0.2.2:9990", "t");
        assert_eq!(v, vec!["192.0.2.2:9990", "192.0.2.1:9999"]);
        let v = parse_addr_list("192.0.2.1:9999,192.0.2.1:09999", "t");
        assert_eq!(v, vec!["192.0.2.1:9999"]);
    }
}
