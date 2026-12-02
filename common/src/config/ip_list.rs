//! Comma-separated IP whitelist parsing (shared by connection-defense and relay source-restriction settings).

use serde::{Deserialize, Deserializer};
use std::net::IpAddr;
use tracing::{info, warn};

/// Parse a comma-separated IP string into `Vec<IpAddr>`, validating and logging each entry.
///
/// - `cleaned`: the config value with outer quotes already stripped (the caller is
///   responsible for the empty-string short circuit and `cnt` statistics logging).
/// - `field_name`: the config field name, used for the `name=` tag in success logs
///   (differs per field).
///
/// Behavior: split on `,`, skip blank segments; parseable entries are logged as
/// `cfg.loaded name=<field> ip=<ip>` and collected; unparseable ones are logged as
/// `cfg.parse.invalid name=ip val=<segment> err=<error>` and dropped.
pub fn parse_ip_list(cleaned: &str, field_name: &str) -> Vec<IpAddr> {
    cleaned
        .split(',')
        .filter_map(|ip_str| {
            let ip_str = ip_str.trim();
            // Skip empty strings
            if ip_str.is_empty() {
                return None;
            }
            match ip_str.parse::<IpAddr>() {
                Ok(ip) => {
                    info!("common.cfg: cfg.loaded name={field_name} ip={ip}");
                    Some(ip)
                }
                Err(e) => {
                    warn!("common.cfg: cfg.parse.invalid name=ip val={ip_str:?} err=\"{e}\"");
                    None
                }
            }
        })
        .collect()
}

/// serde deserializer: reads an IP list field into `Vec<IpAddr>`.
///
/// The value is expressed as a **single comma-separated string** (`"127.0.0.1,0.0.0.0"`).
/// The advantage of a single scalar is that a deploy script can replace the whole field
/// with a plain `KEY=VALUE` substitution; written as a TOML array, the substitution side
/// would have to understand TOML syntax to edit it.
///
/// To let the same schema also accept the string-array form (`["a", "b"]`), both shapes
/// are accepted with identical semantics. Empty strings and whitespace-only segments are
/// always skipped, so `""` means an empty list. A segment that fails to parse as an IP
/// is reported as an error rather than silently dropped — a typo in a config-file IP
/// must be visible on the spot, not turn into one missing whitelist rule.
///
/// When combined with `#[serde(default)]`, an absent field still yields an empty list.
pub fn deserialize_ip_csv<'de, D>(deserializer: D) -> Result<Vec<IpAddr>, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error as _;

    /// Accepts both the "comma-separated string" and the "string array" forms.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum IpListRepr {
        Csv(String),
        List(Vec<String>),
    }

    let parts: Vec<String> = match IpListRepr::deserialize(deserializer)? {
        IpListRepr::Csv(s) => s.split(',').map(str::to_owned).collect(),
        IpListRepr::List(v) => v,
    };

    parts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| {
            p.parse::<IpAddr>()
                .map_err(|e| D::Error::custom(format!("cannot parse IP {p:?}: {e}")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize)]
    struct Holder {
        #[serde(default, deserialize_with = "deserialize_ip_csv")]
        ips: Vec<IpAddr>,
    }

    fn parse(toml_src: &str) -> Vec<IpAddr> {
        toml::from_str::<Holder>(toml_src).expect("parse").ips
    }

    #[test]
    fn csv_string_is_split_on_comma() {
        let ips = parse(r#"ips = "127.0.0.1,192.0.2.10""#);
        assert_eq!(ips.len(), 2);
        assert_eq!(ips[0].to_string(), "127.0.0.1");
        assert_eq!(ips[1].to_string(), "192.0.2.10");
    }

    #[test]
    fn surrounding_whitespace_is_trimmed() {
        let ips = parse(r#"ips = " 127.0.0.1 , 192.0.2.1 ""#);
        assert_eq!(ips.len(), 2);
        assert_eq!(ips[1].to_string(), "192.0.2.1");
    }

    #[test]
    fn empty_string_yields_empty_list() {
        assert!(parse(r#"ips = """#).is_empty());
    }

    #[test]
    fn blank_segments_are_skipped() {
        let ips = parse(r#"ips = "127.0.0.1,,  ,192.0.2.1,""#);
        assert_eq!(ips.len(), 2);
    }

    #[test]
    fn missing_field_yields_empty_list() {
        assert!(parse("").is_empty());
    }

    #[test]
    fn string_array_form_is_also_accepted() {
        let ips = parse(r#"ips = ["127.0.0.1", "192.0.2.1"]"#);
        assert_eq!(ips.len(), 2);
    }

    #[test]
    fn empty_array_yields_empty_list() {
        assert!(parse("ips = []").is_empty());
    }

    #[test]
    fn invalid_ip_is_reported_not_dropped() {
        let err = toml::from_str::<Holder>(r#"ips = "127.0.0.1,not-an-ip""#).unwrap_err();
        assert!(
            err.to_string().contains("not-an-ip"),
            "error message should point out the bad segment: {err}"
        );
    }
}
