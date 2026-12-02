//! `.update/state.json`: how far an update got, kept between runs of the App and of the apply step.
//!
//! ```json
//! {"phase":"staged","from":"0.0.1","to":"0.0.2","ts":1793846400000}
//! {"phase":"rolled_back","from":"0.0.1","to":"0.0.2","ts":1793846460000,"reason":"old_app_still_running"}
//! ```
//!
//! | `phase` | Written by | Meaning |
//! |---|---|---|
//! | `staged` | the App, after a download | `staging-<to>/` holds the release, verified; nothing installed was touched |
//! | `applying-waiting` | the apply step (the new executable run from `helper-<to>/`) | started, waiting for the running App to end (its `app.lock`) |
//! | `applying` | the apply step | moving files: the installation is between `<from>` and `<to>` until the phase changes |
//! | `applied` | the apply step | every file is in place and `.env` is merged; `<to>` was started |
//! | `confirmed` | the new version | it started and drew its window: the update is complete |
//! | `rolled_back` | the apply step | the files of `backup-<from>/` were put back; `reason` says why |
//!
//! `from` is the version that was running when the update was staged, `to` the new one; `ts` is the
//! Unix time of the write in milliseconds; `reason` is a short English token or text, present only
//! when there is one. Unknown fields are ignored. No file means no update in progress; a file that
//! cannot be read or is not a record of a known phase is reported by [`load`] and is no update in
//! progress either.
//!
//! [`store`] writes `state.json.tmp` next to the file, flushes it to the disk and renames it over
//! `state.json`, so a reader finds the old record or the new one, never a part of either. On
//! Windows a rename refused because another process has the file open for a moment (an antivirus
//! scan) is tried again for up to 2 s.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kunlun_common::client_update::AppVersion;
use serde::{Deserialize, Serialize};

/// Suffix of the temporary file [`store`] writes.
const TMP_SUFFIX: &str = ".tmp";
/// Longest time a refused rename of [`write_atomic`] is tried again.
const REPLACE_BUDGET: Duration = Duration::from_secs(2);

/// Phase of an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Phase {
    /// Downloaded and verified, waiting to be installed
    #[serde(rename = "staged")]
    Staged,
    /// The apply step started and waits for the running App to end
    #[serde(rename = "applying-waiting")]
    ApplyingWaiting,
    /// The apply step is moving files
    #[serde(rename = "applying")]
    Applying,
    /// Every file is in place and the new version was started
    #[serde(rename = "applied")]
    Applied,
    /// The new version confirmed that it runs
    #[serde(rename = "confirmed")]
    Confirmed,
    /// The previous version was put back
    #[serde(rename = "rolled_back")]
    RolledBack,
}

impl Phase {
    /// Every phase, in the order an update goes through them (a roll-back last).
    #[cfg(test)]
    pub const ALL: [Phase; 6] = [
        Phase::Staged,
        Phase::ApplyingWaiting,
        Phase::Applying,
        Phase::Applied,
        Phase::Confirmed,
        Phase::RolledBack,
    ];

    /// The name in the file.
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Staged => "staged",
            Phase::ApplyingWaiting => "applying-waiting",
            Phase::Applying => "applying",
            Phase::Applied => "applied",
            Phase::Confirmed => "confirmed",
            Phase::RolledBack => "rolled_back",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The contents of `state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRecord {
    /// How far the update got
    pub phase: Phase,
    /// The version running when the update was staged
    pub from: AppVersion,
    /// The version being installed
    pub to: AppVersion,
    /// Time of the write, Unix milliseconds
    pub ts: u64,
    /// Why, for a phase that has a reason
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl UpdateRecord {
    /// A record of `phase` from `from` to `to`, written now.
    pub fn new(phase: Phase, from: AppVersion, to: AppVersion) -> Self {
        Self {
            phase,
            from,
            to,
            ts: now_ms(),
            reason: None,
        }
    }

    /// The record with `reason`.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// Why `state.json` could not be read.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// Reading the file failed.
    #[error("{}: {source}", path.display())]
    Read {
        /// The file
        path: PathBuf,
        /// The error
        #[source]
        source: io::Error,
    },
    /// The file is not a record of a known phase.
    #[error("{}: {reason}", path.display())]
    Invalid {
        /// The file
        path: PathBuf,
        /// What is wrong
        reason: String,
    },
}

/// The record in `path`; `None` when there is no file.
pub fn load(path: &Path) -> Result<Option<UpdateRecord>, StateError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(source) => {
            return Err(StateError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| StateError::Invalid {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })
}

/// Writes `record` to `path` atomically (see the module documentation).
pub fn store(path: &Path, record: &UpdateRecord) -> io::Result<()> {
    let json = serde_json::to_vec(record).map_err(io::Error::other)?;
    write_atomic(path, &json)
}

/// Replaces `path` with `bytes`: written to `<path>.tmp`, flushed to the disk, renamed over `path`.
/// On failure the temporary file is removed and `path` is as it was.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(TMP_SUFFIX);
    let tmp = PathBuf::from(tmp);
    let written = File::create(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = written.and_then(|()| replace(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Renames `tmp` over `path`, trying again while another process holds `path` open (Windows).
fn replace(tmp: &Path, path: &Path) -> io::Result<()> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(20);
    loop {
        match fs::rename(tmp, path) {
            Err(e) if super::journal::is_transient(&e) && started.elapsed() + pause <= REPLACE_BUDGET => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(250));
            }
            result => {
                return result;
            }
        }
    }
}

/// Removes `path`; no file is fine.
pub fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Unix time in milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: AppVersion = AppVersion::new(0, 0, 1);
    const V2: AppVersion = AppVersion::new(0, 0, 2);

    #[test]
    fn every_phase_has_its_name_in_the_file() {
        for phase in Phase::ALL {
            let json = serde_json::to_string(&phase).unwrap();
            assert_eq!(json, format!("\"{}\"", phase.as_str()));
            assert_eq!(serde_json::from_str::<Phase>(&json).unwrap(), phase);
        }
        let names: Vec<&str> = Phase::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            [
                "staged",
                "applying-waiting",
                "applying",
                "applied",
                "confirmed",
                "rolled_back"
            ]
        );
    }

    #[test]
    fn records_are_written_atomically_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert!(load(&path).unwrap().is_none(), "no file is no update");

        let staged = UpdateRecord {
            phase: Phase::Staged,
            from: V1,
            to: V2,
            ts: 1_793_846_400_000,
            reason: None,
        };
        store(&path, &staged).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"phase":"staged","from":"0.0.1","to":"0.0.2","ts":1793846400000}"#
        );
        assert_eq!(load(&path).unwrap(), Some(staged));
        assert!(!dir.path().join("state.json.tmp").exists());

        let rolled = UpdateRecord::new(Phase::RolledBack, V1, V2).with_reason("old_app_still_running");
        assert!(rolled.ts > 1_700_000_000_000);
        store(&path, &rolled).unwrap();
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains(r#""reason":"old_app_still_running""#));
        assert_eq!(load(&path).unwrap(), Some(rolled));

        remove(&path).unwrap();
        remove(&path).unwrap();
        assert!(load(&path).unwrap().is_none());
    }

    /// A reader that keeps `state.json` open without letting it be replaced, for a moment.
    #[cfg(windows)]
    #[test]
    fn a_record_is_written_once_a_reader_lets_go_of_the_file() {
        use std::os::windows::fs::OpenOptionsExt;
        /// `FILE_SHARE_READ` only: no rename over the file while the handle is open.
        const FILE_SHARE_READ: u32 = 0x1;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        store(&path, &UpdateRecord::new(Phase::Staged, V1, V2)).unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        store(&path, &UpdateRecord::new(Phase::ApplyingWaiting, V1, V2)).unwrap();
        releaser.join().unwrap();
        assert_eq!(load(&path).unwrap().map(|r| r.phase), Some(Phase::ApplyingWaiting));
    }

    #[test]
    fn unknown_fields_are_ignored_and_bad_files_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            r#"{"phase":"applied","from":"0.0.1","to":"0.0.2","ts":5,"helper_pid":1234}"#,
        )
        .unwrap();
        assert_eq!(load(&path).unwrap().map(|r| r.phase), Some(Phase::Applied));
        for bad in [
            r#"{"phase":"finished","from":"0.0.1","to":"0.0.2","ts":5}"#,
            r#"{"phase":"staged","from":"v0.0.1","to":"0.0.2","ts":5}"#,
            "{",
            "",
        ] {
            fs::write(&path, bad).unwrap();
            assert!(matches!(load(&path), Err(StateError::Invalid { .. })), "{bad:?}");
        }
        // A path that cannot be read as a file.
        assert!(matches!(load(dir.path()), Err(StateError::Read { .. })));
        // A failed write leaves nothing behind.
        let nowhere = dir.path().join("missing").join("state.json");
        assert!(store(&nowhere, &UpdateRecord::new(Phase::Staged, V1, V2)).is_err());
        assert!(!dir.path().join("missing").exists());
    }
}
