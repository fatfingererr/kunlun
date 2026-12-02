//! Reply cache: keeps the FIX replies received during the current day per account (including reply_seq), for client gap-fill queries.
//!
//! reply_seq comes from the Ver=11 header (assigned by reply); account does not number them itself. Queries support
//! "after a given reply_seq" and "after a given time" (the time account received it, unix microseconds).
//!
//! # WAL record (cache_id = 2, op = 1)
//!
//! `[u64 reply_seq][u64 recv_us][u64 order_id][u64 dedup_key][u32 day][11B full_account][u32 fix_len][fix]`,
//! all big-endian. `dedup_key` and `day` allow rebuilding the (49,56,34) dedup set at boot.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use dashmap::DashMap;
use tracing::warn;

use kunlun_common::account_id::{FullAccount, FULL_ACCOUNT_LEN};
use kunlun_common::cache_wal::{CacheId, DecodedRecord, WalOp};
use kunlun_common::wire::client::ReplyRecord;

use crate::wal::WalHandle;

/// The WAL cache_id.
pub const CACHE_ID_REPLIES: CacheId = CacheId(2);
/// Append a reply.
pub const OP_PUSH: WalOp = WalOp(1);

const FIXED_LEN: usize = 8 + 8 + 8 + 8 + 4 + FULL_ACCOUNT_LEN + 4;

/// A single cached reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedReply {
    /// reply_seq (Ver=11 header)
    pub reply_seq: u64,
    /// Time account received it (unix microseconds)
    pub recv_us: u64,
    /// Order id (Tag 37)
    pub order_id: u64,
    /// Dedup key (49,56,34)
    pub dedup_key: u64,
    /// Trading day the dedup key belongs to (`YYYYMMDD`)
    pub day: u32,
    /// Account
    pub full_account: FullAccount,
    /// Raw FIX message
    pub fix: Bytes,
}

impl CachedReply {
    /// Encodes into a WAL payload.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(FIXED_LEN + self.fix.len());
        buf.extend_from_slice(&self.reply_seq.to_be_bytes());
        buf.extend_from_slice(&self.recv_us.to_be_bytes());
        buf.extend_from_slice(&self.order_id.to_be_bytes());
        buf.extend_from_slice(&self.dedup_key.to_be_bytes());
        buf.extend_from_slice(&self.day.to_be_bytes());
        buf.extend_from_slice(&self.full_account.to_wire());
        buf.extend_from_slice(&(self.fix.len() as u32).to_be_bytes());
        buf.extend_from_slice(&self.fix);
        buf
    }

    /// Decode a WAL payload.
    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < FIXED_LEN {
            return None;
        }
        let u64_at = |o: usize| u64::from_be_bytes(buf[o..o + 8].try_into().unwrap_or([0; 8]));
        let day = u32::from_be_bytes(buf[32..36].try_into().ok()?);
        let full_account = FullAccount::from_wire(&buf[36..36 + FULL_ACCOUNT_LEN]).ok()?;
        let off = 36 + FULL_ACCOUNT_LEN;
        let fix_len = u32::from_be_bytes(buf[off..off + 4].try_into().ok()?) as usize;
        if buf.len() != FIXED_LEN + fix_len {
            return None;
        }
        Some(Self {
            reply_seq: u64_at(0),
            recv_us: u64_at(8),
            order_id: u64_at(16),
            dedup_key: u64_at(24),
            day,
            full_account,
            fix: Bytes::copy_from_slice(&buf[FIXED_LEN..]),
        })
    }

    /// Convert to a query response record.
    pub fn to_record(&self) -> ReplyRecord {
        ReplyRecord {
            reply_seq: self.reply_seq,
            ts_us: self.recv_us,
            fix: self.fix.clone(),
        }
    }
}

/// Execution report cache.
pub struct ReplyCache {
    accounts: DashMap<u64, Vec<CachedReply>>,
    total: AtomicUsize,
    wal: Arc<WalHandle>,
}

impl ReplyCache {
    /// Create the cache.
    pub fn new(wal: Arc<WalHandle>) -> Self {
        Self {
            accounts: DashMap::new(),
            total: AtomicUsize::new(0),
            wal,
        }
    }

    /// WAL handle.
    pub fn wal(&self) -> &Arc<WalHandle> {
        &self.wal
    }

    /// Add a report, writing to the WAL before inserting it into memory.
    pub fn push(&self, reply: CachedReply) {
        self.wal.append(CACHE_ID_REPLIES, OP_PUSH, &reply.encode());
        self.insert(reply);
    }

    fn insert(&self, reply: CachedReply) {
        self.accounts
            .entry(reply.full_account.pack_u64())
            .or_default()
            .push(reply);
        self.total.fetch_add(1, Ordering::Relaxed);
    }

    /// Reports with `reply_seq` greater than `since`, in arrival order.
    pub fn since_seq(&self, fa: &FullAccount, since: u64) -> Vec<CachedReply> {
        self.filter(fa, |r| r.reply_seq > since)
    }

    /// Reports received after `since_us`, in arrival order.
    pub fn since_us(&self, fa: &FullAccount, since_us: u64) -> Vec<CachedReply> {
        self.filter(fa, |r| r.recv_us > since_us)
    }

    /// All reports for an order.
    pub fn of_order(&self, fa: &FullAccount, order_id: u64) -> Vec<CachedReply> {
        self.filter(fa, |r| r.order_id == order_id)
    }

    fn filter(&self, fa: &FullAccount, pred: impl Fn(&CachedReply) -> bool) -> Vec<CachedReply> {
        self.accounts
            .get(&fa.pack_u64())
            .map(|v| v.iter().filter(|r| pred(r)).cloned().collect())
            .unwrap_or_default()
    }

    /// Total number of reports.
    pub fn len(&self) -> usize {
        self.total.load(Ordering::Relaxed)
    }

    /// Whether the cache contains no reports.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clear at a trading-day rollover after switching the WAL handle to the new file.
    pub fn clear(&self) {
        self.accounts.clear();
        self.total.store(0, Ordering::Relaxed);
    }

    /// Restore WAL records and return `(day, dedup_key)` pairs to rebuild the deduplication set.
    pub fn restore(&self, records: &[DecodedRecord]) -> Vec<(u32, u64)> {
        let mut keys = Vec::with_capacity(records.len());
        for r in records {
            if r.cache_id != CACHE_ID_REPLIES || r.op != OP_PUSH {
                continue;
            }
            match CachedReply::decode(&r.payload) {
                Some(reply) => {
                    keys.push((reply.day, reply.dedup_key));
                    self.insert(reply);
                }
                None => warn!("account.rcache: restore.record.invalid len={}", r.payload.len()),
            }
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal::{replay, REPLY_WAL_FILE, REPLY_WAL_MAGIC};

    fn fa(n: u32) -> FullAccount {
        FullAccount::from_fund_number("A001", n).unwrap()
    }

    fn reply(seq: u64, recv_us: u64, order_id: u64) -> CachedReply {
        CachedReply {
            reply_seq: seq,
            recv_us,
            order_id,
            dedup_key: 0x8000_0000_0000_0000 | seq,
            day: 20_260_105,
            full_account: fa(1),
            fix: Bytes::from(format!("8=FIX.4.4\x0135=8\x0137={order_id}\x01")),
        }
    }

    #[test]
    fn encode_decode_round_trip() {
        let r = reply(42, 1_000, 7);
        assert_eq!(CachedReply::decode(&r.encode()), Some(r.clone()));
        let mut bad = r.encode();
        bad.pop();
        assert_eq!(CachedReply::decode(&bad), None);
    }

    #[test]
    fn queries_by_seq_time_and_order() {
        let c = ReplyCache::new(Arc::new(WalHandle::disabled("reply", REPLY_WAL_MAGIC)));
        c.push(reply(10, 100, 1));
        c.push(reply(11, 200, 2));
        c.push(reply(12, 300, 1));
        assert_eq!(c.since_seq(&fa(1), 10).len(), 2);
        assert_eq!(c.since_us(&fa(1), 250).len(), 1);
        assert_eq!(c.of_order(&fa(1), 1).len(), 2);
        assert!(c.since_seq(&fa(2), 0).is_empty());
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn wal_round_trip_keeps_reply_seq_and_dedup_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(REPLY_WAL_FILE);
        let wal = Arc::new(WalHandle::new("reply", REPLY_WAL_MAGIC, Some(path.clone()), 20_260_105));
        let c = ReplyCache::new(wal.clone());
        c.push(reply(500, 1, 9));
        c.push(reply(501, 2, 9));
        wal.fsync_if_dirty();
        drop(c);
        drop(wal);

        let restored = ReplyCache::new(Arc::new(WalHandle::disabled("reply", REPLY_WAL_MAGIC)));
        let keys = restored.restore(&replay(&path, REPLY_WAL_MAGIC, 20_260_105).unwrap());
        assert_eq!(
            keys,
            vec![
                (20_260_105, 0x8000_0000_0000_0000 | 500),
                (20_260_105, 0x8000_0000_0000_0000 | 501)
            ]
        );
        let all = restored.since_seq(&fa(1), 0);
        assert_eq!(all.iter().map(|r| r.reply_seq).collect::<Vec<_>>(), vec![500, 501]);
        assert_eq!(all[0], reply(500, 1, 9));
    }
}
