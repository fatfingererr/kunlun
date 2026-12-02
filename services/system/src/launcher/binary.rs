//! Resolve child-service binary paths.
//!
//! A configured value containing a path separator is used directly. Otherwise search the
//! following directories for `{name}{EXE_SUFFIX}` (`.exe` on Windows):
//!
//! 1. `{cwd}/bin`
//! 2. Directory containing the system executable.
//! 3. `{cwd}/target/release`
//! 4. `{cwd}/target/debug`

use std::path::{Path, PathBuf};

/// Default search directories in priority order.
pub fn search_dirs() -> Vec<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut dirs = vec![cwd.join("bin")];
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        dirs.push(exe_dir);
    }
    dirs.push(cwd.join("target").join("release"));
    dirs.push(cwd.join("target").join("debug"));
    dirs
}

/// Search specified directories in order for the binary; return `None` if absent.
pub fn resolve_in(binary: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let as_path = Path::new(binary);
    if binary.contains('/') || binary.contains('\\') || as_path.is_absolute() {
        return as_path.is_file().then(|| as_path.to_path_buf());
    }
    let file = format!("{binary}{}", std::env::consts::EXE_SUFFIX);
    dirs.iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

/// Search default directories for the binary.
pub fn resolve(binary: &str) -> Option<PathBuf> {
    resolve_in(binary, &search_dirs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&p, b"").unwrap();
        p
    }

    #[test]
    fn search_order_is_respected() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let exe_dir = root.path().join("exe");
        let release = root.path().join("target").join("release");
        let debug = root.path().join("target").join("debug");
        let dirs = vec![bin.clone(), exe_dir.clone(), release.clone(), debug.clone()];

        assert_eq!(resolve_in("kunlun-account", &dirs), None);
        let d = touch(&debug, "kunlun-account");
        assert_eq!(resolve_in("kunlun-account", &dirs), Some(d));
        let r = touch(&release, "kunlun-account");
        assert_eq!(resolve_in("kunlun-account", &dirs), Some(r));
        let e = touch(&exe_dir, "kunlun-account");
        assert_eq!(resolve_in("kunlun-account", &dirs), Some(e));
        let b = touch(&bin, "kunlun-account");
        assert_eq!(resolve_in("kunlun-account", &dirs), Some(b));
        // Other binaries are unaffected.
        assert_eq!(resolve_in("kunlun-reply", &dirs), None);
    }

    #[test]
    fn explicit_path_is_used_as_is() {
        let root = tempfile::tempdir().unwrap();
        let p = touch(root.path(), "custom");
        let s = p.to_string_lossy().to_string();
        assert_eq!(resolve_in(&s, &[]), Some(p));
        assert_eq!(resolve_in(&root.path().join("missing").to_string_lossy(), &[]), None);
    }

    #[test]
    fn default_dirs_include_exe_dir_and_targets() {
        let dirs = search_dirs();
        assert!(dirs.len() >= 3);
        assert!(dirs[0].ends_with("bin"));
        assert!(dirs.last().unwrap().ends_with(Path::new("target").join("debug")));
    }
}
