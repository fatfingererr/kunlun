//! Shared wire codec utilities: big-endian reads and writes, length-prefixed strings,
//! common fields, and error types.
//!
//! All Kunlun binary protocols follow these conventions:
//! - Integers are big-endian.
//! - Variable-length strings have a `u8` or `u16` length prefix and UTF-8 content;
//!   identifier fields are restricted to ASCII.
//! - Account IDs are 11 bytes (four-byte fund plus seven-digit account);
//!   fields allowing "no account" encode it as eleven `0x00` bytes.
//! - Prices use an `i64` mantissa plus a `u8` scale.

use crate::account_id::{AccountIdError, FullAccount, FULL_ACCOUNT_LEN};
use crate::error::RejectCode;
use crate::market::{Price, MAX_SCALE};

/// Maximum ClOrdID length accepted in ClOrdID fields (server-assigned ClOrdIDs are 12 characters).
pub const MAX_CLIENT_ORDER_ID_LEN: usize = 20;
/// Maximum instrument symbol length.
pub const MAX_SYMBOL_LEN: usize = 16;
/// Maximum short-string length with a `u8` prefix.
pub const MAX_SHORT_STR: usize = u8::MAX as usize;
/// Maximum long-string length with a `u16` prefix.
pub const MAX_LONG_STR: usize = u16::MAX as usize;
/// Encoded size of an optional price ([`WriteExt::put_opt_price`]).
pub const OPT_PRICE_LEN: usize = 10;

/// Wire codec error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    /// Insufficient data.
    #[error("truncated: need {need} bytes, {have} remaining")]
    Truncated {
        /// Required byte count.
        need: usize,
        /// Remaining byte count.
        have: usize,
    },
    /// Unexpected trailing data.
    #[error("{0} trailing bytes after message")]
    TrailingBytes(usize),
    /// Unknown message type.
    #[error("unknown message type 0x{0:02X}")]
    UnknownType(u8),
    /// Invalid field value.
    #[error("invalid field {field}: {reason}")]
    InvalidField {
        /// Field name.
        field: &'static str,
        /// Reason.
        reason: String,
    },
    /// Field length exceeds the limit.
    #[error("field {field} length {actual} exceeds limit {max}")]
    TooLong {
        /// Field name.
        field: &'static str,
        /// Limit.
        max: usize,
        /// Actual length.
        actual: usize,
    },
    /// Frame length is zero or exceeds the limit.
    #[error("invalid frame length {0}")]
    FrameLength(usize),
    /// Invalid account ID format.
    #[error("invalid account: {0}")]
    Account(#[from] AccountIdError),
}

impl WireError {
    /// Rejection code returned to the client.
    pub fn reject_code(&self) -> RejectCode {
        match self {
            WireError::UnknownType(_) => RejectCode::UnsupportedMessage,
            WireError::Account(_) => RejectCode::InvalidAccount,
            _ => RejectCode::InvalidField,
        }
    }

    pub(crate) fn invalid(field: &'static str, reason: impl Into<String>) -> Self {
        WireError::InvalidField {
            field,
            reason: reason.into(),
        }
    }
}

/// Cursor for sequentially reading big-endian fields.
#[derive(Debug)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// Begins reading at the start.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Remaining byte count.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Reads `n` bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        if self.remaining() < n {
            return Err(WireError::Truncated {
                need: n,
                have: self.remaining(),
            });
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// Reads all remaining bytes.
    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.buf[self.pos..];
        self.pos = self.buf.len();
        out
    }

    /// Reads a fixed-size array.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    /// Reads a `u8`.
    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.bytes(1)?[0])
    }

    /// Reads a `u16`.
    pub fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    /// Reads a `u32`.
    pub fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    /// Reads a `u64`.
    pub fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// Reads an `i64`.
    pub fn i64(&mut self) -> Result<i64, WireError> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    /// Reads a UTF-8 string with a `u8` length prefix.
    pub fn str_u8(&mut self, field: &'static str) -> Result<String, WireError> {
        let len = self.u8()? as usize;
        let raw = self.bytes(len)?;
        String::from_utf8(raw.to_vec()).map_err(|_| WireError::invalid(field, "not valid UTF-8"))
    }

    /// Reads a UTF-8 string with a `u16` length prefix.
    pub fn str_u16(&mut self, field: &'static str) -> Result<String, WireError> {
        let len = self.u16()? as usize;
        let raw = self.bytes(len)?;
        String::from_utf8(raw.to_vec()).map_err(|_| WireError::invalid(field, "not valid UTF-8"))
    }

    /// Reads a required 11-byte account ID.
    pub fn full_account(&mut self) -> Result<FullAccount, WireError> {
        Ok(FullAccount::from_wire(self.bytes(FULL_ACCOUNT_LEN)?)?)
    }

    /// Reads an 11-byte account ID, returning `None` for eleven `0x00` bytes.
    pub fn opt_full_account(&mut self) -> Result<Option<FullAccount>, WireError> {
        let raw = self.bytes(FULL_ACCOUNT_LEN)?;
        if raw.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        Ok(Some(FullAccount::from_wire(raw)?))
    }

    /// Reads a price (`i64` plus `u8`).
    pub fn price(&mut self, field: &'static str) -> Result<Price, WireError> {
        let mantissa = self.i64()?;
        let scale = self.u8()?;
        Price::new(mantissa, scale)
            .ok_or_else(|| WireError::invalid(field, format!("scale {scale} exceeds limit {MAX_SCALE}")))
    }

    /// Reads an optional price written by [`WriteExt::put_opt_price`]; a presence flag other
    /// than 0 or 1 is invalid.
    pub fn opt_price(&mut self, field: &'static str) -> Result<Option<Price>, WireError> {
        let present = self.u8()?;
        let p = self.price(field)?;
        match present {
            0 => Ok(None),
            1 => Ok(Some(p)),
            other => Err(WireError::invalid(
                field,
                format!("presence flag {other} is not 0 or 1"),
            )),
        }
    }

    /// Reads a ClOrdID field (`u8` prefix, 1–20 printable ASCII characters).
    pub fn client_order_id(&mut self, field: &'static str) -> Result<String, WireError> {
        let s = self.str_u8(field)?;
        validate_client_order_id(field, &s)?;
        Ok(s)
    }

    /// Reads an instrument symbol (`u8` prefix, 1–16 printable ASCII characters).
    pub fn symbol(&mut self) -> Result<String, WireError> {
        let s = self.str_u8("symbol")?;
        validate_symbol(&s)?;
        Ok(s)
    }

    /// Verifies that no trailing data remains.
    pub fn finish(&self) -> Result<(), WireError> {
        match self.remaining() {
            0 => Ok(()),
            n => Err(WireError::TrailingBytes(n)),
        }
    }
}

/// Helpers for appending big-endian fields directly to `Vec<u8>`.
pub trait WriteExt {
    /// Writes a `u8`.
    fn put_u8(&mut self, v: u8);
    /// Writes a `u16`.
    fn put_u16(&mut self, v: u16);
    /// Writes a `u32`.
    fn put_u32(&mut self, v: u32);
    /// Writes a `u64`.
    fn put_u64(&mut self, v: u64);
    /// Writes an `i64`.
    fn put_i64(&mut self, v: i64);
    /// Writes a string with a `u8` length prefix.
    fn put_str_u8(&mut self, field: &'static str, s: &str) -> Result<(), WireError>;
    /// Writes a string with a `u16` length prefix.
    fn put_str_u16(&mut self, field: &'static str, s: &str) -> Result<(), WireError>;
    /// Writes an 11-byte account ID.
    fn put_full_account(&mut self, fa: &FullAccount);
    /// Writes an 11-byte account ID, encoding `None` as eleven `0x00` bytes.
    fn put_opt_full_account(&mut self, fa: Option<&FullAccount>);
    /// Writes a price.
    fn put_price(&mut self, p: &Price);
    /// Writes an optional price in [`OPT_PRICE_LEN`] bytes: `[u8 present][i64 mantissa][u8 scale]`,
    /// all zero when absent.
    fn put_opt_price(&mut self, p: Option<Price>);
}

impl WriteExt for Vec<u8> {
    fn put_u8(&mut self, v: u8) {
        self.push(v);
    }

    fn put_u16(&mut self, v: u16) {
        self.extend_from_slice(&v.to_be_bytes());
    }

    fn put_u32(&mut self, v: u32) {
        self.extend_from_slice(&v.to_be_bytes());
    }

    fn put_u64(&mut self, v: u64) {
        self.extend_from_slice(&v.to_be_bytes());
    }

    fn put_i64(&mut self, v: i64) {
        self.extend_from_slice(&v.to_be_bytes());
    }

    fn put_str_u8(&mut self, field: &'static str, s: &str) -> Result<(), WireError> {
        if s.len() > MAX_SHORT_STR {
            return Err(WireError::TooLong {
                field,
                max: MAX_SHORT_STR,
                actual: s.len(),
            });
        }
        self.push(s.len() as u8);
        self.extend_from_slice(s.as_bytes());
        Ok(())
    }

    fn put_str_u16(&mut self, field: &'static str, s: &str) -> Result<(), WireError> {
        if s.len() > MAX_LONG_STR {
            return Err(WireError::TooLong {
                field,
                max: MAX_LONG_STR,
                actual: s.len(),
            });
        }
        self.put_u16(s.len() as u16);
        self.extend_from_slice(s.as_bytes());
        Ok(())
    }

    fn put_full_account(&mut self, fa: &FullAccount) {
        self.extend_from_slice(&fa.to_wire());
    }

    fn put_opt_full_account(&mut self, fa: Option<&FullAccount>) {
        match fa {
            Some(fa) => self.put_full_account(fa),
            None => self.extend_from_slice(&[0u8; FULL_ACCOUNT_LEN]),
        }
    }

    fn put_price(&mut self, p: &Price) {
        self.put_i64(p.mantissa);
        self.put_u8(p.scale);
    }

    fn put_opt_price(&mut self, p: Option<Price>) {
        match p {
            Some(p) => {
                self.put_u8(1);
                self.put_price(&p);
            }
            None => self.extend_from_slice(&[0u8; OPT_PRICE_LEN]),
        }
    }
}

fn is_id_char(c: char) -> bool {
    c.is_ascii_graphic() && c != '=' && c != '|'
}

/// Validates a ClOrdID field: 1–20 printable ASCII characters excluding `=` and `|`.
pub fn validate_client_order_id(field: &'static str, s: &str) -> Result<(), WireError> {
    if s.is_empty() {
        return Err(WireError::invalid(field, "must not be empty"));
    }
    if s.len() > MAX_CLIENT_ORDER_ID_LEN {
        return Err(WireError::TooLong {
            field,
            max: MAX_CLIENT_ORDER_ID_LEN,
            actual: s.len(),
        });
    }
    if !s.chars().all(is_id_char) {
        return Err(WireError::invalid(
            field,
            "only printable ASCII without '=' or '|' is allowed",
        ));
    }
    Ok(())
}

/// Validates an instrument symbol: 1–16 printable ASCII characters excluding `=` and `|`.
pub fn validate_symbol(s: &str) -> Result<(), WireError> {
    if s.is_empty() {
        return Err(WireError::invalid("symbol", "must not be empty"));
    }
    if s.len() > MAX_SYMBOL_LEN {
        return Err(WireError::TooLong {
            field: "symbol",
            max: MAX_SYMBOL_LEN,
            actual: s.len(),
        });
    }
    if !s.chars().all(is_id_char) {
        return Err(WireError::invalid(
            "symbol",
            "only printable ASCII without '=' or '|' is allowed",
        ));
    }
    Ok(())
}

/// Order replace details: either a new price or a new quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplaceChange {
    /// Change price.
    Price(Price),
    /// Change quantity (new total order quantity).
    Qty(u64),
}

impl ReplaceChange {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            ReplaceChange::Price(p) => {
                out.put_u8(1);
                out.put_price(p);
            }
            ReplaceChange::Qty(q) => {
                out.put_u8(2);
                out.put_u64(*q);
            }
        }
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        match r.u8()? {
            1 => {
                let p = r.price("new_price")?;
                if !p.is_positive() {
                    return Err(WireError::invalid("new_price", "must be greater than 0"));
                }
                Ok(ReplaceChange::Price(p))
            }
            2 => {
                let q = r.u64()?;
                if q == 0 {
                    return Err(WireError::invalid("new_qty", "must be greater than 0"));
                }
                Ok(ReplaceChange::Qty(q))
            }
            other => Err(WireError::invalid(
                "replace_change",
                format!("unknown replace change kind {other}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_reports_truncation_and_trailing() {
        let mut r = Reader::new(&[0, 1, 2]);
        assert_eq!(r.u16().unwrap(), 1);
        assert_eq!(r.u16(), Err(WireError::Truncated { need: 2, have: 1 }));
        assert_eq!(r.finish(), Err(WireError::TrailingBytes(1)));
        assert_eq!(r.u8().unwrap(), 2);
        assert!(r.finish().is_ok());
    }

    #[test]
    fn strings_round_trip_with_prefixes() {
        let mut out = Vec::new();
        out.put_str_u8("a", "EURUSD").unwrap();
        out.put_str_u16("b", "café").unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(r.str_u8("a").unwrap(), "EURUSD");
        assert_eq!(r.str_u16("b").unwrap(), "café");
        assert!(out.clone().put_str_u8("a", &"x".repeat(256)).is_err());
    }

    #[test]
    fn optional_account_uses_zero_bytes() {
        let mut out = Vec::new();
        out.put_opt_full_account(None);
        let fa: FullAccount = "A0010000001".parse().unwrap();
        out.put_opt_full_account(Some(&fa));
        let mut r = Reader::new(&out);
        assert_eq!(r.opt_full_account().unwrap(), None);
        assert_eq!(r.opt_full_account().unwrap(), Some(fa));
    }

    #[test]
    fn optional_price_is_ten_bytes_and_zero_when_absent() {
        let p = Price::new(170_065, 2).unwrap();
        let mut out = Vec::new();
        out.put_opt_price(None);
        out.put_opt_price(Some(p));
        assert_eq!(out.len(), 2 * OPT_PRICE_LEN);
        assert_eq!(&out[..OPT_PRICE_LEN], &[0u8; OPT_PRICE_LEN]);
        assert_eq!(&out[OPT_PRICE_LEN..], &[1, 0, 0, 0, 0, 0, 2, 0x98, 0x51, 2]);
        let mut r = Reader::new(&out);
        assert_eq!(r.opt_price("p").unwrap(), None);
        assert_eq!(r.opt_price("p").unwrap(), Some(p));
        out[OPT_PRICE_LEN] = 2;
        let mut r = Reader::new(&out[OPT_PRICE_LEN..]);
        assert!(matches!(
            r.opt_price("p"),
            Err(WireError::InvalidField { field: "p", .. })
        ));
    }

    #[test]
    fn id_validation() {
        assert!(validate_client_order_id("c", "Nrcrr9idbTdz").is_ok());
        assert!(validate_client_order_id("c", "CL-1").is_ok());
        assert!(validate_client_order_id("c", "").is_err());
        assert!(validate_client_order_id("c", &"x".repeat(21)).is_err());
        assert!(validate_client_order_id("c", "a|b").is_err());
        assert!(validate_symbol("600519").is_ok());
        assert!(validate_symbol(&"X".repeat(17)).is_err());
        assert!(validate_symbol("EUR USD").is_err());
    }

    #[test]
    fn replace_change_round_trip() {
        for c in [
            ReplaceChange::Price(Price::new(108350, 5).unwrap()),
            ReplaceChange::Qty(200),
        ] {
            let mut out = Vec::new();
            c.encode(&mut out);
            assert_eq!(ReplaceChange::decode(&mut Reader::new(&out)).unwrap(), c);
        }
        let mut zero = Vec::new();
        ReplaceChange::Qty(0).encode(&mut zero);
        assert!(ReplaceChange::decode(&mut Reader::new(&zero)).is_err());
    }

    #[test]
    fn reject_code_mapping() {
        assert_eq!(WireError::UnknownType(9).reject_code(), RejectCode::UnsupportedMessage);
        assert_eq!(WireError::TrailingBytes(1).reject_code(), RejectCode::InvalidField);
    }
}
