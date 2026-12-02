//! The announcement journal (`[announcements] journal`, default `{data_dir}/announcements.jsonl`):
//! JSON lines with a CRC, appended and synced one at a time, read back at start.
//!
//! ```text
//! {"kind":"create","v":1,"id":17,"rev":1,"ts_us":…,"operator":"host:ops","peer_ip":"127.0.0.1","request_id":"maint-20261118T0800",
//!  "spec":{"code":1001,"slug":"maintenance_upgrade","category":"maintenance","severity":"warning","audience":"all",
//!          "params":{"minutes":"5"},"texts":{"zh-CN":"…","en":"…"},"schedule":{"kind":"once","start_us":…,"end_us":…},
//!          "until_restart":true},"reply":{…},"crc32":"5f1a09c2"}
//! {"kind":"end","v":1,"id":17,"rev":2,"ts_us":…,"operator":"host:ops","peer_ip":"127.0.0.1","request_id":"…","reason":"maintenance finished","reply":{…},"crc32":"…"}
//! {"kind":"restart_end","v":1,"ids":[18],"ts_us":…,"crc32":"…"}
//! ```
//!
//! - `crc32` is the CRC-32 (`crc32fast`) of the line's JSON without the `crc32` member, which is
//!   always last, as in the emergency journal.
//! - `reply` is the answer of the request (the announcement after it), so a repeated
//!   `request_id` gets the same answer, also after a restart.
//! - `restart_end` ends every listed announcement (one `rev` higher each, reason `restart`).
//!
//! # Writing
//!
//! A line is written, then `sync_all`; the first line of a new file syncs its directory too. Only
//! then is anything pushed or answered. A write or sync that fails cuts the file back to its length
//! before the line. On Unix the file is created with mode 0600.
//!
//! # Reading
//!
//! | Found | Outcome |
//! |---|---|
//! | the last line has no newline, a wrong CRC or is not a line | a crash while it was written (it was never answered): the file is cut before it, logged as a warning |
//! | any other line like that | the journal is corrupt: announcements are unavailable (E9204, reason `journal`) until an operator moves the file away and restarts kunlun-system |
//!
//! # Compaction
//!
//! At start the announcements that ended or expired more than `keep_days` ago are left out: the
//! rest is written to a temporary file, synced and renamed over the journal. The newest
//! announcement always stays, so numbers are never reused.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kunlun_common::announce::{Audience, Category, Schedule, Severity, Texts};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

/// Version of the line format.
pub const LINE_VERSION: u32 = 1;

/// Called after a line is written and before it is synced (tests fail the sync).
pub type SyncHook = Arc<dyn Fn() -> std::io::Result<()> + Send + Sync>;

/// What an announcement is, as created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    /// Code.
    pub code: u16,
    /// Slug.
    pub slug: String,
    /// Category.
    pub category: Category,
    /// Severity.
    pub severity: Severity,
    /// Who gets it.
    pub audience: Audience,
    /// Parameters.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// Rendered texts.
    #[serde(default)]
    pub texts: Texts,
    /// Time rule.
    pub schedule: Schedule,
    /// Ends at the next start of kunlun-system.
    #[serde(default)]
    pub until_restart: bool,
}

/// A creation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateLine {
    /// Line format.
    pub v: u32,
    /// Number.
    pub id: u64,
    /// Revision (1).
    pub rev: u32,
    /// When.
    pub ts_us: i64,
    /// Who: `host:<operator>`.
    pub operator: String,
    /// Address of the caller.
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Idempotency key.
    #[serde(default)]
    pub request_id: Option<String>,
    /// The announcement.
    pub spec: Spec,
    /// The answer.
    #[serde(default)]
    pub reply: Value,
}

/// An end by an operator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndLine {
    /// Line format.
    pub v: u32,
    /// Number.
    pub id: u64,
    /// Revision after the end.
    pub rev: u32,
    /// When.
    pub ts_us: i64,
    /// Who: `host:<operator>`.
    pub operator: String,
    /// Address of the caller.
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Idempotency key.
    #[serde(default)]
    pub request_id: Option<String>,
    /// Why.
    #[serde(default)]
    pub reason: Option<String>,
    /// The answer.
    #[serde(default)]
    pub reply: Value,
}

/// The ends of a start of kunlun-system (`until_restart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartEndLine {
    /// Line format.
    pub v: u32,
    /// The announcements ended.
    pub ids: Vec<u64>,
    /// When.
    pub ts_us: i64,
}

/// One journal line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Line {
    /// A creation.
    Create(Box<CreateLine>),
    /// An end.
    End(Box<EndLine>),
    /// Ends at a start.
    RestartEnd(RestartEndLine),
}

impl Line {
    /// The announcements the line is about.
    pub fn ids(&self) -> Vec<u64> {
        match self {
            Line::Create(c) => vec![c.id],
            Line::End(e) => vec![e.id],
            Line::RestartEnd(r) => r.ids.clone(),
        }
    }
}

const CRC_PREFIX: &str = ",\"crc32\":\"";
/// `,"crc32":"xxxxxxxx"}`
const CRC_TAIL: usize = CRC_PREFIX.len() + 8 + 2;

/// The text of a line (without the newline).
pub fn encode_line(line: &Line) -> Result<String, serde_json::Error> {
    let body = serde_json::to_string(line)?;
    let crc = crc32fast::hash(body.as_bytes());
    let open = &body[..body.len() - 1];
    Ok(format!("{open}{CRC_PREFIX}{crc:08x}\"}}"))
}

/// A line read back: its CRC must match the text, then it must decode.
pub fn decode_line(text: &str) -> Result<Line, String> {
    if text.len() < CRC_TAIL + 2 || !text.is_char_boundary(text.len() - CRC_TAIL) {
        return Err("the line is too short or has no crc32 member".into());
    }
    let (head, tail) = text.split_at(text.len() - CRC_TAIL);
    let hex = tail
        .strip_prefix(CRC_PREFIX)
        .and_then(|t| t.strip_suffix("\"}"))
        .ok_or("the line does not end with its crc32 member")?;
    let want = u32::from_str_radix(hex, 16).map_err(|_| format!("crc32 {hex:?} is not hexadecimal"))?;
    let body = format!("{head}}}");
    let got = crc32fast::hash(body.as_bytes());
    if got != want {
        return Err(format!("crc32 {hex} does not match the line ({got:08x})"));
    }
    serde_json::from_str(&body).map_err(|e| format!("the line is not an announcement journal line: {e}"))
}

/// Why the journal cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JournalError {
    /// A line other than the last one is damaged or does not fit the lines before it.
    #[error("announcement journal {path}: line {line} is corrupt: {why}")]
    Corrupt {
        /// The file.
        path: String,
        /// 1-based line number.
        line: usize,
        /// Why.
        why: String,
    },
    /// The file cannot be read or cut.
    #[error("announcement journal {path}: {why}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        why: String,
    },
}

/// The journal file.
pub struct Journal {
    path: PathBuf,
    before_sync: Option<SyncHook>,
}

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Journal")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn parent(path: &Path) -> PathBuf {
    path.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Makes the creation or rename of a file in `dir` durable; a no-op on Windows, where NTFS
/// journals directory changes itself.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn open_options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts
}

impl Journal {
    /// Reads the journal at `path` (none yet is an empty journal): its lines in order, and why a
    /// damaged last line was cut off. A damaged line before the last one is
    /// [`JournalError::Corrupt`].
    pub fn open(path: &Path, before_sync: Option<SyncHook>) -> Result<(Self, Vec<Line>, Option<String>), JournalError> {
        let io = |why: String| JournalError::Io {
            path: path.display().to_string(),
            why,
        };
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(io(format!("cannot be read: {e}"))),
        };
        let mut lines = Vec::new();
        let mut dropped = None;
        let mut start = 0usize;
        let mut n = 0;
        while start < bytes.len() {
            n += 1;
            let (end, complete) = match bytes[start..].iter().position(|b| *b == b'\n') {
                Some(i) => (start + i, true),
                None => (bytes.len(), false),
            };
            let parsed = std::str::from_utf8(&bytes[start..end])
                .map_err(|e| format!("the line is not UTF-8: {e}"))
                .and_then(|t| decode_line(t.trim_end_matches('\r')));
            let last = end + 1 >= bytes.len();
            match (parsed, complete) {
                (Ok(line), true) => lines.push(line),
                (parsed, _) if last => {
                    let why = parsed
                        .err()
                        .unwrap_or_else(|| "the last line has no newline".to_string());
                    let f = OpenOptions::new()
                        .write(true)
                        .open(path)
                        .map_err(|e| io(format!("cannot cut off the damaged last line {n}: {e}")))?;
                    f.set_len(start as u64)
                        .and_then(|()| f.sync_all())
                        .map_err(|e| io(format!("cannot cut off the damaged last line {n}: {e}")))?;
                    warn!(
                        "system.announce: journal.last_line_dropped path=\"{}\" line={n} reason=\"{why}\"",
                        path.display()
                    );
                    dropped = Some(format!("line {n}: {why}"));
                }
                (Err(why), _) => {
                    return Err(JournalError::Corrupt {
                        path: path.display().to_string(),
                        line: n,
                        why,
                    })
                }
                (Ok(_), false) => unreachable!("only the last line can lack its newline"),
            }
            start = end + 1;
        }
        Ok((
            Self {
                path: path.to_path_buf(),
                before_sync,
            },
            lines,
            dropped,
        ))
    }

    /// The file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends and syncs one line; on failure nothing of it stays.
    pub fn append(&mut self, line: &Line) -> std::io::Result<()> {
        let mut text = encode_line(line).map_err(std::io::Error::other)?;
        text.push('\n');
        let dir = parent(&self.path);
        std::fs::create_dir_all(&dir)?;
        let mut f = open_options().open(&self.path)?;
        let before = f.seek(SeekFrom::End(0))?;
        let written = (|| {
            f.write_all(text.as_bytes())?;
            if let Some(h) = &self.before_sync {
                h()?;
            }
            f.sync_all()?;
            if before == 0 {
                sync_dir(&dir)?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            if let Err(c) = f.set_len(before).and_then(|()| f.sync_all()) {
                warn!(
                    "system.announce: journal.cut.failed path=\"{}\" err=\"{c}\"",
                    self.path.display()
                );
            }
            return Err(e);
        }
        Ok(())
    }

    /// Replaces the journal with `lines`: a temporary file next to it, synced, renamed over it.
    pub fn rewrite(&mut self, lines: &[Line]) -> std::io::Result<()> {
        let dir = parent(&self.path);
        std::fs::create_dir_all(&dir)?;
        let mut tmp = self.path.as_os_str().to_owned();
        tmp.push(".compact.tmp");
        let tmp = PathBuf::from(tmp);
        {
            let mut f = open_options().truncate(true).open(&tmp)?;
            for line in lines {
                let mut text = encode_line(line).map_err(std::io::Error::other)?;
                text.push('\n');
                f.write_all(text.as_bytes())?;
            }
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        sync_dir(&dir)
    }
}

/// `lines` without the announcements in `drop` (a `restart_end` keeps its other ids, or goes
/// when none is left).
pub fn without(lines: &[Line], drop: &std::collections::BTreeSet<u64>) -> Vec<Line> {
    lines
        .iter()
        .filter_map(|l| match l {
            Line::RestartEnd(r) => {
                let ids: Vec<u64> = r.ids.iter().copied().filter(|i| !drop.contains(i)).collect();
                (!ids.is_empty()).then(|| Line::RestartEnd(RestartEndLine { ids, ..r.clone() }))
            }
            other => (!other.ids().iter().any(|i| drop.contains(i))).then(|| other.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub(crate) fn create(id: u64) -> Line {
        Line::Create(Box::new(CreateLine {
            v: LINE_VERSION,
            id,
            rev: 1,
            ts_us: 1_000,
            operator: "host:ops".into(),
            peer_ip: Some("127.0.0.1".into()),
            request_id: Some(format!("r-{id}")),
            spec: Spec {
                code: 9000,
                slug: "custom".into(),
                category: Category::General,
                severity: Severity::Info,
                audience: Audience::All,
                params: BTreeMap::new(),
                texts: Texts::new("测试公告", "test"),
                schedule: Schedule::Once {
                    start_us: 1_000,
                    end_us: Some(2_000),
                },
                until_restart: false,
            },
            reply: serde_json::json!({"id": id}),
        }))
    }

    #[test]
    fn lines_carry_a_crc_of_their_text() {
        let line = Line::RestartEnd(RestartEndLine {
            v: 1,
            ids: vec![18],
            ts_us: 5,
        });
        let text = encode_line(&line).unwrap();
        assert!(
            text.starts_with(r#"{"kind":"restart_end","v":1,"ids":[18],"ts_us":5,"crc32":""#),
            "{text}"
        );
        assert_eq!(decode_line(&text).unwrap(), line);
        assert!(decode_line(&text.replace("[18]", "[19]"))
            .unwrap_err()
            .contains("does not match"));
        assert!(decode_line(&text[..text.len() - 3]).is_err());
        let c = encode_line(&create(17)).unwrap();
        assert!(c.starts_with(r#"{"kind":"create","v":1,"id":17,"rev":1,"#), "{c}");
        assert!(c.contains("测试公告"));
        assert_eq!(decode_line(&c).unwrap(), create(17));
    }

    #[test]
    fn appended_lines_read_back_and_a_torn_last_line_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sys").join("announcements.jsonl");
        let (mut j, lines, dropped) = Journal::open(&path, None).unwrap();
        assert!(lines.is_empty() && dropped.is_none());
        j.append(&create(1)).unwrap();
        j.append(&create(2)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let len = std::fs::metadata(&path).unwrap().len();
        let half = encode_line(&create(3)).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&half.as_bytes()[..half.len() / 2])
            .unwrap();
        let (_, lines, dropped) = Journal::open(&path, None).unwrap();
        assert_eq!(lines.len(), 2);
        assert!(dropped.unwrap().contains("line 3"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            len,
            "cut back before the torn line"
        );
        // A complete last line with a wrong CRC is cut the same way.
        let mut bad = half.replace("\"id\":3", "\"id\":4");
        bad.push('\n');
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(bad.as_bytes())
            .unwrap();
        let (_, lines, dropped) = Journal::open(&path, None).unwrap();
        assert!(lines.len() == 2 && dropped.unwrap().contains("crc32"));
    }

    #[test]
    fn a_damaged_middle_line_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("announcements.jsonl");
        let (mut j, _, _) = Journal::open(&path, None).unwrap();
        j.append(&create(1)).unwrap();
        j.append(&create(2)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen("\"id\":1", "\"id\":1 ", 1)).unwrap();
        let err = Journal::open(&path, None).unwrap_err();
        assert!(matches!(&err, JournalError::Corrupt { line: 1, .. }), "{err}");
    }

    #[test]
    fn a_failed_sync_leaves_nothing_and_a_rewrite_replaces_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("announcements.jsonl");
        let fail = Arc::new(AtomicBool::new(false));
        let f = fail.clone();
        let hook: SyncHook = Arc::new(move || {
            if f.load(Ordering::SeqCst) {
                Err(std::io::Error::other("power lost"))
            } else {
                Ok(())
            }
        });
        let (mut j, _, _) = Journal::open(&path, Some(hook)).unwrap();
        j.append(&create(1)).unwrap();
        let len = std::fs::metadata(&path).unwrap().len();
        fail.store(true, Ordering::SeqCst);
        assert!(j.append(&create(2)).is_err());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), len);
        fail.store(false, Ordering::SeqCst);
        let all = vec![
            create(1),
            create(2),
            Line::RestartEnd(RestartEndLine {
                v: 1,
                ids: vec![1, 2],
                ts_us: 9,
            }),
        ];
        let kept = without(&all, &[1].into_iter().collect());
        assert_eq!(
            kept,
            vec![
                create(2),
                Line::RestartEnd(RestartEndLine {
                    v: 1,
                    ids: vec![2],
                    ts_us: 9
                })
            ]
        );
        assert_eq!(without(&all, &[1, 2].into_iter().collect()), Vec::<Line>::new());
        j.rewrite(&kept).unwrap();
        let (_, lines, _) = Journal::open(&path, None).unwrap();
        assert_eq!(lines, kept);
        assert!(!dir.path().join("announcements.jsonl.compact.tmp").exists());
    }
}
