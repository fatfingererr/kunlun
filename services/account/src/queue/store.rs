//! Persistent store of the off-hours queue: `{data_dir}/{store_dir}/offhours.wal`.
//!
//! The file has the `kunlun_common::cache_wal` layout with magic `ACCQUE01` and the fixed epoch
//! [`QUEUE_WAL_EPOCH`]: unlike the order and report caches it belongs to no trading day and never
//! rotates, so queued orders outlive restarts and the service trading-day rollover.
//!
//! # Records (cache_id = 1, JSON payloads)
//!
//! | op | Record | Content |
//! |---|---|---|
//! | 1 `QUEUED` | [`QueuedRecord`] | Complete order plus `seq`, `arrival_us`, `release_at_us`, `target_day`, `clordid_day`, `key_fp` |
//! | 2 `AMENDED` | [`AmendedRecord`] | Amended price, quantity, `seq`, or release |
//! | 3 `CANCELED` | [`ClosedRecord`] | Reason and time |
//! | 4 `EXPIRED` | [`ClosedRecord`] | Reason and time |
//! | 5 `RELEASING` | [`ReleasingRecord`] | Time, and the ClOrdID with its day and key fingerprint when reassigned |
//! | 6 `RELEASED` | [`ReleasedRecord`] | Endpoint and time |
//! | 7 `REJECTED` | [`RejectedRecord`] | Reject code, text, and time |
//! | 8 `SEQ` | [`SeqMark`] | Next arrival sequence number; compaction writes it first |
//!
//! - **Durability**: `QUEUED`, `CANCELED`, and `AMENDED` are answered to a client, so with
//!   `fsync_on_append` [`QueueStore::append`] syncs them before it returns; the fsync thread
//!   flushes the other records with [`QueueStore::fsync_if_dirty`].
//! - **Replay**: valid records up to the first incomplete or corrupt one; the next append
//!   overwrites that tail. Records that cannot be decoded are counted and skipped.
//! - **Compaction**: [`QueueStore::compact`] writes the given records (the live entries) to
//!   `offhours.wal.tmp`, syncs it, and renames it over the file, so a crash leaves one of the
//!   two files whole.
//! - Opening a store whose file does not exist creates the file holding only the header.

use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::warn;

use kunlun_common::cache_wal::snapshot::write_snapshot;
use kunlun_common::cache_wal::{CacheId, CacheWalManager, DecodedRecord, WalOp, WAL_HEADER_LEN};
use kunlun_common::market::Price;

use crate::order_cache::OrderRecord;
use crate::util::now_us;
use crate::wal::{encode_file, record_len, replay};

/// Store magic.
pub const QUEUE_WAL_MAGIC: &[u8; 8] = b"ACCQUE01";
/// Fixed header epoch: the store belongs to no trading day.
pub const QUEUE_WAL_EPOCH: u32 = 1;
/// Store filename.
pub const QUEUE_WAL_FILE: &str = "offhours.wal";
/// Store cache_id.
pub const CACHE_ID_QUEUE: CacheId = CacheId(1);
/// Order queued.
pub const OP_QUEUED: WalOp = WalOp(1);
/// Queued order amended.
pub const OP_AMENDED: WalOp = WalOp(2);
/// Queued order canceled.
pub const OP_CANCELED: WalOp = WalOp(3);
/// Order expired before its release.
pub const OP_EXPIRED: WalOp = WalOp(4);
/// Release started.
pub const OP_RELEASING: WalOp = WalOp(5);
/// Release forwarded.
pub const OP_RELEASED: WalOp = WalOp(6);
/// Release rejected.
pub const OP_REJECTED: WalOp = WalOp(7);
/// Sequence high-water mark.
pub const OP_SEQ: WalOp = WalOp(8);

/// Size the file is extended to on its first append; it doubles when full.
const INITIAL_FILE_BYTES: usize = 1024 * 1024;

/// `QUEUED`: an order taken by the queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedRecord {
    /// Complete order record, as the order cache holds it
    pub order: OrderRecord,
    /// Arrival sequence number (FIFO within one release)
    pub seq: u64,
    /// Arrival time (Unix microseconds)
    pub arrival_us: u64,
    /// Planned release (Unix microseconds)
    pub release_at_us: u64,
    /// Trading day of the planned release (`YYYYMMDD`)
    pub target_day: u32,
    /// Service trading day whose permutation produced the ClOrdID (`YYYYMMDD`)
    pub clordid_day: u32,
    /// Fingerprint of the ClOrdID master key that produced the ClOrdID
    pub key_fp: u64,
}

/// `AMENDED`: amended fields of a queued order; absent fields keep their values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmendedRecord {
    /// Order ID
    pub order_id: u64,
    /// Price
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Price>,
    /// Quantity
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<u64>,
    /// Arrival sequence number (a later one moves the order to the tail)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Planned release (Unix microseconds)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_at_us: Option<u64>,
    /// Trading day of the planned release (`YYYYMMDD`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_day: Option<u32>,
    /// Time of the change (Unix microseconds)
    pub updated_us: u64,
}

/// `CANCELED` and `EXPIRED`: the queued order ended without a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedRecord {
    /// Order ID
    pub order_id: u64,
    /// Reason
    pub reason: String,
    /// Time (Unix microseconds)
    pub at_us: u64,
}

/// `RELEASING`: the release of the order started; it is sent with this order ID (again after a restart).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasingRecord {
    /// Order ID
    pub order_id: u64,
    /// Time (Unix microseconds)
    pub at_us: u64,
    /// ClOrdID assigned for the release day, when it differs from the queued one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clordid: Option<String>,
    /// Service trading day of that ClOrdID
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clordid_day: Option<u32>,
    /// Master key fingerprint of that ClOrdID
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fp: Option<u64>,
}

/// `RELEASED`: the order was forwarded to the order service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasedRecord {
    /// Order ID
    pub order_id: u64,
    /// Endpoint the order went to
    pub endpoint: u32,
    /// Time (Unix microseconds)
    pub at_us: u64,
}

/// `REJECTED`: the release was rejected (gate, risk, or forwarding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedRecord {
    /// Order ID
    pub order_id: u64,
    /// Reject code
    pub code: u16,
    /// Reject text
    pub text: String,
    /// Time (Unix microseconds)
    pub at_us: u64,
}

/// `SEQ`: arrival sequence numbers continue from `next_seq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeqMark {
    /// Next arrival sequence number
    pub next_seq: u64,
}

/// One store record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueRecord {
    /// `QUEUED`
    Queued(QueuedRecord),
    /// `AMENDED`
    Amended(AmendedRecord),
    /// `CANCELED`
    Canceled(ClosedRecord),
    /// `EXPIRED`
    Expired(ClosedRecord),
    /// `RELEASING`
    Releasing(ReleasingRecord),
    /// `RELEASED`
    Released(ReleasedRecord),
    /// `REJECTED`
    Rejected(RejectedRecord),
    /// `SEQ`
    Seq(SeqMark),
}

impl QueueRecord {
    /// WAL op.
    pub fn op(&self) -> WalOp {
        match self {
            QueueRecord::Queued(_) => OP_QUEUED,
            QueueRecord::Amended(_) => OP_AMENDED,
            QueueRecord::Canceled(_) => OP_CANCELED,
            QueueRecord::Expired(_) => OP_EXPIRED,
            QueueRecord::Releasing(_) => OP_RELEASING,
            QueueRecord::Released(_) => OP_RELEASED,
            QueueRecord::Rejected(_) => OP_REJECTED,
            QueueRecord::Seq(_) => OP_SEQ,
        }
    }

    /// Record name, as in the table of this module.
    pub fn name(&self) -> &'static str {
        match self {
            QueueRecord::Queued(_) => "QUEUED",
            QueueRecord::Amended(_) => "AMENDED",
            QueueRecord::Canceled(_) => "CANCELED",
            QueueRecord::Expired(_) => "EXPIRED",
            QueueRecord::Releasing(_) => "RELEASING",
            QueueRecord::Released(_) => "RELEASED",
            QueueRecord::Rejected(_) => "REJECTED",
            QueueRecord::Seq(_) => "SEQ",
        }
    }

    /// Order the record concerns; `None` for `SEQ`.
    pub fn order_id(&self) -> Option<u64> {
        match self {
            QueueRecord::Queued(r) => Some(r.order.order_id),
            QueueRecord::Amended(r) => Some(r.order_id),
            QueueRecord::Canceled(r) | QueueRecord::Expired(r) => Some(r.order_id),
            QueueRecord::Releasing(r) => Some(r.order_id),
            QueueRecord::Released(r) => Some(r.order_id),
            QueueRecord::Rejected(r) => Some(r.order_id),
            QueueRecord::Seq(_) => None,
        }
    }

    /// Whether a client is answered once the record is stored (`QUEUED`, `CANCELED`, `AMENDED`).
    pub fn answers_client(&self) -> bool {
        matches!(
            self,
            QueueRecord::Queued(_) | QueueRecord::Canceled(_) | QueueRecord::Amended(_)
        )
    }

    /// JSON payload.
    pub fn payload(&self) -> Result<Vec<u8>, String> {
        let bytes = match self {
            QueueRecord::Queued(r) => serde_json::to_vec(r),
            QueueRecord::Amended(r) => serde_json::to_vec(r),
            QueueRecord::Canceled(r) | QueueRecord::Expired(r) => serde_json::to_vec(r),
            QueueRecord::Releasing(r) => serde_json::to_vec(r),
            QueueRecord::Released(r) => serde_json::to_vec(r),
            QueueRecord::Rejected(r) => serde_json::to_vec(r),
            QueueRecord::Seq(r) => serde_json::to_vec(r),
        };
        bytes.map_err(|e| format!("failed to encode queue record {}: {e}", self.name()))
    }

    /// Record from a WAL op and payload; `None` for an unknown op or a payload that does not parse.
    pub fn decode(op: WalOp, payload: &[u8]) -> Option<Self> {
        fn parse<T: DeserializeOwned>(payload: &[u8]) -> Option<T> {
            serde_json::from_slice(payload).ok()
        }
        Some(match op {
            OP_QUEUED => QueueRecord::Queued(parse(payload)?),
            OP_AMENDED => QueueRecord::Amended(parse(payload)?),
            OP_CANCELED => QueueRecord::Canceled(parse(payload)?),
            OP_EXPIRED => QueueRecord::Expired(parse(payload)?),
            OP_RELEASING => QueueRecord::Releasing(parse(payload)?),
            OP_RELEASED => QueueRecord::Released(parse(payload)?),
            OP_REJECTED => QueueRecord::Rejected(parse(payload)?),
            OP_SEQ => QueueRecord::Seq(parse(payload)?),
            _ => {
                return None;
            }
        })
    }
}

/// Records read when a store opens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replayed {
    /// Decoded records in file order.
    pub records: Vec<QueueRecord>,
    /// Valid records that could not be decoded.
    pub skipped: usize,
}

struct Writer {
    wal: CacheWalManager,
    bytes: u64,
    dirty: bool,
}

/// The store file.
pub struct QueueStore {
    path: PathBuf,
    fsync_on_append: bool,
    inner: Mutex<Writer>,
}

fn manager(path: &Path) -> CacheWalManager {
    CacheWalManager::new(path, QUEUE_WAL_MAGIC, u64::from(QUEUE_WAL_EPOCH)).with_initial_size(INITIAL_FILE_BYTES)
}

impl QueueStore {
    /// Open the store at `path`, creating a file with only the header when there is none, and
    /// read its records.
    pub fn open(path: impl Into<PathBuf>, fsync_on_append: bool) -> Result<(Self, Replayed), String> {
        let path = path.into();
        if !path.exists() {
            write_snapshot(&path, &encode_file(QUEUE_WAL_MAGIC, QUEUE_WAL_EPOCH, &[]))?;
        }
        let raw = replay(&path, QUEUE_WAL_MAGIC, QUEUE_WAL_EPOCH)?;
        let bytes = (WAL_HEADER_LEN as u64) + raw.iter().map(|r| record_len(r.payload.len())).sum::<u64>();
        let mut replayed = Replayed::default();
        for r in &raw {
            match QueueRecord::decode(r.op, &r.payload).filter(|_| r.cache_id == CACHE_ID_QUEUE) {
                Some(rec) => replayed.records.push(rec),
                None => {
                    replayed.skipped += 1;
                }
            }
        }
        let inner = Mutex::new(Writer {
            wal: manager(&path),
            bytes,
            dirty: false,
        });
        Ok((
            Self {
                path,
                fsync_on_append,
                inner,
            },
            replayed,
        ))
    }

    /// File path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Bytes of the header and the records written so far.
    pub fn len_bytes(&self) -> u64 {
        self.inner.lock().bytes
    }

    /// Append a record; with `fsync_on_append`, a record answered to a client is synced before
    /// this returns.
    pub fn append(&self, rec: &QueueRecord) -> Result<(), String> {
        let payload = rec.payload()?;
        let mut w = self.inner.lock();
        w.wal.append(CACHE_ID_QUEUE, rec.op(), now_us(), &payload)?;
        w.bytes += record_len(payload.len());
        if self.fsync_on_append && rec.answers_client() {
            w.wal.fsync()?;
        } else {
            w.dirty = true;
        }
        Ok(())
    }

    /// Sync when records were appended without a sync; failures are logged and retried on the next call.
    pub fn fsync_if_dirty(&self) {
        let mut w = self.inner.lock();
        if !w.dirty {
            return;
        }
        match w.wal.fsync() {
            Ok(()) => {
                w.dirty = false;
            }
            Err(e) => warn!(
                "account.queue: fsync.failed path=\"{}\" err=\"{e}\"",
                self.path.display()
            ),
        }
    }

    /// Replace the file with exactly `records`; return the bytes of the compacted file.
    pub fn compact(&self, records: &[QueueRecord]) -> Result<u64, String> {
        let now = now_us();
        let raw = records
            .iter()
            .map(|r| {
                Ok(DecodedRecord {
                    cache_id: CACHE_ID_QUEUE,
                    op: r.op(),
                    ts_us: now,
                    payload: r.payload()?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let bytes = encode_file(QUEUE_WAL_MAGIC, QUEUE_WAL_EPOCH, &raw);
        let mut w = self.inner.lock();
        // The mapping and the file handle must go before the rename can replace the file.
        w.wal.close();
        let written = write_snapshot(&self.path, &bytes);
        w.wal = manager(&self.path);
        written?;
        w.bytes = bytes.len() as u64;
        w.dirty = false;
        Ok(w.bytes)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::order_cache::tests::sample;
    use std::io::{Seek, SeekFrom, Write};

    pub(crate) fn queued(order_id: u64, seq: u64, release_at_us: u64) -> QueuedRecord {
        let mut order = sample(order_id, &format!("N{order_id}"));
        order.market = Some(kunlun_common::market::Market::CnA);
        order.symbol = "600519".to_string();
        QueuedRecord {
            order,
            seq,
            arrival_us: 1_000 + seq,
            release_at_us,
            target_day: 20_261_105,
            clordid_day: 20_261_105,
            key_fp: 0x0123_4567_89ab_cdef,
        }
    }

    fn every_kind() -> Vec<QueueRecord> {
        vec![
            QueueRecord::Seq(SeqMark { next_seq: 5 }),
            QueueRecord::Queued(queued(10, 5, 2_000)),
            QueueRecord::Amended(AmendedRecord {
                order_id: 10,
                qty: Some(500),
                seq: Some(6),
                updated_us: 3,
                ..AmendedRecord::default()
            }),
            QueueRecord::Releasing(ReleasingRecord {
                order_id: 10,
                at_us: 4,
                clordid: Some("Nnew".to_string()),
                clordid_day: Some(20_261_106),
                key_fp: Some(9),
            }),
            QueueRecord::Released(ReleasedRecord {
                order_id: 10,
                endpoint: 3,
                at_us: 5,
            }),
            QueueRecord::Queued(queued(11, 7, 2_000)),
            QueueRecord::Canceled(ClosedRecord {
                order_id: 11,
                reason: "client".to_string(),
                at_us: 6,
            }),
            QueueRecord::Expired(ClosedRecord {
                order_id: 12,
                reason: "not_released_in_window".to_string(),
                at_us: 7,
            }),
            QueueRecord::Rejected(RejectedRecord {
                order_id: 13,
                code: 5010,
                text: "release: risk".to_string(),
                at_us: 8,
            }),
        ]
    }

    #[test]
    fn a_new_store_is_a_header_and_records_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue").join(QUEUE_WAL_FILE);
        let (store, replayed) = QueueStore::open(&path, true).unwrap();
        assert_eq!(replayed, Replayed::default());
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            WAL_HEADER_LEN as u64,
            "only the header"
        );
        assert_eq!(store.len_bytes(), WAL_HEADER_LEN as u64);
        for rec in every_kind() {
            store.append(&rec).unwrap();
        }
        store.fsync_if_dirty();
        let written = store.len_bytes();
        drop(store);
        let (store, replayed) = QueueStore::open(&path, true).unwrap();
        assert_eq!(replayed.records, every_kind());
        assert_eq!(replayed.skipped, 0);
        assert_eq!(store.len_bytes(), written);
        assert_eq!(store.path(), path);
    }

    #[test]
    fn replay_stops_at_an_incomplete_tail_and_appends_overwrite_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_WAL_FILE);
        let (store, _) = QueueStore::open(&path, false).unwrap();
        let recs = [
            QueueRecord::Queued(queued(1, 1, 10)),
            QueueRecord::Queued(queued(2, 2, 10)),
            QueueRecord::Queued(queued(3, 3, 10)),
        ];
        for r in &recs {
            store.append(r).unwrap();
        }
        store.fsync_if_dirty();
        drop(store);
        // Zero the CRC of the third record, as a write cut short by a crash leaves it.
        let first_two: u64 = recs[..2].iter().map(|r| record_len(r.payload().unwrap().len())).sum();
        let third_end = (WAL_HEADER_LEN as u64) + first_two + record_len(recs[2].payload().unwrap().len());
        let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.seek(SeekFrom::Start(third_end - 4)).unwrap();
        f.write_all(&[0; 4]).unwrap();
        drop(f);

        let (store, replayed) = QueueStore::open(&path, false).unwrap();
        assert_eq!(replayed.records, recs[..2].to_vec());
        assert_eq!(store.len_bytes(), (WAL_HEADER_LEN as u64) + first_two);
        let fourth = QueueRecord::Queued(queued(4, 4, 10));
        store.append(&fourth).unwrap();
        store.fsync_if_dirty();
        drop(store);
        let (_, replayed) = QueueStore::open(&path, false).unwrap();
        assert_eq!(replayed.records, [recs[0].clone(), recs[1].clone(), fourth]);
    }

    #[test]
    fn replay_is_read_only_and_repeatable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_WAL_FILE);
        let (store, _) = QueueStore::open(&path, true).unwrap();
        for rec in every_kind() {
            store.append(&rec).unwrap();
        }
        drop(store);
        let before = std::fs::read(&path).unwrap();
        let (_, first) = QueueStore::open(&path, true).unwrap();
        let (_, second) = QueueStore::open(&path, true).unwrap();
        assert_eq!(first, second);
        assert_eq!(std::fs::read(&path).unwrap(), before, "opening writes nothing");
    }

    #[test]
    fn compaction_keeps_exactly_the_given_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_WAL_FILE);
        let (store, _) = QueueStore::open(&path, true).unwrap();
        for rec in every_kind() {
            store.append(&rec).unwrap();
        }
        let live = [
            QueueRecord::Seq(SeqMark { next_seq: 8 }),
            QueueRecord::Queued(queued(20, 7, 2_000)),
        ];
        let bytes = store.compact(&live).unwrap();
        assert_eq!(bytes, std::fs::metadata(&path).unwrap().len());
        assert_eq!(bytes, store.len_bytes());
        assert!(!dir.path().join("offhours.wal.tmp").exists());
        // Appends continue after the compacted records.
        let next = QueueRecord::Canceled(ClosedRecord {
            order_id: 20,
            reason: "client".to_string(),
            at_us: 9,
        });
        store.append(&next).unwrap();
        drop(store);
        let (_, replayed) = QueueStore::open(&path, true).unwrap();
        assert_eq!(replayed.records, [live[0].clone(), live[1].clone(), next]);
        // Compacting to nothing leaves the header.
        let (store, _) = QueueStore::open(&path, true).unwrap();
        assert_eq!(store.compact(&[]).unwrap(), WAL_HEADER_LEN as u64);
    }

    #[test]
    fn undecodable_records_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_WAL_FILE);
        let raw = [
            DecodedRecord {
                cache_id: CACHE_ID_QUEUE,
                op: WalOp(99),
                ts_us: 1,
                payload: b"{}".to_vec(),
            },
            DecodedRecord {
                cache_id: CACHE_ID_QUEUE,
                op: OP_QUEUED,
                ts_us: 1,
                payload: b"not json".to_vec(),
            },
            DecodedRecord {
                cache_id: CacheId(2),
                op: OP_SEQ,
                ts_us: 1,
                payload: b"{\"next_seq\":3}".to_vec(),
            },
            DecodedRecord {
                cache_id: CACHE_ID_QUEUE,
                op: OP_SEQ,
                ts_us: 1,
                payload: b"{\"next_seq\":3}".to_vec(),
            },
        ];
        std::fs::write(&path, encode_file(QUEUE_WAL_MAGIC, QUEUE_WAL_EPOCH, &raw)).unwrap();
        let (_, replayed) = QueueStore::open(&path, true).unwrap();
        assert_eq!(replayed.records, [QueueRecord::Seq(SeqMark { next_seq: 3 })]);
        assert_eq!(replayed.skipped, 3);
        // Another file's magic or epoch is refused.
        std::fs::write(&path, encode_file(QUEUE_WAL_MAGIC, 2, &[])).unwrap();
        assert!(QueueStore::open(&path, true).is_err());
        std::fs::write(&path, encode_file(b"ACCWAL01", QUEUE_WAL_EPOCH, &[])).unwrap();
        assert!(QueueStore::open(&path, true).is_err());
    }

    #[test]
    fn records_name_their_order_and_their_sync() {
        let kinds = every_kind();
        let names: Vec<_> = kinds.iter().map(QueueRecord::name).collect();
        assert_eq!(
            names,
            [
                "SEQ",
                "QUEUED",
                "AMENDED",
                "RELEASING",
                "RELEASED",
                "QUEUED",
                "CANCELED",
                "EXPIRED",
                "REJECTED"
            ]
        );
        let synced: Vec<_> = kinds
            .iter()
            .filter(|r| r.answers_client())
            .map(QueueRecord::name)
            .collect();
        assert_eq!(synced, ["QUEUED", "AMENDED", "QUEUED", "CANCELED"]);
        assert_eq!(kinds[0].order_id(), None);
        assert_eq!(kinds[8].order_id(), Some(13));
        // Absent amendment fields are not written.
        let json = String::from_utf8(kinds[2].payload().unwrap()).unwrap();
        assert!(!json.contains("price") && json.contains("\"qty\":500"), "{json}");
    }
}
