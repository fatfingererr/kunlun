//! Risk control rejection reasons and pass/fail events.

use super::kinds::Change;
use crate::risk_management::types::AccountKey;

/// Structured risk control rejection reason.
///
/// `Display` produces `"{code}: {message}"`, or just `code` when `message` is empty.
/// Downstream consumers can read the fields separately without parsing the string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectReason {
    /// Error code label, such as `quota_exceeded`.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

impl RejectReason {
    /// Constructs a rejection reason.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RejectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            write!(f, "{}", self.code)
        } else {
            write!(f, "{}: {}", self.code, self.message)
        }
    }
}

/// Risk control failure event.
#[derive(Debug, Clone)]
pub struct RMFailedEvent {
    /// Account.
    pub account: AccountKey,
    /// Rejected change.
    pub change: Change,
    /// Reason.
    pub reason: RejectReason,
}

/// Risk control approval event.
#[derive(Debug, Clone)]
pub struct RMPassedEvent {
    /// Account.
    pub account: AccountKey,
    /// Approved change.
    pub change: Change,
}
