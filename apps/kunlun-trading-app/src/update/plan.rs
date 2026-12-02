//! Which files of the installation directory the apply step replaces and which it removes.
//!
//! | Path | Action |
//! |---|---|
//! | listed by the installed version and not by the new manifest | removed: moved to `backup-<from>/`, first, so a file can make room for a directory of the same name |
//! | every file of the new manifest | replaced: the installed file, when there is one, moves to `backup-<from>/`, the staged file into its place; on Unix a file marked `exec` gets mode 0o755 first |
//! | `update-manifest.json` and its `.minisig` | replaced by the staged ones, last, so the next update knows which files this version installed |
//! | a protected path ([`is_protected_path`]): `.env`, `ca.pem`, `certs/*.pem`, `logs/`, `.update/` | never touched, whatever a list says |
//! | anything else | never touched: the user's own files |
//!
//! The installed version's files are listed by its `update-manifest.json` ([`installed_files`]),
//! or, for a version installed without one, by its `SHA256SUMS` (`<sha256>  <path>` per line, a
//! `*` before the path in binary mode); nothing is removed when neither can be read. A listed path
//! that is not a valid manifest path ([`validate_manifest_path`]) is ignored. Paths are compared
//! without ASCII letter case, as the file systems of Windows and macOS compare them.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use kunlun_common::client_update::{
    is_protected_path, validate_manifest_path, UpdateManifest, MANIFEST_FILE, SIGNATURE_FILE,
};

/// The checksum list of a package directory.
pub const SHA256SUMS: &str = "SHA256SUMS";

/// What happens to a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// The staged file takes the place of the installed one, which goes to the backup
    Replace,
    /// The installed file goes to the backup
    Remove,
}

/// One path of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// Manifest path
    pub path: String,
    /// What happens
    pub kind: ActionKind,
    /// Mode 0o755 on Unix before the staged file moves into place
    pub exec: bool,
}

/// Where the list of the installed files came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSource {
    /// `update-manifest.json` of the installed version
    Manifest,
    /// `SHA256SUMS` of the installed version
    Sha256Sums,
    /// Neither could be read
    None,
}

impl ListSource {
    /// Name for the log.
    pub fn label(self) -> &'static str {
        match self {
            ListSource::Manifest => MANIFEST_FILE,
            ListSource::Sha256Sums => SHA256SUMS,
            ListSource::None => "none",
        }
    }
}

/// The files of the installed version.
#[derive(Debug, Clone)]
pub struct Installed {
    /// Where the list came from
    pub source: ListSource,
    /// The listed paths
    pub paths: Vec<String>,
    /// The installed manifest, when it was read
    pub manifest: Option<UpdateManifest>,
}

/// The files the version installed in `install` lists: its manifest, else its `SHA256SUMS`, else
/// none.
pub fn installed_files(install: &Path) -> Installed {
    match fs::read(install.join(MANIFEST_FILE)).map(|bytes| UpdateManifest::parse(&bytes)) {
        Ok(Ok(manifest)) => {
            return Installed {
                source: ListSource::Manifest,
                paths: manifest.files.iter().map(|f| f.path.clone()).collect(),
                manifest: Some(manifest),
            };
        }
        Ok(Err(e)) => tracing::warn!("gui.apply: installed.manifest.invalid err=\"{e}\" note=\"using SHA256SUMS\""),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("gui.apply: installed.manifest.unreadable err=\"{e}\" note=\"using SHA256SUMS\""),
    }
    match fs::read(install.join(SHA256SUMS)) {
        Ok(bytes) => Installed {
            source: ListSource::Sha256Sums,
            paths: sha256sums_paths(&String::from_utf8_lossy(&bytes)),
            manifest: None,
        },
        Err(_) => Installed {
            source: ListSource::None,
            paths: Vec::new(),
            manifest: None,
        },
    }
}

/// The paths of a `SHA256SUMS` text, in its order; lines that are not `<64 hex> <space or *><path>`
/// are skipped.
pub fn sha256sums_paths(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (hash, rest) = line.split_at_checked(64)?;
            if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let path = rest.strip_prefix("  ").or_else(|| rest.strip_prefix(" *"))?;
            (!path.is_empty()).then(|| path.to_string())
        })
        .collect()
}

/// The actions that install `new` over a version that lists `installed`; see the module
/// documentation for the order.
pub fn plan(new: &UpdateManifest, installed: &[String]) -> Vec<Action> {
    let fold = |p: &str| p.to_ascii_lowercase();
    let new_paths: HashSet<String> = new.files.iter().map(|f| fold(&f.path)).collect();
    let mut removed: BTreeMap<String, String> = BTreeMap::new();
    for path in installed {
        if validate_manifest_path(path).is_err() || is_protected_path(path) || new_paths.contains(&fold(path)) {
            continue;
        }
        removed.entry(fold(path)).or_insert_with(|| path.clone());
    }
    let mut actions: Vec<Action> = removed
        .into_values()
        .map(|path| Action {
            path,
            kind: ActionKind::Remove,
            exec: false,
        })
        .collect();
    actions.extend(new.files.iter().map(|f| Action {
        path: f.path.clone(),
        kind: ActionKind::Replace,
        exec: f.exec,
    }));
    for meta in [MANIFEST_FILE, SIGNATURE_FILE] {
        actions.push(Action {
            path: meta.to_string(),
            kind: ActionKind::Replace,
            exec: false,
        });
    }
    actions
}

#[cfg(test)]
mod tests {
    use kunlun_common::client_update::{AppVersion, ManifestFile, MANIFEST_FORMAT, TRADING_APP_NAME};

    use super::*;

    fn manifest(files: &[(&str, bool)]) -> UpdateManifest {
        let mut files: Vec<ManifestFile> = files
            .iter()
            .map(|(p, exec)| ManifestFile {
                path: p.to_string(),
                size: 1,
                sha256: "0".repeat(64),
                exec: *exec,
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        UpdateManifest {
            format: MANIFEST_FORMAT,
            app: TRADING_APP_NAME.into(),
            version: AppVersion::new(0, 0, 2),
            platform: "windows".into(),
            targets: vec!["x86_64-pc-windows-msvc".into()],
            published_at: "2026-11-20T08:00:00Z".into(),
            commit: "1a2b3c4".into(),
            entry: "kunlun-trading-app.exe".into(),
            env_template: ".env.example".into(),
            notes: None,
            files,
            build: None,
        }
    }

    fn summary(actions: &[Action]) -> Vec<String> {
        actions
            .iter()
            .map(|a| {
                format!(
                    "{}{} {}",
                    if a.kind == ActionKind::Replace {
                        "replace"
                    } else {
                        "remove"
                    },
                    if a.exec { "+x" } else { "" },
                    a.path
                )
            })
            .collect()
    }

    #[test]
    fn new_files_are_replaced_old_ones_removed_and_protected_ones_skipped() {
        let new = manifest(&[
            ("kunlun-trading-app.exe", true),
            (".env.example", false),
            ("README.md", false),
            ("docs/new.md", false),
        ]);
        let installed: Vec<String> = [
            "kunlun-trading-app.exe",
            "readme.md",
            "README.zh-CN.md",
            "docs/old.md",
            "docs/old.md",
            ".env",
            "ca.pem",
            "certs/ca.pem",
            "certs/README.md",
            "logs/x.log",
            ".update/state.json",
            "update-manifest.json",
            "../outside.txt",
            "C:/Windows/notepad.exe",
            "docs\\evil.md",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            summary(&plan(&new, &installed)),
            [
                "remove certs/README.md",
                "remove docs/old.md",
                "remove README.zh-CN.md",
                "replace .env.example",
                "replace README.md",
                "replace docs/new.md",
                "replace+x kunlun-trading-app.exe",
                "replace update-manifest.json",
                "replace update-manifest.json.minisig",
            ]
        );
        // Nothing listed: only the new files and the manifest.
        assert_eq!(plan(&new, &[]).len(), 6);
    }

    #[test]
    fn the_installed_list_comes_from_the_manifest_else_sha256sums() {
        let dir = tempfile::tempdir().unwrap();
        let none = installed_files(dir.path());
        assert_eq!((none.source, none.paths.len()), (ListSource::None, 0));

        let sums = format!(
            "{a}  kunlun-trading-app.exe\r\n{a} *docs/error-codes.md\n{a}  ca.pem\nnot a line\n{short}  x\n{a}  \n{a}\tTAB.md\n",
            a = "ab".repeat(32),
            short = "ab"
        );
        fs::write(dir.path().join(SHA256SUMS), sums).unwrap();
        let listed = installed_files(dir.path());
        assert_eq!(listed.source, ListSource::Sha256Sums);
        assert_eq!(
            listed.paths,
            ["kunlun-trading-app.exe", "docs/error-codes.md", "ca.pem"]
        );
        assert!(listed.manifest.is_none());

        // A manifest that does not parse falls back to SHA256SUMS; one that parses wins.
        fs::write(dir.path().join(MANIFEST_FILE), b"{").unwrap();
        assert_eq!(installed_files(dir.path()).source, ListSource::Sha256Sums);
        let old = manifest(&[
            ("kunlun-trading-app.exe", true),
            (".env.example", false),
            ("old.md", false),
        ]);
        fs::write(dir.path().join(MANIFEST_FILE), serde_json::to_vec(&old).unwrap()).unwrap();
        let listed = installed_files(dir.path());
        assert_eq!(listed.source, ListSource::Manifest);
        assert_eq!(listed.paths, [".env.example", "kunlun-trading-app.exe", "old.md"]);
        assert_eq!(
            listed.manifest.map(|m| m.entry),
            Some("kunlun-trading-app.exe".to_string())
        );
        assert_eq!(
            (
                ListSource::Manifest.label(),
                ListSource::Sha256Sums.label(),
                ListSource::None.label()
            ),
            (MANIFEST_FILE, SHA256SUMS, "none")
        );
    }
}
