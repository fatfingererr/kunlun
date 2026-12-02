//! One-shot file write helper: create directory -> open append -> write_all -> sync_all -> close.
//!
//! To avoid blocking the tokio reactor, syscalls run inside `spawn_blocking`;
//! async callers simply `.await`.
//!
//! Suitable for: occasional, single-record append-only writes (log fallback chains, debug
//! dumps, etc.); not suitable for the hot path taken by every FIX message (use a long-lived
//! writer that holds the file handle instead).

use std::io;
use std::path::Path;

/// Writes one record of bytes to the given path (append mode), automatically handling:
/// 1. `create_dir_all(dir)`
/// 2. `OpenOptions::append(true).create(true).open(path)`
/// 3. `write_all(bytes)`
/// 4. `sync_all()` to ensure the data is flushed to disk
///
/// All syscalls run inside `spawn_blocking`; async callers simply `.await`.
/// Every step's error carries the full path and byte count to ease ops troubleshooting.
pub async fn append_with_dir_sync(dir: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir_io = dir.to_path_buf();
    let path_io = path.to_path_buf();
    let bytes_io = bytes.to_vec();
    let join_result =
        tokio::task::spawn_blocking(move || -> io::Result<()> { write_blocking(&dir_io, &path_io, &bytes_io) }).await;
    match join_result {
        Ok(res) => res,
        Err(join_err) => Err(io::Error::other(join_err)),
    }
}

/// The synchronous write path inside `spawn_blocking`, using pure std::fs calls.
fn write_blocking(dir: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)
        .map_err(|e| io::Error::new(e.kind(), format!("create_dir_all({}) failed: {}", dir.display(), e)))?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("open({}) failed: {}", path.display(), e)))?;
    f.write_all(bytes).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("write_all({} bytes -> {}) failed: {}", bytes.len(), path.display(), e),
        )
    })?;
    f.sync_all()
        .map_err(|e| io::Error::new(e.kind(), format!("sync_all({}) failed: {}", path.display(), e)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn writes_and_creates_dir() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("sub/dir/level");
        let path = dir.join("file.bin");
        append_with_dir_sync(&dir, &path, b"hello").await.unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes, b"hello");
    }

    #[tokio::test]
    async fn appends_to_existing_file() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("a.log");
        append_with_dir_sync(tmp.path(), &path, b"AAA").await.unwrap();
        append_with_dir_sync(tmp.path(), &path, b"BBB").await.unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes, b"AAABBB");
    }

    #[tokio::test]
    async fn handles_empty_payload() {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("empty.bin");
        append_with_dir_sync(tmp.path(), &path, b"").await.unwrap();
        assert!(path.is_file());
        assert_eq!(std::fs::read(&path).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn fails_when_path_is_directory() {
        let tmp = tempdir().unwrap();
        // Opening a directory as a file path should fail.
        let result = append_with_dir_sync(tmp.path(), tmp.path(), b"x").await;
        assert!(result.is_err());
    }
}
