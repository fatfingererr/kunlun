//! Account resolution for reports.
//!
//! Incoming FIX reports must carry Tag 57 (four-character alphanumeric fund) and Tag 1
//! (seven-digit account). The default [`InlineTagResolver`] reads them directly. A future source
//! without these tags can supply another [`AccountResolver`] without changing the main flow.
//!
//! Resolution failures enter dead-letter immediately without waiting or retrying (reason `missing_57_or_1`).

mod inline;

pub use inline::InlineTagResolver;

use kunlun_common::account_id::FullAccount;

/// Reason an account could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveMiss {
    /// Missing Tag 57.
    FundMissing,
    /// Tag 57 is not four alphanumeric characters.
    FundFormat,
    /// Missing Tag 1.
    AccountMissing,
    /// Tag 1 is not seven digits.
    AccountFormat,
}

impl ResolveMiss {
    /// Dead-letter reason code.
    pub const fn reason_code(self) -> &'static str {
        "missing_57_or_1"
    }

    /// Detailed description for logs.
    pub const fn detail(self) -> &'static str {
        match self {
            ResolveMiss::FundMissing => "tag57.missing",
            ResolveMiss::FundFormat => "tag57.format",
            ResolveMiss::AccountMissing => "tag1.missing",
            ResolveMiss::AccountFormat => "tag1.format",
        }
    }
}

/// Resolve full_account from a FIX report's fund and account fields.
pub trait AccountResolver: Send + Sync {
    /// Implementation name for logs.
    fn name(&self) -> &'static str;

    /// Resolve from one complete `raw_fix` message.
    fn resolve(&self, raw_fix: &[u8]) -> Result<FullAccount, ResolveMiss>;
}
