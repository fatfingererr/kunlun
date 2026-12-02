//! Ver=11: a FIX report frame carrying the report sequence number and the account header.
//!
//! reply wraps a validated FIX report as Ver=11 and sends it to dispatch (K6b); dispatch
//! forwards it unchanged to account (K4 uplink `ReplyForward`). The header carries
//! reply_seq and the account, so downstream can route by account without parsing FIX.
//!
//! All integers are big-endian; the frame itself has no length prefix — the outer
//! envelope provides it.
//!
//! ```text
//! +-----+-------------+--------------+-------------+-----------+
//! | ver | reply_seq   | fund_code  | account     | fix_data  |
//! | 1B  | 6B u48 BE   | 4B ASCII     | 7B ASCII    | N bytes   |
//! | =11 | report seq  | fund       | account     | raw FIX   |
//! +-----+-------------+--------------+-------------+-----------+
//! ```
//!
//! The header is a fixed 18 bytes; the FIX payload is left untouched (checksum and
//! BodyLength are not recomputed).

use anyhow::{anyhow, Result};

use crate::account_id::FullAccount;

/// Ver=11 version number.
pub const VERSION: u8 = 11;

/// Ver=11 header size: 1B ver + 6B reply_seq + 4B fund + 7B account = 18 bytes.
pub const HEADER_SIZE: usize = 1 + 6 + 4 + 7;

/// Offset and length of the reply_seq field.
pub const REPLY_SEQ_OFFSET: usize = 1;
pub const REPLY_SEQ_LEN: usize = 6;

/// Offset and length of the fund code field.
pub const FUND_OFFSET: usize = REPLY_SEQ_OFFSET + REPLY_SEQ_LEN; // 7
pub const FUND_LEN: usize = 4;

/// Offset and length of the account field.
pub const ACCOUNT_OFFSET: usize = FUND_OFFSET + FUND_LEN; // 11
pub const ACCOUNT_LEN: usize = 7;

/// Maximum reply_seq value (u48 upper bound = 2^48 - 1 = 281474976710655).
pub const MAX_REPLY_SEQ: u64 = 0xFFFF_FFFF_FFFF;

/// Convert a reply_seq (u64) to a 6-byte big-endian array (taking the low 48 bits).
pub fn reply_seq_to_bytes(reply_seq: u64) -> [u8; 6] {
    let masked = reply_seq & MAX_REPLY_SEQ;
    let be = masked.to_be_bytes();
    [be[2], be[3], be[4], be[5], be[6], be[7]]
}

/// Convert a 6-byte big-endian array to a reply_seq (u64).
pub fn reply_seq_from_bytes(bytes: &[u8]) -> u64 {
    debug_assert!(bytes.len() >= 6, "reply_seq_from_bytes requires at least 6 bytes");
    u64::from_be_bytes([0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]])
}

/// Build a Ver=11 frame (without length prefix).
///
/// # Parameters
/// - `reply_seq`: report sequence number (u48 range)
/// - `fund_code`: fund code (4 bytes ASCII)
/// - `account`: account number (7 bytes ASCII, left-padded with '0')
/// - `fix_data`: raw FIX bytes (left untouched)
pub fn build_frame(reply_seq: u64, fund_code: &[u8; 4], account: &[u8; 7], fix_data: &[u8]) -> Vec<u8> {
    debug_assert!(
        reply_seq <= MAX_REPLY_SEQ,
        "reply_seq ({}) exceeds the u48 upper bound ({})",
        reply_seq,
        MAX_REPLY_SEQ
    );

    let seq_bytes = reply_seq_to_bytes(reply_seq);

    let mut frame = Vec::with_capacity(HEADER_SIZE + fix_data.len());
    frame.push(VERSION);
    frame.extend_from_slice(&seq_bytes);
    frame.extend_from_slice(fund_code);
    frame.extend_from_slice(account);
    frame.extend_from_slice(fix_data);
    frame
}

/// Parse a Ver=11 frame (without length prefix).
///
/// # Returns
/// The result of [`parse_frame`]: `(reply_seq, fund_code, account, fix_data)`.
pub type ParsedFrame = (u64, [u8; 4], [u8; 7], Vec<u8>);

pub fn parse_frame(frame: &[u8]) -> Result<ParsedFrame> {
    if frame.len() < HEADER_SIZE {
        return Err(anyhow!(
            "Ver=11 frame too short: expected at least {} bytes, got {}",
            HEADER_SIZE,
            frame.len()
        ));
    }

    let ver = frame[0];
    if ver != VERSION {
        return Err(anyhow!(
            "Invalid Ver=11 version byte: expected {}, got {}",
            VERSION,
            ver
        ));
    }

    let reply_seq = reply_seq_from_bytes(&frame[REPLY_SEQ_OFFSET..REPLY_SEQ_OFFSET + REPLY_SEQ_LEN]);

    let mut fund_code = [0u8; 4];
    fund_code.copy_from_slice(&frame[FUND_OFFSET..FUND_OFFSET + FUND_LEN]);

    let mut account = [0u8; 7];
    account.copy_from_slice(&frame[ACCOUNT_OFFSET..ACCOUNT_OFFSET + ACCOUNT_LEN]);

    let fix_data = frame[HEADER_SIZE..].to_vec();

    Ok((reply_seq, fund_code, account, fix_data))
}

/// Build a Ver=11 frame from a [`FullAccount`].
pub fn build_for(reply_seq: u64, full_account: &FullAccount, fix_data: &[u8]) -> Vec<u8> {
    build_frame(reply_seq, &full_account.fund, &full_account.account, fix_data)
}

/// Parse a Ver=11 frame and validate the account format; the returned FIX payload borrows
/// from the original frame without copying.
pub fn parse_full(frame: &[u8]) -> Result<(u64, FullAccount, &[u8])> {
    if frame.len() < HEADER_SIZE {
        return Err(anyhow!(
            "Ver=11 frame too short: expected at least {} bytes, got {}",
            HEADER_SIZE,
            frame.len()
        ));
    }
    if frame[0] != VERSION {
        return Err(anyhow!(
            "Invalid Ver=11 version byte: expected {}, got {}",
            VERSION,
            frame[0]
        ));
    }
    let reply_seq = reply_seq_from_bytes(&frame[REPLY_SEQ_OFFSET..REPLY_SEQ_OFFSET + REPLY_SEQ_LEN]);
    let fa = FullAccount::new(
        &frame[FUND_OFFSET..FUND_OFFSET + FUND_LEN],
        &frame[ACCOUNT_OFFSET..ACCOUNT_OFFSET + ACCOUNT_LEN],
    )
    .map_err(|e| anyhow!("Ver=11 invalid account format: {e}"))?;
    Ok((reply_seq, fa, &frame[HEADER_SIZE..]))
}

/// Strip the 18-byte header and return the FIX payload; returns `None` if the frame is
/// too short or the version does not match.
pub fn strip_header(frame: &[u8]) -> Option<&[u8]> {
    if frame.len() >= HEADER_SIZE && frame[0] == VERSION {
        Some(&frame[HEADER_SIZE..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_size_is_18() {
        assert_eq!(HEADER_SIZE, 18);
    }

    #[test]
    fn offsets_are_consistent() {
        assert_eq!(REPLY_SEQ_OFFSET, 1);
        assert_eq!(FUND_OFFSET, 7);
        assert_eq!(ACCOUNT_OFFSET, 11);
    }

    #[test]
    fn reply_seq_bytes_roundtrip() {
        for seq in [0u64, 1, 42, 0xFFFF, 0xFFFFFFFF, MAX_REPLY_SEQ] {
            let bytes = reply_seq_to_bytes(seq);
            assert_eq!(reply_seq_from_bytes(&bytes), seq);
        }
    }

    #[test]
    fn roundtrip_basic() {
        let fix_data = b"8=FIX.4.4\x019=77\x0135=8\x0110=109\x01";
        let frame = build_frame(42, b"A001", b"0000005", fix_data);
        assert_eq!(frame[0], VERSION);
        assert_eq!(frame.len(), HEADER_SIZE + fix_data.len());

        let (seq, fund, account, fix) = parse_frame(&frame).unwrap();
        assert_eq!(seq, 42);
        assert_eq!(&fund, b"A001");
        assert_eq!(&account, b"0000005");
        assert_eq!(fix, fix_data);
    }

    #[test]
    fn roundtrip_alphanumeric_fund() {
        let fix_data = b"anything";
        let frame = build_frame(1, b"B9Z1", b"9999999", fix_data);
        let (_, fund, account, _) = parse_frame(&frame).unwrap();
        assert_eq!(&fund, b"B9Z1");
        assert_eq!(&account, b"9999999");
    }

    #[test]
    fn parse_wrong_version_errors() {
        let mut frame = build_frame(1, b"A001", b"0000005", b"x");
        frame[0] = 99;
        assert!(parse_frame(&frame).is_err());
    }

    #[test]
    fn parse_too_short_errors() {
        let short = vec![11u8; 5];
        assert!(parse_frame(&short).is_err());
    }

    #[test]
    fn empty_fix_data_ok() {
        let frame = build_frame(7, b"A001", b"0000005", b"");
        assert_eq!(frame.len(), HEADER_SIZE);
        let (seq, fund, account, fix) = parse_frame(&frame).unwrap();
        assert_eq!(seq, 7);
        assert_eq!(&fund, b"A001");
        assert_eq!(&account, b"0000005");
        assert!(fix.is_empty());
    }

    #[test]
    fn full_account_helpers() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let frame = build_for(9, &fa, b"8=FIX.4.4");
        let (seq, got, fix) = parse_full(&frame).unwrap();
        assert_eq!(seq, 9);
        assert_eq!(got, fa);
        assert_eq!(fix, b"8=FIX.4.4");
        assert_eq!(strip_header(&frame), Some(&b"8=FIX.4.4"[..]));
        assert_eq!(strip_header(b"short"), None);
        let mut bad = frame.clone();
        bad[FUND_OFFSET] = b'-';
        assert!(parse_full(&bad).is_err());
    }

    #[test]
    fn reply_seq_upper_bits_masked() {
        // Bits above u48 are masked off.
        let bytes = reply_seq_to_bytes(0x0001_0000_0000_0000 | 0xABCD);
        assert_eq!(reply_seq_from_bytes(&bytes), 0xABCD);
    }
}
