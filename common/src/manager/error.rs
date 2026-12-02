//! Error codes of the manager protocol and the error JSON of a failed request.
//!
//! A failed request is answered with `status` = the error code in the frame header
//! (`0xB0`, `0x82`) and this JSON:
//!
//! ```json
//! { "error": {
//!     "code": 6100, "slug": "store_unavailable", "retriable": true,
//!     "reason": "data_unavailable",
//!     "retry_after_ms": 1000,
//!     "request_id": "6f1c…",
//!     "in_doubt": null,
//!     "since_us": 1762308000000000,
//!     "message": "Data service is unavailable; the request was not applied"
//! } }
//! ```
//!
//! Every field is always present (`null` when it does not apply). `slug` and `retriable` come
//! from the error catalog ([`crate::error_catalog`]); a client retries only codes the catalog
//! marks retriable, with the same `request_id`. A failure may carry any catalog code, not only
//! the [`ManagerErrorCode`]s: for example 2205 `not_logged_in`, 4004 `unsupported_message`,
//! 4005 `invalid_field` or 9000 `internal_error`.
//!
//! # `store_unavailable` (E6100)
//!
//! | `reason` | Meaning | `in_doubt` |
//! |---|---|---|
//! | `data_unavailable` | K28 is not connected or the data service is down; the request was not sent | `null` |
//! | `data_starting` | The data service answers but its system store is not ready yet (`open` answered `not_ready`) | `null` |
//! | `in_doubt` | A write set (this request's or another one's) awaits confirmation | `{"txn_uid", "write_set_uid"}` when it is this request's, else `null` |
//! | `degraded` | kunlun-system could not load its complete state | `null` |
//!
//! `retry_after_ms` is the shortest wait the server suggests before the retry; `since_us` is when
//! the store entered the mode.
//!
//! A repeated `request_id` is not an error: the server answers with the original result and
//! sets `replayed: true` (see [`super::Reply`]).

use serde::{Deserialize, Serialize};

use crate::error_catalog::{is_retriable, lookup};

/// The error codes the manager protocol and the system store add to the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ManagerErrorCode {
    /// The user's role or fund assignments do not allow the operation (E2300).
    PermissionDenied,
    /// The password does not meet the password policy (E2301).
    PasswordPolicy,
    /// The user must change the password before any other operation (E2302).
    PasswordChangeRequired,
    /// The fund code is not four uppercase letters or digits (E4100).
    FundCodeInvalid,
    /// The fund code already exists (E4101).
    FundExists,
    /// The username already exists (E4102).
    UserExists,
    /// The record's version is not the one the request was based on (E4103).
    StaleVersion,
    /// The publication drops more accounts than allowed and needs a confirmation (E4104).
    PublishConfirmationRequired,
    /// An inventory level breaks the market's rules (E4105): lower above upper, below zero where
    /// the market allows no short positions, or a percentage of a symbol without a baseline
    /// position.
    RiskInvalidLevel,
    /// A task write does not fit the state (E4106): a deadline before today, an account outside
    /// the fund or not active, a market not open for tasks, an A-share quantity goal that is not
    /// a whole number of lots, an overlap with another unfinished task of the symbol, too many
    /// open tasks; the `reason` names which ([`crate::task::TaskInvalidReason`]).
    TaskInvalid,
    /// The bank's free balance does not cover the request (E5100).
    InsufficientBankBalance,
    /// The transfer is no longer pending (E5101).
    TransferNotCancellable,
    /// A recall took effect partly or not at all (E5102); a notification code.
    RecallExceedsAvailable,
    /// A trading limit amount is above the account's baseline cash in that currency (E5103).
    RiskLimitAboveCash,
    /// The task was removed and takes no further changes (E5104).
    TaskRemoved,
    /// The system store cannot take the write (E6100); retriable.
    StoreUnavailable,
    /// The fund has no free seven-digit account number (E6101).
    AccountSeqExhausted,
    /// The position service query failed or timed out (E6102); retriable.
    PositionUnavailable,
    /// The quote service query failed or timed out (E6103); retriable.
    QuoteUnavailable,
    /// The ledger store is blocked (E9200).
    LedgerBlocked,
    /// The data service refused a write: its writer epoch is newer (E9201).
    StoreStaleEpoch,
    /// The data service refused a write: `prev_seq` is not the store's head (E9202).
    StoreSeqGap,
    /// The data service refused the write set (E9203).
    StoreRejected,
    /// The emergency journal has a corrupt record or cannot be written (E9204).
    EmergencyJournalCorrupt,
}

impl ManagerErrorCode {
    /// Every code, in number order.
    pub const ALL: [ManagerErrorCode; 24] = [
        ManagerErrorCode::PermissionDenied,
        ManagerErrorCode::PasswordPolicy,
        ManagerErrorCode::PasswordChangeRequired,
        ManagerErrorCode::FundCodeInvalid,
        ManagerErrorCode::FundExists,
        ManagerErrorCode::UserExists,
        ManagerErrorCode::StaleVersion,
        ManagerErrorCode::PublishConfirmationRequired,
        ManagerErrorCode::RiskInvalidLevel,
        ManagerErrorCode::TaskInvalid,
        ManagerErrorCode::InsufficientBankBalance,
        ManagerErrorCode::TransferNotCancellable,
        ManagerErrorCode::RecallExceedsAvailable,
        ManagerErrorCode::RiskLimitAboveCash,
        ManagerErrorCode::TaskRemoved,
        ManagerErrorCode::StoreUnavailable,
        ManagerErrorCode::AccountSeqExhausted,
        ManagerErrorCode::PositionUnavailable,
        ManagerErrorCode::QuoteUnavailable,
        ManagerErrorCode::LedgerBlocked,
        ManagerErrorCode::StoreStaleEpoch,
        ManagerErrorCode::StoreSeqGap,
        ManagerErrorCode::StoreRejected,
        ManagerErrorCode::EmergencyJournalCorrupt,
    ];

    /// Error catalog code.
    pub const fn code(self) -> u32 {
        match self {
            ManagerErrorCode::PermissionDenied => 2300,
            ManagerErrorCode::PasswordPolicy => 2301,
            ManagerErrorCode::PasswordChangeRequired => 2302,
            ManagerErrorCode::FundCodeInvalid => 4100,
            ManagerErrorCode::FundExists => 4101,
            ManagerErrorCode::UserExists => 4102,
            ManagerErrorCode::StaleVersion => 4103,
            ManagerErrorCode::PublishConfirmationRequired => 4104,
            ManagerErrorCode::RiskInvalidLevel => 4105,
            ManagerErrorCode::TaskInvalid => 4106,
            ManagerErrorCode::InsufficientBankBalance => 5100,
            ManagerErrorCode::TransferNotCancellable => 5101,
            ManagerErrorCode::RecallExceedsAvailable => 5102,
            ManagerErrorCode::RiskLimitAboveCash => 5103,
            ManagerErrorCode::TaskRemoved => 5104,
            ManagerErrorCode::StoreUnavailable => 6100,
            ManagerErrorCode::AccountSeqExhausted => 6101,
            ManagerErrorCode::PositionUnavailable => 6102,
            ManagerErrorCode::QuoteUnavailable => 6103,
            ManagerErrorCode::LedgerBlocked => 9200,
            ManagerErrorCode::StoreStaleEpoch => 9201,
            ManagerErrorCode::StoreSeqGap => 9202,
            ManagerErrorCode::StoreRejected => 9203,
            ManagerErrorCode::EmergencyJournalCorrupt => 9204,
        }
    }

    /// Status value of the frame header.
    pub const fn status(self) -> u16 {
        self.code() as u16
    }

    /// Catalog slug.
    pub fn slug(self) -> &'static str {
        lookup(self.code()).map_or("unknown_error", |e| e.slug)
    }

    /// The code of a catalog number; `None` for a number this version does not know or that is
    /// not a manager code.
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.code() == code)
    }
}

/// Why the system store cannot take a write (the `reason` of E6100).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreUnavailableReason {
    /// K28 is not connected or the data service is down; the request was not sent.
    DataUnavailable,
    /// The data service answers but its system store is not ready (`open` answered `not_ready`).
    DataStarting,
    /// A write set awaits confirmation.
    InDoubt,
    /// kunlun-system could not load its complete state.
    Degraded,
}

impl StoreUnavailableReason {
    /// Every reason.
    pub const ALL: [StoreUnavailableReason; 4] = [
        StoreUnavailableReason::DataUnavailable,
        StoreUnavailableReason::DataStarting,
        StoreUnavailableReason::InDoubt,
        StoreUnavailableReason::Degraded,
    ];

    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            StoreUnavailableReason::DataUnavailable => "data_unavailable",
            StoreUnavailableReason::DataStarting => "data_starting",
            StoreUnavailableReason::InDoubt => "in_doubt",
            StoreUnavailableReason::Degraded => "degraded",
        }
    }

    /// The reason of a text form; `None` for one this version does not know.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// English message of an E6100 with this reason.
    pub const fn message(self) -> &'static str {
        match self {
            StoreUnavailableReason::DataUnavailable => "Data service is unavailable; the request was not applied",
            StoreUnavailableReason::DataStarting => "Data service is starting; the request was not applied",
            StoreUnavailableReason::InDoubt => {
                "A write awaits confirmation from the data service; the request was not applied"
            }
            StoreUnavailableReason::Degraded => "System has not loaded its complete state; the request was not applied",
        }
    }
}

/// Why the `cost_basis` of `transfer.allocate` or `transfer.recall` is refused (the `reason` of an
/// E4005). A transfer of shares moves at a cost basis per share in the trading currency, without
/// fee or tax; a transfer of cash has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostBasisReason {
    /// A transfer of shares without a `cost_basis`.
    CostBasisRequired,
    /// A transfer of cash with a `cost_basis`.
    CostBasisNotAllowed,
    /// A `cost_basis` that is not a decimal above 0 with at most four decimal places.
    CostBasisInvalid,
}

impl CostBasisReason {
    /// Every reason.
    pub const ALL: [CostBasisReason; 3] = [
        CostBasisReason::CostBasisRequired,
        CostBasisReason::CostBasisNotAllowed,
        CostBasisReason::CostBasisInvalid,
    ];

    /// Text form, as on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            CostBasisReason::CostBasisRequired => "cost_basis_required",
            CostBasisReason::CostBasisNotAllowed => "cost_basis_not_allowed",
            CostBasisReason::CostBasisInvalid => "cost_basis_invalid",
        }
    }

    /// The reason of a text form; `None` for one this version does not know.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// English message of an E4005 with this reason.
    pub const fn message(self) -> &'static str {
        match self {
            CostBasisReason::CostBasisRequired => "cost basis is required for shares",
            CostBasisReason::CostBasisNotAllowed => "cost basis applies to shares only",
            CostBasisReason::CostBasisInvalid => "cost basis must be a decimal above 0 with at most 4 decimal places",
        }
    }
}

/// The write set whose outcome is not known yet.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InDoubtRef {
    /// Ledger transaction of the write set; `null` when it is not a transfer.
    #[serde(default)]
    pub txn_uid: Option<String>,
    /// The write set.
    pub write_set_uid: String,
}

/// The error JSON of a failed request (the `error` member of [`super::Reply`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagerError {
    /// Error catalog code; equals the frame's `status`.
    pub code: u32,
    /// Catalog slug.
    pub slug: String,
    /// Whether the catalog marks the code retriable.
    pub retriable: bool,
    /// Finer reason: a [`StoreUnavailableReason`] for E6100, a shortfall reason for E5102
    /// (`insufficient_recallable_cash`, `insufficient_sellable_qty`, `open_orders`), a
    /// [`crate::task::TaskInvalidReason`] for E4106, a [`CostBasisReason`] for an E4005 about the
    /// `cost_basis` of a transfer, else free.
    #[serde(default)]
    pub reason: Option<String>,
    /// Shortest wait the server suggests before a retry.
    #[serde(default)]
    pub retry_after_ms: Option<u64>,
    /// Idempotency key of the failed request.
    #[serde(default)]
    pub request_id: Option<String>,
    /// For E6100 `in_doubt` about this request: the write set awaiting confirmation.
    #[serde(default)]
    pub in_doubt: Option<InDoubtRef>,
    /// Since when the condition holds (UTC unix microseconds).
    #[serde(default)]
    pub since_us: Option<i64>,
    /// English description; a client shows its own text for known codes.
    #[serde(default)]
    pub message: String,
}

impl ManagerError {
    /// Error of a catalog `code`: `slug` and `retriable` come from the catalog (an unknown code
    /// gets `unknown_error` and is not retriable).
    pub fn from_code(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            slug: lookup(code).map_or("unknown_error", |e| e.slug).to_string(),
            retriable: is_retriable(code),
            reason: None,
            retry_after_ms: None,
            request_id: None,
            in_doubt: None,
            since_us: None,
            message: message.into(),
        }
    }

    /// Error of a manager code.
    pub fn new(code: ManagerErrorCode, message: impl Into<String>) -> Self {
        Self::from_code(code.code(), message)
    }

    /// E6100 with `reason`, the suggested wait and when the store entered the mode.
    pub fn store_unavailable(reason: StoreUnavailableReason, retry_after_ms: u64, since_us: i64) -> Self {
        Self::new(ManagerErrorCode::StoreUnavailable, reason.message())
            .with_reason(reason.as_str())
            .with_retry_after_ms(retry_after_ms)
            .with_since_us(since_us)
    }

    /// Sets `reason`.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Sets `retry_after_ms`.
    pub fn with_retry_after_ms(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }

    /// Sets `request_id`.
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Sets `in_doubt`.
    pub fn with_in_doubt(mut self, in_doubt: InDoubtRef) -> Self {
        self.in_doubt = Some(in_doubt);
        self
    }

    /// Sets `since_us`.
    pub fn with_since_us(mut self, since_us: i64) -> Self {
        self.since_us = Some(since_us);
        self
    }

    /// Status value of the frame header; codes above `u16::MAX` (none exist) map to 9000.
    pub fn status(&self) -> u16 {
        u16::try_from(self.code).unwrap_or(9000)
    }

    /// Typed form of `code` when it is a manager code.
    pub fn manager_code(&self) -> Option<ManagerErrorCode> {
        ManagerErrorCode::from_code(self.code)
    }

    /// Typed `reason` of an E6100.
    pub fn store_reason(&self) -> Option<StoreUnavailableReason> {
        if self.code != ManagerErrorCode::StoreUnavailable.code() {
            return None;
        }
        self.reason.as_deref().and_then(StoreUnavailableReason::parse)
    }
}

impl std::fmt::Display for ManagerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "E{:04} {}", self.code, self.slug)?;
        if let Some(r) = &self.reason {
            write!(f, " ({r})")?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for ManagerError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error_catalog::{ErrorAudience, ErrorCategory, ErrorDomain};

    #[test]
    fn manager_codes_are_catalogued_as_specified() {
        use ErrorCategory as C;
        use ErrorDomain as D;
        let want: [(u32, &str, D, C, bool); 24] = [
            (2300, "manager_permission_denied", D::Identity, C::Identity, false),
            (2301, "password_policy", D::Identity, C::Identity, false),
            (2302, "password_change_required", D::Identity, C::Identity, false),
            (4100, "fund_code_invalid", D::Protocol, C::InvalidOrderContent, false),
            (4101, "fund_exists", D::Protocol, C::InvalidOrderContent, false),
            (4102, "user_exists", D::Protocol, C::InvalidOrderContent, false),
            (4103, "stale_version", D::Protocol, C::InvalidOrderContent, false),
            (
                4104,
                "publish_confirmation_required",
                D::Protocol,
                C::InvalidOrderContent,
                false,
            ),
            (4105, "risk_invalid_level", D::Protocol, C::InvalidOrderContent, false),
            (4106, "task_invalid", D::Protocol, C::InvalidOrderContent, false),
            (5100, "insufficient_bank_balance", D::OrderRisk, C::AccountState, false),
            (
                5101,
                "transfer_not_cancellable",
                D::OrderRisk,
                C::InvalidOrderContent,
                false,
            ),
            (5102, "recall_exceeds_available", D::OrderRisk, C::AccountState, false),
            (5103, "risk_limit_above_cash", D::OrderRisk, C::AccountState, false),
            (5104, "task_removed", D::OrderRisk, C::InvalidOrderContent, false),
            (
                6100,
                "store_unavailable",
                D::ServiceCapacity,
                C::ServiceUnavailable,
                true,
            ),
            (6101, "account_seq_exhausted", D::ServiceCapacity, C::Internal, false),
            (
                6102,
                "position_unavailable",
                D::ServiceCapacity,
                C::ServiceUnavailable,
                true,
            ),
            (
                6103,
                "quote_unavailable",
                D::ServiceCapacity,
                C::ServiceUnavailable,
                true,
            ),
            (9200, "ledger_blocked", D::System, C::Internal, false),
            (9201, "store_stale_epoch", D::System, C::Internal, false),
            (9202, "store_seq_gap", D::System, C::Internal, false),
            (9203, "store_rejected", D::System, C::Internal, false),
            (9204, "emergency_journal_corrupt", D::System, C::Internal, false),
        ];
        for (code, (num, slug, domain, category, retriable)) in ManagerErrorCode::ALL.into_iter().zip(want) {
            let e = lookup(code.code()).unwrap_or_else(|| panic!("{code:?} not catalogued"));
            assert_eq!(
                (e.code, e.slug, e.domain, e.category, e.retriable),
                (num, slug, domain, category, retriable),
                "{code:?}"
            );
            assert_eq!(e.error_name, format!("ManagerErrorCode::{code:?}"));
            assert_eq!(code.slug(), slug);
            assert_eq!(code.status(), num as u16);
            assert_eq!(ManagerErrorCode::from_code(num), Some(code));
            let audience = if matches!(num, 9201 | 9202) {
                ErrorAudience::Internal
            } else {
                ErrorAudience::Manager
            };
            assert_eq!(e.audience, audience, "{code:?}");
        }
        assert_eq!(ManagerErrorCode::from_code(4005), None);
        assert_eq!(ManagerErrorCode::from_code(7015), None);
    }

    #[test]
    fn store_unavailable_has_the_documented_shape() {
        let e = ManagerError::store_unavailable(StoreUnavailableReason::DataUnavailable, 1000, 1_762_308_000_000_000)
            .with_request_id("6f1c");
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "code": 6100, "slug": "store_unavailable", "retriable": true,
                "reason": "data_unavailable", "retry_after_ms": 1000, "request_id": "6f1c",
                "in_doubt": null, "since_us": 1_762_308_000_000_000_i64,
                "message": "Data service is unavailable; the request was not applied"
            })
        );
        let back: ManagerError = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);
        assert_eq!(back.store_reason(), Some(StoreUnavailableReason::DataUnavailable));
        assert_eq!(back.status(), 6100);
        assert_eq!(back.manager_code(), Some(ManagerErrorCode::StoreUnavailable));
        // In doubt about this request.
        let own = ManagerError::store_unavailable(StoreUnavailableReason::InDoubt, 2000, 5).with_in_doubt(InDoubtRef {
            txn_uid: Some("01JD0000000000000000000T04".into()),
            write_set_uid: "01JD0000000000000000000W02".into(),
        });
        let text = serde_json::to_string(&own).unwrap();
        assert!(
            text.contains(
                r#""in_doubt":{"txn_uid":"01JD0000000000000000000T04","write_set_uid":"01JD0000000000000000000W02"}"#
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<ManagerError>(&text).unwrap(), own);
        for r in StoreUnavailableReason::ALL {
            assert_eq!(serde_json::to_value(r).unwrap(), r.as_str());
            assert_eq!(StoreUnavailableReason::parse(r.as_str()), Some(r));
        }
    }

    #[test]
    fn cost_basis_reasons_have_their_wire_names() {
        let names: Vec<&str> = CostBasisReason::ALL.iter().map(|r| r.as_str()).collect();
        assert_eq!(
            names,
            ["cost_basis_required", "cost_basis_not_allowed", "cost_basis_invalid"]
        );
        for r in CostBasisReason::ALL {
            assert_eq!(serde_json::to_value(r).unwrap(), r.as_str());
            assert_eq!(CostBasisReason::parse(r.as_str()), Some(r));
            assert!(r.message().starts_with("cost basis"), "{r:?}");
        }
        assert_eq!(CostBasisReason::parse("cost"), None);
        assert_eq!(
            CostBasisReason::CostBasisRequired.message(),
            "cost basis is required for shares"
        );
        let e = ManagerError::from_code(4005, CostBasisReason::CostBasisRequired.message())
            .with_reason(CostBasisReason::CostBasisRequired.as_str());
        assert_eq!(
            e.to_string(),
            "E4005 invalid_field (cost_basis_required): cost basis is required for shares"
        );
    }

    #[test]
    fn errors_of_any_catalog_code() {
        let e = ManagerError::from_code(4005, "limit must be 1-200");
        assert_eq!(
            (e.slug.as_str(), e.retriable, e.manager_code(), e.store_reason()),
            ("invalid_field", false, None, None)
        );
        assert_eq!(e.to_string(), "E4005 invalid_field: limit must be 1-200");
        let e = ManagerError::new(ManagerErrorCode::RecallExceedsAvailable, "").with_reason("open_orders");
        assert_eq!(e.to_string(), "E5102 recall_exceeds_available (open_orders)");
        assert_eq!(e.store_reason(), None, "only E6100 has a store reason");
        let unknown = ManagerError::from_code(4242, "x");
        assert_eq!((unknown.slug.as_str(), unknown.retriable), ("unknown_error", false));
        // A minimal error from an older or newer peer.
        let min: ManagerError =
            serde_json::from_str(r#"{"code":6102,"slug":"position_unavailable","retriable":true,"extra":1}"#).unwrap();
        assert_eq!((min.reason, min.message.as_str()), (None, ""));
    }
}
