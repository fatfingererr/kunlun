//! Shared cache WAL framing with an mmap write path used by multiple services.
//!
//! Append-only mmap WAL：
//! - INITIAL_MMAP_SIZE = 256 MB
//! - No MAX_MMAP_SIZE cap; capacity doubles as needed until the file system is full.
//!
//! ### File layout
//!
//! ```text
//! Header (18 bytes)：
//!   magic   : 8B  ASCII, defined by each cache (OrderCache `ACCWAL01` / ReplyCache `ACCWAL02` /
//!             order `ORDWAL01` …）
//!   version : 2B  u16 LE, fixed at 1
//!   epoch   : 8B  u64 LE, YYYYMMDD (for example, 20260510; incremented at rollover)
//!
//! Record (each framed separately):
//!   len     : 4B  u32 LE (includes cache_id, op, ts_us, and payload)
//!   cache_id: 1B  u8 (named by the caller's constants module)
//!   op      : 1B  u8 (named by the caller's constants module)
//!   ts_us   : 8B  u64 LE
//!   payload : len-10B (caller-defined encoding, often rkyv serialization)
//!   crc32   : 4B  u32 LE（crc32fast over [cache_id..payload]）
//! ```
//!
//! Design notes:
//!
//! - Callers provide `magic` at construction; each cache uses a distinct value to
//!   prevent reading another cache's WAL.
//! - `cache_id` and `op` are u8 newtypes; callers define semantic constants locally
//!   instead of sharing an enum across services.
//! - Framing or CRC errors are treated as a truncated tail; replay stops without panicking.
//! - Callers supply the epoch, usually a YYYYMMDD value such as 20260510.

#![allow(dead_code)]

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

use memmap2::MmapMut;

pub mod snapshot;

/// `cache_id` identifies record type within a WAL file; callers define its semantic constants.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheId(pub u8);

impl CacheId {
    #[inline]
    pub const fn new(b: u8) -> Self {
        Self(b)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// `op` identifies the operation applied to a record payload; callers define its semantic constants.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WalOp(pub u8);

impl WalOp {
    #[inline]
    pub const fn new(b: u8) -> Self {
        Self(b)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

/// WAL header length: eight-byte magic, two-byte version, and eight-byte epoch.
pub const WAL_HEADER_LEN: usize = 8 + 2 + 8;
/// WAL version, currently one; increment only when framing changes.
pub const WAL_VERSION: u16 = 1;
/// Initial mmap size (256 MB); doubles as needed until storage is exhausted.
pub const INITIAL_MMAP_SIZE: usize = 256 * 1024 * 1024;

/// Decoded WAL record for replay.
#[derive(Debug, Clone)]
pub struct DecodedRecord {
    pub cache_id: CacheId,
    pub op: WalOp,
    pub ts_us: u64,
    pub payload: Vec<u8>,
}

/// Manager for a WAL file, holding its mmap and write_offset.
///
/// Does not provide its own thread safety. Callers usually wrap it in
/// `Mutex<CacheWalManager>` and hold the lock briefly for append, fsync, truncate,
/// or checkpoint operations.
pub struct CacheWalManager {
    path: PathBuf,
    magic: [u8; 8],
    epoch: u64,
    file: Option<File>,
    mmap: Option<MmapMut>,
    capacity: usize,
    write_offset: usize,
    /// Preallocated size of a new file; doubles when more capacity is needed.
    initial_size: usize,
}

impl CacheWalManager {
    /// Creates a manager without opening a file; mmap initializes on the first append.
    pub fn new(path: impl AsRef<Path>, magic: &[u8; 8], epoch: u64) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            magic: *magic,
            epoch,
            file: None,
            mmap: None,
            capacity: 0,
            write_offset: 0,
            initial_size: INITIAL_MMAP_SIZE,
        }
    }

    /// Sets preallocation for new files (default [`INITIAL_MMAP_SIZE`], minimum
    /// header plus 4 KiB). Tests and small deployments can lower it before first append.
    pub fn with_initial_size(mut self, bytes: usize) -> Self {
        self.initial_size = bytes.max(WAL_HEADER_LEN + 4096);
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Flushes all dirty pages with msync. Returns Err on failure; callers usually
    /// warn and retry on the next cycle.
    pub fn fsync(&self) -> Result<(), String> {
        if let Some(ref mmap) = self.mmap {
            mmap.flush().map_err(|e| format!("WAL msync failed: {}", e))?;
        }
        Ok(())
    }

    /// Truncates the mmap to an empty WAL with only its header after a checkpoint.
    pub fn truncate(&mut self) -> Result<(), String> {
        self.ensure_mmap()?;
        self.write_offset = WAL_HEADER_LEN;
        if let Some(ref mut mmap) = self.mmap {
            // Set the first four bytes after the header to zero so replay scanning stops.
            if mmap.len() >= WAL_HEADER_LEN + 4 {
                mmap[WAL_HEADER_LEN..WAL_HEADER_LEN + 4].copy_from_slice(&[0u8; 4]);
            }
            mmap.flush().map_err(|e| format!("WAL truncate flush failed: {}", e))?;
        }
        Ok(())
    }

    /// Unmaps the file completely, releasing its handle for a new path.
    pub fn close(&mut self) {
        self.mmap = None;
        self.file = None;
        self.capacity = 0;
        self.write_offset = 0;
    }

    /// Appends one record. On error, callers log a warning without treating it as fatal.
    pub fn append(&mut self, cache_id: CacheId, op: WalOp, ts_us: u64, payload: &[u8]) -> Result<(), String> {
        self.ensure_mmap()?;
        let body_len = 1 + 1 + 8 + payload.len();
        let body_len_u32 = u32::try_from(body_len).map_err(|_| "WAL payload too large".to_string())?;
        let total = 4 + body_len + 4;

        if self.write_offset + total > self.capacity {
            self.grow(self.write_offset + total)?;
        }

        let mmap = self.mmap.as_mut().expect("mmap initialized");
        let off = self.write_offset;
        mmap[off..off + 4].copy_from_slice(&body_len_u32.to_le_bytes());
        let mut p = off + 4;
        mmap[p] = cache_id.raw();
        p += 1;
        mmap[p] = op.raw();
        p += 1;
        mmap[p..p + 8].copy_from_slice(&ts_us.to_le_bytes());
        p += 8;
        mmap[p..p + payload.len()].copy_from_slice(payload);
        p += payload.len();

        let crc = crc32fast::hash(&mmap[off + 4..off + 4 + body_len]);
        mmap[p..p + 4].copy_from_slice(&crc.to_le_bytes());

        self.write_offset = off + total;
        Ok(())
    }

    /// Ensures mmap is initialized, validating magic, version, and epoch for an existing file.
    fn ensure_mmap(&mut self) -> Result<(), String> {
        if self.mmap.is_some() {
            return Ok(());
        }

        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("failed to create WAL directory: {}", e))?;
        }

        let exists = self.path.exists();
        let existing_len = if exists {
            fs::metadata(&self.path)
                .map_err(|e| format!("failed to read WAL metadata: {}", e))?
                .len() as usize
        } else {
            0
        };

        if existing_len > 0 {
            if existing_len < WAL_HEADER_LEN {
                return Err("incomplete WAL header".to_string());
            }

            let mut header_buf = [0u8; WAL_HEADER_LEN];
            let mut f = File::open(&self.path).map_err(|e| format!("failed to open WAL file: {}", e))?;
            f.read_exact(&mut header_buf)
                .map_err(|e| format!("failed to read WAL header: {}", e))?;

            if header_buf[0..8] != self.magic {
                return Err(format!(
                    "WAL magic mismatch: expected={:?}, actual={:?}",
                    self.magic,
                    &header_buf[0..8]
                ));
            }
            let version = u16::from_le_bytes(header_buf[8..10].try_into().unwrap());
            if version != WAL_VERSION {
                return Err(format!("unsupported WAL version: {}", version));
            }
            let epoch_in_file = u64::from_le_bytes(header_buf[10..18].try_into().unwrap());
            if epoch_in_file != self.epoch {
                return Err(format!(
                    "WAL epoch mismatch: expected={}, actual={}",
                    self.epoch, epoch_in_file
                ));
            }

            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.path)
                .map_err(|e| format!("failed to open WAL file: {}", e))?;

            let cap = existing_len.max(self.initial_size);
            if cap > existing_len {
                file.set_len(cap as u64)
                    .map_err(|e| format!("failed to expand WAL file: {}", e))?;
            }

            let mmap = unsafe { MmapMut::map_mut(&file).map_err(|e| format!("failed to mmap WAL: {}", e))? };

            let actual_end = scan_end_offset(&mmap, WAL_HEADER_LEN);
            self.write_offset = actual_end;
            self.capacity = cap;
            self.file = Some(file);
            self.mmap = Some(mmap);
        } else {
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(true)
                .open(&self.path)
                .map_err(|e| format!("failed to create WAL file: {}", e))?;
            file.set_len(self.initial_size as u64)
                .map_err(|e| format!("failed to set WAL file size: {}", e))?;

            let mut mmap = unsafe { MmapMut::map_mut(&file).map_err(|e| format!("failed to mmap WAL: {}", e))? };
            mmap[0..8].copy_from_slice(&self.magic);
            mmap[8..10].copy_from_slice(&WAL_VERSION.to_le_bytes());
            mmap[10..18].copy_from_slice(&self.epoch.to_le_bytes());
            self.write_offset = WAL_HEADER_LEN;
            self.capacity = self.initial_size;
            self.file = Some(file);
            self.mmap = Some(mmap);
        }
        Ok(())
    }

    /// Doubles capacity when needed.
    fn grow(&mut self, needed: usize) -> Result<(), String> {
        let mut new_cap = self.capacity.max(self.initial_size);
        while new_cap < needed {
            new_cap = new_cap.saturating_mul(2).max(needed);
        }

        self.mmap = None;
        let file = self.file.as_ref().ok_or("WAL file not open")?;
        file.set_len(new_cap as u64)
            .map_err(|e| format!("failed to expand WAL file: {}", e))?;
        let mmap = unsafe { MmapMut::map_mut(file).map_err(|e| format!("failed to remap WAL: {}", e))? };
        self.capacity = new_cap;
        self.mmap = Some(mmap);
        Ok(())
    }
}

/// Scans a file from after its header to find the end of valid records.
fn scan_end_offset(buf: &[u8], start: usize) -> usize {
    let mut off = start;
    while off + 4 <= buf.len() {
        let len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4]));
        if len == 0 {
            break;
        }
        let body_end = off + 4 + (len as usize);
        let record_end = body_end + 4;
        if record_end > buf.len() {
            break;
        }
        let payload_crc = u32::from_le_bytes(buf[body_end..record_end].try_into().unwrap_or([0; 4]));
        if payload_crc == 0 {
            break;
        }
        let computed = crc32fast::hash(&buf[off + 4..body_end]);
        if computed != payload_crc {
            break;
        }
        off = record_end;
    }
    off
}

/// Reads all valid records from a WAL file.
///
/// If `expected_epoch` is set, the header epoch must match or an Err is returned.
/// A framing or CRC error is treated as a truncated tail: replay stops and returns
/// the records already read.
///
/// Scans a read-only mmap. Most of a preallocated file ([`INITIAL_MMAP_SIZE`]) is
/// unwritten zeros; only touched pages enter memory, avoiding a whole-file copy.
pub fn replay(path: &Path, magic: &[u8; 8], expected_epoch: Option<u64>) -> Result<(Vec<DecodedRecord>, u64), String> {
    if !path.exists() {
        return Ok((Vec::new(), expected_epoch.unwrap_or(0)));
    }
    let file = File::open(path).map_err(|e| format!("failed to open WAL file: {}", e))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("failed to read WAL file metadata: {}", e))?
        .len();
    if file_len < WAL_HEADER_LEN as u64 {
        return Err("incomplete WAL header".to_string());
    }
    // SAFETY: Read-only mapping. The writer in this process only appends and uses
    // CRC to identify valid records. The mapping is released before returning,
    // and returned records own copies of their data.
    let map = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("failed to map WAL file: {}", e))?;
    let buf: &[u8] = &map;
    if &buf[0..8] != magic {
        return Err(format!(
            "WAL magic mismatch: expected={:?}, actual={:?}",
            magic,
            &buf[0..8]
        ));
    }
    let version = u16::from_le_bytes(buf[8..10].try_into().unwrap());
    if version != WAL_VERSION {
        return Err(format!("unsupported WAL version: {}", version));
    }
    let epoch = u64::from_le_bytes(buf[10..18].try_into().unwrap());
    if let Some(exp) = expected_epoch {
        if epoch != exp {
            return Err(format!("WAL epoch mismatch: expected={}, actual={}", exp, epoch));
        }
    }

    let mut records = Vec::new();
    let mut off = WAL_HEADER_LEN;
    while off + 4 <= buf.len() {
        let len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
        if len == 0 {
            break;
        }
        if len < 1 + 1 + 8 {
            break;
        }
        let body_end = off + 4 + len;
        let record_end = body_end + 4;
        if record_end > buf.len() {
            break;
        }
        let body = &buf[off + 4..body_end];
        let stored_crc = u32::from_le_bytes(buf[body_end..record_end].try_into().unwrap());
        if stored_crc == 0 {
            break;
        }
        let computed = crc32fast::hash(body);
        if computed != stored_crc {
            break;
        }
        let cache_id = CacheId(body[0]);
        let op = WalOp(body[1]);
        let ts_us = u64::from_le_bytes(body[2..10].try_into().unwrap());
        let payload = body[10..].to_vec();
        records.push(DecodedRecord {
            cache_id,
            op,
            ts_us,
            payload,
        });
        off = record_end;
    }

    Ok((records, epoch))
}

/// One record read by [`read_from`], with the byte offset right after it.
#[derive(Debug, Clone)]
pub struct PositionedRecord {
    /// The record.
    pub record: DecodedRecord,
    /// Byte offset of the next record.
    pub end: u64,
}

/// Records read by [`read_from`].
#[derive(Debug, Clone, Default)]
pub struct ReadFrom {
    /// Valid records in file order.
    pub records: Vec<PositionedRecord>,
    /// Byte offset after the last valid record read (the requested offset when none was read;
    /// at least [`WAL_HEADER_LEN`] once the header was checked).
    pub end: u64,
}

/// Reads at most `max_records` valid records of a WAL file starting at byte `offset`; an offset
/// inside the header starts at the first record.
///
/// Unlike [`replay`] this uses ordinary buffered reads instead of a mapping, so a reader in
/// another task never holds a view of a file that its writer may grow. A missing file reads as
/// empty. Reading stops at the first framing or CRC error, which is also how the end of the
/// records written so far looks while the writer is appending; reading again from
/// [`ReadFrom::end`] later picks up the records completed in the meantime.
pub fn read_from(
    path: &Path,
    magic: &[u8; 8],
    expected_epoch: Option<u64>,
    offset: u64,
    max_records: usize,
) -> Result<ReadFrom, String> {
    use std::io::{BufReader, Seek, SeekFrom};

    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadFrom {
                records: Vec::new(),
                end: offset,
            });
        }
        Err(e) => {
            return Err(format!("failed to open WAL file: {}", e));
        }
    };
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut header = [0u8; WAL_HEADER_LEN];
    if let Err(e) = reader.read_exact(&mut header) {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            return Ok(ReadFrom {
                records: Vec::new(),
                end: offset,
            });
        }
        return Err(format!("failed to read WAL header: {}", e));
    }
    if &header[0..8] != magic {
        return Err(format!(
            "WAL magic mismatch: expected={:?}, actual={:?}",
            magic,
            &header[0..8]
        ));
    }
    let version = u16::from_le_bytes([header[8], header[9]]);
    if version != WAL_VERSION {
        return Err(format!("unsupported WAL version: {}", version));
    }
    let epoch = u64::from_le_bytes(header[10..18].try_into().unwrap_or([0; 8]));
    if let Some(exp) = expected_epoch {
        if epoch != exp {
            return Err(format!("WAL epoch mismatch: expected={}, actual={}", exp, epoch));
        }
    }
    let start = offset.max(WAL_HEADER_LEN as u64);
    reader
        .seek(SeekFrom::Start(start))
        .map_err(|e| format!("failed to seek WAL file: {}", e))?;
    let mut out = ReadFrom {
        records: Vec::new(),
        end: start,
    };
    let mut len_buf = [0u8; 4];
    while out.records.len() < max_records {
        if reader.read_exact(&mut len_buf).is_err() {
            break;
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len < 1 + 1 + 8 {
            break;
        }
        let mut body = vec![0u8; len + 4];
        if reader.read_exact(&mut body).is_err() {
            break;
        }
        let stored_crc = u32::from_le_bytes(body[len..len + 4].try_into().unwrap_or([0; 4]));
        if stored_crc == 0 || crc32fast::hash(&body[..len]) != stored_crc {
            break;
        }
        body.truncate(len);
        let ts_us = u64::from_le_bytes(body[2..10].try_into().unwrap_or([0; 8]));
        let record = DecodedRecord {
            cache_id: CacheId(body[0]),
            op: WalOp(body[1]),
            ts_us,
            payload: body[10..].to_vec(),
        };
        out.end += (4 + len + 4) as u64;
        out.records.push(PositionedRecord { record, end: out.end });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const TEST_MAGIC_A: &[u8; 8] = b"TSTWAL01";
    const TEST_MAGIC_B: &[u8; 8] = b"TSTWAL02";

    fn now_us() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64
    }

    #[test]
    fn append_then_replay_round_trip() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("test.wal");
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510);
        let payload = vec![1u8, 2, 3, 4, 5];
        mgr.append(CacheId(1), WalOp(1), now_us(), &payload).unwrap();
        mgr.append(CacheId(2), WalOp(2), now_us(), &[9u8; 32]).unwrap();
        mgr.fsync().unwrap();
        drop(mgr);

        let (records, epoch) = replay(&path, TEST_MAGIC_A, Some(20260510)).unwrap();
        assert_eq!(epoch, 20260510);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].cache_id, CacheId(1));
        assert_eq!(records[0].op, WalOp(1));
        assert_eq!(records[0].payload, payload);
        assert_eq!(records[1].cache_id, CacheId(2));
        assert_eq!(records[1].payload, vec![9u8; 32]);
    }

    #[test]
    fn small_initial_size_grows_and_replays() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("small.wal");
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510).with_initial_size(8 * 1024);
        for i in 0..200u32 {
            mgr.append(CacheId(1), WalOp(1), now_us(), &i.to_le_bytes().repeat(16))
                .unwrap();
        }
        mgr.fsync().unwrap();
        drop(mgr);
        assert!(
            std::fs::metadata(&path).unwrap().len() < (INITIAL_MMAP_SIZE as u64),
            "should not preallocate the default size"
        );
        let (records, _) = replay(&path, TEST_MAGIC_A, Some(20260510)).unwrap();
        assert_eq!(records.len(), 200);
        assert_eq!(records[199].payload, 199u32.to_le_bytes().repeat(16));
        // Reopen an existing file and continue appending.
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510).with_initial_size(8 * 1024);
        mgr.append(CacheId(2), WalOp(2), now_us(), b"tail").unwrap();
        mgr.fsync().unwrap();
        drop(mgr);
        let (records, _) = replay(&path, TEST_MAGIC_A, Some(20260510)).unwrap();
        assert_eq!(records.len(), 201);
        assert_eq!(records[200].payload, b"tail".to_vec());
    }

    #[test]
    fn replay_rejects_wrong_magic() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("test.wal");
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510);
        mgr.append(CacheId(1), WalOp(1), 1, &[0u8; 4]).unwrap();
        drop(mgr);

        let err = replay(&path, TEST_MAGIC_B, None).unwrap_err();
        assert!(err.contains("magic"));
    }

    #[test]
    fn replay_rejects_wrong_epoch() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("test.wal");
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510);
        mgr.append(CacheId(1), WalOp(1), 1, &[0u8; 4]).unwrap();
        drop(mgr);

        let err = replay(&path, TEST_MAGIC_A, Some(20260511)).unwrap_err();
        assert!(err.contains("epoch"));
    }

    #[test]
    fn truncate_clears_records() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("test.wal");
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510);
        mgr.append(CacheId(1), WalOp(1), 1, &[0u8; 4]).unwrap();
        mgr.truncate().unwrap();
        mgr.fsync().unwrap();
        drop(mgr);

        let (records, _epoch) = replay(&path, TEST_MAGIC_A, Some(20260510)).unwrap();
        assert!(records.is_empty());
    }

    #[test]
    fn replay_skips_after_corruption() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("test.wal");
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510);
        mgr.append(CacheId(1), WalOp(1), 1, &[0xAAu8; 8]).unwrap();
        mgr.append(CacheId(1), WalOp(1), 2, &[0xBBu8; 8]).unwrap();
        mgr.fsync().unwrap();
        drop(mgr);

        // Corrupt the second record's CRC by changing its final four bytes to 0xFF.
        use std::io::{Seek, SeekFrom, Write};
        let mut f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let total_size = fs::metadata(&path).unwrap().len();
        // Locate the second record's CRC. The mmap is larger than the written data,
        // so find the actual write_offset before overwriting the last four bytes.
        // scan_end_offset should return 18 + (4+10+8) + (4+10+8) + 4*2 = 62.
        let mut buf = vec![0u8; total_size as usize];
        f.seek(SeekFrom::Start(0)).unwrap();
        f.read_exact(&mut buf).unwrap();
        let end = scan_end_offset(&buf, WAL_HEADER_LEN);
        // Set the second record's CRC (end-4..end) to 0xFFFFFFFF.
        f.seek(SeekFrom::Start((end - 4) as u64)).unwrap();
        f.write_all(&[0xFFu8; 4]).unwrap();
        drop(f);

        let (records, _epoch) = replay(&path, TEST_MAGIC_A, Some(20260510)).unwrap();
        // The second record is discarded; only the first remains.
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].ts_us, 1);
    }

    #[test]
    fn read_from_resumes_at_byte_offsets_while_the_writer_appends() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("test.wal");
        assert_eq!(
            read_from(&path, TEST_MAGIC_A, None, 0, 10).unwrap().end,
            0,
            "a missing file is empty"
        );
        let mut mgr = CacheWalManager::new(&path, TEST_MAGIC_A, 20260510).with_initial_size(8192);
        mgr.append(CacheId(1), WalOp(1), 1, &[1u8; 3]).unwrap();
        mgr.append(CacheId(2), WalOp(1), 2, &[2u8; 5]).unwrap();
        // Read while the writer still holds its mapping.
        let first = read_from(&path, TEST_MAGIC_A, Some(20260510), 0, 1).unwrap();
        assert_eq!(first.records.len(), 1);
        assert_eq!(first.records[0].record.cache_id, CacheId(1));
        assert_eq!(first.end, (WAL_HEADER_LEN + 4 + 10 + 3 + 4) as u64);
        assert_eq!(first.records[0].end, first.end);
        let rest = read_from(&path, TEST_MAGIC_A, Some(20260510), first.end, 10).unwrap();
        assert_eq!(rest.records.len(), 1);
        assert_eq!(rest.records[0].record.payload, vec![2u8; 5]);
        let nothing = read_from(&path, TEST_MAGIC_A, Some(20260510), rest.end, 10).unwrap();
        assert!(nothing.records.is_empty());
        assert_eq!(nothing.end, rest.end);
        // A record appended later is picked up from the same offset, across a growth of the file.
        mgr.append(CacheId(3), WalOp(1), 3, &[3u8; 10_000]).unwrap();
        let grown = read_from(&path, TEST_MAGIC_A, Some(20260510), rest.end, 10).unwrap();
        assert_eq!(grown.records.len(), 1);
        assert_eq!(grown.records[0].record.ts_us, 3);
        assert!(read_from(&path, TEST_MAGIC_B, None, 0, 10).is_err());
        assert!(read_from(&path, TEST_MAGIC_A, Some(20260511), 0, 10).is_err());
        let (all, _) = replay(&path, TEST_MAGIC_A, Some(20260510)).unwrap();
        assert_eq!(all.len(), 3);
    }
}
