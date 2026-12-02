//! Service binary path resolution utilities
//!
//! Provides cross-environment binary path resolution, supporting Docker containers and development environments.

use std::path::PathBuf;

/// Resolves the path of a service binary
///
/// Searches in the following order:
/// 1. `/app/bin/{service_name}` (Docker container environment)
/// 2. `bin/{service_name}` (local development environment)
/// 3. `target/release/{service_name}` (Cargo workspace build output)
///
/// # Parameters
/// - `service_name`: Service name (e.g. "kunlun-account")
///
/// # Returns
/// The binary path (PathBuf). The path may not exist; the caller must check it.
///
/// # Platform notes
/// - Windows automatically appends the `.exe` extension
/// - Linux/macOS platforms use no extension
///
/// # Example
/// ```
/// use kunlun_common::utils::get_service_binary_path;
///
/// let path = get_service_binary_path("kunlun-account");
/// if path.exists() {
///     println!("Found binary at: {}", path.display());
/// } else {
///     eprintln!("Binary not found at: {}", path.display());
/// }
/// ```
pub fn get_service_binary_path(service_name: &str) -> PathBuf {
    // Check the Docker container environment first
    let docker_path = PathBuf::from("/app/bin").join(service_name);
    if docker_path.exists() {
        return docker_path;
    }

    // Check the local bin directory (common in development environments)
    let local_bin_path = PathBuf::from("bin").join(service_name);
    if local_bin_path.exists() {
        return local_bin_path;
    }

    // Default to the Cargo workspace's target/release directory
    let path = PathBuf::from("target").join("release").join(service_name);

    // Windows requires the .exe extension
    #[cfg(windows)]
    let path = path.with_extension("exe");

    path
}

/// Checks whether a service binary exists
///
/// # Parameters
/// - `service_name`: Service name
///
/// # Returns
/// - `true`: The binary exists
/// - `false`: The binary does not exist
///
/// # Example
/// ```
/// use kunlun_common::utils::check_service_binary_exists;
///
/// if check_service_binary_exists("kunlun-account") {
///     println!("Binary is ready to run");
/// } else {
///     eprintln!("Binary not found, please build first");
/// }
/// ```
pub fn check_service_binary_exists(service_name: &str) -> bool {
    get_service_binary_path(service_name).exists()
}

/// Returns binary paths for all services and checks whether each exists.
///
/// # Arguments
/// - `service_names`: List of service names.
///
/// # Returns
/// A list of `(service name, path, exists)` tuples.
///
/// # Example
/// ```
/// use kunlun_common::utils::check_multiple_binaries;
///
/// let services = vec!["kunlun-account", "kunlun-gateway"];
/// let results = check_multiple_binaries(&services);
///
/// for (name, path, exists) in results {
///     if exists {
///         println!("✓ {}: {}", name, path.display());
///     } else {
///         println!("✗ {}: {} (not found)", name, path.display());
///     }
/// }
/// ```
pub fn check_multiple_binaries(service_names: &[&str]) -> Vec<(String, PathBuf, bool)> {
    service_names
        .iter()
        .map(|name| {
            let path = get_service_binary_path(name);
            let exists = path.exists();
            (name.to_string(), path, exists)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_get_service_binary_path_target_release() {
        let path = get_service_binary_path("test_service");

        // Without Docker or a local bin directory, use the target/release path.
        #[cfg(not(windows))]
        assert!(path.to_str().unwrap().contains("target/release/test_service"));

        #[cfg(windows)]
        assert!(path.to_str().unwrap().contains("target\\release\\test_service.exe"));
    }

    #[test]
    fn test_check_service_binary_exists_false() {
        // Check a nonexistent service.
        assert!(!check_service_binary_exists("nonexistent_service_xyz_123"));
    }

    #[test]
    fn test_get_service_binary_path_local_bin() {
        let dir = tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        fs::create_dir(&bin_dir).unwrap();

        let service_path = bin_dir.join("test_service");
        fs::write(&service_path, "dummy binary").unwrap();

        // Switch to a temporary directory.
        let original_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();

        let path = get_service_binary_path("test_service");
        assert!(path.exists());
        assert!(path.ends_with("bin/test_service"));

        // Restore the original directory.
        std::env::set_current_dir(original_dir).unwrap();
    }

    #[test]
    fn test_check_multiple_binaries() {
        let services = vec!["service1", "service2"];
        let results = check_multiple_binaries(&services);

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "service1");
        assert_eq!(results[1].0, "service2");
        // Existence depends on the environment; check only the result structure.
    }

    #[test]
    fn test_windows_extension() {
        let path = get_service_binary_path("test_service");

        #[cfg(windows)]
        {
            assert!(path.extension().is_some());
            assert_eq!(path.extension().unwrap(), "exe");
        }

        #[cfg(not(windows))]
        {
            assert!(path.extension().is_none());
        }
    }
}
