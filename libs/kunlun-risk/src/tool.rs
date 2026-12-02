//! What the `risk-wal` binary does, as functions: inspect an engine directory, dump records as
//! JSON lines, and truncate a log file at an LSN.
//!
//! ```text
//! risk-wal inspect <dir>                     snapshot, generations, LSN ranges, torn tails, damage
//! risk-wal dump <dir|file> [--from <lsn>]    one JSON object per record
//! risk-wal truncate <file> --at <lsn> [--yes]  remove records from <lsn> on (without --yes: show only)
//! ```
//!
//! Truncating is for an operator after damage in the middle of a log stopped the engine from
//! opening: stop the account service, inspect, truncate at the first damaged LSN, start again,
//! and reconcile with the order cache. Records after the cut are lost.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::record::{op_name, WalRecord};
use crate::snapshot;
use crate::wal::{self, Tail, WalScan};

/// One log file found by [`inspect`].
#[derive(Debug, Clone)]
pub struct FileReport {
    /// Path.
    pub path: PathBuf,
    /// In the archive directory.
    pub archived: bool,
    /// The scan, or why the file cannot be read.
    pub scan: Result<WalScan, String>,
}

/// The snapshot of an engine directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    /// Log generation.
    pub gen: u64,
    /// Last LSN held.
    pub last_lsn: u64,
    /// Risk day.
    pub day: Option<String>,
    /// Accounts.
    pub accounts: usize,
}

/// An engine directory.
#[derive(Debug, Clone)]
pub struct DirReport {
    /// The snapshot (`None`: there is none), or why it cannot be read.
    pub snapshot: Result<Option<SnapshotInfo>, String>,
    /// Log files, archive first, by generation.
    pub files: Vec<FileReport>,
}

impl DirReport {
    /// Whether anything needs an operator: an unreadable snapshot or file, or damage.
    pub fn has_problems(&self) -> bool {
        self.snapshot.is_err()
            || self
                .files
                .iter()
                .any(|f| f.scan.as_ref().map_or(true, |s| s.problem.is_some()))
    }

    /// The report as text.
    pub fn render(&self) -> String {
        let mut out = String::new();
        match &self.snapshot {
            Ok(Some(s)) => {
                let _ = writeln!(
                    out,
                    "snapshot: gen={} last_lsn={} day={} accounts={}",
                    s.gen,
                    s.last_lsn,
                    s.day.as_deref().unwrap_or("-"),
                    s.accounts
                );
            }
            Ok(None) => {
                let _ = writeln!(out, "snapshot: none");
            }
            Err(e) => {
                let _ = writeln!(out, "snapshot: UNREADABLE {e}");
            }
        }
        for f in &self.files {
            let name = f.path.display();
            match &f.scan {
                Err(e) => {
                    let _ = writeln!(out, "{name}: UNREADABLE {e}");
                }
                Ok(s) => {
                    let range = match (s.records.first(), s.records.last()) {
                        (Some(a), Some(b)) => format!("{}..{}", a.lsn, b.lsn),
                        _ => "-".into(),
                    };
                    let tail = match s.tail {
                        Tail::Clean => "clean".to_string(),
                        Tail::Torn { at } => format!("torn at byte {at}"),
                    };
                    let _ = writeln!(
                        out,
                        "{name}: gen={} records={} lsn={range} end={} size={} tail={tail}",
                        s.gen,
                        s.records.len(),
                        s.valid_end,
                        s.file_len
                    );
                    if let Some(p) = &s.problem {
                        let _ = writeln!(out, "  PROBLEM: {p}");
                    }
                }
            }
        }
        out
    }
}

/// Inspects an engine directory.
pub fn inspect(dir: &Path) -> std::io::Result<DirReport> {
    let snapshot = match snapshot::read(dir) {
        Ok(Some(s)) => Ok(Some(SnapshotInfo {
            gen: s.gen,
            last_lsn: s.last_lsn,
            day: s.store.day.map(|d| d.to_string()),
            accounts: s.store.accounts.len(),
        })),
        Ok(None) => Ok(None),
        Err(e) => Err(e.to_string()),
    };
    let mut files = Vec::new();
    for (base, archived) in [(wal::archive_dir(dir), true), (dir.to_path_buf(), false)] {
        for gen in wal::list_generations(&base)? {
            let path = wal::wal_path(&base, gen);
            let scan = wal::scan(&path).map_err(|e| e.to_string());
            files.push(FileReport { path, archived, scan });
        }
    }
    Ok(DirReport { snapshot, files })
}

/// Log files of `path` in LSN order: the file itself, or every generation of an engine
/// directory (archive first).
pub fn log_files(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut out = Vec::new();
    for base in [wal::archive_dir(path), path.to_path_buf()] {
        for gen in wal::list_generations(&base)? {
            out.push(wal::wal_path(&base, gen));
        }
    }
    Ok(out)
}

/// The JSON lines of the records of `path` with an LSN of at least `from`.
pub fn dump(path: &Path, from: u64) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for file in log_files(path).map_err(|e| e.to_string())? {
        let scan = wal::scan(&file).map_err(|e| e.to_string())?;
        for r in scan.records.iter().filter(|r| r.lsn >= from) {
            let record = match WalRecord::decode(r.op, &r.json) {
                Ok(Some(_)) => serde_json::from_slice::<Value>(&r.json).unwrap_or(Value::Null),
                Ok(None) => json!({ "unknown_op": String::from_utf8_lossy(&r.json) }),
                Err(e) => json!({ "error": e.to_string() }),
            };
            out.push(json!({
                "file": file.display().to_string(),
                "lsn": r.lsn,
                "op": r.op,
                "name": op_name(r.op).unwrap_or("unknown"),
                "ts_us": r.ts_us,
                "record": record,
            }));
        }
        if let Some(p) = &scan.problem {
            out.push(json!({ "file": file.display().to_string(), "problem": p.to_string() }));
        }
    }
    Ok(out)
}

/// Truncates `file` so records from LSN `at` on are gone; with `apply = false` only describes
/// what would be removed.
pub fn truncate(file: &Path, at: u64, apply: bool) -> Result<String, String> {
    let scan = wal::scan(file).map_err(|e| e.to_string())?;
    let plan = wal::plan_truncate(&scan, at)?;
    let mut msg = format!(
        "{}: cut at byte {} removes {} readable record(s){}; {} byte(s) after the cut",
        file.display(),
        plan.cut_at,
        plan.removed.len(),
        match (plan.removed.first(), plan.removed.last()) {
            (Some(a), Some(b)) => format!(" (LSN {a}..{b})"),
            _ => String::new(),
        },
        plan.tail_bytes
    );
    if let Some(p) = &scan.problem {
        let _ = write!(msg, "; damage: {p}");
    }
    drop(scan);
    if apply {
        wal::cut_file(file, plan.cut_at).map_err(|e| e.to_string())?;
        msg.push_str("; truncated");
    } else {
        msg.push_str("; nothing changed (add --yes)");
    }
    Ok(msg)
}
