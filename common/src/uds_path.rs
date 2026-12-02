//! Same-machine UDS socket path rules (optional; same-machine connections use loopback TCP by default).
//!
//! The socket directory can be set via config (`socket_dir`) or the environment variable
//! `KUNLUN_SOCKET_DIR`, defaulting to `/run/kunlun/`; file names are always
//! `kunlun_{purpose}.sock`. Both ends (e.g. dispatch and account) must use the same directory.

use std::path::{Path, PathBuf};

/// Default socket directory.
pub const DEFAULT_SOCKET_DIR: &str = "/run/kunlun";
/// Environment variable that overrides the socket directory.
pub const SOCKET_DIR_ENV: &str = "KUNLUN_SOCKET_DIR";

/// Resolve the socket directory in the order "config value -> environment variable -> default".
pub fn socket_dir(configured: Option<&str>) -> PathBuf {
    if let Some(dir) = configured.filter(|d| !d.trim().is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os(SOCKET_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET_DIR))
}

/// Build `{dir}/kunlun_{name}.sock`.
pub fn socket_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("kunlun_{name}.sock"))
}

/// The K4 socket for dispatch <-> account.
pub fn account_link_socket(dir: &Path) -> PathBuf {
    socket_path(dir, "account_link")
}

/// The K6b socket for reply -> dispatch.
pub fn reply_ingress_socket(dir: &Path) -> PathBuf {
    socket_path(dir, "dispatch_reply")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_dir_wins() {
        assert_eq!(socket_dir(Some("/tmp/k")), PathBuf::from("/tmp/k"));
        let fallback = socket_dir(Some("  "));
        assert!(fallback == Path::new(DEFAULT_SOCKET_DIR) || std::env::var_os(SOCKET_DIR_ENV).is_some());
    }

    #[test]
    fn file_names_use_kunlun_prefix() {
        let dir = Path::new("/run/kunlun");
        assert!(account_link_socket(dir).ends_with("kunlun_account_link.sock"));
        assert!(reply_ingress_socket(dir).ends_with("kunlun_dispatch_reply.sock"));
        assert!(socket_path(dir, "x").ends_with("kunlun_x.sock"));
    }
}
