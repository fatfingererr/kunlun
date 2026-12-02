//! Service errors and process exit codes.
//!
//! | Exit code | Category |
//! |---|---|
//! | 0 | Normal shutdown |
//! | 2 | Configuration or CLI error |
//! | 3 | ID-range distribution log could not open or recover |
//! | 4 | Inbound listener failed to start or exited unexpectedly |
//! | 5 | Other runtime error |

use thiserror::Error;

use crate::range_allocator::AllocatorError;

/// System service error.
#[derive(Debug, Error)]
pub enum SystemError {
    /// Configuration or CLI error.
    #[error("configuration error: {0}")]
    Config(String),
    /// ID-range distribution log failed to open or recover.
    #[error("ID-range allocator initialization failed: {0}")]
    Allocator(#[from] AllocatorError),
    /// Inbound listener failed to start or exited unexpectedly.
    #[error("listener failed: {0}")]
    Listener(String),
    /// Other runtime error.
    #[error("runtime error: {0}")]
    Runtime(String),
}

impl SystemError {
    /// Corresponding process exit code.
    pub const fn exit_code(&self) -> i32 {
        match self {
            SystemError::Config(_) => 2,
            SystemError::Allocator(_) => 3,
            SystemError::Listener(_) => 4,
            SystemError::Runtime(_) => 5,
        }
    }
}

impl From<kunlun_common::config::ConfigError> for SystemError {
    fn from(e: kunlun_common::config::ConfigError) -> Self {
        SystemError::Config(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes() {
        assert_eq!(SystemError::Config("x".into()).exit_code(), 2);
        assert_eq!(SystemError::Listener("x".into()).exit_code(), 4);
        assert_eq!(SystemError::Runtime("x".into()).exit_code(), 5);
        let e = AllocatorError::Exhausted {
            kind: "order_id",
            next: 2,
            end: 1,
        };
        assert_eq!(SystemError::from(e).exit_code(), 3);
    }
}
