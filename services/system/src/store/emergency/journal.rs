//! The emergency journal file: JSON lines with a CRC ([`super::record`]), appended and synced one
//! at a time, read back at start.
//!
//! # Writing
//!
//! One line is written, then `sync_all`; for the first line of the file its directory is synced
//! too. Only then does the caller push or answer. A write, sync or directory sync that
//! fails cuts the file back to its length before the line, so nothing that was not answered stays
//! in the journal. On Unix the file is created with mode 0600.
//!
//! The file is opened for writing (and positioned at its end) rather than in append mode: on
//! Windows an append-mode handle lacks `FILE_WRITE_DATA`, which `FlushFileBuffers` (behind
//! `sync_all`) and `SetEndOfFile` (behind `set_len`) need. `FlushFileBuffers` writes the file's
//! data and metadata, its size included, through the cache to the disk, so an appended line
//! survives a power loss once `sync_all` returns. A directory cannot be opened as a file there;
//! NTFS journals the directory entry of a new file itself, and the directory sync is a no-op.
//!
//! # Reading
//!
//! | Found | Outcome |
//! |---|---|
//! | the last line has no newline, a wrong CRC or is not a record | a crash while it was written: it was never pushed nor answered, so it is dropped (the file is cut before it) and logged as a warning |
//! | any other line like that, a `suspend` whose `seq` does not follow the previous one, a `persisted` line past the last `suspend` or behind an earlier one | the journal is corrupt: the store is blocked (E9204) until an operator inspects and repairs it |
//!
//! # Archive
//!
//! Once every `suspend` line is followed by a `persisted` line covering it, the file is renamed
//! to `{stem}-<UTC>.persisted.jsonl` (`emergency-20261105T020005Z.persisted.jsonl`) in the same
//! directory, and archives older than `archive_keep_days` are removed. The next suspension starts
//! a new journal at `seq` 1.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use tracing::{info, warn};

use super::record::{decode_line, encode_line, JournalLine, PersistedRecord, SuspendRecord, LINE_VERSION};

/// Called after a line is written and before it is synced (tests delay or fail the sync).
pub type SyncHook = Arc<dyn Fn() -> std::io::Result<()> + Send + Sync>;

/// One line as found in the file.
#[derive(Debug, Clone)]
struct Scanned {
    /// 1-based line number.
    line: usize,
    /// Byte offset of its first byte.
    start: u64,
    /// Ended by a newline.
    complete: bool,
    /// The record, or why it cannot be read.
    parsed: Result<JournalLine, String>,
    /// `seq` (or `through_seq`) when the JSON is readable even if the CRC is wrong.
    seq_hint: Option<u64>,
    /// `kind` when readable.
    kind_hint: Option<String>,
}

fn scan(bytes: &[u8]) -> Vec<Scanned> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut n = 0;
    while start < bytes.len() {
        n += 1;
        let (end, complete) = match bytes[start..].iter().position(|b| *b == b'\n') {
            Some(i) => (start + i, true),
            None => (bytes.len(), false),
        };
        let raw = &bytes[start..end];
        let text = std::str::from_utf8(raw).map_err(|e| format!("the line is not UTF-8: {e}"));
        let parsed = text.clone().and_then(|t| decode_line(t.trim_end_matches('\r')));
        let hint: Option<serde_json::Value> = text.ok().and_then(|t| serde_json::from_str(t).ok());
        let seq_hint = hint
            .as_ref()
            .and_then(|v| v.get("seq").or_else(|| v.get("through_seq")))
            .and_then(serde_json::Value::as_u64);
        let kind_hint = hint
            .as_ref()
            .and_then(|v| v.get("kind"))
            .and_then(|k| k.as_str())
            .map(str::to_string);
        out.push(Scanned {
            line: n,
            start: start as u64,
            complete,
            parsed,
            seq_hint,
            kind_hint,
        });
        start = end + 1;
    }
    out
}

/// Why a journal cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JournalError {
    /// A line other than the last one is damaged, or the lines do not follow each other.
    #[error("emergency journal {path}: line {line} is corrupt: {why}")]
    Corrupt {
        /// The file.
        path: String,
        /// 1-based line number.
        line: usize,
        /// Why.
        why: String,
    },
    /// The file cannot be read or repaired.
    #[error("emergency journal {path}: {why}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        why: String,
    },
}

/// The journal.
pub struct Journal {
    path: PathBuf,
    keep_days: u32,
    before_sync: Option<SyncHook>,
    suspends: Vec<SuspendRecord>,
    persisted_through: u64,
}

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Journal")
            .field("path", &self.path)
            .field("suspends", &self.suspends.len())
            .field("persisted_through", &self.persisted_through)
            .finish_non_exhaustive()
    }
}

/// Makes the creation, rename or removal of a file in `dir` durable. A no-op on Windows, where a
/// directory cannot be opened as a file and NTFS journals directory changes itself.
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

fn parent(path: &Path) -> PathBuf {
    path.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Cuts `path` to `len` bytes and syncs it.
fn cut(path: &Path, len: u64) -> std::io::Result<()> {
    let f = OpenOptions::new().write(true).open(path)?;
    f.set_len(len)?;
    f.sync_all()
}

impl Journal {
    /// Reads the journal at `path` (none yet is an empty journal). A damaged last line is cut
    /// off; the second value says why it was.
    pub fn open(
        path: &Path,
        keep_days: u32,
        before_sync: Option<SyncHook>,
    ) -> Result<(Self, Option<String>), JournalError> {
        let io = |why: String| JournalError::Io {
            path: path.display().to_string(),
            why,
        };
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(io(format!("cannot be read: {e}"))),
        };
        let mut lines = scan(&bytes);
        let mut dropped = None;
        if let Some(last) = lines.last() {
            let why = match (&last.parsed, last.complete) {
                (Err(e), _) => Some(e.clone()),
                (Ok(_), false) => Some("the last line has no newline".to_string()),
                (Ok(_), true) => None,
            };
            if let Some(why) = why {
                let (line, start) = (last.line, last.start);
                cut(path, start).map_err(|e| io(format!("cannot cut off the damaged last line {line}: {e}")))?;
                warn!(
                    "system.store: emergency.journal.last_line_dropped path=\"{}\" line={line} reason=\"{why}\"",
                    path.display()
                );
                dropped = Some(format!("line {line}: {why}"));
                lines.pop();
            }
        }
        let mut j = Self {
            path: path.to_path_buf(),
            keep_days,
            before_sync,
            suspends: Vec::new(),
            persisted_through: 0,
        };
        for s in lines {
            let corrupt = |why: String| JournalError::Corrupt {
                path: path.display().to_string(),
                line: s.line,
                why,
            };
            match s.parsed {
                Err(e) => return Err(corrupt(e)),
                Ok(JournalLine::Suspend(r)) => {
                    if let Some(prev) = j.suspends.last() {
                        if r.seq != prev.seq + 1 {
                            return Err(corrupt(format!("suspend seq {} follows seq {}", r.seq, prev.seq)));
                        }
                        if r.generation <= prev.generation {
                            return Err(corrupt(format!(
                                "generation {} does not follow generation {}",
                                r.generation, prev.generation
                            )));
                        }
                    }
                    j.suspends.push(*r);
                }
                Ok(JournalLine::Persisted(p)) => {
                    let last = j.suspends.last().map_or(0, |r| r.seq);
                    if p.through_seq > last || p.through_seq < j.persisted_through {
                        return Err(corrupt(format!(
                            "persisted through_seq {} with suspensions up to {last} and persisted up to {}",
                            p.through_seq, j.persisted_through
                        )));
                    }
                    j.persisted_through = p.through_seq;
                }
            }
        }
        Ok((j, dropped))
    }

    /// The file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Suspensions not yet in the database, in `seq` order.
    pub fn pending(&self) -> &[SuspendRecord] {
        let i = self.suspends.partition_point(|r| r.seq <= self.persisted_through);
        &self.suspends[i..]
    }

    /// Highest generation in the journal (0 when empty).
    pub fn max_generation(&self) -> u64 {
        self.suspends.last().map_or(0, |r| r.generation)
    }

    /// `seq` of the next suspension.
    pub fn next_seq(&self) -> u64 {
        self.suspends.last().map_or(1, |r| r.seq + 1)
    }

    fn append(&mut self, line: &JournalLine) -> std::io::Result<()> {
        let mut text = encode_line(line).map_err(std::io::Error::other)?;
        text.push('\n');
        let dir = parent(&self.path);
        std::fs::create_dir_all(&dir)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&self.path)?;
        let before = f.seek(SeekFrom::End(0))?;
        let written = (|| {
            f.write_all(text.as_bytes())?;
            if let Some(h) = &self.before_sync {
                h()?;
            }
            f.sync_all()?;
            // The first line of a new (or emptied) file: its directory entry must last too.
            if before == 0 {
                sync_dir(&dir)?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            // Nothing of a line that was neither pushed nor answered may stay.
            if let Err(c) = f.set_len(before).and_then(|()| f.sync_all()) {
                warn!(
                    "system.store: emergency.journal.cut.failed path=\"{}\" err=\"{c}\"",
                    self.path.display()
                );
            }
            return Err(e);
        }
        Ok(())
    }

    /// Appends and syncs a suspension (`record.seq` must be [`Journal::next_seq`]).
    pub fn append_suspend(&mut self, record: SuspendRecord) -> std::io::Result<()> {
        if record.seq != self.next_seq() {
            return Err(std::io::Error::other(format!(
                "suspension seq {} is not the next one ({})",
                record.seq,
                self.next_seq()
            )));
        }
        let line = JournalLine::Suspend(Box::new(record));
        self.append(&line)?;
        if let JournalLine::Suspend(r) = line {
            self.suspends.push(*r);
        }
        Ok(())
    }

    /// Appends and syncs that the suspensions up to `through_seq` are in the database.
    pub fn append_persisted(&mut self, through_seq: u64, write_set_uid: &str) -> std::io::Result<()> {
        let line = JournalLine::Persisted(PersistedRecord {
            v: LINE_VERSION,
            through_seq,
            write_set_uid: write_set_uid.to_string(),
        });
        self.append(&line)?;
        self.persisted_through = self.persisted_through.max(through_seq);
        Ok(())
    }

    /// Renames a journal whose suspensions are all in the database to its archive name and
    /// removes old archives; `None` when there is nothing to archive.
    pub fn archive(&mut self, now_us: i64) -> std::io::Result<Option<PathBuf>> {
        if self.suspends.is_empty() || !self.pending().is_empty() || !self.path.exists() {
            return Ok(None);
        }
        let dir = parent(&self.path);
        let stem = self.stem();
        let ts = chrono::DateTime::from_timestamp_micros(now_us)
            .unwrap_or_default()
            .format("%Y%m%dT%H%M%SZ")
            .to_string();
        let mut target = dir.join(format!("{stem}-{ts}.persisted.jsonl"));
        let mut n = 2;
        while target.exists() {
            target = dir.join(format!("{stem}-{ts}-{n}.persisted.jsonl"));
            n += 1;
        }
        std::fs::rename(&self.path, &target)?;
        sync_dir(&dir)?;
        self.suspends.clear();
        self.persisted_through = 0;
        let removed = self.prune(now_us);
        info!(
            "system.store: emergency.journal.archived path=\"{}\" removed_archives={removed}",
            target.display()
        );
        Ok(Some(target))
    }

    fn stem(&self) -> String {
        self.path
            .file_stem()
            .map_or_else(|| "emergency".to_string(), |s| s.to_string_lossy().to_string())
    }

    /// Removes archives older than `archive_keep_days`; returns how many.
    pub fn prune(&self, now_us: i64) -> usize {
        let dir = parent(&self.path);
        let keep_us = i64::from(self.keep_days) * 86_400 * 1_000_000;
        let mut removed = 0;
        for (path, at_us) in archives(&dir, &self.stem()) {
            if now_us - at_us > keep_us && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

/// Archives of journal `stem` in `dir` with their times.
fn archives(dir: &Path, stem: &str) -> Vec<(PathBuf, i64)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix = format!("{stem}-");
    entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let mid = name.strip_prefix(&prefix)?.strip_suffix(".persisted.jsonl")?;
            let ts = mid.get(..16)?;
            let at = chrono::NaiveDateTime::parse_from_str(ts, "%Y%m%dT%H%M%SZ")
                .ok()?
                .and_utc()
                .timestamp_micros();
            Some((e.path(), at))
        })
        .collect()
}

/// One line as `kunlun-system emergency inspect` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InspectedLine {
    /// 1-based line number.
    pub line: usize,
    /// `suspend` or `persisted`, when readable.
    pub kind: Option<String>,
    /// `seq` of a suspension, `through_seq` of a persisted line.
    pub seq: Option<u64>,
    /// The CRC matches and the record decodes.
    pub ok: bool,
    /// Ended by a newline.
    pub complete: bool,
    /// Why it is not ok.
    pub error: Option<String>,
    /// The account of a suspension.
    pub full_account: Option<String>,
    /// The generation of a suspension.
    pub generation: Option<u64>,
    /// When.
    pub ts_us: Option<i64>,
    /// The record of a suspension.
    pub record_uid: Option<String>,
}

/// The journal as `kunlun-system emergency inspect` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Inspection {
    /// The file.
    pub journal: String,
    /// Whether it exists.
    pub exists: bool,
    /// Every line.
    pub lines: Vec<InspectedLine>,
    /// `ok`, `last_line_damaged` (dropped at the next start) or `corrupt` (E9204).
    pub verdict: String,
    /// Archives next to it.
    pub archives: Vec<String>,
}

/// Reads every line of the journal at `path` without changing it.
pub fn inspect(path: &Path) -> std::io::Result<Inspection> {
    let bytes = match std::fs::read(path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let lines = bytes.as_deref().map(scan).unwrap_or_default();
    let bad: Vec<usize> = lines
        .iter()
        .filter(|s| s.parsed.is_err() || !s.complete)
        .map(|s| s.line)
        .collect();
    let verdict = match bad.as_slice() {
        [] => "ok",
        [only] if *only == lines.len() => "last_line_damaged",
        _ => "corrupt",
    };
    let shown = lines
        .iter()
        .map(|s| {
            let (kind, seq, full_account, generation, ts_us, record_uid) = match &s.parsed {
                Ok(JournalLine::Suspend(r)) => (
                    Some("suspend".into()),
                    Some(r.seq),
                    Some(r.full_account.to_string()),
                    Some(r.generation),
                    Some(r.ts_us),
                    Some(r.record_uid.clone()),
                ),
                Ok(JournalLine::Persisted(p)) => {
                    (Some("persisted".into()), Some(p.through_seq), None, None, None, None)
                }
                Err(_) => (s.kind_hint.clone(), s.seq_hint, None, None, None, None),
            };
            InspectedLine {
                line: s.line,
                kind,
                seq,
                ok: s.parsed.is_ok() && s.complete,
                complete: s.complete,
                error: s
                    .parsed
                    .as_ref()
                    .err()
                    .cloned()
                    .or_else(|| (!s.complete).then(|| "no newline".to_string())),
                full_account,
                generation,
                ts_us,
                record_uid,
            }
        })
        .collect();
    let stem = path
        .file_stem()
        .map_or_else(|| "emergency".to_string(), |s| s.to_string_lossy().to_string());
    let mut archive_names: Vec<String> = archives(&parent(path), &stem)
        .into_iter()
        .map(|(p, _)| p.display().to_string())
        .collect();
    archive_names.sort();
    Ok(Inspection {
        journal: path.display().to_string(),
        exists: bytes.is_some(),
        lines: shown,
        verdict: verdict.into(),
        archives: archive_names,
    })
}

/// Removes the damaged line `drop` from the journal at `path`: the damaged line whose `seq` reads
/// as `drop`, otherwise the damaged line numbered `drop`. Valid lines are never removed. The rest
/// is written to a temporary file, synced and renamed over the journal. Returns the line number
/// removed.
pub fn repair(path: &Path, drop: u64) -> Result<usize, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let lines = scan(&bytes);
    let damaged = |s: &&Scanned| s.parsed.is_err() || !s.complete;
    let target = lines
        .iter()
        .filter(damaged)
        .find(|s| s.seq_hint == Some(drop))
        .or_else(|| lines.iter().filter(damaged).find(|s| s.line as u64 == drop))
        .ok_or_else(|| format!("no damaged line has seq or line number {drop}; valid lines are never dropped"))?;
    let (line, start) = (target.line, target.start as usize);
    let end = bytes[start..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |i| start + i + 1);
    let mut rest = Vec::with_capacity(bytes.len());
    rest.extend_from_slice(&bytes[..start]);
    rest.extend_from_slice(&bytes[end..]);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".repair.tmp");
    let tmp = PathBuf::from(tmp);
    let write = || -> std::io::Result<()> {
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&rest)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        sync_dir(&parent(path))
    };
    write().map_err(|e| format!("cannot rewrite {}: {e}", path.display()))?;
    warn!(
        "system.store: emergency.journal.repaired path=\"{}\" dropped_line={line}",
        path.display()
    );
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub(crate) fn record(seq: u64, generation: u64) -> SuspendRecord {
        crate::store::emergency::tests::record(seq, generation)
    }

    #[test]
    fn appended_lines_read_back_and_a_damaged_last_line_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sys").join("emergency.jsonl");
        let (mut j, dropped) = Journal::open(&path, 30, None).unwrap();
        assert!(dropped.is_none() && j.pending().is_empty() && j.next_seq() == 1);
        j.append_suspend(record(1, 10)).unwrap();
        j.append_suspend(record(2, 11)).unwrap();
        assert!(j.append_suspend(record(4, 12)).is_err(), "seq must follow");
        j.append_persisted(1, "01JE00000000000000000000W7").unwrap();
        assert_eq!(j.pending().iter().map(|r| r.seq).collect::<Vec<_>>(), [2]);
        let (again, dropped) = Journal::open(&path, 30, None).unwrap();
        assert!(dropped.is_none());
        assert_eq!(
            (again.pending().len(), again.max_generation(), again.next_seq()),
            (1, 11, 3)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // A crash while the next line was written: half a line without a newline.
        let len = std::fs::metadata(&path).unwrap().len();
        let half = encode_line(&JournalLine::Suspend(Box::new(record(3, 12)))).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&half.as_bytes()[..half.len() / 2])
            .unwrap();
        let (j, dropped) = Journal::open(&path, 30, None).unwrap();
        assert!(dropped.unwrap().contains("line 4"));
        assert_eq!(
            (j.pending().len(), std::fs::metadata(&path).unwrap().len()),
            (1, len),
            "cut back before the torn line"
        );
        // A complete last line with a wrong CRC is dropped the same way.
        let mut bad = half.replace("\"seq\":3", "\"seq\":33");
        bad.push('\n');
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(bad.as_bytes())
            .unwrap();
        let (_, dropped) = Journal::open(&path, 30, None).unwrap();
        assert!(dropped.unwrap().contains("crc32"));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), len);
    }

    #[test]
    fn a_damaged_middle_line_is_corrupt_until_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("emergency.jsonl");
        let (mut j, _) = Journal::open(&path, 30, None).unwrap();
        j.append_suspend(record(1, 10)).unwrap();
        j.append_suspend(record(2, 11)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let second = text.lines().nth(1).unwrap().to_string();
        let damaged = text.replacen("\"seq\":1", "\"seq\":1 ", 1);
        std::fs::write(&path, &damaged).unwrap();
        let err = Journal::open(&path, 30, None).unwrap_err();
        assert!(matches!(&err, JournalError::Corrupt { line: 1, .. }), "{err}");
        let seen = inspect(&path).unwrap();
        assert_eq!(seen.verdict, "corrupt");
        assert_eq!(
            (seen.lines[0].ok, seen.lines[0].seq, seen.lines[1].ok),
            (false, Some(1), true)
        );
        assert!(repair(&path, 2).is_err(), "a valid line is never dropped");
        assert_eq!(repair(&path, 1).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{second}\n"));
        let (j, _) = Journal::open(&path, 30, None).unwrap();
        assert_eq!(j.pending().iter().map(|r| r.seq).collect::<Vec<_>>(), [2]);
        // Lines that do not follow each other are corrupt as well.
        let (mut j, _) = Journal::open(&dir.path().join("other.jsonl"), 30, None).unwrap();
        j.append_suspend(record(1, 10)).unwrap();
        let path2 = dir.path().join("other.jsonl");
        let mut t = std::fs::read_to_string(&path2).unwrap();
        t.push_str(
            &encode_line(&JournalLine::Persisted(PersistedRecord {
                v: 1,
                through_seq: 5,
                write_set_uid: "01JE00000000000000000000W7".into(),
            }))
            .unwrap(),
        );
        t.push('\n');
        t.push_str(&encode_line(&JournalLine::Suspend(Box::new(record(2, 11)))).unwrap());
        t.push('\n');
        std::fs::write(&path2, t).unwrap();
        assert!(matches!(
            Journal::open(&path2, 30, None),
            Err(JournalError::Corrupt { line: 2, .. })
        ));
    }

    #[test]
    fn a_failed_sync_leaves_nothing_and_the_journal_is_archived_once_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("emergency.jsonl");
        let fail = Arc::new(AtomicBool::new(false));
        let f = fail.clone();
        let hook: SyncHook = Arc::new(move || {
            if f.load(Ordering::SeqCst) {
                Err(std::io::Error::other("power lost before the sync"))
            } else {
                Ok(())
            }
        });
        let (mut j, _) = Journal::open(&path, 30, Some(hook)).unwrap();
        j.append_suspend(record(1, 10)).unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        fail.store(true, Ordering::SeqCst);
        assert!(j.append_suspend(record(2, 11)).is_err());
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            len,
            "the unsynced line was cut off"
        );
        assert_eq!(j.next_seq(), 2);
        fail.store(false, Ordering::SeqCst);
        assert_eq!(j.archive(1).unwrap(), None, "a pending suspension keeps the journal");
        j.append_persisted(1, "01JE00000000000000000000W7").unwrap();
        // 2026-11-05 02:00:05 UTC.
        let now = 1_793_844_005_000_000;
        // An archive from 40 days earlier is removed; one from 10 days earlier stays.
        std::fs::write(dir.path().join("emergency-20260926T000000Z.persisted.jsonl"), "").unwrap();
        std::fs::write(dir.path().join("emergency-20261026T000000Z.persisted.jsonl"), "").unwrap();
        let archived = j.archive(now).unwrap().unwrap();
        assert!(
            archived.ends_with("emergency-20261105T020005Z.persisted.jsonl"),
            "{}",
            archived.display()
        );
        assert!(!path.exists() && j.next_seq() == 1 && j.max_generation() == 0);
        let names = inspect(&path).unwrap().archives;
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.iter().all(|n| !n.contains("20260926")));
        // An unwritable journal (its path is a directory) refuses the append.
        let mut j = Journal {
            path: dir.path().to_path_buf(),
            keep_days: 30,
            before_sync: None,
            suspends: vec![],
            persisted_through: 0,
        };
        assert!(j.append_suspend(record(1, 12)).is_err());
    }

    #[test]
    fn sync_needs_a_writable_handle() {
        // The journal's own handle (write + seek to the end) syncs on every platform.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x");
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&p)
            .unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        f.write_all(b"x\n").unwrap();
        f.sync_all().unwrap();
        f.set_len(0).unwrap();
    }
}
