//! The folder `cache/` next to the executable, where the App keeps what it saved for the next run:
//! the columns each account hides ([`super::column_store`]) and the codes and names of the last
//! instrument master read ([`super::instrument_store`]). Nothing in it is part of the package, so
//! installing an update leaves it as it is ([`crate::update::plan`]); deleting it loses only what
//! it kept.
//!
//! A file is written whole and renamed over the old one ([`write_replacing`]), so a reader finds the
//! old file or the new one, never a part of either.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The folder next to the executable.
pub const DIR: &str = "cache";

/// The file `name` in the folder of the App started from `exe_dir`.
pub fn file_in(exe_dir: &Path, name: &str) -> PathBuf {
    exe_dir.join(DIR).join(name)
}

/// Writes of this process so far, to tell their temporary files apart.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// The temporary file a write of `path` goes to first: `<name>.<process>-<write>.tmp` beside it, so
/// that two writes, of this App or of another one running beside it, never share one.
fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(std::ffi::OsString::from).unwrap_or_default();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

/// Writes `text` to `path`, creating its folder when it is missing: first to a temporary file
/// beside it ([`tmp_path`]), flushed to the disk, then renamed over `path`. On failure the
/// temporary file is removed and `path` is as it was.
pub fn write_replacing(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = tmp_path(path);
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    let result = written.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_replaces_the_file_whole_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path(), "x.json");
        assert_eq!(path, dir.path().join("cache").join("x.json"));
        write_replacing(&path, "one").unwrap();
        write_replacing(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["x.json"]);
        assert_ne!(
            tmp_path(&path),
            tmp_path(&path),
            "each write has its own temporary file"
        );
        assert!(tmp_path(&path).to_string_lossy().ends_with(".tmp"));
    }

    #[test]
    fn a_file_that_cannot_be_written_stays_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        // `cache` is a file, so the folder cannot be made.
        std::fs::write(dir.path().join(DIR), "x").unwrap();
        assert!(write_replacing(&file_in(dir.path(), "x.json"), "y").is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join(DIR)).unwrap(), "x");
        // A folder in the file's place cannot be replaced; no temporary file stays.
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(dir.path(), "x.json");
        std::fs::create_dir_all(&path).unwrap();
        assert!(write_replacing(&path, "y").is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}
