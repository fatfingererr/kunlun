//! ULIDs of the rows and write sets kunlun-system creates.
//!
//! A ULID is 48 bits of Unix milliseconds followed by 80 random bits, written as 26 Crockford
//! base32 characters. Ids made in the same millisecond increment the random part, so the ids of
//! one process sort in the order they were made; a new millisecond draws fresh random bits.

use std::sync::{LazyLock, Mutex};

use rand::RngCore;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RANDOM_BITS: u32 = 80;
const RANDOM_MASK: u128 = (1u128 << RANDOM_BITS) - 1;

/// Generator keeping the last id's time and random part.
#[derive(Debug, Default)]
pub struct UlidGen {
    last: Mutex<(u64, u128)>,
}

impl UlidGen {
    /// A generator that has made no id yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The next id at `now_ms`; never smaller than the previous one.
    pub fn next(&self, now_ms: u64) -> String {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        let (ms, random) = if now_ms > last.0 {
            let mut bytes = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut bytes);
            (now_ms, u128::from_be_bytes(bytes) & RANDOM_MASK)
        } else if last.1 < RANDOM_MASK {
            (last.0, last.1 + 1)
        } else {
            (last.0 + 1, 0)
        };
        *last = (ms, random);
        encode((u128::from(ms) << RANDOM_BITS) | random)
    }
}

/// Crockford base32 text of a 128-bit value: 26 characters, the first holding the top 3 bits.
pub fn encode(v: u128) -> String {
    (0..26)
        .map(|i| {
            let shift = 125 - 5 * i;
            char::from(ALPHABET[((v >> shift) & 31) as usize])
        })
        .collect()
}

/// The 128-bit value of a ULID's text; `None` for text that is not a ULID.
pub fn decode(s: &str) -> Option<u128> {
    if s.len() != 26 {
        return None;
    }
    let mut v: u128 = 0;
    for (i, c) in s.bytes().enumerate() {
        let d = ALPHABET.iter().position(|a| *a == c)? as u128;
        if i == 0 && d > 7 {
            return None;
        }
        v = (v << 5) | d;
    }
    Some(v)
}

static GLOBAL: LazyLock<UlidGen> = LazyLock::new(UlidGen::new);

/// A new ULID from the process-wide generator.
pub fn new_ulid() -> String {
    let ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    GLOBAL.next(ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::check::check_ulid;

    #[test]
    fn ids_are_valid_and_increase() {
        let g = UlidGen::new();
        let a = g.next(1_762_308_000_000);
        let b = g.next(1_762_308_000_000);
        let c = g.next(1_762_307_999_999);
        let d = g.next(1_762_308_000_001);
        for id in [&a, &b, &c, &d] {
            check_ulid("id", id).unwrap();
        }
        assert!(a < b && b < c && c < d, "{a} {b} {c} {d}");
        assert_eq!(&a[..10], &b[..10], "the same millisecond keeps the time part");
        check_ulid("id", &new_ulid()).unwrap();
        assert_eq!(encode(0), "00000000000000000000000000");
        assert_eq!(encode(u128::MAX), "7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
        assert_eq!(decode(&a).map(encode), Some(a.clone()));
        assert_eq!(decode("8ZZZZZZZZZZZZZZZZZZZZZZZZZ"), None);
        assert_eq!(decode("0000000000000000000000000I"), None);
    }
}
