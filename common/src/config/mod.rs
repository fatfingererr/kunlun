//! Config file loading conventions and shared parsing helpers.
//!
//! # Conventions
//!
//! - One TOML per service (`gateway.toml`, `dispatch.toml`, `account.toml`, `order.toml`,
//!   `reply.toml`, `system.toml`), deserialized with serde into the service's own struct.
//! - The config directory is set by the `KUNLUN_CONFIG_DIR` environment variable, defaulting
//!   to `./configs/dev` when unset; each service's file lives at
//!   `{config_dir}/{service}/{service}.toml`, and shared data files
//!   (`clients.toml`, `instruments.toml`) live at the `{config_dir}` root.
//! - Shared sections: `[logging]` ([`crate::logging::LoggingConfig`]), `[redundant_channel]`
//!   ([`crate::redundant_channel_config`]), `[markets.*]` ([`crate::market::MarketParams`]),
//!   [`ShutdownConfig`].
//! - Missing fields get defaults via `#[serde(default)]`; for misspelled fields it is
//!   recommended to add `#[serde(deny_unknown_fields)]` on the service struct so typos
//!   fail at startup.
//! - Every config file is read through [`read_config_file`], which expands `${NAME}` and
//!   `${NAME:-default}` references from the process environment and the local `.env`
//!   file (see [`env`]). Binaries call [`init_dotenv`] first thing in `main`.
//!
//! ```no_run
//! use serde::Deserialize;
//! use kunlun_common::config;
//!
//! #[derive(Deserialize)]
//! struct ReplyConfig {
//!     #[serde(default)]
//!     logging: kunlun_common::logging::LoggingConfig,
//! }
//!
//! let path = config::service_config_path("reply");
//! let cfg: ReplyConfig = config::load_toml(&path).unwrap();
//! ```

mod addr_list;
pub mod env;
mod ip_list;

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use ip_list::{deserialize_ip_csv, parse_ip_list};

pub use addr_list::parse_addr_list;

pub use env::{
    dotenv_status, env_var, expand_env, expand_env_with, init_dotenv, DotenvStatus, EnvError, DEFAULT_ENV_FILE,
    ENV_FILE_VAR,
};

/// Environment variable name for the config directory.
pub const CONFIG_DIR_ENV: &str = "KUNLUN_CONFIG_DIR";
/// Config directory used when the environment variable is not set.
pub const DEFAULT_CONFIG_DIR: &str = "./configs/dev";

/// Config loading error.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// File read failed
    #[error("failed to read config file {path}: {source}")]
    Io {
        /// File path
        path: PathBuf,
        /// Reason
        source: std::io::Error,
    },
    /// TOML parse failed
    #[error("failed to parse config file {path}: {source}")]
    Parse {
        /// File path
        path: PathBuf,
        /// Reason
        source: Box<toml::de::Error>,
    },
    /// Invalid config value
    #[error("invalid config value: {0}")]
    Invalid(String),
    /// `${...}` expansion failed (missing variables or a malformed reference)
    #[error(transparent)]
    Env(#[from] EnvError),
}

impl From<ConfigError> for crate::error::KunlunError {
    fn from(e: ConfigError) -> Self {
        match e {
            ConfigError::Env(EnvError::Missing { .. }) => crate::error::KunlunError::MissingEnvVar(e.to_string()),
            other => crate::error::KunlunError::Config(other.to_string()),
        }
    }
}

/// Config directory: `KUNLUN_CONFIG_DIR`, or [`DEFAULT_CONFIG_DIR`] when unset.
pub fn config_dir() -> PathBuf {
    std::env::var_os(CONFIG_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_DIR))
}

/// Service config file path: `{config_dir}/{service}/{service}.toml`.
pub fn service_config_path(service: &str) -> PathBuf {
    config_dir().join(service).join(format!("{service}.toml"))
}

/// Shared data file path: `{config_dir}/{file}` (e.g. `clients.toml`, `instruments.toml`).
pub fn shared_path(file: &str) -> PathBuf {
    config_dir().join(file)
}

/// Read a config file and expand its `${NAME}` / `${NAME:-default}` references.
///
/// Every config file in the workspace is read through this function, so the same
/// variables work in service configs, `routes.toml`, `clients.toml` and `instruments.toml`.
/// Missing required variables are reported together, naming the file.
pub fn read_config_file(path: impl AsRef<Path>) -> Result<String, ConfigError> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(expand_env(&text, &env::display_path(path))?)
}

/// Read a config file (with `${...}` expansion) and deserialize it as TOML.
pub fn load_toml<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T, ConfigError> {
    let path = path.as_ref();
    let text = read_config_file(path)?;
    parse_toml(&text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}

/// Read a TOML file; returns `T::default()` when the file does not exist.
pub fn load_toml_or_default<T: DeserializeOwned + Default>(path: impl AsRef<Path>) -> Result<T, ConfigError> {
    let path = path.as_ref();
    if !path.exists() {
        return Ok(T::default());
    }
    load_toml(path)
}

/// Deserialize a TOML string.
pub fn parse_toml<T: DeserializeOwned>(text: &str) -> Result<T, toml::de::Error> {
    toml::from_str(text)
}

/// Shared config for the shutdown flow (`[shutdown]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShutdownConfig {
    /// Upper bound (in milliseconds) for waiting on critical tasks after a shutdown signal
    pub grace_ms: u64,
    /// Drain wait (in milliseconds) after intake stops and before shutdown begins
    pub drain_ms: u64,
}

impl Default for ShutdownConfig {
    fn default() -> Self {
        Self {
            grace_ms: 5_000,
            drain_ms: 500,
        }
    }
}

impl ShutdownConfig {
    /// Wait bound.
    pub fn grace(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.grace_ms)
    }

    /// Drain wait.
    pub fn drain(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.drain_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Sample {
        name: String,
        #[serde(default)]
        shutdown: ShutdownConfig,
    }

    #[test]
    fn load_and_default() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.toml");
        std::fs::write(&p, "name = \"x\"\n[shutdown]\ngrace_ms = 100\n").unwrap();
        let s: Sample = load_toml(&p).unwrap();
        assert_eq!(s.name, "x");
        assert_eq!(s.shutdown.grace_ms, 100);
        assert_eq!(s.shutdown.drain_ms, 500);

        let missing: ShutdownConfig = load_toml_or_default(dir.path().join("none.toml")).unwrap();
        assert_eq!(missing, ShutdownConfig::default());
        assert!(matches!(
            load_toml::<Sample>(dir.path().join("none.toml")),
            Err(ConfigError::Io { .. })
        ));

        std::fs::write(&p, "name = ").unwrap();
        let err = load_toml::<Sample>(&p).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
        let k: crate::error::KunlunError = err.into();
        assert_eq!(k.code(), 9100);
    }

    #[test]
    fn config_files_expand_env_references() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.toml");
        std::fs::write(
            &p,
            "name = \"${KUNLUN_CONFIG_TEST_UNSET_NAME:-fallback}\"
[shutdown]
grace_ms = 7
",
        )
        .unwrap();
        let s: Sample = load_toml(&p).unwrap();
        assert_eq!(s.name, "fallback");

        std::fs::write(
            &p,
            "name = \"${KUNLUN_CONFIG_TEST_UNSET_A}${KUNLUN_CONFIG_TEST_UNSET_B}\"
",
        )
        .unwrap();
        let err = load_toml::<Sample>(&p).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("missing environment variables: KUNLUN_CONFIG_TEST_UNSET_A, KUNLUN_CONFIG_TEST_UNSET_B"),
            "{msg}"
        );
        assert!(msg.contains("s.toml"), "{msg}");
        let k: crate::error::KunlunError = err.into();
        assert_eq!(k.code(), 9101);

        assert!(matches!(
            read_config_file(dir.path().join("none.toml")),
            Err(ConfigError::Io { .. })
        ));
    }

    #[test]
    fn paths_follow_convention() {
        let p = service_config_path("reply");
        assert!(p.ends_with("reply/reply.toml") || p.ends_with("reply\\reply.toml"));
        assert!(shared_path("clients.toml").ends_with("clients.toml"));
    }
}
