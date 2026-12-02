//! Service errors and process exit codes.
//!
//! | Exit code | Category |
//! |---|---|
//! | 0 | Normal shutdown |
//! | 2 | Configuration or CLI error |
//! | 3 | File I/O error |
//! | 4 | Listener failed to start or exited unexpectedly |
//! | 5 | Other runtime error |
//! | 6 | Database error: a migration failed, the applied schema does not match the embedded migrations, or `db-check` could not connect |
//!
//! An unreachable database is not an error: the service keeps running in degraded mode and
//! reconnects in the background.

use thiserror::Error;

/// Data service error.
#[derive(Debug, Error)]
pub enum DataError {
    /// Configuration or CLI error.
    #[error("configuration error: {0}")]
    Config(String),
    /// File I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Listener failed to start or exited unexpectedly.
    #[error("listener failed: {0}")]
    Listener(String),
    /// Other runtime error.
    #[error("runtime error: {0}")]
    Runtime(String),
    /// Migration failure or schema mismatch.
    #[error("database error: {0}")]
    Database(String),
}

impl DataError {
    /// Corresponding process exit code.
    pub const fn exit_code(&self) -> i32 {
        match self {
            DataError::Config(_) => 2,
            DataError::Io(_) => 3,
            DataError::Listener(_) => 4,
            DataError::Runtime(_) => 5,
            DataError::Database(_) => 6,
        }
    }
}

impl From<kunlun_common::config::ConfigError> for DataError {
    fn from(e: kunlun_common::config::ConfigError) -> Self {
        DataError::Config(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_distinct() {
        let codes = [
            DataError::Config("x".into()).exit_code(),
            DataError::Io(std::io::Error::other("x")).exit_code(),
            DataError::Listener("x".into()).exit_code(),
            DataError::Runtime("x".into()).exit_code(),
            DataError::Database("x".into()).exit_code(),
        ];
        assert_eq!(codes, [2, 3, 4, 5, 6]);
    }

    #[test]
    fn config_errors_map_to_exit_code_2() {
        let e: DataError = kunlun_common::config::ConfigError::Invalid("bad".into()).into();
        assert_eq!(e.exit_code(), 2);
        assert!(e.to_string().contains("bad"));
    }
}
