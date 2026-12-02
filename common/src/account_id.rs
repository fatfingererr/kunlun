//! Full account ID `FullAccount`: a 4-character alphanumeric fund code plus a 7-digit account
//! number, 11 characters total.
//!
//! This is the account key across the entire kunlun system: client frames, K4 internal envelopes,
//! Ver=11 report headers, FIX reports (Tag 57 fund + Tag 1 account), and client data files all
//! rely on it.
//!
//! Internally it is always stored as two byte arrays, so copying and comparing are constant-cost;
//! it can be used directly as a `HashMap` key or embedded in wire structs. The string form is only
//! used for display and configuration files.
//!
//! ```
//! use kunlun_common::account_id::FullAccount;
//!
//! let fa: FullAccount = "A0010000001".parse().unwrap();
//! assert_eq!(fa.fund_str(), "A001");
//! assert_eq!(fa.account_str(), "0000001");
//! assert_eq!(fa.to_string(), "A0010000001");
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::risk_management::AccountKey;

/// Fund code length.
pub const FUND_LEN: usize = 4;
/// Account number length.
pub const ACCOUNT_LEN: usize = 7;
/// Full account length (fund + account).
pub const FULL_ACCOUNT_LEN: usize = FUND_LEN + ACCOUNT_LEN;

/// Account format error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountIdError {
    /// Wrong length
    #[error("{field} must be {expected} characters long, got {actual}")]
    Length {
        /// Field name (fund / account / full_account)
        field: &'static str,
        /// Expected length
        expected: usize,
        /// Actual length
        actual: usize,
    },
    /// Invalid character
    #[error("{field} has invalid character {found:?} at position {position}")]
    Charset {
        /// Field name
        field: &'static str,
        /// Position (zero-based)
        position: usize,
        /// The byte at that position
        found: char,
    },
}

/// Full account: 4-character alphanumeric fund code (case-sensitive) + 7-digit account number.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FullAccount {
    /// Fund code, 4 ASCII alphanumeric characters
    pub fund: [u8; FUND_LEN],
    /// Account number, 7 ASCII digits
    pub account: [u8; ACCOUNT_LEN],
}

fn check_fund(b: &[u8]) -> Result<(), AccountIdError> {
    if b.len() != FUND_LEN {
        return Err(AccountIdError::Length {
            field: "fund",
            expected: FUND_LEN,
            actual: b.len(),
        });
    }
    if let Some((i, &c)) = b.iter().enumerate().find(|(_, c)| !c.is_ascii_alphanumeric()) {
        return Err(AccountIdError::Charset {
            field: "fund",
            position: i,
            found: c as char,
        });
    }
    Ok(())
}

fn check_account(a: &[u8]) -> Result<(), AccountIdError> {
    if a.len() != ACCOUNT_LEN {
        return Err(AccountIdError::Length {
            field: "account",
            expected: ACCOUNT_LEN,
            actual: a.len(),
        });
    }
    if let Some((i, &c)) = a.iter().enumerate().find(|(_, c)| !c.is_ascii_digit()) {
        return Err(AccountIdError::Charset {
            field: "account",
            position: i,
            found: c as char,
        });
    }
    Ok(())
}

impl FullAccount {
    /// Constructs and validates from fund and account byte slices.
    pub fn new(fund: &[u8], account: &[u8]) -> Result<Self, AccountIdError> {
        check_fund(fund)?;
        check_account(account)?;
        let mut b = [0u8; FUND_LEN];
        let mut a = [0u8; ACCOUNT_LEN];
        b.copy_from_slice(fund);
        a.copy_from_slice(account);
        Ok(Self { fund: b, account: a })
    }

    /// Constructs an account ID from a fund code and account string.
    pub fn from_parts(fund: &str, account: &str) -> Result<Self, AccountIdError> {
        Self::new(fund.as_bytes(), account.as_bytes())
    }

    /// Constructs an account ID from a fund code and numeric account, zero-padded to seven digits.
    pub fn from_fund_number(fund: &str, account: u32) -> Result<Self, AccountIdError> {
        if account > 9_999_999 {
            return Err(AccountIdError::Length {
                field: "account",
                expected: ACCOUNT_LEN,
                actual: account.to_string().len(),
            });
        }
        Self::from_parts(fund, &format!("{account:07}"))
    }

    /// Decodes an 11-byte wire field shared by the K4 envelope, Ver=11 header, and client frame.
    pub fn from_wire(bytes: &[u8]) -> Result<Self, AccountIdError> {
        if bytes.len() != FULL_ACCOUNT_LEN {
            return Err(AccountIdError::Length {
                field: "full_account",
                expected: FULL_ACCOUNT_LEN,
                actual: bytes.len(),
            });
        }
        Self::new(&bytes[..FUND_LEN], &bytes[FUND_LEN..])
    }

    /// Encodes an 11-byte wire field.
    pub fn to_wire(&self) -> [u8; FULL_ACCOUNT_LEN] {
        let mut out = [0u8; FULL_ACCOUNT_LEN];
        out[..FUND_LEN].copy_from_slice(&self.fund);
        out[FUND_LEN..].copy_from_slice(&self.account);
        out
    }

    /// Fund code as a string.
    pub fn fund_str(&self) -> &str {
        // Construction already validated ASCII, so conversion cannot fail.
        std::str::from_utf8(&self.fund).unwrap_or("")
    }

    /// Seven-digit account string, including leading zeros.
    pub fn account_str(&self) -> &str {
        std::str::from_utf8(&self.account).unwrap_or("")
    }

    /// Numeric account value.
    pub fn account_number(&self) -> u32 {
        self.account.iter().fold(0u32, |acc, d| acc * 10 + u32::from(d - b'0'))
    }

    /// Packs into a u64: the upper 32 bits hold the four-byte fund code and the lower
    /// 32 bits hold the numeric account, matching [`AccountKey::to_u64`].
    pub fn pack_u64(&self) -> u64 {
        (u64::from(u32::from_be_bytes(self.fund)) << 32) | u64::from(self.account_number())
    }
}

impl fmt::Display for FullAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.fund_str())?;
        f.write_str(self.account_str())
    }
}

impl fmt::Debug for FullAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FullAccount({}{})", self.fund_str(), self.account_str())
    }
}

impl FromStr for FullAccount {
    type Err = AccountIdError;

    /// Parses an 11-character string such as `A0010000001`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_wire(s.as_bytes())
    }
}

impl Serialize for FullAccount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for FullAccount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl From<FullAccount> for AccountKey {
    fn from(fa: FullAccount) -> Self {
        AccountKey::new(fa.fund_str(), fa.account_str())
    }
}

impl From<&FullAccount> for AccountKey {
    fn from(fa: &FullAccount) -> Self {
        AccountKey::new(fa.fund_str(), fa.account_str())
    }
}

impl TryFrom<&AccountKey> for FullAccount {
    type Error = AccountIdError;

    fn try_from(key: &AccountKey) -> Result<Self, Self::Error> {
        FullAccount::from_parts(&key.fund_code, &key.account_id)
    }
}

impl TryFrom<AccountKey> for FullAccount {
    type Error = AccountIdError;

    fn try_from(key: AccountKey) -> Result<Self, Self::Error> {
        FullAccount::try_from(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_displays_eleven_chars() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        assert_eq!(fa.fund, *b"A001");
        assert_eq!(fa.account, *b"0000001");
        assert_eq!(fa.to_string(), "A0010000001");
        assert_eq!(fa.account_number(), 1);
        assert_eq!(format!("{fa:?}"), "FullAccount(A0010000001)");
    }

    #[test]
    fn rejects_bad_lengths() {
        assert!(matches!(
            "A001000001".parse::<FullAccount>(),
            Err(AccountIdError::Length {
                field: "full_account",
                expected: 11,
                actual: 10
            })
        ));
        assert!(matches!(
            FullAccount::from_parts("A01", "0000001"),
            Err(AccountIdError::Length { field: "fund", .. })
        ));
        assert!(matches!(
            FullAccount::from_parts("A001", "000001"),
            Err(AccountIdError::Length { field: "account", .. })
        ));
    }

    #[test]
    fn rejects_bad_charset() {
        assert!(matches!(
            FullAccount::from_parts("A-01", "0000001"),
            Err(AccountIdError::Charset {
                field: "fund",
                position: 1,
                found: '-'
            })
        ));
        assert!(matches!(
            FullAccount::from_parts("A001", "00000X1"),
            Err(AccountIdError::Charset {
                field: "account",
                position: 5,
                found: 'X'
            })
        ));
        assert!("A001 000001".parse::<FullAccount>().is_err());
    }

    #[test]
    fn wire_round_trip() {
        let fa = FullAccount::from_fund_number("B9Z1", 1234567).unwrap();
        let wire = fa.to_wire();
        assert_eq!(&wire, b"B9Z11234567");
        assert_eq!(FullAccount::from_wire(&wire).unwrap(), fa);
        assert!(FullAccount::from_fund_number("A001", 10_000_000).is_err());
    }

    #[test]
    fn account_key_round_trip_and_pack_agree() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let key: AccountKey = fa.into();
        assert_eq!(key.fund_code, "A001");
        assert_eq!(key.account_id, "0000001");
        assert_eq!(key.to_u64(), fa.pack_u64());
        assert_eq!(FullAccount::try_from(&key).unwrap(), fa);
        let bad = AccountKey::new("A001", "1");
        assert!(FullAccount::try_from(&bad).is_err());
    }

    #[test]
    fn serde_uses_string_form() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let json = serde_json::to_string(&fa).unwrap();
        assert_eq!(json, "\"A0010000001\"");
        let back: FullAccount = serde_json::from_str(&json).unwrap();
        assert_eq!(back, fa);
        assert!(serde_json::from_str::<FullAccount>("\"bad\"").is_err());
    }
}
