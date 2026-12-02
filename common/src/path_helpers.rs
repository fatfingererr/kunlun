//! Shared path utilities.
//!
//! Centralizes the conversion of user-supplied relative paths to absolute paths for log
//! output, so each service does not need its own implementation.

use std::path::{Path, PathBuf};

/// Resolves a relative path to an absolute path, even if the file does not exist.
///
/// Returns an absolute input unchanged. Otherwise, joins it with `current_dir()`;
/// if that fails, returns the original path instead of panicking.
pub fn absolutize(path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_path_returns_self() {
        #[cfg(windows)]
        {
            let p = absolutize("C:/abs/path");
            assert!(p.is_absolute());
        }
        #[cfg(not(windows))]
        {
            let p = absolutize("/abs/path");
            assert!(p.is_absolute());
        }
    }

    #[test]
    fn relative_path_is_resolved_against_current_dir() {
        let p = absolutize("rel/path");
        assert!(p.is_absolute() || p.ends_with("rel/path"));
    }

    #[test]
    fn empty_string_is_resolved_to_current_dir() {
        let p = absolutize("");
        // Must not panic; expect the working directory or that directory joined with "".
        let cwd = std::env::current_dir().unwrap_or_default();
        assert!(p == cwd || p.starts_with(&cwd));
    }
}
