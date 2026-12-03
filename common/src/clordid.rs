//! Server-assigned client order IDs (ClOrdID, FIX tag 11).
//!
//! The account service assigns every new order, cancel request, and replace request a ClOrdID;
//! clients never choose one. A ClOrdID is exactly [`CLORDID_LEN`] ASCII characters:
//!
//! ```text
//! [1 prefix][11 base-62 token]
//! ```
//!
//! | Prefix | Message | Source ID |
//! |---|---|---|
//! | `N` | New order | the order's `order_id` |
//! | `C` | Cancel request | the request's own ID |
//! | `R` | Replace request | the request's own ID |
//!
//! - **Token**: `FPE_day(id)` written as 11 base-62 digits (`0-9A-Za-z`, case-sensitive, fixed
//!   width with leading zeros). `FPE_day` is a Feistel format-preserving permutation of
//!   `[0, 62^11)` (`crate::feistel`) whose round keys derive from a 32-byte master key
//!   (`ClOrdIdKey`, the `KUNLUN_CLORDID_KEY` secret of the account service) salted with the
//!   account service trading day (`u32` `YYYYMMDD`). Every `u64` fits the domain
//!   (`u64::MAX < 62^11`).
//! - **Uniqueness**: within one trading day the permutation is a bijection and order and request
//!   IDs come from one allocator that never reuses a value, so ClOrdIDs never repeat and need no
//!   duplicate check.
//! - **Key**: without the master key a token can be neither predicted nor decoded back to its
//!   ID. Within one trading day the key must not change: two keys on the same day are two
//!   different permutations, so their outputs could collide. The key is therefore rotated only
//!   between trading days, and every account instance serving the same accounts uses the same key.
//!
//! The format helpers ([`ClOrdIdKind`], [`kind_of`]) need no key and are always available. The
//! codec (`ClOrdIdKey`, `ClOrdIdCodec`, `encode`, `decode`) requires the `clordid` feature.

/// ClOrdID length in bytes (prefix plus token).
pub const CLORDID_LEN: usize = 12;
/// Token length in base-62 digits.
pub const TOKEN_LEN: usize = 11;

/// Base-62 alphabet: digits (0-9), upper case (10-35), lower case (36-61).
#[cfg(any(feature = "clordid", test))]
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Operation a ClOrdID was assigned to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClOrdIdKind {
    /// New order (`N`).
    New,
    /// Cancel request (`C`).
    Cancel,
    /// Replace request (`R`).
    Replace,
}

impl ClOrdIdKind {
    /// Prefix character.
    pub const fn prefix(self) -> u8 {
        match self {
            ClOrdIdKind::New => b'N',
            ClOrdIdKind::Cancel => b'C',
            ClOrdIdKind::Replace => b'R',
        }
    }

    /// Kind for a prefix character; `None` for any other byte.
    pub const fn from_prefix(b: u8) -> Option<Self> {
        match b {
            b'N' => Some(ClOrdIdKind::New),
            b'C' => Some(ClOrdIdKind::Cancel),
            b'R' => Some(ClOrdIdKind::Replace),
            _ => None,
        }
    }
}

fn base62_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'Z' => Some(b - b'A' + 10),
        b'a'..=b'z' => Some(b - b'a' + 36),
        _ => None,
    }
}

/// Kind of a well-formed ClOrdID: 12 characters, an `N`, `C`, or `R` prefix, and 11 base-62
/// digits. Checks the format only; whether the token decodes for a trading day is a
/// question for `decode`.
pub fn kind_of(s: &str) -> Option<ClOrdIdKind> {
    let b = s.as_bytes();
    if b.len() != CLORDID_LEN || !b[1..].iter().all(|&c| base62_value(c).is_some()) {
        return None;
    }
    ClOrdIdKind::from_prefix(b[0])
}

/// Token value in `[0, 62^11)` of the 11 digits after the prefix; `None` if malformed.
#[cfg(any(feature = "clordid", test))]
fn token_value(s: &str) -> Option<(ClOrdIdKind, u128)> {
    let kind = kind_of(s)?;
    let value = s.as_bytes()[1..]
        .iter()
        .fold(0u128, |acc, &c| acc * 62 + u128::from(base62_value(c).unwrap_or(0)));
    Some((kind, value))
}

/// Writes `kind` and `value` (below `62^11`) as a ClOrdID.
#[cfg(any(feature = "clordid", test))]
fn format_token(kind: ClOrdIdKind, mut value: u128) -> String {
    let mut out = [b'0'; CLORDID_LEN];
    out[0] = kind.prefix();
    for slot in out[1..].iter_mut().rev() {
        *slot = BASE62[(value % 62) as usize];
        value /= 62;
    }
    out.iter().map(|&b| b as char).collect()
}

#[cfg(feature = "clordid")]
pub use codec::{decode, encode, ClOrdIdCodec, ClOrdIdKey, KeyError, KEY_HEX_LEN, TOKEN_DOMAIN};

#[cfg(feature = "clordid")]
mod codec {
    use std::fmt;

    use super::{format_token, token_value, ClOrdIdKind};
    use crate::feistel::{FeistelFpe, MASTER_KEY_LEN};

    /// Size of the token domain: `62^11`.
    pub const TOKEN_DOMAIN: u128 = 52_036_560_683_837_093_888;

    /// Length of the hexadecimal key text (`KUNLUN_CLORDID_KEY`).
    pub const KEY_HEX_LEN: usize = MASTER_KEY_LEN * 2;

    /// Why a key text was refused. The messages never contain key material.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
    pub enum KeyError {
        /// The text is empty.
        #[error("is empty")]
        Empty,
        /// The text is not exactly [`KEY_HEX_LEN`] characters long.
        #[error("must be exactly {KEY_HEX_LEN} hex characters, got {0}")]
        Length(usize),
        /// The text contains a character outside `0-9a-fA-F`.
        #[error("must contain only hex characters (0-9, a-f)")]
        NotHex,
    }

    /// 32-byte ClOrdID master key.
    ///
    /// Secret: `Debug` prints a placeholder and there is no `Display`.
    #[derive(Clone, PartialEq, Eq)]
    pub struct ClOrdIdKey([u8; MASTER_KEY_LEN]);

    impl ClOrdIdKey {
        /// Wraps raw key bytes.
        pub const fn from_bytes(bytes: [u8; MASTER_KEY_LEN]) -> Self {
            Self(bytes)
        }

        /// Parses [`KEY_HEX_LEN`] hex characters (either case).
        pub fn from_hex(text: &str) -> Result<Self, KeyError> {
            if text.is_empty() {
                return Err(KeyError::Empty);
            }
            if text.len() != KEY_HEX_LEN {
                return Err(KeyError::Length(text.len()));
            }
            let mut bytes = [0u8; MASTER_KEY_LEN];
            hex::decode_to_slice(text, &mut bytes).map_err(|_| KeyError::NotHex)?;
            Ok(Self(bytes))
        }
    }

    impl fmt::Debug for ClOrdIdKey {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("ClOrdIdKey(***)")
        }
    }

    /// ClOrdID encoder and decoder for one master key and trading day.
    ///
    /// Building one derives the day's round keys; encoding and decoding afterwards are pure.
    /// Keep one per trading day rather than building one per ClOrdID.
    #[derive(Clone, Debug)]
    pub struct ClOrdIdCodec {
        trading_day: u32,
        fpe: FeistelFpe,
    }

    impl ClOrdIdCodec {
        /// Codec for `trading_day` (`YYYYMMDD`) under `key`.
        pub fn new(key: &ClOrdIdKey, trading_day: u32) -> Self {
            let fpe = FeistelFpe::new(TOKEN_DOMAIN, &key.0, u64::from(trading_day))
                .expect("the 62^11 domain is always valid");
            Self { trading_day, fpe }
        }

        /// Trading day the codec was built for.
        pub fn trading_day(&self) -> u32 {
            self.trading_day
        }

        /// ClOrdID for `id` assigned to `kind`.
        pub fn encode(&self, kind: ClOrdIdKind, id: u64) -> String {
            format_token(kind, self.fpe.fpe_encrypt(u128::from(id)))
        }

        /// Kind and ID of a ClOrdID produced by [`ClOrdIdCodec::encode`] with the same key and
        /// trading day; `None` if `s` is malformed or its token maps outside the `u64` range.
        pub fn decode(&self, s: &str) -> Option<(ClOrdIdKind, u64)> {
            let (kind, token) = token_value(s)?;
            let id = u64::try_from(self.fpe.fpe_decrypt(token)).ok()?;
            Some((kind, id))
        }
    }

    /// ClOrdID for `id` assigned to `kind` on `trading_day` under `key`.
    pub fn encode(key: &ClOrdIdKey, kind: ClOrdIdKind, id: u64, trading_day: u32) -> String {
        ClOrdIdCodec::new(key, trading_day).encode(kind, id)
    }

    /// Kind and ID of a ClOrdID assigned on `trading_day` under `key`.
    pub fn decode(key: &ClOrdIdKey, s: &str, trading_day: u32) -> Option<(ClOrdIdKind, u64)> {
        ClOrdIdCodec::new(key, trading_day).decode(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_round_trip() {
        for kind in [ClOrdIdKind::New, ClOrdIdKind::Cancel, ClOrdIdKind::Replace] {
            assert_eq!(ClOrdIdKind::from_prefix(kind.prefix()), Some(kind));
        }
        assert_eq!(ClOrdIdKind::from_prefix(b'X'), None);
        assert_eq!(ClOrdIdKind::from_prefix(b'n'), None);
    }

    #[test]
    fn kind_of_checks_length_prefix_and_charset() {
        assert_eq!(kind_of("N0000000000z"), Some(ClOrdIdKind::New));
        assert_eq!(kind_of("CzzzzzzzzzzZ"), Some(ClOrdIdKind::Cancel));
        assert_eq!(kind_of("R0123456789a"), Some(ClOrdIdKind::Replace));
        assert_eq!(kind_of("N0000000000"), None);
        assert_eq!(kind_of("N00000000000z"), None);
        assert_eq!(kind_of("X0000000000z"), None);
        assert_eq!(kind_of("N00000-00000"), None);
        assert_eq!(kind_of("N00000000\u{e9}0"), None);
        assert_eq!(kind_of(""), None);
    }

    #[test]
    fn token_formatting_is_fixed_width_base62() {
        assert_eq!(format_token(ClOrdIdKind::New, 0), "N00000000000");
        assert_eq!(format_token(ClOrdIdKind::Cancel, 61), "C0000000000z");
        assert_eq!(format_token(ClOrdIdKind::Replace, 62), "R00000000010");
        let max = 62u128.pow(11) - 1;
        assert_eq!(format_token(ClOrdIdKind::New, max), "Nzzzzzzzzzzz");
        assert_eq!(token_value("Nzzzzzzzzzzz"), Some((ClOrdIdKind::New, max)));
        assert_eq!(token_value("R00000000010"), Some((ClOrdIdKind::Replace, 62)));
    }
}

#[cfg(all(test, feature = "clordid"))]
mod codec_tests {
    use std::collections::HashSet;

    use rand::{RngExt, SeedableRng};

    use super::*;

    const DAY: u32 = 20_260_105;

    /// Fixed test key.
    const KEY_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    fn key() -> ClOrdIdKey {
        ClOrdIdKey::from_hex(KEY_HEX).unwrap()
    }

    fn assert_well_formed(s: &str, kind: ClOrdIdKind) {
        assert_eq!(s.len(), CLORDID_LEN, "{s}");
        assert!(s.bytes().all(|b| b.is_ascii_alphanumeric()), "{s}");
        assert_eq!(s.as_bytes()[0], kind.prefix(), "{s}");
        assert_eq!(kind_of(s), Some(kind), "{s}");
    }

    #[test]
    fn domain_constant_is_62_pow_11() {
        assert_eq!(TOKEN_DOMAIN, 62u128.pow(11));
        assert!(u128::from(u64::MAX) < TOKEN_DOMAIN);
    }

    #[test]
    fn encode_is_fixed_width_with_the_kind_prefix() {
        let codec = ClOrdIdCodec::new(&key(), DAY);
        assert_eq!(codec.trading_day(), DAY);
        for kind in [ClOrdIdKind::New, ClOrdIdKind::Cancel, ClOrdIdKind::Replace] {
            for id in [0, 1, 100_001, i64::MAX as u64, u64::MAX] {
                assert_well_formed(&codec.encode(kind, id), kind);
            }
        }
    }

    #[test]
    fn decode_inverts_encode_on_edge_and_random_ids() {
        let codec = ClOrdIdCodec::new(&key(), DAY);
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x5EED);
        let random: Vec<u64> = (0..1_000).map(|_| rng.random()).collect();
        let edges = [
            0,
            1,
            2,
            61,
            62,
            100_000,
            100_001,
            u64::from(u32::MAX),
            i64::MAX as u64,
            u64::MAX,
        ];
        for (i, id) in edges.into_iter().chain(random).enumerate() {
            let kind = [ClOrdIdKind::New, ClOrdIdKind::Cancel, ClOrdIdKind::Replace][i % 3];
            let cl = codec.encode(kind, id);
            assert_eq!(codec.decode(&cl), Some((kind, id)), "{cl}");
            assert_eq!(decode(&key(), &cl, DAY), Some((kind, id)), "{cl}");
        }
    }

    #[test]
    fn the_prefix_does_not_change_the_token() {
        let codec = ClOrdIdCodec::new(&key(), DAY);
        let n = codec.encode(ClOrdIdKind::New, 4_242);
        let c = codec.encode(ClOrdIdKind::Cancel, 4_242);
        assert_eq!(n[1..], c[1..]);
        assert_ne!(n, c);
    }

    #[test]
    fn consecutive_ids_never_collide() {
        let codec = ClOrdIdCodec::new(&key(), DAY);
        let start = 1_000_000u64;
        let mut seen = HashSet::with_capacity(100_000);
        for id in start..start + 100_000 {
            assert!(seen.insert(codec.encode(ClOrdIdKind::New, id)), "collision at {id}");
        }
    }

    #[test]
    fn trading_days_give_different_tokens() {
        let a = ClOrdIdCodec::new(&key(), DAY);
        let b = ClOrdIdCodec::new(&key(), DAY + 1);
        let differing = (1..=200u64)
            .filter(|&id| a.encode(ClOrdIdKind::New, id) != b.encode(ClOrdIdKind::New, id))
            .count();
        assert_eq!(differing, 200);
        let cl = a.encode(ClOrdIdKind::New, 77);
        assert_ne!(b.decode(&cl), Some((ClOrdIdKind::New, 77)));
    }

    #[test]
    fn known_vectors_are_stable() {
        // Pinned outputs for the test key: the encoding must be reproducible across builds, or
        // ClOrdIDs stored in the WAL and in reports could not be decoded.
        let k = key();
        assert_eq!(encode(&k, ClOrdIdKind::New, 1, 20_260_105), "Nrcrr9idbTdz");
        assert_eq!(encode(&k, ClOrdIdKind::Cancel, 100_002, 20_260_105), "Cpt4A1mSvhQB");
        assert_eq!(encode(&k, ClOrdIdKind::Replace, 100_003, 20_261_030), "RpnlnBLKoCmD");
        assert_eq!(
            decode(&k, "Cpt4A1mSvhQB", 20_260_105),
            Some((ClOrdIdKind::Cancel, 100_002))
        );
        assert_eq!(
            decode(&k, "RpnlnBLKoCmD", 20_261_030),
            Some((ClOrdIdKind::Replace, 100_003))
        );
    }

    #[test]
    fn master_keys_give_different_tokens() {
        let a = ClOrdIdCodec::new(&key(), DAY);
        let b = ClOrdIdCodec::new(&ClOrdIdKey::from_bytes([0xa5; 32]), DAY);
        let differing = (1..=200u64)
            .filter(|&id| a.encode(ClOrdIdKind::New, id) != b.encode(ClOrdIdKind::New, id))
            .count();
        assert_eq!(differing, 200);
    }

    #[test]
    fn key_text_is_64_hex_characters() {
        assert_eq!(ClOrdIdKey::from_hex(KEY_HEX), Ok(key()));
        assert_eq!(ClOrdIdKey::from_hex(&KEY_HEX.to_uppercase()), Ok(key()));
        assert_eq!(ClOrdIdKey::from_hex(""), Err(KeyError::Empty));
        assert_eq!(ClOrdIdKey::from_hex(&KEY_HEX[..63]), Err(KeyError::Length(63)));
        assert_eq!(ClOrdIdKey::from_hex(&format!("{KEY_HEX}0")), Err(KeyError::Length(65)));
        assert_eq!(
            ClOrdIdKey::from_hex(&format!("{}g", &KEY_HEX[..63])),
            Err(KeyError::NotHex)
        );
        assert_eq!(ClOrdIdKey::from_hex(&"\u{e9}".repeat(32)), Err(KeyError::NotHex));
    }

    #[test]
    fn key_never_reaches_debug_output_or_errors() {
        let k = key();
        assert_eq!(format!("{k:?}"), "ClOrdIdKey(***)");
        let codec = format!("{:?}", ClOrdIdCodec::new(&k, DAY));
        assert!(!codec.contains("0102") && !codec.contains("round_keys"), "{codec}");
        for e in [KeyError::Empty, KeyError::Length(3), KeyError::NotHex] {
            assert!(!e.to_string().contains("0102"));
        }
    }

    #[test]
    fn malformed_or_foreign_input_does_not_decode() {
        let codec = ClOrdIdCodec::new(&key(), DAY);
        assert_eq!(codec.decode(""), None);
        assert_eq!(codec.decode("CL-0001"), None);
        assert_eq!(codec.decode("X00000000000"), None);
        // About two thirds of all tokens map to values above u64::MAX and are never issued.
        let undecodable = (0..64u128)
            .map(|i| format_token(ClOrdIdKind::New, TOKEN_DOMAIN - 1 - i))
            .filter(|s| codec.decode(s).is_none())
            .count();
        assert!(undecodable > 0);
    }
}
