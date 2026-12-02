//! Dead-letter file: `{data_dir}/dead_letter/{UTC YYYYMMDD}.jsonl`.
//!
//! One JSON line per input that could not be booked, with a reason code:
//!
//! | Reason | Input |
//! |---|---|
//! | `peer_not_allowed` | payload from a source outside `[intake] allowed_peers` |
//! | `unsupported_payload_kind` | payload whose first byte is not a known kind |
//! | `bad_frame` | Ver=11 frame that cannot be parsed |
//! | `invalid_fix` | FIX message the report dialect refuses (`detail` holds the dialect reason) |
//! | `qty_inconsistent` | 35=8 whose quantities break FIX 4.4 (38 = 14 + 151 while open) |
//! | `bad_fill` | 150=F without quantity or price, with an unusable ExecID, or with an unknown currency |
//! | `unsupported_exec_type` | 150=H (trade correction), which the dialect never sends |
//! | `fill_rejected` | fill the ledger refused (currency or order mismatch, values out of range) |
//! | `late_fill_expired` | fill of a trading day whose books are no longer kept (beyond `[position] keep_fill_days`, or before the service's first day) |
//! | `fixlog_unrecoverable` | line of reply's FIX log whose message cannot be rebuilt (checksum mismatch, not a FIX line) |
//!
//! A message read back from reply's FIX log that cannot be booked is filed with the same reasons
//! as a K14 copy, its detail starting with `from the FIX log`. The record keeps the FIX text (SOH
//! as `\u0001` in JSON) so the input can be inspected and replayed by hand.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::DateTime;
use serde::{Deserialize, Serialize};

/// Directory of the dead-letter files under `[position] data_dir`.
pub const DEAD_LETTER_DIR: &str = "dead_letter";

/// One dead-letter record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadLetter {
    /// Time written (microseconds since the Unix epoch).
    pub ts_us: i64,
    /// Reason code.
    pub reason: String,
    /// Explanation.
    pub detail: String,
    /// K14 channel sequence, when the input came from the listener.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake_seq: Option<u64>,
    /// Sending peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// reply_seq of the Ver=11 frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_seq: Option<u64>,
    /// FIX text, or the payload when it is not FIX.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

/// Appends dead-letter records; safe to share between tasks.
#[derive(Debug)]
pub struct DeadLetterWriter {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl DeadLetterWriter {
    /// Writer under `data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join(DEAD_LETTER_DIR),
            lock: Mutex::new(()),
        }
    }

    /// File of the UTC day of `ts_us`.
    pub fn path_for(&self, ts_us: i64) -> PathBuf {
        let day = DateTime::from_timestamp_micros(ts_us)
            .map(|t| t.format("%Y%m%d").to_string())
            .unwrap_or_else(|| "00000000".into());
        self.dir.join(format!("{day}.jsonl"))
    }

    /// Append one record; returns the file written.
    pub fn append(&self, rec: &DeadLetter) -> Result<PathBuf, String> {
        let mut line = serde_json::to_vec(rec).map_err(|e| e.to_string())?;
        line.push(b'\n');
        let path = self.path_for(rec.ts_us);
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        f.write_all(&line).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    /// Every record of every file, oldest file first.
    pub fn read_all(&self) -> Vec<DeadLetter> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        files.sort();
        files
            .iter()
            .filter_map(|p| fs::read_to_string(p).ok())
            .flat_map(|t| {
                t.lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_per_utc_day() {
        let dir = tempfile::tempdir().unwrap();
        let w = DeadLetterWriter::new(dir.path());
        assert!(w.read_all().is_empty());
        let rec = DeadLetter {
            ts_us: 1_793_334_000_000_000,
            reason: "late_fill".into(),
            fix: Some("8=FIX.4.4\u{1}".into()),
            ..DeadLetter::default()
        };
        let p = w.append(&rec).unwrap();
        assert!(p.ends_with("20261030.jsonl"), "{}", p.display());
        w.append(&DeadLetter {
            reason: "bad_frame".into(),
            ..rec.clone()
        })
        .unwrap();
        let all = w.read_all();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], rec);
        let text = std::fs::read_to_string(p).unwrap();
        assert!(text.contains("\\u0001"), "{text}");
        assert!(!text.contains("intake_seq"), "empty fields are left out");
    }
}
