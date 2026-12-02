//! `{data_dir}/system-store-watermark.json`: what the system store last saw the NAS confirm.
//!
//! ```json
//! { "nas_confirmed_seq": 234, "writer_epoch": 44, "updated_us": 1762308005200000 }
//! ```
//!
//! `nas_confirmed_seq` is raised after every commit to the NAS and after a replay that checked
//! out; a NAS whose stored head is below it was restored from an older copy or lost write sets,
//! which the storage check reports as a mismatch. `writer_epoch` is raised at every `open`, so
//! the epoch never goes back even if the buffer file is lost. The file is replaced atomically
//! (temporary file, `sync_all`, rename); a missing file reads as zeros.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Content of the watermark file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watermark {
    /// Newest sequence number the NAS was seen to hold.
    #[serde(default)]
    pub nas_confirmed_seq: u64,
    /// Newest writer epoch granted.
    #[serde(default)]
    pub writer_epoch: u64,
    /// Time of the last change.
    #[serde(default)]
    pub updated_us: i64,
}

/// The watermark file and its content.
#[derive(Debug, Clone)]
pub struct WatermarkFile {
    path: PathBuf,
    value: Watermark,
}

impl WatermarkFile {
    /// Read `path`; a missing file is all zeros, an unreadable one an error.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let value = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Watermark::default(),
            Err(e) => {
                return Err(e);
            }
        };
        Ok(Self {
            path: path.to_path_buf(),
            value,
        })
    }

    /// `path` with zeros, whatever the file holds (it is rewritten at the next change).
    pub fn zero(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            value: Watermark::default(),
        }
    }

    /// The content.
    pub fn get(&self) -> Watermark {
        self.value
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Raise the confirmed sequence and the epoch to at least the given values and write the
    /// file when either changed.
    pub fn raise(&mut self, nas_confirmed_seq: u64, writer_epoch: u64, now_us: i64) -> std::io::Result<()> {
        let next = Watermark {
            nas_confirmed_seq: self.value.nas_confirmed_seq.max(nas_confirmed_seq),
            writer_epoch: self.value.writer_epoch.max(writer_epoch),
            updated_us: now_us,
        };
        if next.nas_confirmed_seq == self.value.nas_confirmed_seq && next.writer_epoch == self.value.writer_epoch {
            return Ok(());
        }
        let tmp = self.path.with_extension("json.tmp");
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&serde_json::to_vec(&next).map_err(std::io::Error::other)?)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        self.value = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watermark_only_rises_and_survives_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w").join("system-store-watermark.json");
        let mut w = WatermarkFile::load(&path).unwrap();
        assert_eq!(w.get(), Watermark::default());
        assert!(!path.exists(), "nothing is written before a change");
        w.raise(10, 2, 5).unwrap();
        w.raise(7, 3, 6).unwrap();
        assert_eq!((w.get().nas_confirmed_seq, w.get().writer_epoch), (10, 3));
        let again = WatermarkFile::load(&path).unwrap();
        assert_eq!(again.get(), w.get());
        assert_eq!(again.path(), path.as_path());
        std::fs::write(&path, b"{bad").unwrap();
        assert!(WatermarkFile::load(&path).is_err());
    }
}
