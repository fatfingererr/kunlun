//! Service errors and process exit codes.
//!
//! | Exit code | Category |
//! |---|---|
//! | 0 | Normal shutdown |
//! | 2 | Configuration or CLI error |
//! | 3 | File I/O error |
//! | 4 | Listener failed to start or exited unexpectedly |
//! | 5 | Other runtime error |

use thiserror::Error;

/// Position service error.
#[derive(Debug, Error)]
pub enum PositionError {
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
}

impl PositionError {
    /// Corresponding process exit code.
    pub const fn exit_code(&self) -> i32 {
        match self {
            PositionError::Config(_) => 2,
            PositionError::Io(_) => 3,
            PositionError::Listener(_) => 4,
            PositionError::Runtime(_) => 5,
        }
    }
}

impl From<kunlun_common::config::ConfigError> for PositionError {
    fn from(e: kunlun_common::config::ConfigError) -> Self {
        PositionError::Config(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_distinct() {
        let codes = [
            PositionError::Config("x".into()).exit_code(),
            PositionError::Io(std::io::Error::other("x")).exit_code(),
            PositionError::Listener("x".into()).exit_code(),
            PositionError::Runtime("x".into()).exit_code(),
        ];
        assert_eq!(codes, [2, 3, 4, 5]);
    }

    #[test]
    fn config_errors_map_to_exit_code_2() {
        let e: PositionError = kunlun_common::config::ConfigError::Invalid("bad".into()).into();
        assert_eq!(e.exit_code(), 2);
        assert!(e.to_string().contains("bad"));
    }
}
