//! Persist invalid reports as dead-letter records.
//!
//! Reports that fail validation or account resolution are not retried or delayed. Write a
//! dead-letter record, log an error, count it, and commit upstream so one bad message cannot
//! stall the inbound channel.
//!
//! # File
//!
//! `{dir}/{UTC YYYYMMDD}/reply-deadletter.bin` is append-only, with concatenated records:
//!
//! ```text
//! record  = [u32 BE frame_len][frame]
//! frame   = [magic "KLRDLv1\0" 8B][crc32(payload) u32 BE][payload]      ← utils::persistence_envelope
//! payload = [u64 BE ts_us]
//!           [u8 reason_len][reason ASCII]
//!           [u8 peer_len][peer UTF-8]
//!           [u64 BE intake_seq]
//!           [u32 BE raw_len][raw bytes]
//! ```
//!
//! Each record carries its length and CRC. A partial tail after a crash causes readers to drop only the last record.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kunlun_common::utils::persistence_envelope::{frame_with_magic_and_crc32, verify_and_unwrap};

use crate::fix_log::utc_date_dir;

/// Dead-letter magic.
pub const DEAD_LETTER_MAGIC: &[u8; 8] = b"KLRDLv1\0";
/// Dead-letter filename.
pub const DEAD_LETTER_FILE: &str = "reply-deadletter.bin";

/// Per-record limit preventing excessive allocation from a corrupt length.
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

/// Dead-letter record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadLetterRecord {
    /// Receipt time in UTC microseconds.
    pub ts_us: u64,
    /// Reason code, such as `parse_error`, `unsupported_msgtype`, `missing_57_or_1`,
    /// `missing_tag`, `invalid_value`, or `unsupported_payload_kind`.
    pub reason: String,
    /// Source address.
    pub peer: String,
    /// Sequence number on the K6a channel.
    pub intake_seq: u64,
    /// Raw payload, whether FIX or unrecognized bytes.
    pub raw: Vec<u8>,
}

impl DeadLetterRecord {
    /// Serialize the payload without magic or CRC.
    pub fn encode_payload(&self) -> Vec<u8> {
        let reason = truncate_bytes(self.reason.as_bytes(), u8::MAX as usize);
        let peer = truncate_bytes(self.peer.as_bytes(), u8::MAX as usize);
        let mut out = Vec::with_capacity(8 + 1 + reason.len() + 1 + peer.len() + 8 + 4 + self.raw.len());
        out.extend_from_slice(&self.ts_us.to_be_bytes());
        out.push(reason.len() as u8);
        out.extend_from_slice(reason);
        out.push(peer.len() as u8);
        out.extend_from_slice(peer);
        out.extend_from_slice(&self.intake_seq.to_be_bytes());
        out.extend_from_slice(&(self.raw.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.raw);
        out
    }

    /// Decode a record from its payload.
    pub fn decode_payload(buf: &[u8]) -> Result<Self, String> {
        let mut r = Cursor { buf, pos: 0 };
        let ts_us = r.u64()?;
        let rl = r.u8()? as usize;
        let reason = String::from_utf8_lossy(r.take(rl)?).into_owned();
        let pl = r.u8()? as usize;
        let peer = String::from_utf8_lossy(r.take(pl)?).into_owned();
        let intake_seq = r.u64()?;
        let raw_len = r.u32()? as usize;
        let raw = r.take(raw_len)?.to_vec();
        if r.pos != buf.len() {
            return Err(format!("payload has {} trailing bytes", buf.len() - r.pos));
        }
        Ok(Self {
            ts_us,
            reason,
            peer,
            intake_seq,
            raw,
        })
    }

    /// Serialize one file record, including length prefix, magic, and CRC.
    pub fn encode_record(&self) -> Vec<u8> {
        let frame = frame_with_magic_and_crc32(DEAD_LETTER_MAGIC, &self.encode_payload());
        let mut out = Vec::with_capacity(4 + frame.len());
        out.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        out.extend_from_slice(&frame);
        out
    }
}

fn truncate_bytes(b: &[u8], max: usize) -> &[u8] {
    &b[..b.len().min(max)]
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.buf.len() - self.pos < n {
            return Err(format!(
                "insufficient data: need {n} bytes, have {}",
                self.buf.len() - self.pos
            ));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }
}

/// Dead-letter writer that rotates by record date.
pub struct DeadLetterWriter {
    root: PathBuf,
    fsync: bool,
    current: Mutex<Option<(String, File)>>,
}

impl DeadLetterWriter {
    /// Create a writer; make directories and open the file only for the first record.
    pub fn new(root: PathBuf, fsync: bool) -> Self {
        Self {
            root,
            fsync,
            current: Mutex::new(None),
        }
    }

    /// Dead-letter file path for a day.
    pub fn path_for_date(root: &Path, date: &str) -> PathBuf {
        root.join(date).join(DEAD_LETTER_FILE)
    }

    /// Write a record synchronously and return its file path.
    pub fn append_blocking(&self, rec: &DeadLetterRecord) -> std::io::Result<PathBuf> {
        let date = utc_date_dir(rec.ts_us);
        let path = Self::path_for_date(&self.root, &date);
        let bytes = rec.encode_record();
        let mut guard = self
            .current
            .lock()
            .map_err(|_| std::io::Error::other("dead-letter lock poisoned"))?;
        let need_open = !matches!(&*guard, Some((d, _)) if *d == date);
        if need_open {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let f = OpenOptions::new().create(true).append(true).open(&path)?;
            *guard = Some((date, f));
        }
        let (_, f) = guard.as_mut().expect("dead-letter file is open");
        let r = f
            .write_all(&bytes)
            .and_then(|_| if self.fsync { f.sync_data() } else { Ok(()) });
        if r.is_err() {
            *guard = None;
        }
        r.map(|_| path)
    }

    /// Write a record on a blocking thread.
    pub async fn append(self: &Arc<Self>, rec: DeadLetterRecord) -> std::io::Result<PathBuf> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.append_blocking(&rec))
            .await
            .map_err(|e| std::io::Error::other(format!("dead-letter task failed: {e}")))?
    }
}

/// Read an entire dead-letter file, returning each decoded record or `Err` for corruption.
/// Ignore an incomplete tail record left by a crash during writing.
pub fn read_file(path: &Path) -> std::io::Result<Vec<Result<DeadLetterRecord, String>>> {
    let mut data = Vec::new();
    File::open(path)?.read_to_end(&mut data)?;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while data.len() - pos >= 4 {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        if len > MAX_FRAME_LEN {
            out.push(Err(format!("record length {len} exceeds limit")));
            break;
        }
        if data.len() - pos < len {
            break;
        }
        let frame = &data[pos..pos + len];
        pos += len;
        out.push(
            verify_and_unwrap(DEAD_LETTER_MAGIC, frame)
                .map_err(|e| e.to_string())
                .and_then(DeadLetterRecord::decode_payload),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ts_us: u64, reason: &str) -> DeadLetterRecord {
        DeadLetterRecord {
            ts_us,
            reason: reason.to_string(),
            peer: "127.0.0.1:50000".to_string(),
            intake_seq: 42,
            raw: b"8=FIX.4.4\x019=12\x0135=D\x0110=000\x01".to_vec(),
        }
    }

    #[test]
    fn payload_round_trip() {
        let r = sample(1_767_571_200_000_000, "unsupported_msgtype");
        let back = DeadLetterRecord::decode_payload(&r.encode_payload()).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn record_has_magic_after_length_prefix() {
        let r = sample(1, "parse_error");
        let bytes = r.encode_record();
        let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        assert_eq!(len, bytes.len() - 4);
        assert_eq!(&bytes[4..12], DEAD_LETTER_MAGIC);
    }

    #[test]
    fn append_and_read_back_multiple_records() {
        let dir = tempfile::tempdir().unwrap();
        let w = DeadLetterWriter::new(dir.path().to_path_buf(), true);
        let ts = 1_767_571_200_000_000;
        let p1 = w.append_blocking(&sample(ts, "parse_error")).unwrap();
        let p2 = w.append_blocking(&sample(ts + 5, "missing_57_or_1")).unwrap();
        assert_eq!(p1, p2);
        assert_eq!(p1, dir.path().join("20260105").join(DEAD_LETTER_FILE));
        let recs = read_file(&p1).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].as_ref().unwrap().reason, "parse_error");
        assert_eq!(recs[1].as_ref().unwrap().reason, "missing_57_or_1");
    }

    #[test]
    fn truncated_tail_is_ignored_and_corruption_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let w = DeadLetterWriter::new(dir.path().to_path_buf(), false);
        let path = w
            .append_blocking(&sample(1_767_571_200_000_000, "parse_error"))
            .unwrap();
        w.append_blocking(&sample(1_767_571_200_000_001, "invalid_value"))
            .unwrap();
        let mut data = std::fs::read(&path).unwrap();
        // Flip a byte in the first payload for a CRC mismatch; truncate the tail for an incomplete final record.
        data[4 + 8 + 4 + 2] ^= 0xff;
        data.truncate(data.len() - 3);
        std::fs::write(&path, &data).unwrap();
        let recs = read_file(&path).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(recs[0].is_err());
    }

    #[tokio::test]
    async fn async_append_writes_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = Arc::new(DeadLetterWriter::new(dir.path().to_path_buf(), true));
        let p = w.append(sample(1_767_571_200_000_000, "parse_error")).await.unwrap();
        assert_eq!(read_file(&p).unwrap().len(), 1);
    }
}
