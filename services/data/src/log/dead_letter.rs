//! Dead-letter file for K11 and K17 input that cannot be stored.
//!
//! Bad input is never retried forever and never dropped silently: a payload that cannot be
//! decoded, an item that breaks the field rules, and a row that the database rejects are written
//! here, logged, and counted, and the payload is then acknowledged like a stored one, so one bad
//! input never stalls the channel.
//!
//! # File
//!
//! `{data_dir}/dead-letter/{UTC YYYYMMDD}/data-deadletter.jsonl`: one JSON object per line,
//! appended and fsynced before the payload is acknowledged. The date is the record's `ts_us`.
//!
//! ```json
//! {"ts_us":1767600000000000,"reason":"bad_json","detail":"payload is not a LogBatch: missing field `level` at line 1 column 80",
//!  "kind":"payload","peer":"127.0.0.1:50211","intake_seq":17,"payload_text":"\u0010{\"boot_id\":42,…}"}
//! {"ts_us":1767600000000000,"reason":"invalid_event","detail":"source must not be empty",
//!  "kind":"log_event","peer":"127.0.0.1:50211","intake_seq":18,"boot_id":42,"service":"account","item":{"seq":7,"level":"INFO",…}}
//! {"ts_us":1767600000000000,"reason":"db_rejected","detail":"permanent database error: …",
//!  "kind":"log_event","boot_id":42,"service":"account","item":{"boot_id":42,"seq":8,…}}
//! ```
//!
//! | `kind` | Content |
//! |---|---|
//! | `payload` | the raw payload: `payload_text` when it is UTF-8, otherwise `payload_hex` |
//! | `log_event`, `audit_event` | the rejected item (`item`): the wire item for intake rejections, the row for database rejections (also during spool replay) |
//! | `position_fill`, `position_fifo_match`, `position_pnl`, `position_pnl_history`, `position_mark`, `position_lot_eod`, `position_target_event` | one rejected position record (`item`), named after its table; `boot_id` and `service` are those of its batch |
//! | `spool_line` | a spool line that does not parse: `payload_text` or `payload_hex`, and the file and line number in `detail` |
//! | `spool_file` | a spool file without a valid header; the file itself is moved next to the dead-letter file of the day and `detail` names its new path |
//!
//! Reasons: `peer_not_allowed`, `empty_payload`, `unsupported_payload_kind`, `bad_json`,
//! `invalid_batch` (payload); `invalid_event`, `invalid_audit`, `invalid_position_row` (item);
//! `db_rejected` (row); `spool_corrupt_line`, `spool_corrupt_file` (spool).
//!
//! A line cut short by a crash is skipped by [`read_file`]. Date directories older than
//! `[retention] dead_letter_days` are removed by [`crate::log::retention`].

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Directory under `[data] data_dir`.
pub const DEAD_LETTER_DIR: &str = "dead-letter";
/// File name inside each date directory.
pub const DEAD_LETTER_FILE: &str = "data-deadletter.jsonl";

/// What a record holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadLetterKind {
    /// A whole payload.
    Payload,
    /// One log event.
    LogEvent,
    /// One audit record.
    AuditEvent,
    /// One fill record.
    PositionFill,
    /// One FIFO match record.
    #[serde(rename = "position_fifo_match")]
    PositionMatch,
    /// One PnL record.
    PositionPnl,
    /// One PnL history sample.
    PositionPnlHistory,
    /// One mark record.
    PositionMark,
    /// One end-of-day lot record.
    PositionLotEod,
    /// One target event record.
    PositionTargetEvent,
    /// One spool line that does not parse.
    SpoolLine,
    /// A whole spool file moved aside.
    SpoolFile,
}

impl DeadLetterKind {
    /// Whether the record holds a position record.
    pub const fn is_position(self) -> bool {
        matches!(
            self,
            DeadLetterKind::PositionFill
                | DeadLetterKind::PositionMatch
                | DeadLetterKind::PositionPnl
                | DeadLetterKind::PositionPnlHistory
                | DeadLetterKind::PositionMark
                | DeadLetterKind::PositionLotEod
                | DeadLetterKind::PositionTargetEvent
        )
    }
}

/// One dead-letter line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadLetterRecord {
    /// When the input was received or rejected (UTC unix microseconds).
    pub ts_us: i64,
    /// Reason code (see the module documentation).
    pub reason: String,
    /// Human-readable cause.
    pub detail: String,
    /// What the record holds.
    pub kind: DeadLetterKind,
    /// Source address of the payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// K11 sequence number of the payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake_seq: Option<u64>,
    /// Reporter identity of the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<u64>,
    /// Sending service of the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Raw payload when it is valid UTF-8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_text: Option<String>,
    /// Raw payload in hexadecimal when it is not UTF-8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_hex: Option<String>,
    /// The rejected item or row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<serde_json::Value>,
}

impl DeadLetterRecord {
    /// Record of a whole payload.
    pub fn payload(
        ts_us: i64,
        reason: &str,
        detail: impl Into<String>,
        peer: SocketAddr,
        intake_seq: u64,
        raw: &[u8],
    ) -> Self {
        let (payload_text, payload_hex) = match std::str::from_utf8(raw) {
            Ok(text) => (Some(text.to_string()), None),
            Err(_) => (None, Some(hex::encode(raw))),
        };
        Self {
            ts_us,
            reason: reason.to_string(),
            detail: detail.into(),
            kind: DeadLetterKind::Payload,
            peer: Some(peer.to_string()),
            intake_seq: Some(intake_seq),
            boot_id: None,
            service: None,
            payload_text,
            payload_hex,
            item: None,
        }
    }

    /// Record of one item; `item` is serialized as JSON.
    pub fn item<T: Serialize>(
        ts_us: i64,
        reason: &str,
        detail: impl Into<String>,
        kind: DeadLetterKind,
        boot_id: u64,
        service: &str,
        item: &T,
    ) -> Self {
        Self {
            ts_us,
            reason: reason.to_string(),
            detail: detail.into(),
            kind,
            peer: None,
            intake_seq: None,
            boot_id: Some(boot_id),
            service: Some(service.to_string()),
            payload_text: None,
            payload_hex: None,
            item: Some(
                serde_json::to_value(item)
                    .unwrap_or_else(|e| serde_json::Value::String(format!("unserializable item: {e}"))),
            ),
        }
    }

    /// Record of raw bytes that are not a payload (a spool line); with no bytes, a note (about a
    /// moved file) that only has its `detail`.
    pub fn raw(ts_us: i64, reason: &str, detail: impl Into<String>, kind: DeadLetterKind, raw: &[u8]) -> Self {
        let (payload_text, payload_hex) = match std::str::from_utf8(raw) {
            _ if raw.is_empty() => (None, None),
            Ok(text) => (Some(text.to_string()), None),
            Err(_) => (None, Some(hex::encode(raw))),
        };
        Self {
            ts_us,
            reason: reason.to_string(),
            detail: detail.into(),
            kind,
            peer: None,
            intake_seq: None,
            boot_id: None,
            service: None,
            payload_text,
            payload_hex,
            item: None,
        }
    }

    /// Adds the payload's source address and K11 sequence number.
    pub fn from_payload(mut self, peer: SocketAddr, intake_seq: u64) -> Self {
        self.peer = Some(peer.to_string());
        self.intake_seq = Some(intake_seq);
        self
    }
}

/// UTC `YYYYMMDD` of a timestamp in microseconds.
pub fn utc_date(ts_us: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_micros(ts_us)
        .unwrap_or_else(chrono::Utc::now)
        .format("%Y%m%d")
        .to_string()
}

/// Appends records to the dead-letter file of their date.
#[derive(Debug)]
pub struct DeadLetterWriter {
    root: PathBuf,
    current: Mutex<Option<(String, File)>>,
}

impl DeadLetterWriter {
    /// Writer under `root` (`{data_dir}/dead-letter`); directories and files are created with the
    /// first record.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            current: Mutex::new(None),
        }
    }

    /// Root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// File of `date` (`YYYYMMDD`) under `root`.
    pub fn path_for_date(root: &Path, date: &str) -> PathBuf {
        root.join(date).join(DEAD_LETTER_FILE)
    }

    /// Move `file` into the date directory of `ts_us` under the root, keeping its name (with a
    /// numeric suffix when the name is taken); returns the new path.
    pub fn move_in(&self, file: &Path, ts_us: i64) -> std::io::Result<PathBuf> {
        let dir = self.root.join(utc_date(ts_us));
        std::fs::create_dir_all(&dir)?;
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "spool.jsonl".into());
        let mut dest = dir.join(&name);
        let mut n = 1;
        while dest.exists() {
            dest = dir.join(format!("{name}.{n}"));
            n += 1;
        }
        std::fs::rename(file, &dest)?;
        Ok(dest)
    }

    /// Append `records` and fsync before returning; returns the path of the last one.
    pub fn append_blocking(&self, records: &[DeadLetterRecord]) -> std::io::Result<PathBuf> {
        let mut guard = self
            .current
            .lock()
            .map_err(|_| std::io::Error::other("dead-letter lock poisoned"))?;
        let r = Self::append_locked(&self.root, &mut guard, records);
        if r.is_err() {
            *guard = None;
        }
        r
    }

    fn append_locked(
        root: &Path,
        current: &mut Option<(String, File)>,
        records: &[DeadLetterRecord],
    ) -> std::io::Result<PathBuf> {
        let mut path = PathBuf::new();
        for rec in records {
            let date = utc_date(rec.ts_us);
            path = Self::path_for_date(root, &date);
            if !matches!(current, Some((d, _)) if *d == date) {
                if let Some((_, f)) = current.as_mut() {
                    f.sync_data()?;
                }
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                *current = Some((date, OpenOptions::new().create(true).append(true).open(&path)?));
            }
            let (_, f) = current.as_mut().expect("dead-letter file is open");
            let mut line = serde_json::to_vec(rec).map_err(std::io::Error::other)?;
            line.push(b'\n');
            f.write_all(&line)?;
        }
        if let Some((_, f)) = current.as_mut() {
            f.sync_data()?;
        }
        Ok(path)
    }

    /// [`Self::append_blocking`] on a blocking thread.
    pub async fn append(self: &Arc<Self>, records: Vec<DeadLetterRecord>) -> std::io::Result<PathBuf> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.append_blocking(&records))
            .await
            .map_err(|e| std::io::Error::other(format!("dead-letter task failed: {e}")))?
    }
}

/// Read a dead-letter file; lines that do not parse (a tail cut short by a crash) are skipped.
pub fn read_file(path: &Path) -> std::io::Result<Vec<DeadLetterRecord>> {
    let mut out = Vec::new();
    for line in BufReader::new(File::open(path)?).lines() {
        if let Ok(rec) = serde_json::from_str::<DeadLetterRecord>(&line?) {
            out.push(rec);
        }
    }
    Ok(out)
}

/// Every record under `root`, oldest date first.
pub fn read_all(root: &Path) -> std::io::Result<Vec<DeadLetterRecord>> {
    let mut dates: Vec<PathBuf> = match std::fs::read_dir(root) {
        Ok(entries) => entries.filter_map(|e| e.ok().map(|e| e.path())).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(e) => {
            return Err(e);
        }
    };
    dates.sort();
    let mut out = Vec::new();
    for dir in dates {
        let file = dir.join(DEAD_LETTER_FILE);
        if file.is_file() {
            out.extend(read_file(&file)?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TS: i64 = 1_767_600_000_000_000; // 2026-01-05 UTC

    fn peer() -> SocketAddr {
        "127.0.0.1:50000".parse().unwrap()
    }

    #[test]
    fn payload_records_keep_the_raw_bytes() {
        let text = DeadLetterRecord::payload(TS, "bad_json", "x", peer(), 3, b"\x10{oops");
        assert_eq!(text.payload_text.as_deref(), Some("\u{10}{oops"));
        assert!(text.payload_hex.is_none());
        let binary = DeadLetterRecord::payload(TS, "unsupported_payload_kind", "x", peer(), 4, &[0xff, 0x00, 0x10]);
        assert_eq!(binary.payload_hex.as_deref(), Some("ff0010"));
        assert!(binary.payload_text.is_none());
        let json = serde_json::to_string(&binary).unwrap();
        assert!(json.contains("\"kind\":\"payload\""), "{json}");
        assert!(!json.contains("item"), "{json}");
        assert_eq!(serde_json::from_str::<DeadLetterRecord>(&json).unwrap(), binary);
    }

    #[test]
    fn append_and_read_back_by_date() {
        let dir = tempfile::tempdir().unwrap();
        let w = DeadLetterWriter::new(dir.path().join(DEAD_LETTER_DIR));
        let item = DeadLetterRecord::item(
            TS,
            "invalid_event",
            "source must not be empty",
            DeadLetterKind::LogEvent,
            7,
            "account",
            &serde_json::json!({ "seq": 1 }),
        )
        .from_payload(peer(), 9);
        let p1 = w
            .append_blocking(&[
                DeadLetterRecord::payload(TS, "bad_json", "x", peer(), 1, b"x"),
                item.clone(),
            ])
            .unwrap();
        assert_eq!(
            p1,
            dir.path().join(DEAD_LETTER_DIR).join("20260105").join(DEAD_LETTER_FILE)
        );
        let next_day = DeadLetterRecord::payload(TS + 86_400_000_000, "empty_payload", "", peer(), 2, b"");
        let p2 = w.append_blocking(std::slice::from_ref(&next_day)).unwrap();
        assert!(p2.ends_with(Path::new("20260106").join(DEAD_LETTER_FILE)));

        let day1 = read_file(&p1).unwrap();
        assert_eq!(day1.len(), 2);
        assert_eq!(day1[1], item);
        assert_eq!(day1[1].item.as_ref().unwrap()["seq"], 1);
        let all = read_all(w.root()).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[2], next_day);
        assert!(read_all(&dir.path().join("absent")).unwrap().is_empty());
    }

    #[test]
    fn a_cut_tail_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let w = DeadLetterWriter::new(dir.path().to_path_buf());
        let path = w
            .append_blocking(&[DeadLetterRecord::payload(TS, "bad_json", "x", peer(), 1, b"a")])
            .unwrap();
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"{\"ts_us\":1,\"reas").unwrap();
        assert_eq!(read_file(&path).unwrap().len(), 1);
    }

    #[test]
    fn raw_records_and_moved_files() {
        let line = DeadLetterRecord::raw(
            TS,
            "spool_corrupt_line",
            "spool-0000000001.jsonl line 3",
            DeadLetterKind::SpoolLine,
            b"{\"table\":",
        );
        assert_eq!(line.payload_text.as_deref(), Some("{\"table\":"));
        assert!(line.peer.is_none() && line.intake_seq.is_none());
        let json = serde_json::to_string(&line).unwrap();
        assert!(json.contains("\"kind\":\"spool_line\""), "{json}");
        let binary = DeadLetterRecord::raw(TS, "spool_corrupt_line", "x", DeadLetterKind::SpoolLine, &[0xff, 0xfe]);
        assert_eq!(binary.payload_hex.as_deref(), Some("fffe"));
        let note = DeadLetterRecord::raw(TS, "spool_corrupt_file", "moved", DeadLetterKind::SpoolFile, b"");
        assert!(note.payload_text.is_none() && note.payload_hex.is_none());
        assert!(!serde_json::to_string(&note).unwrap().contains("payload"));

        let dir = tempfile::tempdir().unwrap();
        let w = DeadLetterWriter::new(dir.path().join(DEAD_LETTER_DIR));
        let first = dir.path().join("spool-0000000007.jsonl");
        std::fs::write(&first, b"garbage").unwrap();
        let moved = w.move_in(&first, TS).unwrap();
        assert!(!first.exists());
        assert_eq!(
            moved,
            dir.path()
                .join(DEAD_LETTER_DIR)
                .join("20260105")
                .join("spool-0000000007.jsonl")
        );
        // A second file of the same name keeps both.
        std::fs::write(&first, b"again").unwrap();
        let again = w.move_in(&first, TS).unwrap();
        assert_ne!(again, moved);
        assert_eq!(std::fs::read(&again).unwrap(), b"again");
        assert_eq!(std::fs::read(&moved).unwrap(), b"garbage");
        // Moved files are not dead-letter records.
        assert!(read_all(w.root()).unwrap().is_empty());
    }

    #[test]
    fn position_kinds_are_named_after_their_tables() {
        let kinds = [
            DeadLetterKind::PositionFill,
            DeadLetterKind::PositionMatch,
            DeadLetterKind::PositionPnl,
            DeadLetterKind::PositionPnlHistory,
            DeadLetterKind::PositionMark,
            DeadLetterKind::PositionLotEod,
            DeadLetterKind::PositionTargetEvent,
        ];
        for (kind, table) in kinds.into_iter().zip(crate::store::position::TABLES) {
            assert!(kind.is_position(), "{kind:?}");
            assert_eq!(serde_json::to_value(kind).unwrap(), table);
        }
        assert!(!DeadLetterKind::LogEvent.is_position());
    }

    #[tokio::test]
    async fn async_append_writes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = Arc::new(DeadLetterWriter::new(dir.path().to_path_buf()));
        let p = w
            .append(vec![DeadLetterRecord::payload(TS, "bad_json", "x", peer(), 1, b"a")])
            .await
            .unwrap();
        assert_eq!(read_file(&p).unwrap().len(), 1);
    }
}
