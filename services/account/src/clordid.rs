//! ClOrdID assignment: the server-side ClOrdID (FIX tag 11) of every new order, cancel request,
//! and replace request.
//!
//! The ClOrdID is `encode(kind, id, service_day)` ([`kunlun_common::clordid`]): the `N`, `C`,
//! or `R` prefix plus the format-preserving permutation of the order ID or request ID under the
//! `[clordid]` master key, salted with the current service trading day. IDs come from one
//! allocator and are never reused, so the ClOrdIDs of one trading day never repeat. A ClOrdID is
//! assigned once, stored in the order or request record (and so in the WAL), and never
//! regenerated after a restart.
//!
//! The day's round keys are derived once per trading day and reused; a rollover of the service
//! trading day switches to the new day's permutation on the next assignment.
//!
//! An order the off-hours queue takes is assigned its ClOrdID for the service trading day of its
//! planned release ([`ClOrdIdAssigner::assign_for_day`]), so on that day it shares one
//! permutation with the orders assigned then. The queue keeps the day and the master key
//! fingerprint ([`ClOrdIdAssigner::key_fp`]) with the order and reassigns the ClOrdID at release
//! when either differs from the current ones.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;

use kunlun_common::clordid::{ClOrdIdCodec, ClOrdIdKey, ClOrdIdKind};

/// Day salt and order ID of the token whose hash is the master key fingerprint.
const FINGERPRINT_PROBE: (u32, u64) = (0, 0);

/// Assigns ClOrdIDs for the current service trading day.
pub struct ClOrdIdAssigner {
    key: ClOrdIdKey,
    key_fp: u64,
    day: Arc<AtomicU32>,
    codec: RwLock<ClOrdIdCodec>,
    other: RwLock<Option<ClOrdIdCodec>>,
}

impl ClOrdIdAssigner {
    /// Assigner under `key` that follows the service trading day held in `day`.
    pub fn new(key: ClOrdIdKey, day: Arc<AtomicU32>) -> Arc<Self> {
        let codec = ClOrdIdCodec::new(&key, day.load(Ordering::Acquire));
        let key_fp = fingerprint(&key);
        Arc::new(Self {
            key,
            key_fp,
            day,
            codec: RwLock::new(codec),
            other: RwLock::new(None),
        })
    }

    /// ClOrdID of `id` (an order ID for [`ClOrdIdKind::New`], the request's own ID otherwise).
    pub fn assign(&self, kind: ClOrdIdKind, id: u64) -> String {
        let day = self.day.load(Ordering::Acquire);
        {
            let codec = self.codec.read();
            if codec.trading_day() == day {
                return codec.encode(kind, id);
            }
        }
        let mut codec = self.codec.write();
        if codec.trading_day() != day {
            *codec = ClOrdIdCodec::new(&self.key, day);
        }
        codec.encode(kind, id)
    }

    /// ClOrdID of `id` under the permutation of service trading day `day`, which may differ
    /// from the current one. The codec of the last other day is kept for the next call.
    pub fn assign_for_day(&self, kind: ClOrdIdKind, id: u64, day: u32) -> String {
        {
            let codec = self.codec.read();
            if codec.trading_day() == day {
                return codec.encode(kind, id);
            }
        }
        {
            let other = self.other.read();
            if let Some(codec) = other.as_ref().filter(|c| c.trading_day() == day) {
                return codec.encode(kind, id);
            }
        }
        let codec = ClOrdIdCodec::new(&self.key, day);
        let cl = codec.encode(kind, id);
        *self.other.write() = Some(codec);
        cl
    }

    /// Trading day of the permutation in use.
    pub fn trading_day(&self) -> u32 {
        self.codec.read().trading_day()
    }

    /// Current service trading day, the day the next [`ClOrdIdAssigner::assign`] uses.
    pub fn current_day(&self) -> u32 {
        self.day.load(Ordering::Acquire)
    }

    /// Fingerprint of the master key: 64 bits of a keyed token, which tell two keys apart
    /// without revealing either.
    pub fn key_fp(&self) -> u64 {
        self.key_fp
    }
}

/// FNV-1a hash of the ClOrdID of the fingerprint probe.
fn fingerprint(key: &ClOrdIdKey) -> u64 {
    let (day, id) = FINGERPRINT_PROBE;
    let token = ClOrdIdCodec::new(key, day).encode(ClOrdIdKind::New, id);
    token.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kunlun_common::clordid::{decode, kind_of};

    pub(crate) fn test_key() -> ClOrdIdKey {
        ClOrdIdKey::from_hex(crate::config::tests::TEST_CLORDID_KEY).unwrap()
    }

    /// Assigner with the test key on a fixed trading day.
    pub(crate) fn assigner() -> Arc<ClOrdIdAssigner> {
        ClOrdIdAssigner::new(test_key(), Arc::new(AtomicU32::new(20_260_105)))
    }

    #[test]
    fn assigns_prefixed_tokens_that_decode_to_the_id() {
        let a = assigner();
        for (kind, id) in [
            (ClOrdIdKind::New, 100_001),
            (ClOrdIdKind::Cancel, 100_002),
            (ClOrdIdKind::Replace, 100_003),
        ] {
            let cl = a.assign(kind, id);
            assert_eq!(kind_of(&cl), Some(kind), "{cl}");
            assert_eq!(decode(&test_key(), &cl, 20_260_105), Some((kind, id)), "{cl}");
        }
    }

    #[test]
    fn follows_the_service_trading_day() {
        let day = Arc::new(AtomicU32::new(20_260_105));
        let a = ClOrdIdAssigner::new(test_key(), day.clone());
        let first = a.assign(ClOrdIdKind::New, 7);
        assert_eq!(a.assign(ClOrdIdKind::New, 7), first, "same day, same ClOrdID");
        day.store(20_260_106, Ordering::Release);
        assert_eq!(a.current_day(), 20_260_106);
        let next = a.assign(ClOrdIdKind::New, 7);
        assert_ne!(next, first);
        assert_eq!(a.trading_day(), 20_260_106);
        assert_eq!(decode(&test_key(), &next, 20_260_106), Some((ClOrdIdKind::New, 7)));
    }

    #[test]
    fn another_day_uses_that_days_permutation() {
        let a = assigner();
        let later = a.assign_for_day(ClOrdIdKind::New, 9, 20_260_106);
        assert_eq!(decode(&test_key(), &later, 20_260_106), Some((ClOrdIdKind::New, 9)));
        assert_eq!(
            a.assign_for_day(ClOrdIdKind::New, 9, 20_260_106),
            later,
            "the other day's codec is reused"
        );
        assert_eq!(
            a.assign_for_day(ClOrdIdKind::New, 9, 20_260_105),
            a.assign(ClOrdIdKind::New, 9),
            "the current day"
        );
        assert_eq!(a.trading_day(), 20_260_105, "the current permutation is unchanged");
    }

    #[test]
    fn the_key_fingerprint_tells_keys_apart() {
        let a = assigner();
        assert_eq!(a.key_fp(), assigner().key_fp());
        let other = ClOrdIdAssigner::new(ClOrdIdKey::from_bytes([7; 32]), Arc::new(AtomicU32::new(20_260_105)));
        assert_ne!(a.key_fp(), other.key_fp());
        assert_ne!(a.key_fp(), 0);
    }
}
