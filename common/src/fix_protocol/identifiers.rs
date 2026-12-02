//! FIX identifier newtypes.
//!
//! Named types replace bare `String` or `u32` identifiers. They prevent mixing up
//! `order_id` and `cl_ord_id` in cancel or replace requests and catch malformed
//! identifiers during construction rather than on the hot path.
//!
//! | Newtype | FIX tag | Format |
//! |---|---|---|
//! | [`OrderId`] | 37 | Kunlun `order_id` as a decimal u64 string |
//! | [`ClOrdId`] | 11/41 | Client order ID, 1–20 printable ASCII characters; kunlun assigns 12-character ClOrdIDs ([`crate::clordid`]) |
//! | [`Account`] | 1 | Seven-digit account number, zero-padded for display |
//! | [`FundCode`] | 57 (report)/50 (order) | Four-character alphanumeric fund code |

use std::fmt;

use rkyv::{Archive, Deserialize as RkyvDeserialize, Serialize as RkyvSerialize};

/// Identifier parse error, distinguishing length, character set, empty input,
/// and numeric range failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// Invalid length.
    InvalidLength {
        /// Identifier name.
        kind: &'static str,
        /// Allowed maximum length, or required length for a fixed-size identifier.
        expected: usize,
        /// Actual length.
        actual: usize,
    },
    /// Contains a disallowed character.
    InvalidCharset {
        /// Identifier name.
        kind: &'static str,
        /// Zero-based position of the invalid character.
        position: usize,
        /// Invalid character.
        found: char,
    },
    /// Empty string.
    Empty {
        /// Identifier name.
        kind: &'static str,
    },
    /// Numeric value out of range.
    OutOfRange {
        /// Identifier name.
        kind: &'static str,
        /// Actual value.
        value: u64,
        /// Maximum value.
        max: u64,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { kind, expected, actual } => {
                write!(f, "{kind}: expected length {expected}, got {actual}")
            }
            Self::InvalidCharset { kind, position, found } => {
                write!(f, "{kind}: character {found:?} at position {position} is not allowed")
            }
            Self::Empty { kind } => write!(f, "{kind}: empty string"),
            Self::OutOfRange { kind, value, max } => write!(f, "{kind}: value {value} exceeds maximum {max}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Order ID (tag 37): u64 allocated from a system range, encoded as a decimal string.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct OrderId(u64);

impl OrderId {
    /// Constructs from a number; zero is reserved for "not yet assigned."
    pub fn try_new(value: u64) -> Result<Self, ParseError> {
        if value == 0 {
            return Err(ParseError::OutOfRange {
                kind: "OrderId",
                value,
                max: u64::MAX,
            });
        }
        Ok(Self(value))
    }

    /// Parses a tag 37 string.
    pub fn parse(s: &str) -> Result<Self, ParseError> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(ParseError::Empty { kind: "OrderId" });
        }
        if let Some((i, c)) = trimmed.chars().enumerate().find(|(_, c)| !c.is_ascii_digit()) {
            return Err(ParseError::InvalidCharset {
                kind: "OrderId",
                position: i,
                found: c,
            });
        }
        let value = trimmed.parse::<u64>().map_err(|_| ParseError::InvalidLength {
            kind: "OrderId",
            expected: 20,
            actual: trimmed.len(),
        })?;
        Self::try_new(value)
    }

    /// Numeric value.
    pub fn value(self) -> u64 {
        self.0
    }
}

impl fmt::Display for OrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Debug for OrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OrderId({})", self.0)
    }
}

/// Client order ID (tags 11/41): 1–20 printable ASCII characters, excluding `=`, `|`,
/// and control characters.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct ClOrdId(String);

impl ClOrdId {
    /// Maximum length.
    pub const MAX_LEN: usize = 20;

    /// Constructs and validates.
    pub fn try_new(s: impl Into<String>) -> Result<Self, ParseError> {
        let s = s.into();
        if s.is_empty() {
            return Err(ParseError::Empty { kind: "ClOrdId" });
        }
        if s.len() > Self::MAX_LEN {
            return Err(ParseError::InvalidLength {
                kind: "ClOrdId",
                expected: Self::MAX_LEN,
                actual: s.len(),
            });
        }
        if let Some((i, c)) = s.chars().enumerate().find(|(_, c)| !is_cl_ord_id_char(*c)) {
            return Err(ParseError::InvalidCharset {
                kind: "ClOrdId",
                position: i,
                found: c,
            });
        }
        Ok(Self(s))
    }

    /// Borrows as `&str`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Takes ownership of the inner string.
    pub fn into_string(self) -> String {
        self.0
    }
}

/// Permitted client order ID characters are printable ASCII except `=` (FIX field
/// separator) and `|` (log separator).
pub fn is_cl_ord_id_char(c: char) -> bool {
    c.is_ascii_graphic() && c != '=' && c != '|'
}

impl fmt::Display for ClOrdId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ClOrdId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClOrdId({})", self.0)
    }
}

/// Account number (tag 1): seven digits, stored as u32 and zero-padded for display.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct Account(u32);

impl Account {
    /// Inclusive maximum.
    pub const MAX: u32 = 9_999_999;

    /// Constructs from a number.
    pub fn try_from_u32(value: u32) -> Result<Self, ParseError> {
        if value > Self::MAX {
            return Err(ParseError::OutOfRange {
                kind: "Account",
                value: value as u64,
                max: Self::MAX as u64,
            });
        }
        Ok(Self(value))
    }

    /// Constructs from a string containing exactly seven digits.
    pub fn try_from_str(s: &str) -> Result<Self, ParseError> {
        if s.is_empty() {
            return Err(ParseError::Empty { kind: "Account" });
        }
        if s.len() != 7 {
            return Err(ParseError::InvalidLength {
                kind: "Account",
                expected: 7,
                actual: s.len(),
            });
        }
        if let Some((i, c)) = s.chars().enumerate().find(|(_, c)| !c.is_ascii_digit()) {
            return Err(ParseError::InvalidCharset {
                kind: "Account",
                position: i,
                found: c,
            });
        }
        let value: u32 = s.parse().map_err(|_| ParseError::OutOfRange {
            kind: "Account",
            value: 0,
            max: Self::MAX as u64,
        })?;
        Self::try_from_u32(value)
    }

    /// Numeric value.
    pub fn value(&self) -> u32 {
        self.0
    }

    /// Seven-digit zero-padded string.
    pub fn formatted(&self) -> String {
        format!("{:07}", self.0)
    }
}

impl fmt::Display for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:07}", self.0)
    }
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Account({:07})", self.0)
    }
}

/// Fund code (report tag 57, order tag 50): four alphanumeric characters.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct FundCode(String);

impl FundCode {
    /// Fixed length.
    pub const LEN: usize = 4;

    /// Constructs and validates.
    pub fn try_new(s: impl Into<String>) -> Result<Self, ParseError> {
        let s = s.into();
        if s.len() != Self::LEN {
            return Err(ParseError::InvalidLength {
                kind: "FundCode",
                expected: Self::LEN,
                actual: s.len(),
            });
        }
        if let Some((i, c)) = s.chars().enumerate().find(|(_, c)| !c.is_ascii_alphanumeric()) {
            return Err(ParseError::InvalidCharset {
                kind: "FundCode",
                position: i,
                found: c,
            });
        }
        Ok(Self(s))
    }

    /// Borrows as `&str`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Takes ownership of the inner string.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for FundCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for FundCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FundCode({})", self.0)
    }
}

impl From<&crate::account_id::FullAccount> for FundCode {
    fn from(fa: &crate::account_id::FullAccount) -> Self {
        Self(fa.fund_str().to_string())
    }
}

impl From<&crate::account_id::FullAccount> for Account {
    fn from(fa: &crate::account_id::FullAccount) -> Self {
        Self(fa.account_number())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_id_parses_decimal_strings() {
        assert_eq!(OrderId::parse("100001").unwrap().value(), 100001);
        assert_eq!(OrderId::parse("100001").unwrap().to_string(), "100001");
        assert!(matches!(OrderId::parse(""), Err(ParseError::Empty { .. })));
        assert!(matches!(OrderId::parse("0"), Err(ParseError::OutOfRange { .. })));
        assert!(matches!(
            OrderId::parse("12a"),
            Err(ParseError::InvalidCharset { position: 2, .. })
        ));
        assert!(OrderId::parse("99999999999999999999999").is_err());
    }

    #[test]
    fn cl_ord_id_validates_length_and_charset() {
        assert!(ClOrdId::try_new("CL-0001").is_ok());
        assert!(ClOrdId::try_new("12345678901234567890").is_ok());
        assert!(matches!(
            ClOrdId::try_new("123456789012345678901"),
            Err(ParseError::InvalidLength { .. })
        ));
        assert!(matches!(
            ClOrdId::try_new("a=b"),
            Err(ParseError::InvalidCharset { position: 1, .. })
        ));
        assert!(matches!(
            ClOrdId::try_new("a b"),
            Err(ParseError::InvalidCharset { .. })
        ));
        assert!(matches!(ClOrdId::try_new(""), Err(ParseError::Empty { .. })));
    }

    #[test]
    fn account_requires_seven_digits() {
        let a = Account::try_from_str("0000001").unwrap();
        assert_eq!(a.value(), 1);
        assert_eq!(a.to_string(), "0000001");
        assert_eq!(format!("{:?}", a), "Account(0000001)");
        assert!(Account::try_from_str("1").is_err());
        assert!(Account::try_from_str("00000a1").is_err());
        assert!(Account::try_from_u32(10_000_000).is_err());
    }

    #[test]
    fn fund_code_requires_four_alnum() {
        assert_eq!(FundCode::try_new("A001").unwrap().as_str(), "A001");
        assert!(FundCode::try_new("A01").is_err());
        assert!(FundCode::try_new("A 01").is_err());
    }

    #[test]
    fn converts_from_full_account() {
        let fa: crate::account_id::FullAccount = "A0010000001".parse().unwrap();
        assert_eq!(FundCode::from(&fa).as_str(), "A001");
        assert_eq!(Account::from(&fa).value(), 1);
    }
}
