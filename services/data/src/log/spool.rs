//! Spool: local JSONL files that take batches the database cannot take.
//!
//! ```text
//! writer ─ batch still failing after [writer] max_retry_ms ─► Spool::absorb ─► spool-0000000042.jsonl
//!            │ Ok: appended and fsynced; the writer acknowledges the batch
//!            │ Err (full at [spool] max_bytes, or I/O): the writer holds the batch (backpressure)
//!            ▼
//! replayer ─ database ready ─► sealed files, oldest first ─► stores ─► file deleted
//! ```
//!
//! # Files
//!
//! `{data_dir}/spool/spool-{N}.jsonl`, `N` zero-padded and increasing in creation order. The first
//! line is a header with the format version; every further line is one row with all its columns,
//! tagged with its table:
//!
//! ```json
//! {"kunlun_spool":3,"created_us":1767600000000000}
//! {"table":"log_event","boot_id":42,"seq":7,"ts_us":1767600000000000,"received_us":1767600000000100,"service":"account","source":"account_order","level":"INFO","text":"…",…}
//! {"table":"audit_event","boot_id":42,"seq":8,"ts_us":1767600000000000,"received_us":1767600000000100,"service":"account","kind":"order_accepted",…}
//! {"table":"position_pnl","boot_id":77,"service":"position","batch_seq":5,"received_us":1767600000000100,"trading_day":20261030,"market":2,"level":0,"node_key":"T",…}
//! ```
//!
//! | Format | Tables |
//! |---|---|
//! | 1 | `log_event`, `audit_event` |
//! | 2 | those, and `position_fill`, `position_fifo_match`, `position_pnl`, `position_pnl_history`, `position_mark`, `position_lot_eod` (a position row carries its record's fields next to `boot_id`, `service`, `batch_seq`, and `received_us`) |
//! | 3 | those, and `position_target_event` |
//!
//! New files are written in format [`FORMAT_VERSION`]; files of every format up to it are
//! replayed, so files left by an earlier release are stored as well.
//!
//! Rows keep `boot_id`, `seq`, and `received_us`, so a replayed row is exactly the row the writer
//! would have stored, and a row that reaches the database twice (a resend, or a replay repeated
//! after a crash) is skipped as a duplicate; position rows keep their natural key and version,
//! with the same effect.
//!
//! # Durability
//!
//! A batch is appended with one write and fsynced, and the directory entry of a new file is
//! fsynced, before [`Spool::absorb`](crate::log::writer::Overflow::absorb) returns `Ok`; only then
//! is the batch acknowledged. A crash in the middle of the write leaves at most a torn last line
//! whose batch was never acknowledged (its sender resends it); the reader skips and counts it.
//! A file whose first line is not a valid header is moved to the dead-letter directory instead of
//! being read.
//!
//! # Rotation and sealing
//!
//! The active file takes appends until it reaches the rotation size (an eighth of `max_bytes`,
//! between 64 KiB and 64 MiB). The replayer seals it before every pass and reads sealed files
//! only, so new batches always go to a new file while older ones are replayed, and space comes
//! back file by file.
//!
//! While a file is replayed, `spool-{N}.progress` next to it holds the byte offset (and line
//! number) of the first row not yet committed, so a restart resumes there. Each new position is
//! written to `spool-{N}.progress.tmp` and renamed over the progress file, so a crash leaves
//! either the previous position or the new one. The file and its progress file are deleted once
//! every row is committed.
//!
//! # Size cap
//!
//! The spool counts the bytes of all its files, including files left by an earlier run. A batch
//! that would take it past `[spool] max_bytes` is refused whole: nothing is written, the writer
//! keeps the batch and its acknowledgments, the writer queue fills, and intake pushes back.
//! Because batches are never split, the cap has to be far larger than one writer batch.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use crate::config::DataConfig;
use crate::db::pool::now_us;
use crate::log::dead_letter::DeadLetterWriter;
use crate::log::writer::Overflow;
use crate::metrics::DataMetrics;
use crate::store::audit::AuditRow;
use crate::store::log::LogRow;
use crate::store::position::{FillRow, HistoryRow, LotRow, MarkRow, MatchRow, PnlRow, PositionRows, TargetEventRow};

/// Directory under `[data] data_dir`.
pub const SPOOL_DIR: &str = "spool";
/// Format version written in every header; files of every version from 1 up to it are read.
pub const FORMAT_VERSION: u32 = 3;
/// Smallest rotation size.
pub const MIN_FILE_BYTES: u64 = 64 * 1024;
/// Largest rotation size.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

const FILE_PREFIX: &str = "spool-";
const FILE_SUFFIX: &str = ".jsonl";
const PROGRESS_SUFFIX: &str = ".progress";
const PROGRESS_TMP_SUFFIX: &str = ".progress.tmp";
/// Interval between repeated warnings while appends keep failing.
const WARN_INTERVAL: Duration = Duration::from_secs(30);

/// First line of every spool file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolHeader {
    /// Format version ([`FORMAT_VERSION`]).
    pub kunlun_spool: u32,
    /// When the file was created (UTC unix microseconds).
    pub created_us: i64,
}

/// One row line, as read back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "table")]
pub enum SpoolRow {
    /// A `log_event` row.
    #[serde(rename = "log_event")]
    Log(LogRow),
    /// An `audit_event` row.
    #[serde(rename = "audit_event")]
    Audit(AuditRow),
    /// A `position_fill` row.
    #[serde(rename = "position_fill")]
    Fill(FillRow),
    /// A `position_fifo_match` row.
    #[serde(rename = "position_fifo_match")]
    Match(MatchRow),
    /// A `position_pnl` row.
    #[serde(rename = "position_pnl")]
    Pnl(PnlRow),
    /// A `position_pnl_history` row.
    #[serde(rename = "position_pnl_history")]
    History(HistoryRow),
    /// A `position_mark` row.
    #[serde(rename = "position_mark")]
    Mark(MarkRow),
    /// A `position_lot_eod` row.
    #[serde(rename = "position_lot_eod")]
    Lot(LotRow),
    /// A `position_target_event` row.
    #[serde(rename = "position_target_event")]
    TargetEvent(TargetEventRow),
}

/// One row line, as written (borrowing the row).
#[derive(Serialize)]
#[serde(tag = "table")]
enum SpoolRowRef<'a> {
    #[serde(rename = "log_event")]
    Log(&'a LogRow),
    #[serde(rename = "audit_event")]
    Audit(&'a AuditRow),
    #[serde(rename = "position_fill")]
    Fill(&'a FillRow),
    #[serde(rename = "position_fifo_match")]
    Match(&'a MatchRow),
    #[serde(rename = "position_pnl")]
    Pnl(&'a PnlRow),
    #[serde(rename = "position_pnl_history")]
    History(&'a HistoryRow),
    #[serde(rename = "position_mark")]
    Mark(&'a MarkRow),
    #[serde(rename = "position_lot_eod")]
    Lot(&'a LotRow),
    #[serde(rename = "position_target_event")]
    TargetEvent(&'a TargetEventRow),
}

fn line(buf: &mut Vec<u8>, row: &SpoolRowRef<'_>) -> Result<(), serde_json::Error> {
    serde_json::to_writer(&mut *buf, row)?;
    buf.push(b'\n');
    Ok(())
}

/// Encode rows as spool lines, each ending with a newline.
pub fn encode_rows(logs: &[LogRow], audits: &[AuditRow]) -> Result<Vec<u8>, serde_json::Error> {
    encode_batch(logs, audits, &PositionRows::default())
}

/// Encode log, audit, and position rows as spool lines, each ending with a newline.
pub fn encode_batch(
    logs: &[LogRow],
    audits: &[AuditRow],
    position: &PositionRows,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut buf = Vec::with_capacity((logs.len() + audits.len()) * 256 + position.len() * 512);
    for r in logs {
        line(&mut buf, &SpoolRowRef::Log(r))?;
    }
    for r in audits {
        line(&mut buf, &SpoolRowRef::Audit(r))?;
    }
    for r in &position.fills {
        line(&mut buf, &SpoolRowRef::Fill(r))?;
    }
    for r in &position.matches {
        line(&mut buf, &SpoolRowRef::Match(r))?;
    }
    for r in &position.pnl {
        line(&mut buf, &SpoolRowRef::Pnl(r))?;
    }
    for r in &position.history {
        line(&mut buf, &SpoolRowRef::History(r))?;
    }
    for r in &position.marks {
        line(&mut buf, &SpoolRowRef::Mark(r))?;
    }
    for r in &position.lots {
        line(&mut buf, &SpoolRowRef::Lot(r))?;
    }
    for r in &position.target_events {
        line(&mut buf, &SpoolRowRef::TargetEvent(r))?;
    }
    Ok(buf)
}

fn header_line() -> Vec<u8> {
    let mut line = serde_json::to_vec(
        &(SpoolHeader {
            kunlun_spool: FORMAT_VERSION,
            created_us: now_us(),
        }),
    )
    .unwrap_or_default();
    line.push(b'\n');
    line
}

/// Why an append was refused.
#[derive(Debug, thiserror::Error)]
pub enum SpoolError {
    /// The batch would take the spool past `[spool] max_bytes`.
    #[error("spool is full: {bytes} of {max_bytes} bytes used and the batch needs {need} more")]
    Full {
        /// Bytes in use.
        bytes: u64,
        /// `[spool] max_bytes`
        max_bytes: u64,
        /// Bytes the batch needs.
        need: u64,
    },
    /// Writing or syncing failed; nothing of the batch counts as spooled.
    #[error("spool write failed: {0}")]
    Io(#[from] std::io::Error),
    /// A row could not be encoded.
    #[error("spool encoding failed: {0}")]
    Encode(#[from] serde_json::Error),
}

/// Make the creation or removal of a file in `dir` durable. A no-op on Windows, where a directory
/// cannot be opened as a file and NTFS journals directory changes itself.
pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Number of a spool file name (`spool-{N}.jsonl`).
fn file_seq(name: &str) -> Option<u64> {
    let digits = name.strip_prefix(FILE_PREFIX)?.strip_suffix(FILE_SUFFIX)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Number of a progress file name (`spool-{N}.progress`).
fn progress_seq(name: &str) -> Option<u64> {
    let digits = name.strip_prefix(FILE_PREFIX)?.strip_suffix(PROGRESS_SUFFIX)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Path of spool file `seq` in `dir`.
pub fn file_path(dir: &Path, seq: u64) -> PathBuf {
    dir.join(format!("{FILE_PREFIX}{seq:010}{FILE_SUFFIX}"))
}

/// Progress file of a spool file.
pub fn progress_path(file: &Path) -> PathBuf {
    file.with_extension(&PROGRESS_SUFFIX[1..])
}

/// Replay position: byte offset of the first row not yet committed, and its line number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    /// Byte offset in the spool file.
    pub offset: u64,
    /// Lines before `offset` (the header is line 1).
    pub line: u64,
}

/// Read the progress file of `file`; `None` when it is missing or unreadable.
pub fn read_progress(file: &Path) -> Option<Progress> {
    let text = std::fs::read_to_string(progress_path(file)).ok()?;
    let mut parts = text.split_whitespace();
    let offset = parts.next()?.parse().ok()?;
    let line = parts.next().and_then(|l| l.parse().ok()).unwrap_or(0);
    Some(Progress { offset, line })
}

/// Temporary file a new progress is written to before it replaces the progress file.
fn progress_tmp_path(file: &Path) -> PathBuf {
    file.with_extension(&PROGRESS_TMP_SUFFIX[1..])
}

/// Whether `name` is a temporary progress file (`spool-{N}.progress.tmp`).
fn is_progress_tmp(name: &str) -> bool {
    name.starts_with(FILE_PREFIX) && name.ends_with(PROGRESS_TMP_SUFFIX)
}

/// Record the progress of `file` durably. The new position is written and fsynced to a
/// temporary file that then replaces the progress file, so a crash at any point leaves either
/// the previous position or the new one, never an empty or partial file.
pub fn write_progress(file: &Path, progress: Progress) -> std::io::Result<()> {
    let tmp = progress_tmp_path(file);
    let mut f = File::create(&tmp)?;
    f.write_all(format!("{} {}\n", progress.offset, progress.line).as_bytes())?;
    f.sync_data()?;
    drop(f);
    std::fs::rename(&tmp, progress_path(file))?;
    match file.parent() {
        Some(dir) => sync_dir(dir),
        None => Ok(()),
    }
}

/// `[spool]` settings in the form the spool uses.
#[derive(Debug, Clone)]
pub struct SpoolSettings {
    /// `{data_dir}/spool`
    pub dir: PathBuf,
    /// `[spool] enabled`
    pub enabled: bool,
    /// `[spool] max_bytes`
    pub max_bytes: u64,
}

impl SpoolSettings {
    /// Settings for `cfg`.
    pub fn from_config(cfg: &DataConfig) -> Self {
        Self {
            dir: cfg.data.data_dir.join(SPOOL_DIR),
            enabled: cfg.spool.enabled,
            max_bytes: cfg.spool.max_bytes.max(1),
        }
    }

    /// Rotation size: an eighth of `max_bytes`, between [`MIN_FILE_BYTES`] and [`MAX_FILE_BYTES`].
    pub fn file_bytes(&self) -> u64 {
        (self.max_bytes / 8).clamp(MIN_FILE_BYTES, MAX_FILE_BYTES)
    }
}

/// Live spool state for `/ready`, `/metrics`, and logs.
#[derive(Debug)]
pub struct SpoolStatus {
    enabled: bool,
    dir: PathBuf,
    max_bytes: u64,
    bytes: AtomicU64,
    files: AtomicU64,
    full: AtomicBool,
    replaying: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl SpoolStatus {
    fn new(settings: &SpoolSettings) -> Self {
        Self {
            enabled: settings.enabled,
            dir: settings.dir.clone(),
            max_bytes: settings.max_bytes,
            bytes: AtomicU64::new(0),
            files: AtomicU64::new(0),
            full: AtomicBool::new(false),
            replaying: AtomicBool::new(false),
            last_error: Mutex::new(None),
        }
    }

    /// Whether the writer spools batches (`[spool] enabled`).
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Bytes in all spool files.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// `[spool] max_bytes`
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Number of spool files.
    pub fn files(&self) -> u64 {
        self.files.load(Ordering::Relaxed)
    }

    /// Whether the last append was refused for lack of room and no room was freed since.
    pub fn is_full(&self) -> bool {
        self.full.load(Ordering::Relaxed)
    }

    /// Whether the replayer is working through the files.
    pub fn is_replaying(&self) -> bool {
        self.replaying.load(Ordering::Relaxed)
    }

    pub(crate) fn set_replaying(&self, on: bool) {
        self.replaying.store(on, Ordering::Relaxed);
    }

    fn set_error(&self, error: Option<String>) {
        *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = error;
    }

    /// Snapshot for `/ready`.
    pub fn snapshot(&self) -> SpoolSnapshot {
        SpoolSnapshot {
            enabled: self.enabled,
            dir: self.dir.display().to_string(),
            bytes: self.bytes(),
            max_bytes: self.max_bytes,
            files: self.files(),
            full: self.is_full(),
            replaying: self.is_replaying(),
            reason: self.last_error.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        }
    }

    /// `key=value` fields for logs.
    pub fn summary(&self) -> String {
        format!(
            "spool.bytes={} spool.files={} spool.full={} spool.replaying={}",
            self.bytes(),
            self.files(),
            self.is_full(),
            self.is_replaying()
        )
    }
}

/// `spool` object of `/ready`.
#[derive(Debug, Clone, Serialize)]
pub struct SpoolSnapshot {
    /// Whether the writer spools batches.
    pub enabled: bool,
    /// Spool directory.
    pub dir: String,
    /// Bytes in all spool files.
    pub bytes: u64,
    /// `[spool] max_bytes`
    pub max_bytes: u64,
    /// Number of spool files.
    pub files: u64,
    /// Whether appends are refused for lack of room (backpressure).
    pub full: bool,
    /// Whether the replayer is working through the files.
    pub replaying: bool,
    /// Last append failure, when the last append failed.
    pub reason: Option<String>,
}

/// A spool file the replayer may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoolFile {
    /// Number from the file name.
    pub seq: u64,
    /// Path.
    pub path: PathBuf,
    /// Size in bytes.
    pub bytes: u64,
}

/// The file appends go to.
struct Active {
    seq: u64,
    file: File,
    len: u64,
}

struct Inner {
    next_seq: u64,
    active: Option<Active>,
    /// Size of every spool file by number.
    files: BTreeMap<u64, u64>,
    /// Files that could neither be read nor moved aside; left alone until the next start.
    skipped: BTreeSet<u64>,
    last_warn: Option<Instant>,
}

impl Inner {
    fn total(&self) -> u64 {
        self.files.values().sum()
    }
}

struct Shared {
    settings: SpoolSettings,
    file_bytes: u64,
    inner: Mutex<Inner>,
    status: Arc<SpoolStatus>,
    metrics: Arc<DataMetrics>,
}

/// The spool directory; cheap to clone.
#[derive(Clone)]
pub struct Spool {
    shared: Arc<Shared>,
}

/// Where an append went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    /// File the rows went to.
    pub path: PathBuf,
    /// Bytes written, including a new file's header.
    pub bytes: u64,
    /// Whether the file was created by this append.
    pub new_file: bool,
}

impl Spool {
    /// Open (creating it when missing) the spool directory and account for the files in it.
    /// Progress files without their spool file, temporary progress files, and empty spool files
    /// are removed.
    pub fn open(settings: SpoolSettings, metrics: Arc<DataMetrics>) -> std::io::Result<Self> {
        std::fs::create_dir_all(&settings.dir)?;
        let mut files = BTreeMap::new();
        let mut progress = Vec::new();
        for entry in std::fs::read_dir(&settings.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(seq) = file_seq(&name) {
                let len = entry.metadata()?.len();
                if len == 0 {
                    std::fs::remove_file(entry.path())?;
                    continue;
                }
                files.insert(seq, len);
            } else if let Some(seq) = progress_seq(&name) {
                progress.push((seq, entry.path()));
            } else if is_progress_tmp(&name) {
                std::fs::remove_file(entry.path())?;
            }
        }
        for (seq, path) in progress {
            if !files.contains_key(&seq) {
                std::fs::remove_file(path)?;
            }
        }
        let status = Arc::new(SpoolStatus::new(&settings));
        let next_seq = files.keys().next_back().map_or(1, |s| s + 1);
        let file_bytes = settings.file_bytes();
        let inner = Inner {
            next_seq,
            active: None,
            files,
            skipped: BTreeSet::new(),
            last_warn: None,
        };
        let spool = Self {
            shared: Arc::new(Shared {
                settings,
                file_bytes,
                inner: Mutex::new(inner),
                status,
                metrics,
            }),
        };
        spool.publish(&spool.lock());
        let s = &spool.shared;
        info!(
            "data.spool: open dir=\"{}\" enabled={} files={} bytes={} max.bytes={} file.bytes={}",
            s.settings.dir.display(),
            s.settings.enabled,
            s.status.files(),
            s.status.bytes(),
            s.settings.max_bytes,
            s.file_bytes
        );
        Ok(spool)
    }

    /// Spool directory.
    pub fn dir(&self) -> &Path {
        &self.shared.settings.dir
    }

    /// Live state.
    pub fn status(&self) -> &Arc<SpoolStatus> {
        &self.shared.status
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn publish(&self, inner: &Inner) {
        let status = &self.shared.status;
        status.bytes.store(inner.total(), Ordering::Relaxed);
        status.files.store(inner.files.len() as u64, Ordering::Relaxed);
    }

    /// Append encoded row lines (`rows` rows) and fsync; refuses the whole batch when it does not
    /// fit under `[spool] max_bytes`.
    pub fn append_blocking(&self, lines: &[u8], rows: u64) -> Result<Appended, SpoolError> {
        let s = &self.shared;
        let mut inner = self.lock();
        let rotate = inner.active.as_ref().is_none_or(|a| a.len >= s.file_bytes);
        let header = if rotate { header_line() } else { Vec::new() };
        let need = (header.len() + lines.len()) as u64;
        let used = inner.total();
        if used + need > s.settings.max_bytes {
            DataMetrics::inc(&s.metrics.spool_full);
            if !s.status.full.swap(true, Ordering::Relaxed) {
                warn!(
                    "data.spool: full bytes={used} max.bytes={} need={need} hint=\"acknowledgments are held until the database takes batches again or the spool is replayed\"",
                    s.settings.max_bytes
                );
            }
            return Err(SpoolError::Full {
                bytes: used,
                max_bytes: s.settings.max_bytes,
                need,
            });
        }
        if rotate {
            inner.active = None;
            let seq = inner.next_seq;
            let path = file_path(&s.settings.dir, seq);
            let file = OpenOptions::new()
                .create_new(true)
                .append(true)
                .open(&path)
                .inspect_err(|e| self.append_failed(&mut inner, e))?;
            inner.next_seq += 1;
            inner.files.insert(seq, 0);
            inner.active = Some(Active { seq, file, len: 0 });
        }
        let dir = s.settings.dir.clone();
        let active = inner.active.as_mut().expect("active spool file");
        let written = (|| -> std::io::Result<()> {
            if !header.is_empty() {
                active.file.write_all(&header)?;
            }
            active.file.write_all(lines)?;
            active.file.sync_data()?;
            if rotate {
                sync_dir(&dir)?;
            }
            Ok(())
        })();
        let (seq, start) = (active.seq, active.len);
        if let Err(e) = written {
            // Take the partial write back so the file ends on a whole line; when that fails, the
            // file is closed and the replayer skips its torn tail.
            let _ = active.file.set_len(start);
            inner.active = None;
            if start == 0 {
                let path = file_path(&dir, seq);
                if std::fs::remove_file(&path).is_ok() {
                    inner.files.remove(&seq);
                }
            }
            self.append_failed(&mut inner, &e);
            self.publish(&inner);
            return Err(e.into());
        }
        active.len = start + need;
        inner.files.insert(seq, start + need);
        self.publish(&inner);
        s.status.full.store(false, Ordering::Relaxed);
        s.status.set_error(None);
        DataMetrics::inc(&s.metrics.spool_batches);
        DataMetrics::add(&s.metrics.spool_rows, rows);
        DataMetrics::add(&s.metrics.spool_bytes_written, need);
        let path = file_path(&dir, seq);
        if rotate {
            info!(
                "data.spool: file.open path=\"{}\" total.bytes={} files={}",
                path.display(),
                s.status.bytes(),
                s.status.files()
            );
        }
        Ok(Appended {
            path,
            bytes: need,
            new_file: rotate,
        })
    }

    fn append_failed(&self, inner: &mut Inner, e: &std::io::Error) {
        let s = &self.shared;
        DataMetrics::inc(&s.metrics.spool_write_failures);
        s.status.set_error(Some(format!("spool write failed: {e}")));
        if inner.last_warn.is_none_or(|t| t.elapsed() >= WARN_INTERVAL) {
            inner.last_warn = Some(Instant::now());
            warn!(
                "data.spool: append.failed dir=\"{}\" err=\"{e}\"",
                s.settings.dir.display()
            );
        }
    }

    /// Close the active file, so that the next append starts a new one.
    pub fn seal(&self) {
        let mut inner = self.lock();
        if let Some(a) = inner.active.take() {
            debug!("data.spool: file.sealed seq={} bytes={}", a.seq, a.len);
        }
    }

    /// Seal the active file and list every file the replayer may read, oldest first.
    pub fn replay_files(&self) -> Vec<SpoolFile> {
        let mut inner = self.lock();
        inner.active = None;
        let dir = &self.shared.settings.dir;
        inner
            .files
            .iter()
            .filter(|(seq, _)| !inner.skipped.contains(seq))
            .map(|(&seq, &bytes)| SpoolFile {
                seq,
                path: file_path(dir, seq),
                bytes,
            })
            .collect()
    }

    /// Whether there are files the replayer may read.
    pub fn has_replay_files(&self) -> bool {
        let inner = self.lock();
        inner.files.keys().any(|seq| !inner.skipped.contains(seq))
    }

    /// Delete a replayed (or empty) file and its progress file.
    pub fn remove(&self, seq: u64) -> std::io::Result<()> {
        let mut inner = self.lock();
        if inner.active.as_ref().is_some_and(|a| a.seq == seq) {
            inner.active = None;
        }
        let path = file_path(&self.shared.settings.dir, seq);
        remove_if_present(&path)?;
        remove_if_present(&progress_path(&path))?;
        sync_dir(&self.shared.settings.dir)?;
        inner.files.remove(&seq);
        self.publish(&inner);
        self.shared.status.full.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// Stop accounting for a file that disappeared.
    pub fn forget(&self, seq: u64) {
        let mut inner = self.lock();
        inner.files.remove(&seq);
        self.publish(&inner);
    }

    /// Move a file that cannot be replayed into the dead-letter directory; returns its new path.
    /// When it cannot be moved, it is renamed in place with a `.corrupt` suffix, and when even that
    /// fails it is left alone (and skipped) until the next start, so replay never loops on it.
    pub fn quarantine(&self, seq: u64, dead_letter: &DeadLetterWriter) -> std::io::Result<PathBuf> {
        let mut inner = self.lock();
        if inner.active.as_ref().is_some_and(|a| a.seq == seq) {
            inner.active = None;
        }
        let path = file_path(&self.shared.settings.dir, seq);
        let moved = dead_letter.move_in(&path, now_us()).or_else(|_| {
            let aside = path.with_extension("jsonl.corrupt");
            std::fs::rename(&path, &aside).map(|()| aside)
        });
        match moved {
            Ok(dest) => {
                let _ = remove_if_present(&progress_path(&path));
                let _ = sync_dir(&self.shared.settings.dir);
                inner.files.remove(&seq);
                self.publish(&inner);
                self.shared.status.full.store(false, Ordering::Relaxed);
                Ok(dest)
            }
            Err(e) => {
                inner.skipped.insert(seq);
                Err(e)
            }
        }
    }

    /// Remove empty spool files (other than the active one) and progress files without their
    /// spool file; returns how many files were removed.
    pub fn sweep(&self) -> u64 {
        let mut inner = self.lock();
        let dir = self.shared.settings.dir.clone();
        let active = inner.active.as_ref().map(|a| a.seq);
        let mut removed = 0;
        let empty: Vec<u64> = inner
            .files
            .iter()
            .filter(|&(&seq, &len)| len == 0 && Some(seq) != active)
            .map(|(&seq, _)| seq)
            .collect();
        for seq in empty {
            let path = file_path(&dir, seq);
            if remove_if_present(&path).is_ok() {
                let _ = remove_if_present(&progress_path(&path));
                inner.files.remove(&seq);
                removed += 1;
            }
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(seq) = progress_seq(&name) {
                    if !inner.files.contains_key(&seq) && std::fs::remove_file(entry.path()).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        if removed > 0 {
            let _ = sync_dir(&dir);
            self.publish(&inner);
        }
        removed
    }
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[async_trait]
impl Overflow for Spool {
    async fn absorb(&self, logs: &[LogRow], audits: &[AuditRow], position: &PositionRows) -> Result<(), String> {
        let rows = (logs.len() + audits.len() + position.len()) as u64;
        if rows == 0 {
            return Ok(());
        }
        let lines = encode_batch(logs, audits, position).map_err(|e| SpoolError::from(e).to_string())?;
        let me = self.clone();
        let began = Instant::now();
        let appended = tokio::task::spawn_blocking(move || me.append_blocking(&lines, rows))
            .await
            .map_err(|e| format!("spool task failed: {e}"))?
            .map_err(|e| e.to_string())?;
        debug!(
            "data.spool: append rows={rows} bytes={} path=\"{}\" {} e.us={}",
            appended.bytes,
            appended.path.display(),
            self.shared.status.summary(),
            began.elapsed().as_micros()
        );
        Ok(())
    }
}

/// How a spool file opened for replay looks.
pub enum Opened {
    /// A valid header; rows follow from the recorded progress on.
    Ready(SpoolReader),
    /// No complete line at all (a crash right after the file was created): nothing in it was
    /// acknowledged.
    Empty,
    /// The first line is not a valid header.
    Corrupt(String),
}

/// A line that did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptLine {
    /// Line number (the header is line 1).
    pub line: u64,
    /// The line without its newline.
    pub raw: Vec<u8>,
    /// Parse error.
    pub error: String,
}

/// Rows read from a spool file.
#[derive(Debug, Default)]
pub struct Chunk {
    /// `log_event` rows.
    pub logs: Vec<LogRow>,
    /// `audit_event` rows.
    pub audits: Vec<AuditRow>,
    /// Rows of the position tables.
    pub position: PositionRows,
    /// Lines that did not parse.
    pub corrupt: Vec<CorruptLine>,
    /// Whether the file ended with a line cut short (skipped).
    pub torn: bool,
    /// Position after the chunk.
    pub end: Progress,
    /// Whether the file ends after the chunk.
    pub eof: bool,
}

impl Chunk {
    /// Rows in the chunk.
    pub fn rows(&self) -> usize {
        self.logs.len() + self.audits.len() + self.position.len()
    }
}

/// Sequential reader of one spool file.
pub struct SpoolReader {
    reader: BufReader<File>,
    position: Progress,
    resumed: bool,
}

impl SpoolReader {
    /// Open `path`, check its header, and move to its recorded progress.
    pub fn open(path: &Path) -> std::io::Result<Opened> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut reader = BufReader::with_capacity(256 * 1024, file);
        let mut first = Vec::new();
        let n = reader.read_until(b'\n', &mut first)? as u64;
        if n == 0 || first.last() != Some(&b'\n') {
            return Ok(Opened::Empty);
        }
        match serde_json::from_slice::<SpoolHeader>(trim_line(&first)) {
            Ok(h) if (1..=FORMAT_VERSION).contains(&h.kunlun_spool) => {}
            Ok(h) => {
                return Ok(Opened::Corrupt(format!(
                    "unsupported spool format version {}",
                    h.kunlun_spool
                )));
            }
            Err(e) => {
                return Ok(Opened::Corrupt(format!("the first line is not a spool header: {e}")));
            }
        }
        let mut position = Progress { offset: n, line: 1 };
        let mut resumed = false;
        if let Some(p) = read_progress(path).filter(|p| p.offset > n && p.offset <= len) {
            reader.seek(SeekFrom::Start(p.offset))?;
            position = p;
            resumed = true;
        }
        Ok(Opened::Ready(Self {
            reader,
            position,
            resumed,
        }))
    }

    /// Whether reading starts from a recorded progress rather than after the header.
    pub fn resumed(&self) -> bool {
        self.resumed
    }

    /// Current position.
    pub fn position(&self) -> Progress {
        self.position
    }

    /// Read up to `max_rows` rows. Lines that do not parse are returned in
    /// [`Chunk::corrupt`]; a last line without its newline is skipped and flagged
    /// [`Chunk::torn`].
    pub fn read_chunk(&mut self, max_rows: usize) -> std::io::Result<Chunk> {
        let mut chunk = Chunk::default();
        let mut buf = Vec::with_capacity(1024);
        while chunk.rows() < max_rows.max(1) {
            buf.clear();
            let n = self.reader.read_until(b'\n', &mut buf)? as u64;
            if n == 0 {
                chunk.eof = true;
                break;
            }
            self.position.offset += n;
            self.position.line += 1;
            if buf.last() != Some(&b'\n') {
                chunk.torn = true;
                chunk.eof = true;
                break;
            }
            let body = trim_line(&buf);
            if body.is_empty() {
                continue;
            }
            match serde_json::from_slice::<SpoolRow>(body) {
                Ok(SpoolRow::Log(r)) => chunk.logs.push(r),
                Ok(SpoolRow::Audit(r)) => chunk.audits.push(r),
                Ok(SpoolRow::Fill(r)) => chunk.position.fills.push(r),
                Ok(SpoolRow::Match(r)) => chunk.position.matches.push(r),
                Ok(SpoolRow::Pnl(r)) => chunk.position.pnl.push(r),
                Ok(SpoolRow::History(r)) => chunk.position.history.push(r),
                Ok(SpoolRow::Mark(r)) => chunk.position.marks.push(r),
                Ok(SpoolRow::Lot(r)) => chunk.position.lots.push(r),
                Ok(SpoolRow::TargetEvent(r)) => chunk.position.target_events.push(r),
                Err(e) => {
                    chunk.corrupt.push(CorruptLine {
                        line: self.position.line,
                        raw: body.to_vec(),
                        error: e.to_string(),
                    });
                }
            }
        }
        if !chunk.eof && self.reader.fill_buf()?.is_empty() {
            chunk.eof = true;
        }
        chunk.end = self.position;
        Ok(chunk)
    }
}

/// A line without its trailing `\n` (and `\r`).
fn trim_line(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use kunlun_common::data_log::LogLevel;

    use super::*;

    fn log_row(seq: u64) -> LogRow {
        LogRow {
            boot_id: 77,
            seq,
            ts_us: 1_767_600_000_000_000 + seq as i64,
            received_us: 1_767_600_000_000_500,
            service: "account".into(),
            instance_id: Some(2),
            source: "account_order".into(),
            level: LogLevel::Warn,
            text: format!("order.accepted seq={seq} \u{59d4}\u{8a17} \"q\" \\ \n next"),
            context: Some("{\"k\":1}".into()),
            truncated: seq.is_multiple_of(2),
            full_account: Some("A0010000001".parse().unwrap()),
            session_id: Some(u64::MAX),
            order_id: Some(seq),
        }
    }

    fn audit_row(seq: u64) -> AuditRow {
        AuditRow {
            boot_id: 77,
            seq,
            ts_us: 1_767_600_000_000_000,
            received_us: 1_767_600_000_000_500,
            service: "account".into(),
            kind: "order_accepted".into(),
            full_account: None,
            session_id: Some(9),
            order_id: None,
            detail_json: Some("{\"qty\":100}".into()),
        }
    }

    fn settings(dir: &Path, max_bytes: u64) -> SpoolSettings {
        SpoolSettings {
            dir: dir.join(SPOOL_DIR),
            enabled: true,
            max_bytes,
        }
    }

    fn open(dir: &Path, max_bytes: u64) -> (Spool, Arc<DataMetrics>) {
        let metrics = Arc::new(DataMetrics::default());
        (Spool::open(settings(dir, max_bytes), metrics.clone()).unwrap(), metrics)
    }

    fn append(spool: &Spool, logs: &[LogRow], audits: &[AuditRow]) -> Result<Appended, SpoolError> {
        let lines = encode_rows(logs, audits).unwrap();
        spool.append_blocking(&lines, (logs.len() + audits.len()) as u64)
    }

    fn read_all(path: &Path) -> Chunk {
        match SpoolReader::open(path).unwrap() {
            Opened::Ready(mut r) => r.read_chunk(usize::MAX).unwrap(),
            Opened::Empty => panic!("empty"),
            Opened::Corrupt(why) => panic!("corrupt: {why}"),
        }
    }

    #[test]
    fn rows_round_trip_with_every_column() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, metrics) = open(dir.path(), 1 << 20);
        let logs: Vec<LogRow> = (1..=3).map(log_row).collect();
        let audits = vec![audit_row(4)];
        let a = append(&spool, &logs, &audits).unwrap();
        assert!(a.new_file);
        assert_eq!(a.path, file_path(spool.dir(), 1));
        assert!(a.path.ends_with("spool-0000000001.jsonl"));
        let text = std::fs::read_to_string(&a.path).unwrap();
        assert!(text.starts_with("{\"kunlun_spool\":3,\"created_us\":"), "{text}");
        assert!(
            text.contains("{\"table\":\"log_event\",\"boot_id\":77,\"seq\":1,"),
            "{text}"
        );
        assert!(
            text.contains("{\"table\":\"audit_event\",\"boot_id\":77,\"seq\":4,"),
            "{text}"
        );
        assert_eq!(text.lines().count(), 5, "header and one line per row: {text}");

        let chunk = read_all(&a.path);
        assert_eq!(chunk.logs, logs);
        assert_eq!(chunk.audits, audits);
        assert!(chunk.corrupt.is_empty() && !chunk.torn && chunk.eof);
        assert_eq!(chunk.end.offset, a.bytes);
        assert_eq!(chunk.end.line, 5);

        assert_eq!(spool.status().files(), 1);
        assert_eq!(spool.status().bytes(), a.bytes);
        assert_eq!(DataMetrics::get(&metrics.spool_batches), 1);
        assert_eq!(DataMetrics::get(&metrics.spool_rows), 4);
    }

    #[test]
    fn position_rows_round_trip_with_their_table_tags() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, metrics) = open(dir.path(), 1 << 20);
        let position = crate::store::position::test_rows(77, 3);
        let lines = encode_batch(&[log_row(1)], &[audit_row(2)], &position).unwrap();
        let a = spool.append_blocking(&lines, 9).unwrap();
        let text = std::fs::read_to_string(&a.path).unwrap();
        for table in crate::store::position::TABLES {
            assert!(
                text.contains(&format!(
                    "{{\"table\":\"{table}\",\"boot_id\":77,\"service\":\"position\",\"batch_seq\":3,"
                )),
                "{table}: {text}"
            );
        }
        let chunk = read_all(&a.path);
        assert_eq!(chunk.position, position);
        assert_eq!(chunk.logs, vec![log_row(1)]);
        assert_eq!(chunk.audits, vec![audit_row(2)]);
        assert_eq!(chunk.rows(), 9);
        assert!(chunk.corrupt.is_empty());
        assert_eq!(DataMetrics::get(&metrics.spool_rows), 9);
    }

    #[test]
    fn files_of_the_second_format_still_read() {
        // A file written before target events existed: header version 2, log and position lines.
        let dir = tempfile::tempdir().unwrap();
        let path = file_path(dir.path(), 1);
        let mut position = crate::store::position::test_rows(77, 3);
        position.target_events.clear();
        let mut text = String::from("{\"kunlun_spool\":2,\"created_us\":1767600000000000}\n");
        text.push_str(std::str::from_utf8(&encode_batch(&[log_row(1)], &[], &position).unwrap()).unwrap());
        std::fs::write(&path, text).unwrap();
        let chunk = read_all(&path);
        assert_eq!(chunk.logs, vec![log_row(1)]);
        assert_eq!(chunk.position, position);
        assert!(chunk.corrupt.is_empty() && chunk.eof);
    }

    #[test]
    fn files_of_the_first_format_still_read() {
        // A file written before position rows existed: header version 1, log and audit lines.
        let dir = tempfile::tempdir().unwrap();
        let path = file_path(dir.path(), 1);
        let mut text = String::from("{\"kunlun_spool\":1,\"created_us\":1767600000000000}\n");
        text.push_str(std::str::from_utf8(&encode_rows(&[log_row(1), log_row(2)], &[audit_row(3)]).unwrap()).unwrap());
        std::fs::write(&path, text).unwrap();
        let chunk = read_all(&path);
        assert_eq!(chunk.logs, vec![log_row(1), log_row(2)]);
        assert_eq!(chunk.audits, vec![audit_row(3)]);
        assert!(chunk.position.is_empty() && chunk.corrupt.is_empty() && chunk.eof);
    }

    #[test]
    fn appends_rotate_and_sealing_starts_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        // 512 KiB cap: 64 KiB files.
        let (spool, _) = open(dir.path(), 512 * 1024);
        let logs: Vec<LogRow> = (1..=100).map(log_row).collect();
        let mut paths = BTreeSet::new();
        for _ in 0..8 {
            paths.insert(append(&spool, &logs, &[]).unwrap().path);
        }
        assert!(paths.len() >= 2, "{paths:?}");
        let before = spool.status().files();
        spool.seal();
        let after = append(&spool, &logs[..1], &[]).unwrap();
        assert!(after.new_file);
        assert_eq!(spool.status().files(), before + 1);
        let files = spool.replay_files();
        assert_eq!(files.len() as u64, spool.status().files());
        assert!(files.windows(2).all(|w| w[0].seq < w[1].seq), "oldest first");
        assert_eq!(files.iter().map(|f| f.bytes).sum::<u64>(), spool.status().bytes());
        // Every line of every file reads back.
        let rows: usize = files.iter().map(|f| read_all(&f.path).rows()).sum();
        assert_eq!(rows, 801);
    }

    #[test]
    fn a_batch_that_does_not_fit_is_refused_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, metrics) = open(dir.path(), 4_096);
        let logs: Vec<LogRow> = (1..=5).map(log_row).collect();
        let mut accepted = 0;
        let err = loop {
            match append(&spool, &logs, &[]) {
                Ok(_) => {
                    accepted += 1;
                }
                Err(e) => {
                    break e;
                }
            }
        };
        assert!(accepted >= 1);
        assert!(matches!(err, SpoolError::Full { .. }), "{err}");
        assert!(err.to_string().contains("spool is full"), "{err}");
        let bytes = spool.status().bytes();
        assert!(bytes <= 4_096);
        assert!(spool.status().is_full());
        let on_disk: u64 = spool
            .replay_files()
            .iter()
            .map(|f| std::fs::metadata(&f.path).unwrap().len())
            .sum();
        assert_eq!(on_disk, bytes, "nothing of a refused batch is written");
        assert_eq!(DataMetrics::get(&metrics.spool_full), 1);
        assert_eq!(DataMetrics::get(&metrics.spool_rows), accepted * 5);

        // Removing a file frees room.
        let first = spool.replay_files()[0].seq;
        spool.remove(first).unwrap();
        assert!(!spool.status().is_full());
        assert!(spool.status().bytes() < bytes);
    }

    #[test]
    fn progress_is_replaced_whole() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path(), 1);
        write_progress(&file, Progress { offset: 60, line: 2 }).unwrap();
        write_progress(&file, Progress { offset: 1234, line: 17 }).unwrap();
        assert_eq!(read_progress(&file), Some(Progress { offset: 1234, line: 17 }));
        assert!(!progress_tmp_path(&file).exists(), "no temporary file is left behind");
        assert!(is_progress_tmp("spool-0000000001.progress.tmp"));
        assert!(!is_progress_tmp("spool-0000000001.progress"));
        assert_eq!(progress_seq("spool-0000000001.progress.tmp"), None);
    }

    #[test]
    fn reopening_counts_existing_files_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, _) = open(dir.path(), 1 << 20);
        append(&spool, &[log_row(1)], &[]).unwrap();
        spool.seal();
        append(&spool, &[log_row(2)], &[]).unwrap();
        let bytes = spool.status().bytes();
        let sdir = spool.dir().to_path_buf();
        drop(spool);
        // An orphan progress file, a leftover temporary progress file, an empty spool file, and
        // an unrelated file.
        std::fs::write(sdir.join("spool-0000000009.progress"), "10 2\n").unwrap();
        std::fs::write(sdir.join("spool-0000000002.progress.tmp"), "").unwrap();
        std::fs::write(file_path(&sdir, 5), b"").unwrap();
        std::fs::write(sdir.join("notes.txt"), b"keep").unwrap();
        write_progress(&file_path(&sdir, 1), Progress { offset: 60, line: 2 }).unwrap();

        let (spool, _) = open(dir.path(), 1 << 20);
        assert_eq!(spool.status().files(), 2);
        assert_eq!(spool.status().bytes(), bytes);
        assert!(!sdir.join("spool-0000000009.progress").exists());
        assert!(!sdir.join("spool-0000000002.progress.tmp").exists());
        assert!(!file_path(&sdir, 5).exists());
        assert!(sdir.join("notes.txt").exists());
        assert!(
            progress_path(&file_path(&sdir, 1)).exists(),
            "progress of an existing file is kept"
        );
        // Numbering continues after the highest file.
        let a = append(&spool, &[log_row(3)], &[]).unwrap();
        assert_eq!(a.path, file_path(&sdir, 3));
    }

    #[test]
    fn a_torn_tail_is_skipped_and_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, _) = open(dir.path(), 1 << 20);
        let a = append(&spool, &[log_row(1), log_row(2)], &[]).unwrap();
        spool.seal();
        let mut f = OpenOptions::new().append(true).open(&a.path).unwrap();
        f.write_all(b"{\"table\":\"log_event\",\"boot_id\":77,\"se").unwrap();
        drop(f);
        let chunk = read_all(&a.path);
        assert_eq!(chunk.logs.len(), 2);
        assert!(chunk.torn && chunk.eof);
        assert!(chunk.corrupt.is_empty());

        // Only a torn header: the file holds nothing.
        let torn = file_path(spool.dir(), 50);
        std::fs::write(&torn, b"{\"kunlun_spo").unwrap();
        assert!(matches!(SpoolReader::open(&torn).unwrap(), Opened::Empty));
    }

    #[test]
    fn corrupt_lines_and_files_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, _) = open(dir.path(), 1 << 20);
        let a = append(&spool, &[log_row(1)], &[]).unwrap();
        spool.seal();
        let mut f = OpenOptions::new().append(true).open(&a.path).unwrap();
        f.write_all(b"not json\n{\"table\":\"price_tick\",\"x\":1}\n\xff\xfe\n\n")
            .unwrap();
        f.write_all(&encode_rows(&[log_row(2)], &[audit_row(3)]).unwrap())
            .unwrap();
        drop(f);
        let chunk = read_all(&a.path);
        assert_eq!(chunk.logs.len(), 2);
        assert_eq!(chunk.audits.len(), 1);
        let lines: Vec<u64> = chunk.corrupt.iter().map(|c| c.line).collect();
        assert_eq!(lines, vec![3, 4, 5]);
        assert_eq!(chunk.corrupt[0].raw, b"not json");
        assert_eq!(chunk.corrupt[2].raw, vec![0xff, 0xfe]);

        // A file without a header is corrupt as a whole.
        let bad = file_path(spool.dir(), 60);
        std::fs::write(&bad, b"{\"table\":\"log_event\"}\n").unwrap();
        assert!(matches!(SpoolReader::open(&bad).unwrap(), Opened::Corrupt(_)));
        std::fs::write(&bad, b"{\"kunlun_spool\":99,\"created_us\":1}\n").unwrap();
        match SpoolReader::open(&bad).unwrap() {
            Opened::Corrupt(why) => assert!(why.contains("version 99"), "{why}"),
            _ => panic!("expected corrupt"),
        }
    }

    #[test]
    fn reading_resumes_from_the_recorded_progress() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, _) = open(dir.path(), 1 << 20);
        let logs: Vec<LogRow> = (1..=10).map(log_row).collect();
        let a = append(&spool, &logs, &[]).unwrap();
        spool.seal();
        let Opened::Ready(mut r) = SpoolReader::open(&a.path).unwrap() else {
            panic!("ready");
        };
        assert!(!r.resumed());
        let first = r.read_chunk(4).unwrap();
        assert_eq!(first.rows(), 4);
        assert!(!first.eof);
        write_progress(&a.path, first.end).unwrap();
        assert_eq!(read_progress(&a.path), Some(first.end));

        let Opened::Ready(mut r) = SpoolReader::open(&a.path).unwrap() else {
            panic!("ready");
        };
        assert!(r.resumed());
        assert_eq!(r.position(), first.end);
        let rest = r.read_chunk(100).unwrap();
        assert_eq!(rest.logs, logs[4..].to_vec());
        assert!(rest.eof);
        assert_eq!(rest.end.line, 11);

        // A progress past the end of the file (or garbage) is ignored.
        std::fs::write(progress_path(&a.path), "999999 3\n").unwrap();
        let Opened::Ready(r) = SpoolReader::open(&a.path).unwrap() else {
            panic!("ready");
        };
        assert!(!r.resumed());
        std::fs::write(progress_path(&a.path), "x").unwrap();
        assert_eq!(read_progress(&a.path), None);

        // The last chunk of an exact fit still reports the end of the file.
        let Opened::Ready(mut r) = SpoolReader::open(&a.path).unwrap() else {
            panic!("ready");
        };
        assert!(r.read_chunk(10).unwrap().eof);
    }

    #[test]
    fn quarantine_moves_the_file_and_sweep_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, _) = open(dir.path(), 1 << 20);
        let a = append(&spool, &[log_row(1)], &[]).unwrap();
        write_progress(&a.path, Progress { offset: 70, line: 2 }).unwrap();
        let dl = DeadLetterWriter::new(dir.path().join("dead-letter"));
        let dest = spool.quarantine(1, &dl).unwrap();
        assert!(!a.path.exists());
        assert!(!progress_path(&a.path).exists());
        assert!(dest.starts_with(dir.path().join("dead-letter")));
        assert!(dest.ends_with("spool-0000000001.jsonl"));
        assert_eq!(spool.status().files(), 0);
        assert!(!spool.has_replay_files());

        std::fs::write(spool.dir().join("spool-0000000042.progress"), "1 1\n").unwrap();
        assert_eq!(spool.sweep(), 1);
        assert_eq!(spool.sweep(), 0);
    }

    #[tokio::test]
    async fn the_overflow_appends_and_refuses_when_full() {
        let dir = tempfile::tempdir().unwrap();
        let (spool, _) = open(dir.path(), 2_000);
        let overflow: Arc<dyn Overflow> = Arc::new(spool.clone());
        let none = PositionRows::default();
        overflow.absorb(&[log_row(1)], &[], &none).await.unwrap();
        overflow.absorb(&[], &[], &none).await.unwrap();
        let logs: Vec<LogRow> = (1..=50).map(log_row).collect();
        let err = overflow.absorb(&logs, &[], &none).await.unwrap_err();
        assert!(err.contains("spool is full"), "{err}");
        let snap = spool.status().snapshot();
        assert!(snap.full && snap.enabled);
        assert_eq!(snap.files, 1);
        assert!(snap.bytes > 0 && snap.bytes <= 2_000);
        assert_eq!(serde_json::to_value(&snap).unwrap()["max_bytes"], 2_000);
        assert!(spool.status().summary().contains("spool.full=true"));
    }
}
