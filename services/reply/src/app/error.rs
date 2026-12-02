//! Service errors and process exit codes.
//!
//! | Exit code | Category |
//! |---|---|
//! | 0 | Normal shutdown |
//! | 2 | Configuration or CLI error |
//! | 3 | File I/O error |
//! | 4 | K6a listener failed to start or exited unexpectedly |
//! | 5 | Other runtime error |

use thiserror::Error;

/// Reply service error.
#[derive(Debug, Error)]
pub enum ReplyError {
    /// Configuration or CLI error.
    #[error("configuration error: {0}")]
    Config(String),
    /// File I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// K6a listener failed to start or exited unexpectedly.
    #[error("intake listener failed: {0}")]
    Listener(String),
    /// Other runtime error.
    #[error("runtime error: {0}")]
    Runtime(String),
}

impl ReplyError {
    /// Corresponding process exit code.
    pub const fn exit_code(&self) -> i32 {
        match self {
            ReplyError::Config(_) => 2,
            ReplyError::Io(_) => 3,
            ReplyError::Listener(_) => 4,
            ReplyError::Runtime(_) => 5,
        }
    }
}

impl From<kunlun_common::config::ConfigError> for ReplyError {
    fn from(e: kunlun_common::config::ConfigError) -> Self {
        ReplyError::Config(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_distinct() {
        let codes = [
            ReplyError::Config("x".into()).exit_code(),
            ReplyError::Io(std::io::Error::other("x")).exit_code(),
            ReplyError::Listener("x".into()).exit_code(),
            ReplyError::Runtime("x".into()).exit_code(),
        ];
        assert_eq!(codes, [2, 3, 4, 5]);
    }
}
