//! Write-ahead log files: one per generation, `risk-{gen}.wal` in the engine directory, in the
//! `cache_wal` framing with magic [`WAL_MAGIC`] and the generation as the header epoch.
//!
//! ```text
//! {dir}/snapshot.bin           state up to LSN L, starting generation k
//! {dir}/risk-{k}.wal           CheckpointMark{gen:k, last_lsn:L} (LSN L), then LSN L+1, L+2, …
//! {dir}/archive/risk-{j}.wal   earlier generations, kept `retain_days`
//! ```
//!
//! Writing goes through [`kunlun_common::cache_wal::CacheWalManager`] (mmap, preallocated, doubled
//! when full). Reading uses [`scan`], which tells a torn tail from damage in the middle: after the
//! first frame that does not check out, a later frame that does (with an LSN past the last good
//! one) means the damage is not a torn last write, and the file must not be cut silently.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kunlun_common::cache_wal::{CacheId, CacheWalManager, WalOp, WAL_HEADER_LEN, WAL_VERSION};

use crate::record::{split_payload, CACHE_ID};

/// Magic of a risk log file.
pub const WAL_MAGIC: &[u8; 8] = b"ACCRSK01";
/// Directory of archived generations.
pub const ARCHIVE_DIR: &str = "archive";

/// File name of generation `gen`.
pub fn wal_file_name(gen: u64) -> String {
    format!("risk-{gen}.wal")
}

/// Path of generation `gen` in `dir`.
pub fn wal_path(dir: &Path, gen: u64) -> PathBuf {
    dir.join(wal_file_name(gen))
}

/// The archive directory of `dir`.
pub fn archive_dir(dir: &Path) -> PathBuf {
    dir.join(ARCHIVE_DIR)
}

/// Generation of a log file name; `None` for other names.
pub fn parse_wal_gen(name: &str) -> Option<u64> {
    let digits = name.strip_prefix("risk-")?.strip_suffix(".wal")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Generations of the log files directly in `dir`, ascending.
pub fn list_generations(dir: &Path) -> std::io::Result<Vec<u64>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(out);
        }
        Err(e) => {
            return Err(e);
        }
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            if let Some(gen) = entry.file_name().to_str().and_then(parse_wal_gen) {
                out.push(gen);
            }
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// Moves generation `gen` into the archive directory.
pub fn move_to_archive(dir: &Path, gen: u64) -> std::io::Result<()> {
    let to_dir = archive_dir(dir);
    fs::create_dir_all(&to_dir)?;
    let to = to_dir.join(wal_file_name(gen));
    if to.exists() {
        fs::remove_file(&to)?;
    }
    fs::rename(wal_path(dir, gen), to)
}

/// Deletes archived log files last written `retain_days` days ago or earlier; returns how many.
pub fn purge_archive(dir: &Path, retain_days: u32) -> std::io::Result<usize> {
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(u64::from(retain_days) * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut removed = 0;
    let entries = match fs::read_dir(archive_dir(dir)) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(0);
        }
        Err(e) => {
            return Err(e);
        }
    };
    for entry in entries {
        let entry = entry?;
        let is_wal = entry.file_name().to_str().and_then(parse_wal_gen).is_some();
        if is_wal && entry.metadata()?.modified()? <= cutoff {
            fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Appends records to one generation.
pub struct WalWriter {
    mgr: CacheWalManager,
    gen: u64,
}

impl WalWriter {
    /// The writer of generation `gen` in `dir`; the file is created (or opened and continued) on
    /// the first append.
    pub fn new(dir: &Path, gen: u64, prealloc_bytes: usize) -> Self {
        Self {
            mgr: CacheWalManager::new(wal_path(dir, gen), WAL_MAGIC, gen).with_initial_size(prealloc_bytes),
            gen,
        }
    }

    /// Generation.
    pub fn gen(&self) -> u64 {
        self.gen
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        self.mgr.path()
    }

    /// Appends one record (not flushed).
    pub fn append(&mut self, op: u8, ts_us: u64, payload: &[u8]) -> Result<(), String> {
        self.mgr.append(CacheId(CACHE_ID), WalOp(op), ts_us, payload)
    }

    /// Flushes the records written so far.
    pub fn fsync(&self) -> Result<(), String> {
        self.mgr.fsync()
    }

    /// Releases the mapping and the file handle.
    pub fn close(&mut self) {
        self.mgr.close();
    }
}

/// One record read from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedRecord {
    /// Byte offset of the frame.
    pub offset: u64,
    /// Byte offset after the frame.
    pub end: u64,
    /// Operation byte.
    pub op: u8,
    /// Frame timestamp (microseconds since the Unix epoch).
    pub ts_us: u64,
    /// LSN.
    pub lsn: u64,
    /// JSON after the LSN.
    pub json: Vec<u8>,
}

/// What follows the last good record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tail {
    /// Only zeros (unwritten preallocation) or the end of the file.
    Clean,
    /// A torn last write starting at `at`: nothing valid follows it; cutting the file there
    /// loses nothing that was complete.
    Torn {
        /// Byte offset.
        at: u64,
    },
}

/// Why reading stopped before the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalProblem {
    /// A frame that does not check out at `at`, followed by a valid frame at `found_at` with an
    /// LSN past the last good one: damage in the middle of the log.
    Corrupt {
        /// Offset of the bad frame.
        at: u64,
        /// LSN of the last good record (0 without one).
        last_lsn: u64,
        /// Offset of the later valid frame.
        found_at: u64,
        /// Its LSN.
        found_lsn: u64,
    },
    /// The LSN of the record at `at` does not follow its predecessor.
    LsnGap {
        /// Offset.
        at: u64,
        /// Expected LSN.
        expected: u64,
        /// LSN found.
        found: u64,
    },
    /// A valid frame of another record family.
    Foreign {
        /// Offset.
        at: u64,
        /// Its `cache_id`.
        cache_id: u8,
    },
    /// A valid frame whose payload is too short for an LSN.
    NoLsn {
        /// Offset.
        at: u64,
    },
}

impl std::fmt::Display for WalProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WalProblem::Corrupt { at, last_lsn, found_at, found_lsn } =>
                write!(f, "damaged record at byte {at} after LSN {last_lsn}, followed by a valid record (LSN {found_lsn}) at byte {found_at}"),
            WalProblem::LsnGap { at, expected, found } => write!(f, "LSN gap at byte {at}: expected {expected}, found {found}"),
            WalProblem::Foreign { at, cache_id } => write!(f, "record of cache_id {cache_id} at byte {at}"),
            WalProblem::NoLsn { at } => write!(f, "record without an LSN at byte {at}"),
        }
    }
}

/// A file read from start to its first problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalScan {
    /// Generation in the header.
    pub gen: u64,
    /// Records before the first problem.
    pub records: Vec<ScannedRecord>,
    /// Offset after the last good record.
    pub valid_end: u64,
    /// File size.
    pub file_len: u64,
    /// What follows the good records when there is no problem.
    pub tail: Tail,
    /// Why reading stopped early.
    pub problem: Option<WalProblem>,
}

impl WalScan {
    /// LSN of the last good record.
    pub fn last_lsn(&self) -> Option<u64> {
        self.records.last().map(|r| r.lsn)
    }
}

/// A file that cannot be read at all.
#[derive(Debug, thiserror::Error)]
pub enum WalError {
    /// I/O.
    #[error("risk log {path}: {source}")]
    Io {
        /// File.
        path: String,
        /// Cause.
        source: std::io::Error,
    },
    /// Not a risk log, or a different format version.
    #[error("risk log {path}: {reason}")]
    Header {
        /// File.
        path: String,
        /// What is wrong.
        reason: String,
    },
}

struct Frame<'a> {
    end: usize,
    cache_id: u8,
    op: u8,
    ts_us: u64,
    payload: &'a [u8],
}

fn u32_at(buf: &[u8], off: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&buf[off..off + 4]);
    u32::from_le_bytes(b)
}

fn u64_at(buf: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(b)
}

/// The frame at `off` when its length fits and its checksum matches (a zero checksum never
/// matches: the framing reserves it for unwritten space).
fn frame_at(buf: &[u8], off: usize) -> Option<Frame<'_>> {
    if off.checked_add(4)? > buf.len() {
        return None;
    }
    let len = u32_at(buf, off) as usize;
    if len < 10 {
        return None;
    }
    let body_end = off.checked_add(4)?.checked_add(len)?;
    let end = body_end.checked_add(4)?;
    if end > buf.len() {
        return None;
    }
    let body = &buf[off + 4..body_end];
    let crc = u32_at(buf, body_end);
    if crc == 0 || crc32fast::hash(body) != crc {
        return None;
    }
    Some(Frame {
        end,
        cache_id: body[0],
        op: body[1],
        ts_us: u64_at(body, 2),
        payload: &body[10..],
    })
}

/// Reads a log file.
pub fn scan(path: &Path) -> Result<WalScan, WalError> {
    let io = |source| WalError::Io {
        path: path.display().to_string(),
        source,
    };
    let header = |reason: String| WalError::Header {
        path: path.display().to_string(),
        reason,
    };
    let file = File::open(path).map_err(io)?;
    let file_len = file.metadata().map_err(io)?.len();
    if file_len < WAL_HEADER_LEN as u64 {
        return Err(header(format!("{file_len} bytes is shorter than the header")));
    }
    // SAFETY: a read-only mapping of a file no writer of this process has open while it is
    // scanned; it is dropped before this function returns.
    let map = unsafe { memmap2::Mmap::map(&file) }.map_err(io)?;
    let buf: &[u8] = &map;
    if &buf[0..8] != WAL_MAGIC {
        return Err(header(format!(
            "magic {:?} is not a risk log",
            String::from_utf8_lossy(&buf[0..8])
        )));
    }
    let version = u16::from_le_bytes([buf[8], buf[9]]);
    if version != WAL_VERSION {
        return Err(header(format!("unsupported framing version {version}")));
    }
    let gen = u64_at(buf, 10);

    let mut records: Vec<ScannedRecord> = Vec::new();
    let mut off = WAL_HEADER_LEN;
    let mut problem = None;
    while let Some(frame) = frame_at(buf, off) {
        if frame.cache_id != CACHE_ID {
            problem = Some(WalProblem::Foreign {
                at: off as u64,
                cache_id: frame.cache_id,
            });
            break;
        }
        let Ok((lsn, json)) = split_payload(frame.payload) else {
            problem = Some(WalProblem::NoLsn { at: off as u64 });
            break;
        };
        if let Some(prev) = records.last() {
            if lsn != prev.lsn + 1 {
                problem = Some(WalProblem::LsnGap {
                    at: off as u64,
                    expected: prev.lsn + 1,
                    found: lsn,
                });
                break;
            }
        }
        records.push(ScannedRecord {
            offset: off as u64,
            end: frame.end as u64,
            op: frame.op,
            ts_us: frame.ts_us,
            lsn,
            json: json.to_vec(),
        });
        off = frame.end;
    }
    let valid_end = off as u64;
    let mut tail = Tail::Clean;
    if problem.is_none() && buf[off..].iter().any(|b| *b != 0) {
        let last_lsn = records.last().map(|r| r.lsn);
        let later = (off + 1..buf.len().saturating_sub(4)).find_map(|p| {
            let f = frame_at(buf, p)?;
            if f.cache_id != CACHE_ID {
                return None;
            }
            let (lsn, _) = split_payload(f.payload).ok()?;
            last_lsn.is_none_or(|l| lsn > l).then_some((p, lsn))
        });
        match later {
            Some((found_at, found_lsn)) => {
                problem = Some(WalProblem::Corrupt {
                    at: valid_end,
                    last_lsn: last_lsn.unwrap_or(0),
                    found_at: found_at as u64,
                    found_lsn,
                });
            }
            None => {
                tail = Tail::Torn { at: valid_end };
            }
        }
    }
    Ok(WalScan {
        gen,
        records,
        valid_end,
        file_len,
        tail,
        problem,
    })
}

/// Cuts a log file at byte `at` and flushes it. Nothing may have the file mapped.
pub fn cut_file(path: &Path, at: u64) -> std::io::Result<()> {
    let f = OpenOptions::new().write(true).open(path)?;
    f.set_len(at)?;
    f.sync_all()
}

/// Where `risk-wal truncate --at <lsn>` cuts a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatePlan {
    /// Byte offset of the cut.
    pub cut_at: u64,
    /// Readable records removed (their LSNs).
    pub removed: Vec<u64>,
    /// Bytes after the cut (removed records, a damaged remainder and unwritten preallocation).
    pub tail_bytes: u64,
}

/// The cut that removes every record from LSN `at` on: the start of record `at` when it is
/// readable, or the end of the readable records when `at` follows them directly (dropping a
/// damaged remainder).
pub fn plan_truncate(scan: &WalScan, at: u64) -> Result<TruncatePlan, String> {
    let next = scan.last_lsn().map_or(at, |l| l + 1);
    let cut_at = match scan.records.iter().find(|r| r.lsn >= at) {
        Some(r) => r.offset,
        None if at == next => scan.valid_end,
        None => {
            return Err(format!(
                "LSN {at} is beyond the readable records (last {:?})",
                scan.last_lsn()
            ));
        }
    };
    let removed: Vec<u64> = scan
        .records
        .iter()
        .filter(|r| r.offset >= cut_at)
        .map(|r| r.lsn)
        .collect();
    Ok(TruncatePlan {
        cut_at,
        removed,
        tail_bytes: scan.file_len.saturating_sub(cut_at),
    })
}

#[cfg(test)]
mod tests;
