//! Paths inside an installation directory: the rules for manifest paths and the protected paths an
//! update never touches.
//!
//! # Manifest paths
//!
//! [`validate_manifest_path`] accepts a path relative to the package directory:
//!
//! - segments separated by `/` only; no leading or trailing `/`, no empty segment, no `.` or `..`
//!   segment;
//! - only ASCII letters, digits, `.`, `_` and `-` in a segment, which leaves out `\`, `:` (drive
//!   letters, NTFS alternate data streams), `~` (8.3 short names), spaces, control characters and
//!   every non-ASCII character (no case-folding or Unicode-normalization surprises on Windows and
//!   macOS);
//! - no segment ending in `.` (Windows drops trailing dots, so `.env.` would open `.env`) and no
//!   Windows device name (`CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`, `LPT0`–`LPT9`, with or
//!   without an extension, in any letter case).
//!
//! # Protected paths
//!
//! [`is_protected_path`] is the one predicate the packer, kunlun-system and the App's apply step
//! share. These paths belong to the user or to the update machinery and are never listed in a
//! manifest, replaced, moved to a backup or deleted:
//!
//! | Path | Why |
//! |---|---|
//! | `.env` | The user's settings; merged by the apply step, never replaced |
//! | `ca.pem` | CA certificate of a connection package; a CA must not be rotated through the channel it protects |
//! | `certs/**/*.pem`, and `certs` itself | Certificates the user placed there (`certs/README.md` belongs to the package) |
//! | `logs`, `logs/**` | The App's logs |
//! | `.update`, `.update/**` | Staging, backups and state of the update itself |
//! | `update-manifest.json`, `update-manifest.json.minisig` | Describe a version directory; never part of its own file list |
//!
//! The comparison ignores ASCII and Unicode letter case (Windows and macOS file systems are
//! case-insensitive), accepts `\` as a separator, resolves `.` and `..` segments, and ignores
//! trailing dots and spaces of a segment the way Windows does. A path that leaves the
//! directory, names the directory itself, or contains `:` or `~` (which could alias a protected
//! file through an alternate data stream or a short name) counts as protected.

use std::path::{Path, PathBuf};

/// The user's settings file next to the executable.
pub const ENV_FILE: &str = ".env";
/// CA certificate of a connection package, next to the executable.
pub const CA_FILE: &str = "ca.pem";
/// Directory for certificates the user adds (`*.pem` inside it are protected).
pub const CERTS_DIR: &str = "certs";
/// The App's log directory.
pub const LOGS_DIR: &str = "logs";
/// The update's working directory inside the installation directory (staging, backups, state).
pub const UPDATE_DIR: &str = ".update";

/// Windows device names, matched against the part of a segment before its first `.`.
const WINDOWS_DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt0",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why a manifest path was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// The path is empty.
    #[error("empty path")]
    Empty,
    /// The path starts with `/`.
    #[error("absolute path")]
    Absolute,
    /// The path contains `\`.
    #[error("backslash (use / as the separator)")]
    Backslash,
    /// The path contains `:` (drive letter or alternate data stream).
    #[error("colon (drive letter or stream name)")]
    Colon,
    /// Two separators in a row, or a trailing `/`.
    #[error("empty segment")]
    EmptySegment,
    /// A `.` or `..` segment.
    #[error("dot segment")]
    DotSegment,
    /// A character other than ASCII letters, digits, `.`, `_`, `-` and the separator `/`.
    #[error("character outside A-Z a-z 0-9 . _ -")]
    Character,
    /// A segment ending in `.`.
    #[error("segment ends with a dot")]
    TrailingDot,
    /// A Windows device name such as `NUL` or `com1.txt`.
    #[error("Windows device name")]
    DeviceName,
}

/// Check one manifest path against the rules in the module documentation.
pub fn validate_manifest_path(path: &str) -> Result<(), PathError> {
    if path.is_empty() {
        return Err(PathError::Empty);
    }
    if path.starts_with('/') {
        return Err(PathError::Absolute);
    }
    if path.contains('\\') {
        return Err(PathError::Backslash);
    }
    if path.contains(':') {
        return Err(PathError::Colon);
    }
    for segment in path.split('/') {
        validate_segment(segment)?;
    }
    Ok(())
}

fn validate_segment(segment: &str) -> Result<(), PathError> {
    if segment.is_empty() {
        return Err(PathError::EmptySegment);
    }
    if segment == "." || segment == ".." {
        return Err(PathError::DotSegment);
    }
    if !segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(PathError::Character);
    }
    if segment.ends_with('.') {
        return Err(PathError::TrailingDot);
    }
    let stem = segment.split('.').next().unwrap_or(segment);
    if WINDOWS_DEVICE_NAMES.iter().any(|name| stem.eq_ignore_ascii_case(name)) {
        return Err(PathError::DeviceName);
    }
    Ok(())
}

/// `dir` joined with the manifest path `path` segment by segment, with the platform's separator.
/// Meant for paths that passed [`validate_manifest_path`]; it does not check them again.
pub fn join_manifest_path(dir: &Path, path: &str) -> PathBuf {
    let mut joined = dir.to_path_buf();
    joined.extend(path.split('/'));
    joined
}

/// Whether `path`, relative to the installation (or version) directory, is protected: an update
/// never lists, replaces, moves or deletes it. See the module documentation for the list and the
/// comparison rules.
pub fn is_protected_path(path: &str) -> bool {
    let mut segments: Vec<String> = Vec::new();
    for raw in path.split(['/', '\\']) {
        match raw {
            "" | "." => continue,
            ".." => {
                if segments.pop().is_none() {
                    return true;
                }
                continue;
            }
            _ => {}
        }
        if raw.contains([':', '~']) {
            return true;
        }
        let segment = raw.trim_end_matches(['.', ' ']).to_lowercase();
        if segment.is_empty() {
            // Only dots and spaces: Windows resolves it to the parent directory.
            return true;
        }
        segments.push(segment);
    }
    let Some(first) = segments.first() else {
        return true;
    };
    if first == LOGS_DIR || first == UPDATE_DIR {
        return true;
    }
    if segments.len() == 1 {
        return [
            ENV_FILE,
            CA_FILE,
            CERTS_DIR,
            super::MANIFEST_FILE,
            super::SIGNATURE_FILE,
        ]
        .contains(&first.as_str());
    }
    first == CERTS_DIR && segments.last().is_some_and(|last| last.ends_with(".pem"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_paths_are_valid() {
        for path in [
            "kunlun-trading-app.exe",
            "kunlun-trading-app",
            "kunlun-cli.exe",
            ".env.example",
            "README.md",
            "LICENSE",
            "SHA256SUMS",
            "certs/README.md",
            "docs/error-codes.md",
            "docs/protocols/client-v1.md",
            "docs/protocols/fix-dialect.md",
            "licenses/OFL.txt",
            "a_b-c.d",
            "con_notes.md",
            "nullable.txt",
            "comx.txt",
        ] {
            assert_eq!(validate_manifest_path(path), Ok(()), "{path}");
        }
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        for (path, err) in [
            ("", PathError::Empty),
            ("/etc/passwd", PathError::Absolute),
            ("/", PathError::Absolute),
            ("docs\\a.md", PathError::Backslash),
            ("..\\x", PathError::Backslash),
            ("C:/Windows/x.exe", PathError::Colon),
            ("C:x", PathError::Colon),
            ("ca.pem::$DATA", PathError::Colon),
            ("README.md:stream", PathError::Colon),
            ("docs//a.md", PathError::EmptySegment),
            ("docs/", PathError::EmptySegment),
            ("./README.md", PathError::DotSegment),
            ("docs/./a.md", PathError::DotSegment),
            ("../x", PathError::DotSegment),
            ("docs/../.env", PathError::DotSegment),
            ("..", PathError::DotSegment),
            ("ENV~1", PathError::Character),
            ("my file.txt", PathError::Character),
            ("a*b", PathError::Character),
            ("a?b", PathError::Character),
            ("a\u{0}b", PathError::Character),
            ("a\nb", PathError::Character),
            ("café.md", PathError::Character),
            ("\u{FF0E}env", PathError::Character),
            ("a+b", PathError::Character),
            (".env.", PathError::TrailingDot),
            ("README.md.", PathError::TrailingDot),
            ("docs./a.md", PathError::TrailingDot),
            ("NUL", PathError::DeviceName),
            ("nul.txt", PathError::DeviceName),
            ("docs/Com1.md", PathError::DeviceName),
            ("lpt9", PathError::DeviceName),
            ("aux.tar.gz", PathError::DeviceName),
            ("CON", PathError::DeviceName),
            ("prn.x", PathError::DeviceName),
        ] {
            assert_eq!(validate_manifest_path(path), Err(err), "{path:?}");
        }
    }

    #[test]
    fn protected_paths() {
        for path in [
            ".env",
            ".ENV",
            ".Env",
            "ca.pem",
            "CA.PEM",
            "certs",
            "CERTS",
            "certs/ca.pem",
            "certs/Server.PEM",
            "certs/sub/x.pem",
            "Certs\\ca.pem",
            "logs",
            "logs/kunlun-trading-app.log",
            "LOGS/x",
            "logs/sub/deep.txt",
            ".update",
            ".update/state.json",
            ".UPDATE/staging-0.0.2/kunlun-trading-app.exe",
            "update-manifest.json",
            "Update-Manifest.JSON",
            "update-manifest.json.minisig",
            // Aliases Windows resolves to a protected file.
            ".env.",
            ".env ",
            ".env. .",
            "ca.pem.",
            "docs/../.env",
            "docs\\..\\.env",
            "./.env",
            "certs/./ca.pem",
            "logs/../logs/x",
            // Alternate data streams and 8.3 short names.
            "ca.pem::$DATA",
            ".env:x",
            "ENV~1",
            "docs/README~1.MD",
            // The directory itself, or outside it.
            "",
            ".",
            "/",
            "..",
            "../x",
            "docs/../../x",
            "...",
            "docs/ . ",
        ] {
            assert!(is_protected_path(path), "{path:?} must be protected");
        }
    }

    #[test]
    fn package_files_are_not_protected() {
        for path in [
            "kunlun-trading-app.exe",
            ".env.example",
            "env",
            ".envrc",
            "README.md",
            "certs/README.md",
            "certs/ca.pem.txt",
            "docs/ca.pem",
            "docs/.env",
            "docs/logs/x.md",
            "docs/.update",
            "logsx/a",
            "SHA256SUMS",
            "update-manifest.json.bak",
            "docs/update-manifest.json",
            "licenses/OFL.txt",
        ] {
            assert!(!is_protected_path(path), "{path:?} must not be protected");
        }
    }

    #[test]
    fn manifest_paths_join_with_native_separators() {
        let dir = Path::new("base");
        assert_eq!(
            join_manifest_path(dir, "docs/protocols/client-v1.md"),
            dir.join("docs").join("protocols").join("client-v1.md")
        );
        assert_eq!(join_manifest_path(dir, "README.md"), dir.join("README.md"));
    }

    #[test]
    fn every_manifest_path_rule_keeps_protected_aliases_out() {
        // Every alias the predicate folds is already refused by the manifest path rules, so a
        // valid manifest path is protected only under its own spelling.
        for alias in [
            ".env.",
            ".env ",
            "docs/../.env",
            "ca.pem::$DATA",
            "ENV~1",
            "certs\\ca.pem",
            "./ca.pem",
        ] {
            assert!(validate_manifest_path(alias).is_err(), "{alias:?}");
        }
    }
}
