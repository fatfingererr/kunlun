//! Account key `AccountKey`: the shard mapping table, order cache, and risk management all use
//! it to identify accounts.
//!
//! The fields are the fund and account in string form, convenient for dropping directly into
//! logs and JSON; on the wire and hot paths where a fixed length is needed, use
//! [`crate::account_id::FullAccount`] instead. The two are interconvertible.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Unique account identifier key (4-char fund code + 7-digit account).
#[derive(Debug, Clone, Hash, Eq, PartialEq, Serialize, Deserialize)]
pub struct AccountKey {
    /// Fund code (4 alphanumeric characters, e.g. `A001`)
    pub fund_code: String,
    /// Account (7 digits, e.g. `0000001`)
    pub account_id: String,
}

impl AccountKey {
    /// Builds from fund and account strings (no format validation; convert to `FullAccount`
    /// first when validation is needed).
    pub fn new(fund_code: &str, account_id: &str) -> Self {
        Self {
            fund_code: fund_code.to_string(),
            account_id: account_id.to_string(),
        }
    }

    /// Builds from a fund code and a numeric account, zero-padding the account to 7 digits.
    ///
    /// A numeric account has already lost its leading zeros; the shard mapping table, order
    /// cache, and logs all use the 7-digit string form, so building an account key from a
    /// number must go through here — otherwise accounts below 1,000,000 would not match.
    pub fn from_fund_number(fund_code: &str, account: u32) -> Self {
        Self::new(fund_code, &format!("{:07}", account))
    }

    /// Parses a string in `fund,account` form (used by config files and list files).
    pub fn from_csv(s: &str) -> anyhow::Result<Self> {
        let parts: Vec<&str> = s.trim().split(',').collect();
        if parts.len() != 2 {
            anyhow::bail!(
                "invalid AccountKey format, expected 'fund_code,account_id', got: '{}'",
                s
            );
        }
        let fund_code = parts[0].trim();
        let account_id = parts[1].trim();
        if fund_code.len() != 4 {
            anyhow::bail!("fund_code length must be 4, got: '{}'", fund_code);
        }
        if !fund_code.chars().all(|c| c.is_ascii_alphanumeric()) {
            anyhow::bail!("fund_code must be alphanumeric, got: '{}'", fund_code);
        }
        Ok(Self::new(fund_code, account_id))
    }

    /// Account as a number.
    pub fn account_as_u32(&self) -> anyhow::Result<u32> {
        Ok(self.account_id.parse::<u32>()?)
    }

    /// 11-char combined string (e.g. `A0010000001`).
    pub fn to_full_account(&self) -> String {
        format!("{}{}", self.fund_code, self.account_id)
    }

    /// Packs into a u64: the high 32 bits hold the 4 fund bytes, the low 32 bits hold the
    /// account number.
    ///
    /// Example: `A001` + 1 -> `0x41303031_00000001`.
    pub fn to_u64(&self) -> u64 {
        Self::pack_u64(self.fund_code.as_bytes(), self.account_id.parse::<u32>().unwrap_or(0))
    }

    /// Restores from the result of [`Self::to_u64`]; the account is zero-padded to 7 digits.
    pub fn from_u64(v: u64) -> Self {
        let hi = (v >> 32) as u32;
        let lo = (v & 0xffff_ffff) as u32;
        let fund_code = String::from_utf8_lossy(&hi.to_be_bytes()).to_string();
        Self::from_fund_number(&fund_code, lo)
    }

    /// Builds the u64 directly from fund bytes and a numeric account, without constructing an
    /// `AccountKey`.
    #[inline]
    pub fn pack_u64(fund_code: &[u8], account: u32) -> u64 {
        let hi: u32 = if fund_code.len() >= 4 {
            u32::from_be_bytes([fund_code[0], fund_code[1], fund_code[2], fund_code[3]])
        } else {
            0
        };
        ((hi as u64) << 32) | (account as u64)
    }

    /// Parses an 11-char string; the first 4 chars are the fund, the rest is the account.
    /// Returns `None` if shorter than 5 chars.
    pub fn from_full_str(s: &str) -> Option<Self> {
        if s.len() >= 5 && s.is_char_boundary(4) {
            Some(Self::new(&s[..4], &s[4..]))
        } else {
            None
        }
    }

    /// Computes the u64 directly from an 11-char string (without constructing an `AccountKey`).
    #[inline]
    pub fn full_account_u64(full_account_str: &str) -> u64 {
        let bytes = full_account_str.as_bytes();
        let lo: u32 = if bytes.len() > 4 {
            full_account_str
                .get(4..)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0)
        } else {
            0
        };
        Self::pack_u64(bytes, lo)
    }

    /// Splits an 11-char string into `(fund, account)`.
    #[inline]
    pub fn split_full_account(full_account_str: &str) -> (&str, &str) {
        if full_account_str.len() >= 4 && full_account_str.is_char_boundary(4) {
            (&full_account_str[..4], &full_account_str[4..])
        } else {
            (full_account_str, "")
        }
    }
}

impl fmt::Display for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}{}", self.fund_code, self.account_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_and_display() {
        let key = AccountKey::new("A001", "0000001");
        assert_eq!(key.to_string(), "A0010000001");
        assert_eq!(key.to_full_account(), "A0010000001");
        assert_eq!(key.account_as_u32().unwrap(), 1);
    }

    #[test]
    fn from_fund_number_pads_to_seven_digits() {
        let key = AccountKey::from_fund_number("A001", 42);
        assert_eq!(key.account_id, "0000042");
        assert_eq!(key, AccountKey::new("A001", "0000042"));
    }

    #[test]
    fn csv_parsing() {
        assert_eq!(
            AccountKey::from_csv("A001,0000001").unwrap(),
            AccountKey::new("A001", "0000001")
        );
        assert!(AccountKey::from_csv("A001").is_err());
        assert!(AccountKey::from_csv("A01,0000001").is_err());
        assert!(AccountKey::from_csv("A-01,0000001").is_err());
    }

    #[test]
    fn u64_round_trip() {
        let key = AccountKey::new("B9Z1", "1234567");
        let v = key.to_u64();
        assert_eq!(v >> 32, u32::from_be_bytes(*b"B9Z1") as u64);
        assert_eq!(AccountKey::from_u64(v), key);
        assert_eq!(AccountKey::full_account_u64("B9Z11234567"), v);
    }

    #[test]
    fn full_string_helpers() {
        assert_eq!(
            AccountKey::from_full_str("A0010000001"),
            Some(AccountKey::new("A001", "0000001"))
        );
        assert_eq!(AccountKey::from_full_str("A00"), None);
        assert_eq!(AccountKey::split_full_account("A0010000001"), ("A001", "0000001"));
        assert_eq!(AccountKey::split_full_account("A0"), ("A0", ""));
    }

    #[test]
    fn serde_round_trip() {
        let key = AccountKey::new("A001", "0000001");
        let json = serde_json::to_string(&key).unwrap();
        let back: AccountKey = serde_json::from_str(&json).unwrap();
        assert_eq!(back, key);
    }
}
