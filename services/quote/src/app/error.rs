//! Service errors and process exit codes.
//!
//! | Exit code | Category |
//! |---|---|
//! | 0 | Normal shutdown |
//! | 2 | Configuration or CLI error |
//! | 3 | File I/O error |
//! | 4 | Listener failed to start or exited unexpectedly |
//! | 5 | Other runtime error |
//! | 6 | Store (database) error |

use thiserror::Error;

/// Quote service error.
#[derive(Debug, Error)]
pub enum QuoteError {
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
    /// Store (database) error.
    #[error("database error: {0}")]
    Db(String),
}

impl QuoteError {
    /// Corresponding process exit code.
    pub const fn exit_code(&self) -> i32 {
        match self {
            QuoteError::Config(_) => 2,
            QuoteError::Io(_) => 3,
            QuoteError::Listener(_) => 4,
            QuoteError::Runtime(_) => 5,
            QuoteError::Db(_) => 6,
        }
    }
}

impl From<kunlun_common::config::ConfigError> for QuoteError {
    fn from(e: kunlun_common::config::ConfigError) -> Self {
        QuoteError::Config(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_distinct() {
        let codes = [
            QuoteError::Config("x".into()).exit_code(),
            QuoteError::Io(std::io::Error::other("x")).exit_code(),
            QuoteError::Listener("x".into()).exit_code(),
            QuoteError::Runtime("x".into()).exit_code(),
            QuoteError::Db("x".into()).exit_code(),
        ];
        assert_eq!(codes, [2, 3, 4, 5, 6]);
    }

    #[test]
    fn config_errors_map_to_exit_code_2() {
        let e: QuoteError = kunlun_common::config::ConfigError::Invalid("bad".into()).into();
        assert_eq!(e.exit_code(), 2);
        assert!(e.to_string().contains("bad"));
    }
}
