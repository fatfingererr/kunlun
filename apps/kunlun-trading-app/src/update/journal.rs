//! `.update/journal.json`: every change the apply step makes to the installation directory, written
//! before the change is made, so that a roll-back, or a start of the App after an apply step that
//! was interrupted (power loss, a killed process), can put the previous version back ([`undo`]).
//!
//! ```json
//! {"from":"0.0.1","to":"0.0.2","steps":[{"op":"backup","path":"README.md"},{"op":"install","path":"README.md"},{"op":"mkdir","path":"docs/new"},{"op":"env"}]}
//! ```
//!
//! | `op` | Change | Undone by |
//! |---|---|---|
//! | `backup` | `<install>/<path>` moves to `backup-<from>/<path>` | moving it back, when it is in the backup and its place is free |
//! | `install` | `staging-<to>/<path>` moves to `<install>/<path>` | moving it back to the staging directory, when it is installed and the staging place is free; deleting it when it cannot move |
//! | `mkdir` | the directory `<install>/<path>` is created | removing it when it is empty |
//! | `env` | `.env` is replaced by its merge; `backup-<from>/.env` holds the old file | copying the old file back over `.env` through a temporary file |
//!
//! A step is in the journal before its change is made and may not have happened; each undo looks at
//! the files first, so undoing a step that never happened, or undoing twice, changes nothing.
//! Steps are undone in reverse order.
//!
//! Moves are renames inside one volume. On Windows a rename that fails because another process has
//! a file open (sharing violation, lock violation, access denied: an antivirus scan, Explorer's
//! preview) is tried again after 50 ms, then after twice as long each time up to 1 s, within a time
//! budget ([`move_path`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kunlun_common::client_update::{join_manifest_path, AppVersion, ENV_FILE};
use serde::{Deserialize, Serialize};

use super::layout::InstallLayout;
use super::state;

/// First pause before a rename is tried again.
const RETRY_FIRST: Duration = Duration::from_millis(50);
/// Longest pause between two tries of a rename.
const RETRY_MAX: Duration = Duration::from_secs(1);

/// One change of the installation directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Step {
    /// `<install>/<path>` moves to `backup-<from>/<path>`
    Backup {
        /// Manifest path
        path: String,
    },
    /// `staging-<to>/<path>` moves to `<install>/<path>`
    Install {
        /// Manifest path
        path: String,
    },
    /// The directory `<install>/<path>` is created
    Mkdir {
        /// Manifest path of the directory
        path: String,
    },
    /// `.env` is replaced by its merge
    Env,
}

/// The journal of one apply step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    /// The version being replaced
    pub from: AppVersion,
    /// The version being installed
    pub to: AppVersion,
    /// Changes, in the order they were made
    pub steps: Vec<Step>,
}

impl Journal {
    /// An empty journal of the update from `from` to `to`.
    pub fn new(from: AppVersion, to: AppVersion) -> Self {
        Self {
            from,
            to,
            steps: Vec::new(),
        }
    }

    /// The journal in `path`; `None` when there is none.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Writes the journal to `path` atomically.
    pub fn store(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        state::write_atomic(path, &json)
    }

    /// Adds `step` and writes the journal to `path`; the change itself is made after this returns.
    pub fn record(&mut self, step: Step, path: &Path) -> io::Result<()> {
        self.steps.push(step);
        self.store(path)
    }
}

/// What [`undo`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Undone {
    /// Manifest paths in the installation directory that were put back or removed
    pub restored: Vec<String>,
    /// Whether `.env` was put back
    pub env: bool,
    /// Changes that could not be undone, for the log
    pub failures: Vec<String>,
}

/// Whether something (a file, a directory, a link) is at `path`.
pub fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Renames `from` to `to`; `to` must not exist. On Windows a rename refused because the file is
/// open elsewhere is tried again with growing pauses until `budget` is spent.
pub fn move_path(from: &Path, to: &Path, budget: Duration) -> io::Result<()> {
    if exists(to) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists", to.display()),
        ));
    }
    let started = Instant::now();
    let mut pause = RETRY_FIRST;
    let mut tries = 1u32;
    loop {
        match fs::rename(from, to) {
            Ok(()) => {
                if tries > 1 {
                    tracing::info!(
                        "gui.apply: rename.retried from=\"{}\" tries={tries} waited_ms={}",
                        from.display(),
                        started.elapsed().as_millis()
                    );
                }
                return Ok(());
            }
            Err(e) if is_transient(&e) && started.elapsed() + pause <= budget => {
                if tries == 1 {
                    tracing::warn!(
                        "gui.apply: rename.busy from=\"{}\" err=\"{e}\" note=\"trying again\"",
                        from.display()
                    );
                }
                std::thread::sleep(pause);
                pause = (pause * 2).min(RETRY_MAX);
                tries += 1;
            }
            Err(e) => {
                return Err(e);
            }
        }
    }
}

/// Whether a rename failed only because another process has the file open.
#[cfg(windows)]
pub fn is_transient(e: &io::Error) -> bool {
    /// `ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`.
    const CODES: [i32; 3] = [5, 32, 33];
    e.raw_os_error().is_some_and(|code| CODES.contains(&code))
}

/// Whether a rename failed only because another process has the file open; never on Unix, where
/// an open file can always be renamed.
#[cfg(not(windows))]
pub fn is_transient(_e: &io::Error) -> bool {
    false
}

/// Puts the installation directory back as the steps of `journal` found it, in reverse order; see
/// the module documentation. Every move may wait up to `budget`.
pub fn undo(layout: &InstallLayout, journal: &Journal, budget: Duration) -> Undone {
    let install = layout.install_dir();
    let backup = layout.backup_dir(journal.from);
    let staging = layout.staging_dir(journal.to);
    let mut done = Undone::default();
    for step in journal.steps.iter().rev() {
        match step {
            Step::Install { path } => {
                let placed = join_manifest_path(install, path);
                let staged = join_manifest_path(&staging, path);
                if !exists(&placed) || exists(&staged) {
                    continue;
                }
                let back = staged
                    .parent()
                    .map_or(Ok(()), fs::create_dir_all)
                    .and_then(|()| move_path(&placed, &staged, budget));
                match back {
                    Ok(()) => done.restored.push(path.clone()),
                    Err(e) => {
                        tracing::warn!(
                            "gui.apply: undo.install.move_failed path={path} err=\"{e}\" note=\"deleting it\""
                        );
                        match fs::remove_file(&placed) {
                            Ok(()) => done.restored.push(path.clone()),
                            Err(e) => done.failures.push(format!("{path}: {e}")),
                        }
                    }
                }
            }
            Step::Backup { path } => {
                let saved = join_manifest_path(&backup, path);
                let placed = join_manifest_path(install, path);
                if !exists(&saved) || exists(&placed) {
                    continue;
                }
                let back = placed
                    .parent()
                    .map_or(Ok(()), fs::create_dir_all)
                    .and_then(|()| move_path(&saved, &placed, budget));
                match back {
                    Ok(()) => done.restored.push(path.clone()),
                    Err(e) => done.failures.push(format!("{path}: {e}")),
                }
            }
            Step::Mkdir { path } => {
                let dir = join_manifest_path(install, path);
                // Only an empty directory goes; anything put into it since stays.
                let _ = fs::remove_dir(&dir);
            }
            Step::Env => {
                let saved = backup.join(ENV_FILE);
                if !exists(&saved) {
                    continue;
                }
                match restore_copy(&saved, &install.join(ENV_FILE)) {
                    Ok(()) => done.env = true,
                    Err(e) => done.failures.push(format!("{ENV_FILE}: {e}")),
                }
            }
        }
    }
    done
}

/// Copies `saved` over `target` through a temporary file next to `target`, so `target` is the old
/// file or the restored one, never a part of either.
fn restore_copy(saved: &Path, target: &Path) -> io::Result<()> {
    let tmp = super::envmerge::tmp_path(target);
    let result = fs::copy(saved, &tmp)
        .and_then(|_| fs::OpenOptions::new().write(true).open(&tmp)?.sync_all())
        .and_then(|()| fs::rename(&tmp, target));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `<install>/<path>` for a manifest path.
pub fn installed_path(layout: &InstallLayout, path: &str) -> PathBuf {
    join_manifest_path(layout.install_dir(), path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: AppVersion = AppVersion::new(0, 0, 1);
    const V2: AppVersion = AppVersion::new(0, 0, 2);

    #[test]
    fn the_journal_is_written_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        assert_eq!(Journal::load(&path).unwrap(), None);
        let mut journal = Journal::new(V1, V2);
        journal
            .record(
                Step::Backup {
                    path: "README.md".into(),
                },
                &path,
            )
            .unwrap();
        journal
            .record(
                Step::Install {
                    path: "README.md".into(),
                },
                &path,
            )
            .unwrap();
        journal
            .record(
                Step::Mkdir {
                    path: "docs/new".into(),
                },
                &path,
            )
            .unwrap();
        journal.record(Step::Env, &path).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"from":"0.0.1","to":"0.0.2","steps":[{"op":"backup","path":"README.md"},{"op":"install","path":"README.md"},{"op":"mkdir","path":"docs/new"},{"op":"env"}]}"#
        );
        assert_eq!(Journal::load(&path).unwrap(), Some(journal));
        fs::write(&path, b"{").unwrap();
        assert_eq!(Journal::load(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_move_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        assert_eq!(
            move_path(&a, &b, Duration::ZERO).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&b).unwrap(), b"b");
        fs::remove_file(&b).unwrap();
        move_path(&a, &b, Duration::ZERO).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read(&b).unwrap(), b"a");
        assert!(
            move_path(&a, &dir.path().join("c"), Duration::ZERO).is_err(),
            "nothing to move"
        );
    }

    /// A file open without `FILE_SHARE_DELETE` cannot be renamed; the rename succeeds once the other
    /// handle is closed.
    #[cfg(windows)]
    #[test]
    fn a_rename_refused_by_an_open_file_is_tried_again() {
        use std::os::windows::fs::OpenOptionsExt;
        /// `FILE_SHARE_READ` only: no delete or rename while the handle is open.
        const FILE_SHARE_READ: u32 = 0x1;
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("kunlun-cli.exe"), dir.path().join("moved.exe"));
        fs::write(&from, b"cli").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&from)
            .unwrap();
        let err = fs::rename(&from, &to).unwrap_err();
        assert!(is_transient(&err), "{err:?}");
        // Without a budget the refusal is final.
        assert!(move_path(&from, &to, Duration::ZERO).is_err());
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(held);
        });
        let started = Instant::now();
        move_path(&from, &to, Duration::from_secs(10)).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "it waited for the handle"
        );
        releaser.join().unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"cli");
    }

    #[test]
    fn undo_puts_files_back_and_skips_what_never_happened() {
        let dir = tempfile::tempdir().unwrap();
        let layout = InstallLayout::new(dir.path());
        let staging = layout.staging_dir(V2);
        let backup = layout.backup_dir(V1);
        fs::create_dir_all(staging.join("docs").join("new")).unwrap();
        fs::create_dir_all(&backup).unwrap();
        // README.md was replaced, docs/new/x.md added in a new directory, .env merged; app.exe was
        // recorded but its move never happened.
        fs::write(backup.join("README.md"), b"old readme").unwrap();
        fs::write(dir.path().join("README.md"), b"new readme").unwrap();
        fs::create_dir_all(dir.path().join("docs").join("new")).unwrap();
        fs::write(dir.path().join("docs").join("new").join("x.md"), b"new doc").unwrap();
        fs::write(backup.join(".env"), b"A=old\r\n").unwrap();
        fs::write(dir.path().join(".env"), b"A=old\r\nB=\r\n").unwrap();
        fs::write(dir.path().join("app.exe"), b"old app").unwrap();
        fs::write(staging.join("app.exe"), b"new app").unwrap();
        let mut journal = Journal::new(V1, V2);
        journal.steps = vec![
            Step::Backup {
                path: "README.md".into(),
            },
            Step::Install {
                path: "README.md".into(),
            },
            Step::Mkdir { path: "docs".into() },
            Step::Mkdir {
                path: "docs/new".into(),
            },
            Step::Install {
                path: "docs/new/x.md".into(),
            },
            Step::Backup { path: "app.exe".into() },
            Step::Env,
        ];
        let undone = undo(&layout, &journal, Duration::from_secs(1));
        assert_eq!(undone.restored, ["docs/new/x.md", "README.md", "README.md"]);
        assert!(undone.env && undone.failures.is_empty(), "{undone:?}");
        assert_eq!(fs::read(dir.path().join("README.md")).unwrap(), b"old readme");
        assert_eq!(fs::read(staging.join("README.md")).unwrap(), b"new readme");
        assert_eq!(
            fs::read(staging.join("docs").join("new").join("x.md")).unwrap(),
            b"new doc"
        );
        assert!(!dir.path().join("docs").exists(), "the created directories are gone");
        assert_eq!(fs::read(dir.path().join(".env")).unwrap(), b"A=old\r\n");
        assert_eq!(
            fs::read(dir.path().join("app.exe")).unwrap(),
            b"old app",
            "a move that never happened is not undone"
        );
        assert_eq!(fs::read(staging.join("app.exe")).unwrap(), b"new app");
        // Twice changes nothing more.
        let again = undo(&layout, &journal, Duration::from_secs(1));
        assert!(again.restored.is_empty() && again.failures.is_empty(), "{again:?}");
        assert_eq!(fs::read(dir.path().join("README.md")).unwrap(), b"old readme");
    }
}
