//! Where the update keeps its files: `.update/` inside the installation directory (the folder of the
//! executable), on the same volume as the installed files, so that moving a file into place is a
//! rename.
//!
//! ```text
//! <install>/
//!   kunlun-trading-app.exe  kunlun-cli.exe  …    the package's files
//!   .env  ca.pem  certs/*.pem  logs/             the user's files, never touched by an update
//!   .update/
//!     app.lock                                   held by every running App ([`super::lock`])
//!     apply.lock                                 held by the apply step for its whole run, and by a start that undoes an interrupted one
//!     state.json                                 how far the update got ([`super::state`])
//!     journal.json                               the moves of the apply step so far ([`super::journal`])
//!     staging-<to>/                              the new version as downloaded and verified:
//!       update-manifest.json                     the manifest and its signature, as served
//!       update-manifest.json.minisig
//!       kunlun-trading-app.exe  docs/…           the files at their manifest paths
//!       README.md.partial                        a file still downloading; resumed from its length
//!     backup-<from>/                             the installed files the update replaced or removed, and `.env` before its merge
//!     helper-<to>/                               the new executable, run from there to apply <to>
//! ```
//!
//! `<to>` and `<from>` are strict versions (`0.0.2`). A file of the manifest is staged at its path
//! under `staging-<to>/` ([`staged_path`]) and downloads into that path with [`PARTIAL_SUFFIX`]
//! appended ([`partial_path`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use kunlun_common::client_update::{join_manifest_path, AppVersion, UPDATE_DIR};

/// Lock file every running App holds.
pub const LOCK_FILE: &str = "app.lock";
/// Lock file the apply step holds while it runs.
pub const APPLY_LOCK_FILE: &str = "apply.lock";
/// Journal of the apply step.
pub const JOURNAL_FILE: &str = "journal.json";
/// State of the update.
pub const STATE_FILE: &str = "state.json";
/// Appended to the staged path of a file while it downloads.
pub const PARTIAL_SUFFIX: &str = ".partial";

const STAGING_PREFIX: &str = "staging-";
const BACKUP_PREFIX: &str = "backup-";
const HELPER_PREFIX: &str = "helper-";

/// The installation directory and the update's paths inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLayout {
    dir: PathBuf,
}

impl InstallLayout {
    /// The layout of the installation directory `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The installation directory.
    pub fn install_dir(&self) -> &Path {
        &self.dir
    }

    /// `.update/`.
    pub fn update_dir(&self) -> PathBuf {
        self.dir.join(UPDATE_DIR)
    }

    /// `.update/app.lock`.
    pub fn lock_file(&self) -> PathBuf {
        self.update_dir().join(LOCK_FILE)
    }

    /// `.update/apply.lock`.
    pub fn apply_lock_file(&self) -> PathBuf {
        self.update_dir().join(APPLY_LOCK_FILE)
    }

    /// `.update/state.json`.
    pub fn state_file(&self) -> PathBuf {
        self.update_dir().join(STATE_FILE)
    }

    /// `.update/journal.json`.
    pub fn journal_file(&self) -> PathBuf {
        self.update_dir().join(JOURNAL_FILE)
    }

    /// `.update/staging-<to>/`.
    pub fn staging_dir(&self, to: AppVersion) -> PathBuf {
        self.update_dir().join(format!("{STAGING_PREFIX}{to}"))
    }

    /// `.update/backup-<from>/`.
    pub fn backup_dir(&self, from: AppVersion) -> PathBuf {
        self.update_dir().join(format!("{BACKUP_PREFIX}{from}"))
    }

    /// `.update/helper-<to>/`.
    pub fn helper_dir(&self, to: AppVersion) -> PathBuf {
        self.update_dir().join(format!("{HELPER_PREFIX}{to}"))
    }

    /// Every directory `.update/staging-*`, with its version when the rest of the name is one.
    /// Nothing when `.update/` does not exist.
    pub fn staging_dirs(&self) -> io::Result<Vec<(Option<AppVersion>, PathBuf)>> {
        self.dirs_named(STAGING_PREFIX)
    }

    /// Every directory `.update/backup-*`, as [`Self::staging_dirs`].
    pub fn backup_dirs(&self) -> io::Result<Vec<(Option<AppVersion>, PathBuf)>> {
        self.dirs_named(BACKUP_PREFIX)
    }

    /// Every directory `.update/helper-*`, as [`Self::staging_dirs`].
    pub fn helper_dirs(&self) -> io::Result<Vec<(Option<AppVersion>, PathBuf)>> {
        self.dirs_named(HELPER_PREFIX)
    }

    fn dirs_named(&self, prefix: &str) -> io::Result<Vec<(Option<AppVersion>, PathBuf)>> {
        let entries = match fs::read_dir(self.update_dir()) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(e) => {
                return Err(e);
            }
        };
        let mut dirs = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(prefix)) else {
                continue;
            };
            if entry.file_type()?.is_dir() {
                dirs.push((rest.parse().ok(), entry.path()));
            }
        }
        dirs.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(dirs)
    }
}

/// Where the manifest path `path` is staged inside `staging`.
pub fn staged_path(staging: &Path, path: &str) -> PathBuf {
    join_manifest_path(staging, path)
}

/// Where the manifest path `path` downloads inside `staging`: its staged path and
/// [`PARTIAL_SUFFIX`].
pub fn partial_path(staging: &Path, path: &str) -> PathBuf {
    let mut partial = staged_path(staging, path).into_os_string();
    partial.push(PARTIAL_SUFFIX);
    PathBuf::from(partial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_path_is_inside_the_update_directory() {
        let layout = InstallLayout::new("/opt/kunlun-app");
        let (v1, v2) = (AppVersion::new(0, 0, 1), AppVersion::new(0, 0, 2));
        let update = Path::new("/opt/kunlun-app").join(".update");
        assert_eq!(layout.install_dir(), Path::new("/opt/kunlun-app"));
        assert_eq!(layout.update_dir(), update);
        assert_eq!(layout.lock_file(), update.join("app.lock"));
        assert_eq!(layout.apply_lock_file(), update.join("apply.lock"));
        assert_eq!(layout.state_file(), update.join("state.json"));
        assert_eq!(layout.journal_file(), update.join("journal.json"));
        assert_eq!(layout.staging_dir(v2), update.join("staging-0.0.2"));
        assert_eq!(layout.backup_dir(v1), update.join("backup-0.0.1"));
        assert_eq!(layout.helper_dir(v2), update.join("helper-0.0.2"));
        let staging = layout.staging_dir(v2);
        assert_eq!(
            staged_path(&staging, "docs/protocols/client-v1.md"),
            staging.join("docs").join("protocols").join("client-v1.md")
        );
        assert_eq!(
            partial_path(&staging, "docs/README.md"),
            staging.join("docs").join("README.md.partial")
        );
    }

    #[test]
    fn staging_directories_are_listed_with_their_versions() {
        let dir = tempfile::tempdir().unwrap();
        let layout = InstallLayout::new(dir.path());
        assert!(layout.staging_dirs().unwrap().is_empty(), "no .update yet");
        for name in [
            "staging-0.0.2",
            "staging-0.0.10",
            "staging-junk",
            "backup-0.0.1",
            "helper-0.0.2",
        ] {
            fs::create_dir_all(layout.update_dir().join(name)).unwrap();
        }
        fs::write(layout.update_dir().join("staging-0.0.3"), b"a file, not a directory").unwrap();
        let found: Vec<(Option<AppVersion>, String)> = layout
            .staging_dirs()
            .unwrap()
            .into_iter()
            .map(|(v, p)| (v, p.file_name().unwrap().to_string_lossy().into_owned()))
            .collect();
        assert_eq!(
            found,
            [
                (Some(AppVersion::new(0, 0, 10)), "staging-0.0.10".to_string()),
                (Some(AppVersion::new(0, 0, 2)), "staging-0.0.2".to_string()),
                (None, "staging-junk".to_string()),
            ]
        );
        let names = |dirs: Vec<(Option<AppVersion>, PathBuf)>| -> Vec<String> {
            dirs.into_iter()
                .map(|(_, p)| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(layout.backup_dirs().unwrap()), ["backup-0.0.1"]);
        assert_eq!(names(layout.helper_dirs().unwrap()), ["helper-0.0.2"]);
    }
}
