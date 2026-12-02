//! `update-manifest.json`: what a version directory contains.
//!
//! ```json
//! {
//!   "format": 1,
//!   "app": "kunlun-trading-app",
//!   "version": "0.0.2",
//!   "platform": "windows",
//!   "targets": ["x86_64-pc-windows-msvc"],
//!   "published_at": "2026-11-20T08:00:00Z",
//!   "commit": "1a2b3c4",
//!   "entry": "kunlun-trading-app.exe",
//!   "env_template": ".env.example",
//!   "notes": { "en": "Settings menu, About and updates.", "zh-CN": "新增设置菜单、关于与在线更新。" },
//!   "files": [
//!     { "path": ".env.example", "size": 3547, "sha256": "<64 lowercase hex>" },
//!     { "path": "kunlun-trading-app.exe", "size": 8139776, "sha256": "<64 lowercase hex>", "exec": true }
//!   ],
//!   "build": { "rustc": "rustc 1.94.0 (...)", "host": "x86_64-pc-windows-msvc" }
//! }
//! ```
//!
//! | Field | Rule |
//! |---|---|
//! | `format` | [`MANIFEST_FORMAT`]; any other value is refused before the rest is read |
//! | `app` | [`is_valid_app_name`]: `[a-z0-9-]{1,64}` |
//! | `version` | [`AppVersion`] (strict `MAJOR.MINOR.PATCH`) |
//! | `platform` | [`is_valid_platform`]: `[a-z0-9-]{1,32}`, e.g. [`PLATFORM_WINDOWS`], [`PLATFORM_MACOS`] |
//! | `targets` | 1–16 distinct Rust target triples (`[A-Za-z0-9_.-]{1,64}`) the executables run on |
//! | `published_at` | RFC 3339 time, e.g. `2026-11-20T08:00:00Z` |
//! | `commit` | 1–64 printable ASCII characters without spaces (short commit hash, maybe with `-dirty`) |
//! | `entry` | Path of the App executable; listed in `files` with `exec: true` |
//! | `env_template` | Path of the `.env` template; listed in `files` |
//! | `notes` | Optional release notes per language (`en`, `zh-CN`) |
//! | `files` | 1–[`MAX_FILES`] entries, sizes summing to at most [`MAX_TOTAL_SIZE`] bytes; paths follow [`validate_manifest_path`], are not protected ([`is_protected_path`]), are sorted by byte order without duplicates, do not differ only in letter case, and no path is also a directory of another; `sha256` is 64 lowercase hex characters; `exec` defaults to `false` |
//! | `build` | Optional, informational only: `rustc -V` and the build host |
//!
//! Unknown fields are ignored at every level, so a later packer may add informational fields
//! without breaking older readers; the signature covers the raw bytes, unknown fields included.
//! `min_from_version` and `min_supported` are reserved this way: accepted and not interpreted.
//! A field that appears twice in one object is an error. A leading UTF-8 byte order mark is
//! skipped. The manifest itself and its signature are never listed in `files`.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::paths::{is_protected_path, validate_manifest_path, PathError};
use super::version::AppVersion;

/// File name of the manifest in a version directory.
pub const MANIFEST_FILE: &str = "update-manifest.json";
/// File name of the manifest's minisign signature in a version directory.
pub const SIGNATURE_FILE: &str = "update-manifest.json.minisig";
/// The manifest format this build reads and writes.
pub const MANIFEST_FORMAT: u32 = 1;
/// Upper bound of the summed `size` of all files of one manifest (256 MiB).
pub const MAX_TOTAL_SIZE: u64 = 256 * 1024 * 1024;
/// Upper bound of the number of files of one manifest.
pub const MAX_FILES: usize = 1_000;
/// Upper bound of the manifest file itself; larger files are refused unread.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Upper bound of the number of `targets`.
pub const MAX_TARGETS: usize = 16;
/// Platform directory of Windows releases (equal to `std::env::consts::OS` there).
pub const PLATFORM_WINDOWS: &str = "windows";
/// Platform directory of macOS releases (equal to `std::env::consts::OS` there).
pub const PLATFORM_MACOS: &str = "macos";
/// `app` of the trading App's manifests.
pub const TRADING_APP_NAME: &str = "kunlun-trading-app";

/// Contents of `update-manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    /// Manifest format, [`MANIFEST_FORMAT`]
    pub format: u32,
    /// Application name, e.g. [`TRADING_APP_NAME`]
    pub app: String,
    /// Released version; equals the version directory's name
    pub version: AppVersion,
    /// Platform; equals the platform directory's name
    pub platform: String,
    /// Rust target triples the executables were built for (two for a macOS universal binary)
    pub targets: Vec<String>,
    /// Packing time, RFC 3339
    pub published_at: String,
    /// Source commit (short hash)
    pub commit: String,
    /// Path of the App executable
    pub entry: String,
    /// Path of the `.env` template
    pub env_template: String,
    /// Release notes shown when the update is offered
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<ReleaseNotes>,
    /// Every file of the version, sorted by path
    pub files: Vec<ManifestFile>,
    /// Build information for tracing problems; not used by the update
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildInfo>,
}

/// Release notes per interface language.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNotes {
    /// English
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub en: Option<String>,
    /// Simplified Chinese
    #[serde(rename = "zh-CN", default, skip_serializing_if = "Option::is_none")]
    pub zh_cn: Option<String>,
}

/// One file of a version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Path relative to the version directory, `/`-separated
    pub path: String,
    /// Size in bytes; a download never accepts more
    pub size: u64,
    /// SHA-256 of the content, 64 lowercase hex characters
    pub sha256: String,
    /// Executable: set to mode `0o755` on macOS and Linux before it is moved into place
    #[serde(default, skip_serializing_if = "is_false")]
    pub exec: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Toolchain and host of the build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    /// Output of `rustc -V`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rustc: Option<String>,
    /// Target triple of the build host
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// A manifest that cannot be read or breaks a rule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// Not JSON, a missing field, a field of the wrong type or a field given twice.
    #[error("not a valid manifest: {0}")]
    Json(String),
    /// `format` is not [`MANIFEST_FORMAT`].
    #[error("unsupported manifest format {0} (this build reads format {MANIFEST_FORMAT})")]
    UnsupportedFormat(u64),
    /// A top-level field breaks its rule.
    #[error("invalid {field}: {reason}")]
    InvalidField {
        /// Field name
        field: &'static str,
        /// What is wrong
        reason: String,
    },
    /// `files` is empty.
    #[error("files is empty")]
    NoFiles,
    /// More than [`MAX_FILES`] files.
    #[error("{0} files exceed the limit of {MAX_FILES}")]
    TooManyFiles(usize),
    /// The sizes sum to more than [`MAX_TOTAL_SIZE`].
    #[error("the files total more than {MAX_TOTAL_SIZE} bytes")]
    TooLarge,
    /// A path breaks the manifest path rules.
    #[error("invalid path {path:?}: {reason}")]
    InvalidPath {
        /// The path
        path: String,
        /// Which rule it breaks
        reason: PathError,
    },
    /// A protected path is listed.
    #[error("{0:?} is a protected path and cannot be part of an update")]
    ProtectedPath(String),
    /// Paths out of byte order.
    #[error("files are not sorted by path: {previous:?} comes before {path:?}")]
    NotSorted {
        /// The earlier entry
        previous: String,
        /// The entry that should come first
        path: String,
    },
    /// The same path twice.
    #[error("{0:?} is listed twice")]
    Duplicate(String),
    /// Two paths that one file system would treat as the same file.
    #[error("{path:?} and {other:?} differ only in letter case")]
    CaseConflict {
        /// The later path
        path: String,
        /// The earlier path
        other: String,
    },
    /// A path is also a directory of another path.
    #[error("{0:?} is listed as a file and is also a directory of another file")]
    FileDirectoryConflict(String),
    /// A `sha256` that is not 64 lowercase hex characters.
    #[error("sha256 of {0:?} is not 64 lowercase hex characters")]
    InvalidSha256(String),
    /// `entry` or `env_template` is not in `files`.
    #[error("{field} {path:?} is not listed in files")]
    NotListed {
        /// `entry` or `env_template`
        field: &'static str,
        /// The path
        path: String,
    },
    /// `entry` is listed without `exec: true`.
    #[error("entry {0:?} is not marked exec")]
    EntryNotExecutable(String),
}

/// Whether `name` is a valid `app`: 1–64 of `a-z`, `0-9`, `-`.
pub fn is_valid_app_name(name: &str) -> bool {
    is_lower_name(name, 64)
}

/// Whether `name` is a valid `platform` (and platform directory name): 1–32 of `a-z`, `0-9`, `-`.
pub fn is_valid_platform(name: &str) -> bool {
    is_lower_name(name, 32)
}

fn is_lower_name(name: &str, max: usize) -> bool {
    (1..=max).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_target(target: &str) -> bool {
    (1..=64).contains(&target.len())
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Only `format` is read first, so a newer format is reported as such rather than as a
/// confusing missing or mistyped field.
#[derive(Deserialize)]
struct FormatProbe {
    format: u64,
}

impl UpdateManifest {
    /// Parse the raw bytes of `update-manifest.json` and [`validate`](Self::validate) them.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let probe: FormatProbe = serde_json::from_slice(bytes).map_err(|e| ManifestError::Json(e.to_string()))?;
        if probe.format != u64::from(MANIFEST_FORMAT) {
            return Err(ManifestError::UnsupportedFormat(probe.format));
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|e| ManifestError::Json(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Check every rule of the module documentation.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.format != MANIFEST_FORMAT {
            return Err(ManifestError::UnsupportedFormat(u64::from(self.format)));
        }
        let invalid = |field: &'static str, reason: &str| ManifestError::InvalidField {
            field,
            reason: reason.to_string(),
        };
        if !is_valid_app_name(&self.app) {
            return Err(invalid("app", "expected 1-64 of a-z 0-9 -"));
        }
        if !is_valid_platform(&self.platform) {
            return Err(invalid("platform", "expected 1-32 of a-z 0-9 -"));
        }
        if self.targets.is_empty() || self.targets.len() > MAX_TARGETS {
            return Err(invalid("targets", "expected 1-16 target triples"));
        }
        let mut seen_targets = HashSet::new();
        for target in &self.targets {
            if !is_valid_target(target) {
                return Err(ManifestError::InvalidField {
                    field: "targets",
                    reason: format!("{target:?} is not a target triple"),
                });
            }
            if !seen_targets.insert(target.as_str()) {
                return Err(ManifestError::InvalidField {
                    field: "targets",
                    reason: format!("{target:?} is listed twice"),
                });
            }
        }
        if chrono::DateTime::parse_from_rfc3339(&self.published_at).is_err() {
            return Err(invalid(
                "published_at",
                "expected an RFC 3339 time such as 2026-11-20T08:00:00Z",
            ));
        }
        if !(1..=64).contains(&self.commit.len()) || !self.commit.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid(
                "commit",
                "expected 1-64 printable ASCII characters without spaces",
            ));
        }
        self.validate_files()?;
        let entry = self.file(&self.entry).ok_or_else(|| ManifestError::NotListed {
            field: "entry",
            path: self.entry.clone(),
        })?;
        if !entry.exec {
            return Err(ManifestError::EntryNotExecutable(self.entry.clone()));
        }
        if self.file(&self.env_template).is_none() {
            return Err(ManifestError::NotListed {
                field: "env_template",
                path: self.env_template.clone(),
            });
        }
        Ok(())
    }

    fn validate_files(&self) -> Result<(), ManifestError> {
        if self.files.is_empty() {
            return Err(ManifestError::NoFiles);
        }
        if self.files.len() > MAX_FILES {
            return Err(ManifestError::TooManyFiles(self.files.len()));
        }
        let mut total: u64 = 0;
        let mut by_folded_path: HashMap<String, &str> = HashMap::new();
        let mut folded_dirs: HashSet<String> = HashSet::new();
        let mut previous: Option<&str> = None;
        for file in &self.files {
            let path = file.path.as_str();
            validate_manifest_path(path).map_err(|reason| ManifestError::InvalidPath {
                path: path.to_string(),
                reason,
            })?;
            if is_protected_path(path) {
                return Err(ManifestError::ProtectedPath(path.to_string()));
            }
            if let Some(previous) = previous {
                if previous == path {
                    return Err(ManifestError::Duplicate(path.to_string()));
                }
                if previous > path {
                    return Err(ManifestError::NotSorted {
                        previous: previous.to_string(),
                        path: path.to_string(),
                    });
                }
            }
            previous = Some(path);
            // Paths are ASCII (checked above), so ASCII folding is the file systems' folding.
            let folded = path.to_ascii_lowercase();
            for (i, _) in folded.match_indices('/') {
                folded_dirs.insert(folded[..i].to_string());
            }
            if let Some(other) = by_folded_path.insert(folded, path) {
                return Err(ManifestError::CaseConflict {
                    path: path.to_string(),
                    other: other.to_string(),
                });
            }
            if !is_sha256_hex(&file.sha256) {
                return Err(ManifestError::InvalidSha256(path.to_string()));
            }
            total = total
                .checked_add(file.size)
                .filter(|t| *t <= MAX_TOTAL_SIZE)
                .ok_or(ManifestError::TooLarge)?;
        }
        if let Some(file) = self
            .files
            .iter()
            .find(|f| folded_dirs.contains(&f.path.to_ascii_lowercase()))
        {
            return Err(ManifestError::FileDirectoryConflict(file.path.clone()));
        }
        Ok(())
    }

    /// The entry of `path` (exact, byte-wise match).
    pub fn file(&self, path: &str) -> Option<&ManifestFile> {
        self.files.iter().find(|f| f.path == path)
    }

    /// Summed size of all files.
    pub fn total_size(&self) -> u64 {
        self.files.iter().fold(0u64, |sum, f| sum.saturating_add(f.size))
    }

    /// Whether the executables were built for `target` (a Rust target triple).
    pub fn supports_target(&self, target: &str) -> bool {
        self.targets.iter().any(|t| t == target)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    pub(crate) fn file(path: &str, size: u64, exec: bool) -> ManifestFile {
        ManifestFile {
            path: path.to_string(),
            size,
            sha256: HASH.to_string(),
            exec,
        }
    }

    pub(crate) fn sample() -> UpdateManifest {
        UpdateManifest {
            format: MANIFEST_FORMAT,
            app: TRADING_APP_NAME.to_string(),
            version: AppVersion::new(0, 0, 2),
            platform: PLATFORM_WINDOWS.to_string(),
            targets: vec!["x86_64-pc-windows-msvc".to_string()],
            published_at: "2026-11-20T08:00:00Z".to_string(),
            commit: "1a2b3c4".to_string(),
            entry: "kunlun-trading-app.exe".to_string(),
            env_template: ".env.example".to_string(),
            notes: Some(ReleaseNotes {
                en: Some("Settings menu.".to_string()),
                zh_cn: Some("新增设置菜单。".to_string()),
            }),
            files: vec![
                file(".env.example", 3547, false),
                file("README.md", 25048, false),
                file("SHA256SUMS", 1024, false),
                file("certs/README.md", 1395, false),
                file("docs/error-codes.md", 40000, false),
                file("kunlun-cli.exe", 4_123_456, true),
                file("kunlun-trading-app.exe", 8_139_776, true),
                file("licenses/OFL.txt", 9714, false),
            ],
            build: Some(BuildInfo {
                rustc: Some("rustc 1.94.0".to_string()),
                host: Some("x86_64-pc-windows-msvc".to_string()),
            }),
        }
    }

    fn with(edit: impl FnOnce(&mut UpdateManifest)) -> Result<(), ManifestError> {
        let mut m = sample();
        edit(&mut m);
        m.validate()
    }

    fn files(m: &mut UpdateManifest, paths: &[&str]) {
        m.files = paths.iter().map(|p| file(p, 1, false)).collect();
        m.files.push(file("kunlun-trading-app.exe", 1, true));
        m.files.push(file(".env.example", 1, false));
        m.files.sort_by(|a, b| a.path.cmp(&b.path));
    }

    #[test]
    fn sample_is_valid_and_round_trips() {
        let m = sample();
        assert_eq!(m.validate(), Ok(()));
        let json = serde_json::to_vec_pretty(&m).unwrap();
        assert_eq!(UpdateManifest::parse(&json).unwrap(), m);
        assert_eq!(
            m.total_size(),
            3547 + 25048 + 1024 + 1395 + 40000 + 4_123_456 + 8_139_776 + 9714
        );
        assert!(m.supports_target("x86_64-pc-windows-msvc"));
        assert!(!m.supports_target("aarch64-apple-darwin"));
        assert_eq!(m.file("README.md").map(|f| f.size), Some(25048));
        assert!(m.file("readme.md").is_none());
    }

    #[test]
    fn parses_the_documented_example() {
        let json = format!(
            r#"{{
              "format": 1,
              "app": "kunlun-trading-app",
              "version": "0.0.2",
              "platform": "macos",
              "targets": ["aarch64-apple-darwin", "x86_64-apple-darwin"],
              "published_at": "2026-11-20T16:00:00+08:00",
              "commit": "1a2b3c4-dirty",
              "entry": "kunlun-trading-app",
              "env_template": ".env.example",
              "notes": {{ "en": "Settings menu, About and updates.", "zh-CN": "新增设置菜单、关于与在线更新。", "ja": "ignored" }},
              "min_from_version": "0.0.1",
              "min_supported": "0.0.1",
              "future_field": {{ "anything": [1, 2, 3] }},
              "files": [
                {{ "path": ".env.example", "size": 3547, "sha256": "{HASH}", "mode": "ignored" }},
                {{ "path": "kunlun-trading-app", "size": 8139776, "sha256": "{HASH}", "exec": true }}
              ],
              "build": {{ "rustc": "rustc 1.94.0 (4a4ef493e 2026-03-02)", "host": "aarch64-apple-darwin" }}
            }}"#
        );
        let m = UpdateManifest::parse(json.as_bytes()).unwrap();
        assert_eq!(m.version, AppVersion::new(0, 0, 2));
        assert_eq!(m.platform, PLATFORM_MACOS);
        assert_eq!(
            m.notes.as_ref().unwrap().zh_cn.as_deref(),
            Some("新增设置菜单、关于与在线更新。")
        );
        assert!(m.files[1].exec && !m.files[0].exec);
        assert_eq!(m.build.as_ref().unwrap().host.as_deref(), Some("aarch64-apple-darwin"));

        let mut with_bom = b"\xEF\xBB\xBF".to_vec();
        with_bom.extend_from_slice(json.as_bytes());
        assert_eq!(UpdateManifest::parse(&with_bom).unwrap(), m);
    }

    #[test]
    fn optional_fields_may_be_absent() {
        let mut m = sample();
        m.notes = None;
        m.build = None;
        let json = serde_json::to_string(&m).unwrap();
        assert!(
            !json.contains("notes") && !json.contains("build") && !json.contains("\"exec\":false"),
            "{json}"
        );
        assert_eq!(UpdateManifest::parse(json.as_bytes()).unwrap(), m);
    }

    #[test]
    fn format_is_checked_first() {
        assert_eq!(
            UpdateManifest::parse(br#"{"format": 2, "anything": "else"}"#),
            Err(ManifestError::UnsupportedFormat(2))
        );
        assert!(matches!(
            UpdateManifest::parse(br#"{"app": "x"}"#),
            Err(ManifestError::Json(_))
        ));
        assert!(matches!(
            UpdateManifest::parse(br#"{"format": "1"}"#),
            Err(ManifestError::Json(_))
        ));
        assert!(matches!(
            UpdateManifest::parse(b"not json"),
            Err(ManifestError::Json(_))
        ));
        assert!(matches!(
            UpdateManifest::parse(br#"{"format": 1}"#),
            Err(ManifestError::Json(_))
        ));
        assert_eq!(with(|m| m.format = 2), Err(ManifestError::UnsupportedFormat(2)));
    }

    #[test]
    fn duplicate_json_fields_are_refused() {
        let json = serde_json::to_string(&sample()).unwrap();
        let doubled = json.replacen(
            "\"version\":\"0.0.2\"",
            "\"version\":\"0.0.2\",\"version\":\"9.9.9\"",
            1,
        );
        assert_ne!(doubled, json);
        let err = UpdateManifest::parse(doubled.as_bytes()).unwrap_err();
        assert!(
            matches!(&err, ManifestError::Json(e) if e.contains("duplicate field")),
            "{err}"
        );
        let doubled_format = json.replacen("\"format\":1", "\"format\":1,\"format\":1", 1);
        assert!(matches!(
            UpdateManifest::parse(doubled_format.as_bytes()),
            Err(ManifestError::Json(_))
        ));
    }

    #[test]
    fn top_level_field_rules() {
        let field_of = |r: Result<(), ManifestError>| match r {
            Err(ManifestError::InvalidField { field, .. }) => field,
            other => panic!("{other:?}"),
        };
        assert_eq!(field_of(with(|m| m.app = String::new())), "app");
        assert_eq!(field_of(with(|m| m.app = "Kunlun".into())), "app");
        assert_eq!(field_of(with(|m| m.app = "kunlun trading".into())), "app");
        assert_eq!(field_of(with(|m| m.app = "a".repeat(65))), "app");
        assert_eq!(with(|m| m.app = "a".repeat(64)), Ok(()));
        assert_eq!(field_of(with(|m| m.platform = "Windows".into())), "platform");
        assert_eq!(field_of(with(|m| m.platform = "win/x".into())), "platform");
        assert_eq!(field_of(with(|m| m.platform = String::new())), "platform");
        assert_eq!(field_of(with(|m| m.platform = "a".repeat(33))), "platform");
        assert_eq!(with(|m| m.platform = "macos-beta".into()), Ok(()));
        assert_eq!(field_of(with(|m| m.targets.clear())), "targets");
        assert_eq!(
            field_of(with(|m| m.targets.push("x86_64-pc-windows-msvc".into()))),
            "targets"
        );
        assert_eq!(field_of(with(|m| m.targets = vec!["x86 64".into()])), "targets");
        assert_eq!(
            field_of(with(|m| m.targets = (0..17).map(|i| format!("t{i}")).collect())),
            "targets"
        );
        assert_eq!(
            field_of(with(|m| m.published_at = "2026-11-20 08:00:00".into())),
            "published_at"
        );
        assert_eq!(field_of(with(|m| m.published_at = String::new())), "published_at");
        assert_eq!(
            with(|m| m.published_at = "2026-11-20T08:00:00.123+08:00".into()),
            Ok(())
        );
        assert_eq!(field_of(with(|m| m.commit = String::new())), "commit");
        assert_eq!(field_of(with(|m| m.commit = "abc def".into())), "commit");
        assert_eq!(field_of(with(|m| m.commit = "a".repeat(65))), "commit");
        assert_eq!(with(|m| m.commit = "unknown".into()), Ok(()));
    }

    #[test]
    fn entry_and_template_must_be_listed() {
        assert_eq!(
            with(|m| m.entry = "missing.exe".into()),
            Err(ManifestError::NotListed {
                field: "entry",
                path: "missing.exe".into()
            })
        );
        assert_eq!(
            with(|m| m.env_template = ".env.sample".into()),
            Err(ManifestError::NotListed {
                field: "env_template",
                path: ".env.sample".into()
            })
        );
        assert_eq!(
            with(|m| m.entry = "Kunlun-Trading-App.exe".into()),
            Err(ManifestError::NotListed {
                field: "entry",
                path: "Kunlun-Trading-App.exe".into()
            })
        );
        assert_eq!(
            with(|m| m.files[6].exec = false),
            Err(ManifestError::EntryNotExecutable("kunlun-trading-app.exe".into()))
        );
    }

    #[test]
    fn file_list_rules() {
        assert_eq!(with(|m| m.files.clear()), Err(ManifestError::NoFiles));
        assert_eq!(
            with(|m| m.files.swap(0, 1)),
            Err(ManifestError::NotSorted {
                previous: "README.md".into(),
                path: ".env.example".into()
            })
        );
        assert_eq!(
            with(|m| m.files.insert(1, file(".env.example", 1, false))),
            Err(ManifestError::Duplicate(".env.example".into()))
        );
        assert_eq!(
            with(|m| files(m, &["README.md", "readme.md"])),
            Err(ManifestError::CaseConflict {
                path: "readme.md".into(),
                other: "README.md".into()
            })
        );
        assert_eq!(
            with(|m| files(m, &["docs", "docs/a.md"])),
            Err(ManifestError::FileDirectoryConflict("docs".into()))
        );
        assert_eq!(
            with(|m| files(m, &["DOCS", "docs/a.md"])),
            Err(ManifestError::FileDirectoryConflict("DOCS".into()))
        );
        assert_eq!(
            with(|m| files(m, &["docs/a", "docs/a/b.md"])),
            Err(ManifestError::FileDirectoryConflict("docs/a".into()))
        );
        assert_eq!(with(|m| files(m, &["docs/a.md", "docs/b.md", "docsx"])), Ok(()));
        assert_eq!(
            with(|m| m.files[1].sha256 = m.files[1].sha256.to_uppercase()),
            Err(ManifestError::InvalidSha256("README.md".into()))
        );
        assert_eq!(
            with(|m| {
                m.files[1].sha256.pop();
            }),
            Err(ManifestError::InvalidSha256("README.md".into()))
        );
        assert_eq!(
            with(|m| m.files[1].sha256 = "g".repeat(64)),
            Err(ManifestError::InvalidSha256("README.md".into()))
        );
    }

    #[test]
    fn paths_follow_the_path_rules() {
        assert_eq!(
            with(|m| files(m, &["../outside"])),
            Err(ManifestError::InvalidPath {
                path: "../outside".into(),
                reason: PathError::DotSegment
            })
        );
        assert_eq!(
            with(|m| files(m, &["docs\\a.md"])),
            Err(ManifestError::InvalidPath {
                path: "docs\\a.md".into(),
                reason: PathError::Backslash
            })
        );
        assert_eq!(
            with(|m| files(m, &["/abs"])),
            Err(ManifestError::InvalidPath {
                path: "/abs".into(),
                reason: PathError::Absolute
            })
        );
        assert_eq!(
            with(|m| files(m, &["C:x"])),
            Err(ManifestError::InvalidPath {
                path: "C:x".into(),
                reason: PathError::Colon
            })
        );
    }

    #[test]
    fn protected_paths_are_refused() {
        for path in [
            ".env",
            ".ENV",
            "ca.pem",
            "certs/ca.pem",
            "certs",
            "logs/a.log",
            ".update/state.json",
            MANIFEST_FILE,
            SIGNATURE_FILE,
        ] {
            assert_eq!(
                with(|m| files(m, &[path])),
                Err(ManifestError::ProtectedPath(path.into())),
                "{path}"
            );
        }
    }

    #[test]
    fn size_limits() {
        assert_eq!(with(|m| m.files[1].size = MAX_TOTAL_SIZE), Err(ManifestError::TooLarge));
        assert_eq!(with(|m| m.files[1].size = u64::MAX), Err(ManifestError::TooLarge));
        let exactly = |m: &mut UpdateManifest| {
            let rest: u64 = m
                .files
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != 1)
                .map(|(_, f)| f.size)
                .sum();
            m.files[1].size = MAX_TOTAL_SIZE - rest;
        };
        assert_eq!(with(exactly), Ok(()));

        let many = |n: usize| {
            move |m: &mut UpdateManifest| {
                let names: Vec<String> = (0..n - 2).map(|i| format!("docs/f{i:04}.md")).collect();
                files(m, &names.iter().map(String::as_str).collect::<Vec<_>>());
            }
        };
        assert_eq!(with(many(MAX_FILES)), Ok(()));
        assert_eq!(
            with(many(MAX_FILES + 1)),
            Err(ManifestError::TooManyFiles(MAX_FILES + 1))
        );
    }

    #[test]
    fn name_checks() {
        assert!(is_valid_platform(PLATFORM_WINDOWS) && is_valid_platform(PLATFORM_MACOS) && is_valid_platform("linux"));
        assert!(is_valid_platform(std::env::consts::OS));
        assert!(
            !is_valid_platform("Windows")
                && !is_valid_platform("")
                && !is_valid_platform("a_b")
                && !is_valid_platform(&"a".repeat(33))
        );
        assert!(is_valid_app_name(TRADING_APP_NAME) && is_valid_app_name("kunlun-manager-app"));
        assert!(!is_valid_app_name("kunlun trading") && !is_valid_app_name("app=x"));
    }
}
