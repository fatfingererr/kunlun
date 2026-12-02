//! Snapshot file: the whole [`Store`] at a checkpoint, with the log generation it starts and the
//! last LSN it holds.
//!
//! ```text
//! magic    8B  "RSKSNP01"
//! version  2B  u16 LE (1)
//! gen      8B  u64 LE   log generation whose first record is the matching checkpoint mark
//! last_lsn 8B  u64 LE
//! len      8B  u64 LE   length of the body
//! body     len bytes    JSON of the store
//! crc32    4B  u32 LE   over every byte before it
//! ```
//!
//! Written to `snapshot.bin.tmp`, flushed, renamed over `snapshot.bin`, then the directory is
//! flushed so the rename survives a power loss (a no-op on Windows, where a directory cannot be
//! opened for flushing; NTFS journals the rename itself).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::types::Store;

/// Magic of a snapshot file.
pub const SNAPSHOT_MAGIC: &[u8; 8] = b"RSKSNP01";
/// Format version.
pub const SNAPSHOT_VERSION: u16 = 1;
/// File name.
pub const SNAPSHOT_FILE: &str = "snapshot.bin";
const HEADER_LEN: usize = 8 + 2 + 8 + 8 + 8;

/// A decoded snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Log generation.
    pub gen: u64,
    /// Last LSN held.
    pub last_lsn: u64,
    /// State.
    pub store: Store,
}

/// Snapshot failure.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// I/O.
    #[error("snapshot {path}: {source}")]
    Io {
        /// File.
        path: String,
        /// Cause.
        source: std::io::Error,
    },
    /// Not a snapshot, or damaged.
    #[error("snapshot {path} is damaged: {reason}")]
    Damaged {
        /// File.
        path: String,
        /// What is wrong.
        reason: String,
    },
}

/// Path of the snapshot in `dir`.
pub fn snapshot_path(dir: &Path) -> PathBuf {
    dir.join(SNAPSHOT_FILE)
}

/// Path of the temporary file of a snapshot being written.
pub fn tmp_path(dir: &Path) -> PathBuf {
    dir.join(format!("{SNAPSHOT_FILE}.tmp"))
}

/// Encodes a snapshot.
pub fn encode(gen: u64, last_lsn: u64, store: &Store) -> Result<Vec<u8>, serde_json::Error> {
    let body = serde_json::to_vec(store)?;
    let mut out = Vec::with_capacity(HEADER_LEN + body.len() + 4);
    out.extend_from_slice(SNAPSHOT_MAGIC);
    out.extend_from_slice(&SNAPSHOT_VERSION.to_le_bytes());
    out.extend_from_slice(&gen.to_le_bytes());
    out.extend_from_slice(&last_lsn.to_le_bytes());
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&body);
    let crc = crc32fast::hash(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// Decodes a snapshot.
pub fn decode(bytes: &[u8]) -> Result<Snapshot, String> {
    if bytes.len() < HEADER_LEN + 4 {
        return Err(format!("{} bytes is shorter than a snapshot header", bytes.len()));
    }
    if &bytes[0..8] != SNAPSHOT_MAGIC {
        return Err("not a risk snapshot (magic)".into());
    }
    let u64_at = |off: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&bytes[off..off + 8]);
        u64::from_le_bytes(b)
    };
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != SNAPSHOT_VERSION {
        return Err(format!("unsupported snapshot version {version}"));
    }
    let (gen, last_lsn, len) = (u64_at(10), u64_at(18), u64_at(26));
    let len = usize::try_from(len).map_err(|_| "body length out of range".to_string())?;
    let end = HEADER_LEN
        .checked_add(len)
        .filter(|e| e + 4 == bytes.len())
        .ok_or_else(|| format!("body length {len} does not match the file size {}", bytes.len()))?;
    let mut crc = [0u8; 4];
    crc.copy_from_slice(&bytes[end..end + 4]);
    if crc32fast::hash(&bytes[..end]) != u32::from_le_bytes(crc) {
        return Err("checksum mismatch".into());
    }
    let store: Store = serde_json::from_slice(&bytes[HEADER_LEN..end]).map_err(|e| format!("body: {e}"))?;
    if store.last_lsn != last_lsn {
        return Err(format!(
            "header LSN {last_lsn} differs from the body's {}",
            store.last_lsn
        ));
    }
    Ok(Snapshot { gen, last_lsn, store })
}

/// Reads the snapshot of `dir`; `None` when there is none.
pub fn read(dir: &Path) -> Result<Option<Snapshot>, SnapshotError> {
    let path = snapshot_path(dir);
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(source) => {
            return Err(SnapshotError::Io {
                path: path.display().to_string(),
                source,
            });
        }
    };
    decode(&bytes).map(Some).map_err(|reason| SnapshotError::Damaged {
        path: path.display().to_string(),
        reason,
    })
}

/// Writes the temporary file of a snapshot and flushes it.
pub fn write_tmp(dir: &Path, bytes: &[u8]) -> Result<(), SnapshotError> {
    let path = tmp_path(dir);
    let io = |source| SnapshotError::Io {
        path: path.display().to_string(),
        source,
    };
    let mut f = File::create(&path).map_err(io)?;
    f.write_all(bytes).map_err(io)?;
    f.sync_all().map_err(io)?;
    Ok(())
}

/// Renames the temporary file over the snapshot and flushes the directory.
pub fn commit_tmp(dir: &Path) -> Result<(), SnapshotError> {
    let path = snapshot_path(dir);
    fs::rename(tmp_path(dir), &path).map_err(|source| SnapshotError::Io {
        path: path.display().to_string(),
        source,
    })?;
    sync_dir(dir);
    Ok(())
}

/// Flushes a directory's entries; best effort (a directory cannot be opened for this on Windows).
pub fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(d) = File::open(dir) {
            if let Err(e) = d.sync_all() {
                tracing::warn!("account.risk: dir.sync.failed dir={} err=\"{e}\"", dir.display());
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path()).unwrap().is_none());
        let store = Store {
            last_lsn: 7,
            day: Some("2026-11-10".parse().unwrap()),
            ..Store::default()
        };
        let bytes = encode(3, 7, &store).unwrap();
        write_tmp(dir.path(), &bytes).unwrap();
        assert!(
            read(dir.path()).unwrap().is_none(),
            "the temporary file is not the snapshot"
        );
        commit_tmp(dir.path()).unwrap();
        let snap = read(dir.path()).unwrap().unwrap();
        assert_eq!((snap.gen, snap.last_lsn, snap.store), (3, 7, store.clone()));

        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - 10] ^= 0xff;
        assert!(decode(&bad).unwrap_err().contains("checksum"));
        assert!(decode(&bytes[..n - 1]).is_err());
        assert!(decode(b"RSKSNP02").is_err());
        let wrong_lsn = encode(3, 8, &store).unwrap();
        assert!(decode(&wrong_lsn).unwrap_err().contains("LSN"));
        fs::write(
            snapshot_path(dir.path()),
            b"garbage that is long enough to hold a header....",
        )
        .unwrap();
        assert!(matches!(read(dir.path()), Err(SnapshotError::Damaged { .. })));
    }
}
