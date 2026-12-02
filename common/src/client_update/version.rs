//! Strict application version `MAJOR.MINOR.PATCH`.
//!
//! - Exactly three components separated by `.`; each is a decimal `u32` written without leading
//!   zeros (`0` itself is fine, `01` is not).
//! - No `v` prefix, no pre-release (`-rc1`) and no build metadata (`+abc`), no whitespace.
//! - Ordered by the tuple `(major, minor, patch)`.
//!
//! Pre-releases are deliberately not part of the format: they would bring semver's pre-release
//! ordering rules into the update decision. A separate release channel (another platform
//! directory) serves that purpose when needed.
//!
//! ```
//! use kunlun_common::client_update::AppVersion;
//!
//! let v: AppVersion = "0.0.2".parse().unwrap();
//! assert_eq!(v, AppVersion::new(0, 0, 2));
//! assert!(v > "0.0.1".parse().unwrap());
//! assert!("v0.0.2".parse::<AppVersion>().is_err());
//! assert_eq!(v.to_string(), "0.0.2");
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Version of a released App. Field order makes the derived `Ord` compare
/// `(major, minor, patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppVersion {
    /// First component
    pub major: u32,
    /// Second component
    pub minor: u32,
    /// Third component
    pub patch: u32,
}

impl AppVersion {
    /// Version `major.minor.patch`.
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }
}

/// Longest input echoed back in a [`ParseVersionError`].
const MAX_ECHOED_INPUT: usize = 40;

/// A string that is not a strict `MAJOR.MINOR.PATCH` version.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid version {input:?}: {reason}")]
pub struct ParseVersionError {
    /// The rejected input, cut to its first characters
    input: String,
    /// Which rule it broke
    reason: &'static str,
}

impl ParseVersionError {
    fn new(input: &str, reason: &'static str) -> Self {
        Self {
            input: input.chars().take(MAX_ECHOED_INPUT).collect(),
            reason,
        }
    }

    /// Which rule the input broke.
    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

impl FromStr for AppVersion {
    type Err = ParseVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split('.');
        let (Some(major), Some(minor), Some(patch), None) = (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ParseVersionError::new(s, "expected MAJOR.MINOR.PATCH"));
        };
        let component = |part: &str| parse_component(part).map_err(|reason| ParseVersionError::new(s, reason));
        Ok(Self::new(component(major)?, component(minor)?, component(patch)?))
    }
}

fn parse_component(part: &str) -> Result<u32, &'static str> {
    if part.is_empty() {
        return Err("empty component");
    }
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err("components are decimal digits only");
    }
    if part.len() > 1 && part.starts_with('0') {
        return Err("leading zero");
    }
    part.parse::<u32>().map_err(|_| "component exceeds u32")
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Serialize for AppVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for AppVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> AppVersion {
        s.parse().unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn reason(s: &str) -> &'static str {
        s.parse::<AppVersion>().expect_err(s).reason()
    }

    #[test]
    fn accepts_strict_versions() {
        assert_eq!(v("0.0.1"), AppVersion::new(0, 0, 1));
        assert_eq!(v("0.0.0"), AppVersion::new(0, 0, 0));
        assert_eq!(v("1.20.300"), AppVersion::new(1, 20, 300));
        assert_eq!(v("10.0.10"), AppVersion::new(10, 0, 10));
        assert_eq!(
            v("4294967295.4294967295.4294967295"),
            AppVersion::new(u32::MAX, u32::MAX, u32::MAX)
        );
    }

    #[test]
    fn rejects_everything_else() {
        for (input, why) in [
            ("", "expected MAJOR.MINOR.PATCH"),
            ("1", "expected MAJOR.MINOR.PATCH"),
            ("1.2", "expected MAJOR.MINOR.PATCH"),
            ("1.2.3.4", "expected MAJOR.MINOR.PATCH"),
            ("1.2.3.", "expected MAJOR.MINOR.PATCH"),
            ("1..3", "empty component"),
            (".1.2", "empty component"),
            ("1.2.", "empty component"),
            ("v1.2.3", "components are decimal digits only"),
            ("V1.2.3", "components are decimal digits only"),
            ("1.2.3-rc1", "components are decimal digits only"),
            ("1.2.3+abc", "components are decimal digits only"),
            (" 1.2.3", "components are decimal digits only"),
            ("1.2.3 ", "components are decimal digits only"),
            ("1.2.3\n", "components are decimal digits only"),
            ("+1.2.3", "components are decimal digits only"),
            ("-1.2.3", "components are decimal digits only"),
            ("1.x.3", "components are decimal digits only"),
            ("1.\u{0661}.3", "components are decimal digits only"),
            ("01.2.3", "leading zero"),
            ("1.02.3", "leading zero"),
            ("1.2.00", "leading zero"),
            ("4294967296.0.0", "component exceeds u32"),
            ("0.99999999999.0", "component exceeds u32"),
        ] {
            assert_eq!(reason(input), why, "{input:?}");
        }
    }

    #[test]
    fn orders_by_tuple_not_by_text() {
        assert!(v("0.0.2") > v("0.0.1"));
        assert!(v("0.0.10") > v("0.0.9"));
        assert!(v("0.10.0") > v("0.9.99"));
        assert!(v("1.0.0") > v("0.999.999"));
        assert!(v("10.0.0") > v("9.0.0"));
        assert_eq!(v("1.2.3").cmp(&v("1.2.3")), std::cmp::Ordering::Equal);
        let mut list = [v("1.0.0"), v("0.0.10"), v("0.1.0"), v("0.0.2"), v("0.0.9")];
        list.sort();
        assert_eq!(
            list.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["0.0.2", "0.0.9", "0.0.10", "0.1.0", "1.0.0"]
        );
        assert_eq!(list.iter().max(), Some(&v("1.0.0")));
    }

    #[test]
    fn display_round_trips() {
        for s in ["0.0.1", "1.2.3", "4294967295.0.7"] {
            assert_eq!(v(s).to_string(), s);
        }
    }

    #[test]
    fn serde_uses_the_string_form() {
        assert_eq!(serde_json::to_string(&v("0.0.2")).unwrap(), "\"0.0.2\"");
        assert_eq!(serde_json::from_str::<AppVersion>("\"0.1.0\"").unwrap(), v("0.1.0"));
        let err = serde_json::from_str::<AppVersion>("\"v0.1.0\"")
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid version"), "{err}");
        assert!(serde_json::from_str::<AppVersion>("[0, 1, 0]").is_err());
        assert!(serde_json::from_str::<AppVersion>("1").is_err());
    }

    #[test]
    fn error_echo_is_bounded() {
        let long = "1".repeat(1000);
        let err = long.parse::<AppVersion>().unwrap_err().to_string();
        assert!(err.len() < 120, "{err}");
    }
}
