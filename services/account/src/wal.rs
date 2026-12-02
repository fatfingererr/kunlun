//! WAL handle shared by the order and report caches.
//!
//! Uses the `kunlun_common::cache_wal` file format: append-only mmap with a trading-day epoch
//! in the header. Each trading day has a directory containing `order_cache.wal` and `reply_cache.wal`.
//!
//! - Writes synchronously update mmap in the caller's thread. The fsync thread flushes them
//!   periodically; the operating system also writes dirty mmap pages after process termination.
//! - Recovery scans a read-only mmap through the first invalid record without loading the entire
//!   preallocated file into memory.
//! - With `[wal] enabled = false`, writes are no-ops and caches exist only in memory.
//! - [`replay`] checks the header epoch against the caller's: a trading day for the cache WALs,
//!   a fixed value for files that belong to no day (the off-hours queue store).
//! - [`encode_file`] builds a whole file in memory for writers that replace a file at once.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use memmap2::Mmap;
use parking_lot::Mutex;
use tracing::warn;

use kunlun_common::cache_wal::{CacheId, CacheWalManager, DecodedRecord, WalOp, WAL_HEADER_LEN, WAL_VERSION};

use crate::util::now_us;

/// Order-cache WAL magic.
pub const ORDER_WAL_MAGIC: &[u8; 8] = b"ACCWAL01";
/// Report-cache WAL magic.
pub const REPLY_WAL_MAGIC: &[u8; 8] = b"ACCWAL02";
/// Order-cache WAL filename.
pub const ORDER_WAL_FILE: &str = "order_cache.wal";
/// Report-cache WAL filename.
pub const REPLY_WAL_FILE: &str = "reply_cache.wal";

/// Trading-day directory: `{data_dir}/{YYYYMMDD}`.
pub fn day_dir(data_dir: &Path, day: u32) -> PathBuf {
    data_dir.join(format!("{day:08}"))
}

/// Write handle for one WAL file.
pub struct WalHandle {
    name: &'static str,
    magic: [u8; 8],
    inner: Mutex<Option<CacheWalManager>>,
    dirty: AtomicBool,
}

impl WalHandle {
    /// Open a handle; the mmap is created on first write. `None` disables the WAL.
    pub fn new(name: &'static str, magic: &[u8; 8], path: Option<PathBuf>, epoch: u32) -> Self {
        Self {
            name,
            magic: *magic,
            inner: Mutex::new(path.map(|p| CacheWalManager::new(p, magic, epoch as u64))),
            dirty: AtomicBool::new(false),
        }
    }

    /// Create a disabled handle.
    pub fn disabled(name: &'static str, magic: &[u8; 8]) -> Self {
        Self::new(name, magic, None, 0)
    }

    /// Whether the WAL is enabled.
    pub fn is_enabled(&self) -> bool {
        self.inner.lock().is_some()
    }

    /// Current file path.
    pub fn path(&self) -> Option<PathBuf> {
        self.inner.lock().as_ref().map(|m| m.path().to_path_buf())
    }

    /// Append a record; log failures as warnings because memory remains authoritative. Return whether the write succeeded.
    pub fn append(&self, cache_id: CacheId, op: WalOp, payload: &[u8]) -> bool {
        let mut g = self.inner.lock();
        let Some(mgr) = g.as_mut() else {
            return false;
        };
        match mgr.append(cache_id, op, now_us(), payload) {
            Ok(()) => {
                self.dirty.store(true, Ordering::Release);
                true
            }
            Err(e) => {
                warn!("account.wal: append.failed wal={} err=\"{e}\"", self.name);
                false
            }
        }
    }

    /// Flush when new records have been written.
    pub fn fsync_if_dirty(&self) {
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        let g = self.inner.lock();
        if let Some(mgr) = g.as_ref() {
            if let Err(e) = mgr.fsync() {
                self.dirty.store(true, Ordering::Release);
                warn!("account.wal: fsync.failed wal={} err=\"{e}\"", self.name);
            }
        }
    }

    /// Rotate to a new file at trading-day rollover; do nothing when disabled.
    pub fn rotate(&self, path: PathBuf, epoch: u32) {
        let mut g = self.inner.lock();
        if let Some(old) = g.as_mut() {
            if let Err(e) = old.fsync() {
                warn!("account.wal: rotate.fsync.failed wal={} err=\"{e}\"", self.name);
            }
            old.close();
            *g = Some(CacheWalManager::new(path, &self.magic, epoch as u64));
            self.dirty.store(false, Ordering::Release);
        }
    }
}

/// Read valid records from a WAL file; return an empty list when the file does not exist.
///
/// Scan a read-only mmap; zero length, a CRC mismatch, or an out-of-bounds record ends the scan.
/// Reject a header epoch that differs from `expected_epoch` to avoid loading another day's data.
pub fn replay(path: &Path, magic: &[u8; 8], expected_epoch: u32) -> Result<Vec<DecodedRecord>, String> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(e) => {
            return Err(format!("failed to open WAL {}: {e}", path.display()));
        }
    };
    let len = file
        .metadata()
        .map_err(|e| format!("failed to read WAL metadata: {e}"))?
        .len();
    if len == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: Recovery runs during startup with no other writer; it only reads and retains no pointer.
    let map = unsafe { Mmap::map(&file) }.map_err(|e| format!("failed to mmap WAL {}: {e}", path.display()))?;
    decode_records(&map, magic, expected_epoch)
}

/// Bytes one record takes in a WAL file: length, cache_id, op, timestamp, payload, and CRC.
pub fn record_len(payload_len: usize) -> u64 {
    (4 + 1 + 1 + 8 + payload_len + 4) as u64
}

/// Bytes of a complete WAL file: the header with `magic` and `epoch`, then `records` framed as
/// [`replay`] reads them.
pub fn encode_file(magic: &[u8; 8], epoch: u32, records: &[DecodedRecord]) -> Vec<u8> {
    let body: usize = records.iter().map(|r| record_len(r.payload.len()) as usize).sum();
    let mut out = Vec::with_capacity(WAL_HEADER_LEN + body);
    out.extend_from_slice(magic);
    out.extend_from_slice(&WAL_VERSION.to_le_bytes());
    out.extend_from_slice(&u64::from(epoch).to_le_bytes());
    for r in records {
        let start = out.len() + 4;
        out.extend_from_slice(&((1 + 1 + 8 + r.payload.len()) as u32).to_le_bytes());
        out.push(r.cache_id.0);
        out.push(r.op.0);
        out.extend_from_slice(&r.ts_us.to_le_bytes());
        out.extend_from_slice(&r.payload);
        let crc = crc32fast::hash(&out[start..]);
        out.extend_from_slice(&crc.to_le_bytes());
    }
    out
}

fn decode_records(buf: &[u8], magic: &[u8; 8], expected_epoch: u32) -> Result<Vec<DecodedRecord>, String> {
    if buf.len() < WAL_HEADER_LEN {
        return Err("incomplete WAL header".to_string());
    }
    if &buf[0..8] != magic {
        return Err("WAL magic mismatch".to_string());
    }
    let version = u16::from_le_bytes([buf[8], buf[9]]);
    if version != WAL_VERSION {
        return Err(format!("unsupported WAL version: {version}"));
    }
    let mut epoch_bytes = [0u8; 8];
    epoch_bytes.copy_from_slice(&buf[10..18]);
    let epoch = u64::from_le_bytes(epoch_bytes);
    if epoch != expected_epoch as u64 {
        return Err(format!("WAL epoch mismatch: expected={expected_epoch} actual={epoch}"));
    }
    let mut out = Vec::new();
    let mut off = WAL_HEADER_LEN;
    while off + 4 <= buf.len() {
        let len = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
        if len < 10 {
            break;
        }
        let body_end = off + 4 + len;
        let record_end = body_end + 4;
        if record_end > buf.len() {
            break;
        }
        let body = &buf[off + 4..body_end];
        let stored = u32::from_le_bytes([buf[body_end], buf[body_end + 1], buf[body_end + 2], buf[body_end + 3]]);
        if stored == 0 || stored != crc32fast::hash(body) {
            break;
        }
        let mut ts = [0u8; 8];
        ts.copy_from_slice(&body[2..10]);
        out.push(DecodedRecord {
            cache_id: CacheId(body[0]),
            op: WalOp(body[1]),
            ts_us: u64::from_le_bytes(ts),
            payload: body[10..].to_vec(),
        });
        off = record_end;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_then_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = day_dir(dir.path(), 20_260_105).join(ORDER_WAL_FILE);
        let wal = WalHandle::new("order", ORDER_WAL_MAGIC, Some(path.clone()), 20_260_105);
        assert!(wal.append(CacheId(1), WalOp(2), b"hello"));
        assert!(wal.append(CacheId(1), WalOp(3), b"world"));
        wal.fsync_if_dirty();
        drop(wal);
        let recs = replay(&path, ORDER_WAL_MAGIC, 20_260_105).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].op, WalOp(2));
        assert_eq!(recs[1].payload, b"world");
        assert!(replay(&path, ORDER_WAL_MAGIC, 20_260_106).is_err());
        assert!(replay(&path, REPLY_WAL_MAGIC, 20_260_105).is_err());
    }

    #[test]
    fn encoded_files_replay_like_appended_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("encoded.wal");
        let recs = vec![
            DecodedRecord {
                cache_id: CacheId(1),
                op: WalOp(2),
                ts_us: 7,
                payload: b"hello".to_vec(),
            },
            DecodedRecord {
                cache_id: CacheId(1),
                op: WalOp(3),
                ts_us: 8,
                payload: Vec::new(),
            },
        ];
        let bytes = encode_file(ORDER_WAL_MAGIC, 1, &recs);
        assert_eq!(
            bytes.len() as u64,
            WAL_HEADER_LEN as u64 + record_len(5) + record_len(0)
        );
        std::fs::write(&path, &bytes).unwrap();
        let back = replay(&path, ORDER_WAL_MAGIC, 1).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(
            (back[0].op, back[0].ts_us, back[0].payload.as_slice()),
            (WalOp(2), 7, b"hello".as_slice())
        );
        assert_eq!((back[1].op, back[1].payload.len()), (WalOp(3), 0));
        // An appending writer continues after the encoded records.
        let wal = WalHandle::new("order", ORDER_WAL_MAGIC, Some(path.clone()), 1);
        assert!(wal.append(CacheId(1), WalOp(4), b"more"));
        wal.fsync_if_dirty();
        drop(wal);
        assert_eq!(replay(&path, ORDER_WAL_MAGIC, 1).unwrap().len(), 3);
        assert!(replay(&path, ORDER_WAL_MAGIC, 2).is_err());
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(replay(&dir.path().join("none.wal"), ORDER_WAL_MAGIC, 1)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn disabled_handle_is_noop() {
        let wal = WalHandle::disabled("order", ORDER_WAL_MAGIC);
        assert!(!wal.is_enabled());
        assert!(!wal.append(CacheId(1), WalOp(1), b"x"));
        wal.fsync_if_dirty();
    }
}
