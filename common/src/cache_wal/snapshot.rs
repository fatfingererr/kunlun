//! Shared snapshot utilities: atomic write through a temporary file and rename, plus raw-byte reads.
//!
//! Design notes:
//!
//! - Atomic write: write to `*.tmp`, call `sync_all`, then use `fs::rename` to replace
//!   the final file. A crash during the write does not leave a partial snapshot.
//! - No framing or CRC: callers choose the payload encoding (typically rkyv for an
//!   entire `Vec<(K, V)>`). Cache WAL records already use CRC on the write path;
//!   snapshots replace the whole file at checkpoints and rely on atomic rename.
//! - The read helper wraps `std::fs::read` to provide a consistent error message.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

/// Atomically writes a snapshot file.
///
/// 1. Ensure the parent directory exists.
/// 2. Write `bytes` to `<path>.tmp`.
/// 3. `sync_all`
/// 4. Replace `path` with `fs::rename`.
///
/// A crash during the write does not leave a partial `path`; the old file remains
/// until the rename completes.
pub fn write_snapshot(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create snapshot directory: {}", e))?;
    }
    let tmp_path = tmp_path_for(path);
    let mut file = File::create(&tmp_path).map_err(|e| format!("failed to create temporary snapshot: {}", e))?;
    file.write_all(bytes)
        .map_err(|e| format!("failed to write temporary snapshot: {}", e))?;
    file.sync_all()
        .map_err(|e| format!("snapshot sync_all failed: {}", e))?;
    drop(file);
    fs::rename(&tmp_path, path).map_err(|e| format!("failed to rename snapshot: {}", e))?;
    Ok(())
}

/// Reads all snapshot bytes; the caller subsequently decodes them with rkyv.
///
/// Returns an error if the path does not exist; callers typically check `path.exists()` first.
pub fn read_snapshot(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("failed to read snapshot: {}", e))
}

fn tmp_path_for(path: &Path) -> std::path::PathBuf {
    // Name the temporary file {snapshot_path}.tmp to keep OrderCache and ReplyCache layouts consistent.
    let mut p = path.as_os_str().to_owned();
    p.push(".tmp");
    std::path::PathBuf::from(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn write_then_read_round_trip() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("snapshot.bin");
        let payload = vec![1u8, 2, 3, 4, 5, 6, 7, 8, 9];
        write_snapshot(&path, &payload).unwrap();
        let read_back = read_snapshot(&path).unwrap();
        assert_eq!(read_back, payload);
    }

    #[test]
    fn write_overwrites_existing() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("snapshot.bin");
        write_snapshot(&path, b"first").unwrap();
        write_snapshot(&path, b"second").unwrap();
        let read_back = read_snapshot(&path).unwrap();
        assert_eq!(read_back, b"second");
    }

    #[test]
    fn write_creates_parent_directory() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("nested").join("dir").join("snapshot.bin");
        write_snapshot(&path, b"deep").unwrap();
        assert!(path.exists());
    }

    #[test]
    fn read_missing_returns_err() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("does_not_exist.bin");
        assert!(read_snapshot(&path).is_err());
    }
}
