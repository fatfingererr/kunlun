//! Reading reply's FIX log back: `{fix_log_dir}/{UTC YYYYMMDD}/reply-fix.log`.
//!
//! reply writes every FIX message it receives, before validating it, as one line
//! `[YYYY-MM-DDTHH:MM:SS.ffffff] [INFO] FIX <message>\n`, where every SOH of the message became a
//! space, the bytes were decoded as UTF-8 (lossy), and outer whitespace was trimmed. The format is
//! lossy, so each message is rebuilt and checked:
//!
//! 1. Only complete lines (ending in `\n`) are read; a line still being written stays for the next
//!    read ([`FixLogReader::pending_bytes`]).
//! 2. The text after `] [INFO] FIX ` is the message; its trailing spaces were the final SOH.
//! 3. Every space followed by `<digits>=` becomes SOH again, and a final SOH is added
//!    ([`rebuild_soh`]).
//! 4. The checksum (Tag 10) must match the bytes before it ([`checksum_ok`]). A message whose
//!    free text (Tag 58) contained ` <digits>=`, or whose bytes were not valid UTF-8, fails here:
//!    it is unrecoverable from this file.
//!
//! [`FixLogReader`] keeps, per UTC date, the byte offset after the last complete line read
//! ([`FileProgress`]), so every line is read once; the engine persists those offsets (WAL record
//! `0x08` and the snapshot) and a restart continues there. Only the dates of the last
//! `window_days` days before today (UTC) are read; older offsets are forgotten.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::engine::day::{date_key, key_date};

/// File name of reply's FIX log inside a UTC date directory.
pub const FIX_LOG_FILE: &str = "reply-fix.log";

/// Text between the time stamp and the message.
const MARKER: &str = "] [INFO] FIX ";

/// Bytes read per chunk at most (a longer line is read whole).
pub const CHUNK_BYTES: usize = 1 << 20;

const SOH: u8 = 0x01;

/// Read offset of one FIX log file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FileProgress {
    /// UTC date of the file's directory (`YYYYMMDD`).
    pub date: u32,
    /// Byte offset after the last complete line read.
    pub offset: u64,
}

/// Why a line yields no message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineError {
    /// The line is not a FIX log line.
    NotFix,
    /// The rebuilt message does not match its checksum.
    BadChecksum,
}

impl LineError {
    /// Explanation.
    pub fn detail(&self) -> &'static str {
        match self {
            LineError::NotFix => "not a FIX log line",
            LineError::BadChecksum => "the message rebuilt from the FIX log does not match its checksum",
        }
    }
}

/// The message of a FIX log line with every SOH restored: each space followed by `<digits>=`
/// is a field separator, and the message ends with one.
pub fn rebuild_soh(body: &str) -> Vec<u8> {
    let b = body.trim_end_matches(' ').as_bytes();
    let mut out = Vec::with_capacity(b.len() + 1);
    for (i, &c) in b.iter().enumerate() {
        if c == b' ' && starts_field(&b[i + 1..]) {
            out.push(SOH);
        } else {
            out.push(c);
        }
    }
    out.push(SOH);
    out
}

/// Whether `rest` starts with `<digits>=`.
fn starts_field(rest: &[u8]) -> bool {
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && rest.get(digits) == Some(&b'=')
}

/// Whether the trailing `10=NNN<SOH>` of `fix` is the sum of the bytes before it modulo 256.
pub fn checksum_ok(fix: &[u8]) -> bool {
    if fix.len() < 8 || fix[fix.len() - 1] != SOH {
        return false;
    }
    let trailer = fix.len() - 7;
    if &fix[trailer..trailer + 3] != b"10=" || fix[trailer - 1] != SOH {
        return false;
    }
    let declared = &fix[trailer + 3..trailer + 6];
    let sum: u32 = fix[..trailer].iter().map(|&b| u32::from(b)).sum();
    declared == format!("{:03}", sum % 256).as_bytes()
}

/// The FIX message of one log line (without its `\n`), rebuilt and checked.
pub fn parse_line(line: &str) -> Result<Vec<u8>, LineError> {
    let line = line.trim_end_matches('\r');
    let at = line.find(MARKER).ok_or(LineError::NotFix)?;
    if !line.starts_with('[') {
        return Err(LineError::NotFix);
    }
    let body = &line[at + MARKER.len()..];
    if !body.starts_with("8=") {
        return Err(LineError::NotFix);
    }
    let fix = rebuild_soh(body);
    if checksum_ok(&fix) {
        Ok(fix)
    } else {
        Err(LineError::BadChecksum)
    }
}

/// Incremental reader of the FIX log files of the last `window_days` UTC dates.
#[derive(Clone, Debug)]
pub struct FixLogReader {
    dir: PathBuf,
    window_days: u32,
    progress: BTreeMap<u32, u64>,
}

impl FixLogReader {
    /// Reader of `dir` continuing after `progress`.
    pub fn new(dir: &Path, progress: &[FileProgress], window_days: u32) -> Self {
        Self {
            dir: dir.to_path_buf(),
            window_days,
            progress: progress.iter().map(|p| (p.date, p.offset)).collect(),
        }
    }

    /// Directory read.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Read offsets, by date.
    pub fn progress(&self) -> Vec<FileProgress> {
        self.progress
            .iter()
            .map(|(date, offset)| FileProgress {
                date: *date,
                offset: *offset,
            })
            .collect()
    }

    fn path(&self, date: u32) -> PathBuf {
        self.dir.join(format!("{date:08}")).join(FIX_LOG_FILE)
    }

    fn first_date(&self, today: NaiveDate) -> u32 {
        date_key(today - chrono::Duration::days(i64::from(self.window_days)))
    }

    /// UTC dates to read at `today`: the date directories from `today − window_days` on,
    /// ascending.
    pub fn dates(&self, today: NaiveDate) -> Vec<u32> {
        let first = self.first_date(today);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut dates: Vec<u32> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                (name.len() == 8 && name.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| name.parse().ok())
                    .flatten()
            })
            .filter(|d: &u32| *d >= first && key_date(*d).is_some())
            .collect();
        dates.sort_unstable();
        dates
    }

    /// Forget the offsets of dates before `today − window_days`.
    pub fn prune(&mut self, today: NaiveDate) {
        let first = self.first_date(today);
        self.progress.retain(|d, _| *d >= first);
    }

    /// Treat every line written so far in the files of dates before `today` as read (a first
    /// start books only what reply received from today on).
    pub fn skip_before(&mut self, today: NaiveDate) {
        let key = date_key(today);
        for date in self.dates(today) {
            if date < key {
                let len = std::fs::metadata(self.path(date)).map_or(0, |m| m.len());
                self.progress.insert(date, len);
            }
        }
    }

    /// Complete lines of `date` after its offset, about `max_bytes` at most (a longer line is read
    /// whole); the offset moves past them. A file shorter than its offset was replaced and is read
    /// from its start.
    pub fn read_lines(&mut self, date: u32, max_bytes: usize) -> std::io::Result<Vec<String>> {
        let path = self.path(date);
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(e) => {
                return Err(e);
            }
        };
        let len = f.metadata()?.len();
        let mut offset = self.progress.get(&date).copied().unwrap_or(0);
        if len < offset {
            offset = 0;
        }
        if len == offset {
            self.progress.insert(date, offset);
            return Ok(Vec::new());
        }
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = Vec::with_capacity(max_bytes.min(usize::try_from(len - offset).unwrap_or(max_bytes)));
        let mut reader = f.take(len - offset);
        let mut chunk = vec![0u8; max_bytes.clamp(1, 64 * 1024)];
        loop {
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() >= max_bytes && buf.contains(&b'\n') {
                break;
            }
        }
        let Some(end) = buf.iter().rposition(|b| *b == b'\n') else {
            return Ok(Vec::new());
        };
        let complete = &buf[..=end];
        self.progress.insert(date, offset + complete.len() as u64);
        Ok(complete
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .collect())
    }

    /// The next complete lines of the first of `dates` that has some, with that date; `None`
    /// when every file was read to its last complete line.
    pub fn next_chunk(&mut self, dates: &[u32], max_bytes: usize) -> std::io::Result<Option<(u32, Vec<String>)>> {
        for &date in dates {
            let lines = self.read_lines(date, max_bytes)?;
            if !lines.is_empty() {
                return Ok(Some((date, lines)));
            }
        }
        Ok(None)
    }

    /// Bytes after the last complete line of the files of `dates` (lines being written).
    pub fn pending_bytes(&self, dates: &[u32]) -> u64 {
        dates
            .iter()
            .map(|d| {
                let len = std::fs::metadata(self.path(*d)).map_or(0, |m| m.len());
                len.saturating_sub(self.progress.get(d).copied().unwrap_or(0))
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use kunlun_common::fix_protocol::pretty::format_fix_log_line;

    use super::*;

    /// A FIX message with a correct checksum around `body` (fields separated by SOH, without 8, 9,
    /// and 10).
    fn message(body: &str) -> Vec<u8> {
        let body = body.replace('|', "\x01");
        let mut out = format!("8=FIX.4.4\x019={}\x01{body}", body.len()).into_bytes();
        let sum: u32 = out.iter().map(|&b| u32::from(b)).sum();
        out.extend_from_slice(format!("10={:03}\x01", sum % 256).as_bytes());
        out
    }

    fn append(dir: &Path, date: &str, text: &str) {
        let d = dir.join(date);
        std::fs::create_dir_all(&d).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(d.join(FIX_LOG_FILE))
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn soh_is_rebuilt_and_free_text_with_spaces_survives() {
        let m = message("35=8|34=7|58=too late to cancel|10001=x|");
        let line = format_fix_log_line(1_793_334_000_000_000, &m);
        assert!(!line.contains('\x01'));
        let back = parse_line(line.trim_end_matches('\n')).unwrap();
        assert_eq!(back, m);
        // Free text that looks like a field cannot be rebuilt: the checksum catches it.
        let tricky = message("35=8|58=price 12=3|");
        let line = format_fix_log_line(1, &tricky);
        assert_eq!(parse_line(line.trim_end_matches('\n')), Err(LineError::BadChecksum));
        assert_eq!(parse_line("garbage"), Err(LineError::NotFix));
        assert_eq!(
            parse_line("[2026-10-30T00:00:00.000000] [INFO] FIX hello"),
            Err(LineError::NotFix)
        );
        assert!(checksum_ok(&m));
        let mut wrong = m.clone();
        let n = wrong.len();
        wrong[n - 2] = b'0' + (wrong[n - 2] - b'0' + 1) % 10;
        assert!(!checksum_ok(&wrong));
        assert!(!checksum_ok(b"10=000"));
        assert_eq!(
            rebuild_soh("8=FIX.4.4 9=5 35=0 10=123 "),
            b"8=FIX.4.4\x019=5\x0135=0\x0110=123\x01"
        );
    }

    #[test]
    fn complete_lines_are_read_once_and_a_partial_line_waits() {
        let dir = tempfile::tempdir().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let m1 = format_fix_log_line(1, &message("35=8|34=1|"));
        let m2 = format_fix_log_line(2, &message("35=8|34=2|"));
        append(dir.path(), "20261030", &m1);
        let half = m2.len() / 2;
        append(dir.path(), "20261030", &m2[..half]);
        let mut r = FixLogReader::new(dir.path(), &[], 2);
        assert_eq!(r.dates(today), vec![20261030]);
        let (date, lines) = r.next_chunk(&r.dates(today), CHUNK_BYTES).unwrap().unwrap();
        assert_eq!((date, lines.len()), (20261030, 1));
        assert_eq!(
            r.progress(),
            vec![FileProgress {
                date: 20261030,
                offset: m1.len() as u64
            }]
        );
        assert_eq!(r.pending_bytes(&[20261030]), half as u64);
        assert!(
            r.next_chunk(&[20261030], CHUNK_BYTES).unwrap().is_none(),
            "the partial line waits"
        );
        append(dir.path(), "20261030", &m2[half..]);
        let (_, lines) = r.next_chunk(&[20261030], CHUNK_BYTES).unwrap().unwrap();
        assert_eq!(lines.len(), 1);
        assert!(parse_line(&lines[0]).unwrap().windows(4).any(|w| w == b"34=2"));
        // A reader continuing from the saved progress reads nothing again.
        let mut again = FixLogReader::new(dir.path(), &r.progress(), 2);
        assert!(again.next_chunk(&[20261030], CHUNK_BYTES).unwrap().is_none());
    }

    #[test]
    fn dates_follow_the_window_and_chunks_respect_the_size() {
        let dir = tempfile::tempdir().unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let line = format_fix_log_line(1, &message("35=8|34=1|"));
        for d in ["20261026", "20261028", "20261029", "20261030"] {
            append(dir.path(), d, &line.repeat(10));
        }
        std::fs::create_dir_all(dir.path().join("dead_letter")).unwrap();
        let mut r = FixLogReader::new(
            dir.path(),
            &[FileProgress {
                date: 20261020,
                offset: 5,
            }],
            2,
        );
        let dates = r.dates(today);
        assert_eq!(dates, vec![20261028, 20261029, 20261030]);
        r.prune(today);
        assert!(r.progress().is_empty(), "offsets outside the window are forgotten");
        // Small chunks: whole lines only, oldest date first.
        let (date, lines) = r.next_chunk(&dates, line.len() * 3 + 1).unwrap().unwrap();
        assert_eq!(date, 20261028);
        assert!(lines.len() >= 3 && lines.len() <= 10, "{}", lines.len());
        let mut total = lines.len();
        while let Some((_, l)) = r.next_chunk(&dates, line.len() * 3 + 1).unwrap() {
            total += l.len();
        }
        assert_eq!(total, 30);
        // A first start skips what earlier dates hold.
        let mut fresh = FixLogReader::new(dir.path(), &[], 2);
        fresh.skip_before(today);
        let (date, lines) = fresh.next_chunk(&dates, CHUNK_BYTES).unwrap().unwrap();
        assert_eq!((date, lines.len()), (20261030, 10));
        // A replaced (shorter) file is read from its start.
        let mut r = FixLogReader::new(
            dir.path(),
            &[FileProgress {
                date: 20261030,
                offset: 1 << 30,
            }],
            2,
        );
        assert_eq!(r.read_lines(20261030, CHUNK_BYTES).unwrap().len(), 10);
        assert!(
            r.read_lines(20261027, CHUNK_BYTES).unwrap().is_empty(),
            "a missing file has nothing"
        );
    }
}
