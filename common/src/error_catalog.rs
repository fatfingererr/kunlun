//! Error code catalog: the sole allocation table for system-wide `Exxxx` codes.
//!
//! The `code()` methods on [`KunlunError`] and [`RejectCode`] are typed views of this table.
//! Scattered assignments across enums cannot prevent collisions between families. A single
//! `const` table plus the `catalog_has_no_duplicate_codes` test catches collisions in tests.
//!
//! # Two independent classification axes
//!
//! - [`ErrorDomain`] (thousands digit): the layer where the problem occurred; defined by the number itself.
//! - [`ErrorCategory`]: who should act on the error; external documentation is grouped by this axis.
//!
//! Always use [`lookup`], [`category_of`], or [`is_retriable`] to determine a code's properties.
//! Do not infer them from numeric ranges; contiguous ranges serve readability only.

use crate::error::{KunlunError, RejectCode};

/// Error code domain, determined by the thousands digit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorDomain {
    /// E1xxx connections and transport.
    Transport,
    /// E2xxx authentication and authorization.
    Identity,
    /// E3xxx cryptographic signatures.
    Cryptography,
    /// E4xxx protocol and data parsing.
    Protocol,
    /// E5xxx orders and risk controls.
    OrderRisk,
    /// E6xxx service capacity and availability.
    ServiceCapacity,
    /// E7xxx external service integration.
    ExternalService,
    /// E8xxx time and synchronization.
    Time,
    /// E9xxx system, configuration, and internal errors.
    System,
}

impl ErrorDomain {
    /// Determines the domain from the thousands digit; this is the only permitted range-based classification.
    pub const fn of(code: u32) -> ErrorDomain {
        match code / 1000 {
            1 => ErrorDomain::Transport,
            2 => ErrorDomain::Identity,
            3 => ErrorDomain::Cryptography,
            4 => ErrorDomain::Protocol,
            5 => ErrorDomain::OrderRisk,
            6 => ErrorDomain::ServiceCapacity,
            7 => ErrorDomain::ExternalService,
            8 => ErrorDomain::Time,
            _ => ErrorDomain::System,
        }
    }

    /// English display name for the domain.
    pub const fn title(self) -> &'static str {
        match self {
            ErrorDomain::Transport => "Connections and Transport",
            ErrorDomain::Identity => "Authentication and Authorization",
            ErrorDomain::Cryptography => "Cryptographic Signatures",
            ErrorDomain::Protocol => "Protocol and Data Parsing",
            ErrorDomain::OrderRisk => "Orders and Risk Controls",
            ErrorDomain::ServiceCapacity => "Service Capacity and Availability",
            ErrorDomain::ExternalService => "External Service Integration",
            ErrorDomain::Time => "Time and Synchronization",
            ErrorDomain::System => "System, Configuration, and Internal Errors",
        }
    }
}

/// External category indicating who should address the error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// Invalid order content: the integrator should correct its client.
    InvalidOrderContent,
    /// Disallowed account state: operations must intervene.
    AccountState,
    /// Market rule restriction: comply with the rule.
    MarketRule,
    /// Rate or connection limit: adjust order submission or connection cadence.
    RateAndConnectionLimit,
    /// Authentication: check account, password, or API key.
    Identity,
    /// Service temporarily unavailable: retry with backoff.
    ServiceUnavailable,
    /// Internal error not exposed externally.
    Internal,
}

impl ErrorCategory {
    /// Stable machine-readable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCategory::InvalidOrderContent => "invalid_order_content",
            ErrorCategory::AccountState => "account_state",
            ErrorCategory::MarketRule => "market_rule",
            ErrorCategory::RateAndConnectionLimit => "rate_and_connection_limit",
            ErrorCategory::Identity => "identity",
            ErrorCategory::ServiceUnavailable => "service_unavailable",
            ErrorCategory::Internal => "internal",
        }
    }

    /// English display title.
    pub const fn title(self) -> &'static str {
        match self {
            ErrorCategory::InvalidOrderContent => "Invalid Order Content",
            ErrorCategory::AccountState => "Account State Restriction",
            ErrorCategory::MarketRule => "Market Rule Restriction",
            ErrorCategory::RateAndConnectionLimit => "Rate and Connection Limit",
            ErrorCategory::Identity => "Authentication",
            ErrorCategory::ServiceUnavailable => "Service Temporarily Unavailable",
            ErrorCategory::Internal => "Internal Error",
        }
    }
}

/// Audience allowed to see the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorAudience {
    /// May appear in external wire messages.
    External,
    /// Appears only in server logs and internal workflows.
    Internal,
    /// May appear on the manager protocol to kunlun-manager-app users (see
    /// [`crate::manager`]); never sent to trading clients, so the trading client library does
    /// not describe it.
    Manager,
}

/// Error code lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeStatus {
    /// Active.
    Active,
    /// Permanently retired; the number is never reused.
    RetiredPermanent,
}

/// Complete metadata for one error code.
#[derive(Debug, Clone, Copy)]
pub struct ErrorCatalogEntry {
    /// Numeric code, rendered externally as `E{code:04}`.
    pub code: u32,
    /// snake_case condition name.
    pub slug: &'static str,
    /// Type and variant that produce this code.
    pub error_name: &'static str,
    /// English description.
    pub description: &'static str,
    /// Domain; must agree with [`ErrorDomain::of`].
    pub domain: ErrorDomain,
    /// Responsibility category.
    pub category: ErrorCategory,
    /// Visibility.
    pub audience: ErrorAudience,
    /// Whether retry with backoff is appropriate.
    pub retriable: bool,
    /// Lifecycle status.
    pub status: CodeStatus,
}

macro_rules! catalog_entries {
    ($(
        $code:literal, $slug:literal, $name:literal, $desc:literal,
        $domain:ident, $cat:ident, $aud:ident, $retriable:literal;
    )*) => {
        &[$(
            ErrorCatalogEntry {
                code: $code,
                slug: $slug,
                error_name: $name,
                description: $desc,
                domain: ErrorDomain::$domain,
                category: ErrorCategory::$cat,
                audience: ErrorAudience::$aud,
                retriable: $retriable,
                status: CodeStatus::Active,
            }
        ),*]
    };
}

/// System-wide error code table; every number appears exactly once.
pub const ERROR_CATALOG: &[ErrorCatalogEntry] = catalog_entries![
    // ===== E1xxx connections and transport =====
    1000, "network_error", "KunlunError::Network", "Network or I/O error",
        Transport, Internal, Internal, true;
    1002, "connection_failed", "KunlunError::Connection", "Connection failed",
        Transport, Internal, External, true;
    1100, "channel_connection_failed", "KunlunError::ChannelConnection", "Internal channel connection failed",
        Transport, Internal, Internal, true;

    // ===== E2xxx authentication and authorization =====
    2100, "client_not_whitelisted", "KunlunError::ClientNotWhitelisted", "Client is not allowlisted",
        Identity, Identity, External, false;
    2101, "ip_blacklisted", "KunlunError::IpBlacklisted", "IP address is blocked",
        Identity, Identity, External, false;
    2103, "request_expired", "KunlunError::RequestExpired", "Request has expired",
        Identity, Identity, External, false;
    2200, "login_failed", "RejectCode::LoginFailed", "Login failed",
        Identity, Identity, External, false;
    2201, "account_disabled", "RejectCode::AccountDisabled", "Account is disabled",
        Identity, AccountState, External, false;
    2202, "market_not_permitted", "RejectCode::MarketNotPermitted", "Account is not authorized to trade in this market",
        Identity, AccountState, External, false;
    2203, "dma_not_permitted", "RejectCode::DmaNotPermitted", "Source or user is not on the DMA allowlist",
        Identity, Identity, External, false;
    2204, "login_timestamp_skew", "RejectCode::LoginTimestampSkew", "Login timestamp exceeds allowed clock skew",
        Identity, Identity, External, false;
    2205, "not_logged_in", "RejectCode::NotLoggedIn", "Client is not logged in",
        Identity, InvalidOrderContent, External, false;
    2206, "session_account_mismatch", "RejectCode::SessionAccountMismatch", "Order account does not match the logged-in account",
        Identity, InvalidOrderContent, External, false;
    2207, "quote_subscriber_not_allowed", "QuoteRefusal::SubscriberNotAllowed", "Quote subscriber name is not on the quote service's subscriber allowlist",
        Identity, Internal, Internal, false;
    2300, "manager_permission_denied", "ManagerErrorCode::PermissionDenied", "The user's role or fund assignments do not allow the operation",
        Identity, Identity, Manager, false;
    2301, "password_policy", "ManagerErrorCode::PasswordPolicy", "Password does not meet the password policy",
        Identity, Identity, Manager, false;
    2302, "password_change_required", "ManagerErrorCode::PasswordChangeRequired", "The password must be changed before any other operation",
        Identity, Identity, Manager, false;

    // ===== E3xxx cryptographic signatures =====
    3004, "invalid_signature", "KunlunError::InvalidSignature", "Invalid signature",
        Cryptography, Identity, External, false;

    // ===== E4xxx protocol and data parsing =====
    4000, "json_error", "KunlunError::JsonSerialization", "JSON serialization error",
        Protocol, Internal, Internal, false;
    4001, "binary_parsing_error", "KunlunError::BinaryParsing", "Binary data parsing error",
        Protocol, InvalidOrderContent, External, false;
    4002, "protocol_parsing_error", "KunlunError::ProtocolParsing", "Protocol parsing error",
        Protocol, InvalidOrderContent, External, false;
    4003, "invalid_frame_length", "KunlunError::InvalidFrameLength", "Invalid frame length",
        Protocol, InvalidOrderContent, External, false;
    4004, "unsupported_message", "RejectCode::UnsupportedMessage", "Unsupported message type",
        Protocol, InvalidOrderContent, External, false;
    4005, "invalid_field", "RejectCode::InvalidField", "Invalid field format or value",
        Protocol, InvalidOrderContent, External, false;
    4006, "quote_control_invalid", "QuoteRefusal::InvalidControl", "Quote subscription control message is malformed or breaks a message rule",
        Protocol, Internal, Internal, false;
    4007, "quote_market_not_served", "QuoteRefusal::MarketNotServed", "Market is not served by the quote service",
        Protocol, Internal, Internal, false;
    4100, "fund_code_invalid", "ManagerErrorCode::FundCodeInvalid", "Fund code is not four uppercase letters or digits",
        Protocol, InvalidOrderContent, Manager, false;
    4101, "fund_exists", "ManagerErrorCode::FundExists", "Fund code already exists",
        Protocol, InvalidOrderContent, Manager, false;
    4102, "user_exists", "ManagerErrorCode::UserExists", "Username already exists",
        Protocol, InvalidOrderContent, Manager, false;
    4103, "stale_version", "ManagerErrorCode::StaleVersion", "Record version does not match the version the request was based on",
        Protocol, InvalidOrderContent, Manager, false;
    4104, "publish_confirmation_required", "ManagerErrorCode::PublishConfirmationRequired", "Publication drops more accounts than allowed and needs a confirmation",
        Protocol, InvalidOrderContent, Manager, false;
    4105, "risk_invalid_level", "ManagerErrorCode::RiskInvalidLevel", "Inventory level breaks the market's rules: lower above upper, below zero where short positions are not allowed, or a percentage of a symbol not held",
        Protocol, InvalidOrderContent, Manager, false;
    4106, "task_invalid", "ManagerErrorCode::TaskInvalid", "Task request does not fit the state: deadline before today, account outside the fund or not active, market not open for tasks, quantity not in whole lots, overlap with another unfinished task of the symbol, or too many open tasks",
        Protocol, InvalidOrderContent, Manager, false;

    // ===== E5xxx orders and risk controls =====
    5001, "invalid_account", "RejectCode::InvalidAccount", "Invalid account format",
        OrderRisk, InvalidOrderContent, External, false;
    5002, "unknown_market", "RejectCode::UnknownMarket", "Cannot determine the order's market",
        OrderRisk, InvalidOrderContent, External, false;
    5003, "unknown_symbol", "RejectCode::UnknownSymbol", "Unknown instrument symbol",
        OrderRisk, InvalidOrderContent, External, false;
    5004, "invalid_quantity", "RejectCode::InvalidQuantity", "Invalid order quantity",
        OrderRisk, InvalidOrderContent, External, false;
    5005, "invalid_price", "RejectCode::InvalidPrice", "Invalid order price",
        OrderRisk, InvalidOrderContent, External, false;
    5006, "order_not_found", "RejectCode::OrderNotFound", "Original order not found",
        OrderRisk, InvalidOrderContent, External, false;
    5007, "duplicate_client_order_id", "RejectCode::DuplicateClientOrderId", "Reserved (duplicate client order ID); not produced",
        OrderRisk, InvalidOrderContent, External, false;
    5008, "replace_not_supported", "RejectCode::ReplaceNotSupported", "Order replacement is not supported in this market",
        OrderRisk, MarketRule, External, false;
    5009, "market_halted", "RejectCode::MarketHalted", "Market has halted order intake",
        OrderRisk, MarketRule, External, false;
    5010, "risk_rejected", "RejectCode::RiskRejected", "Rejected by risk controls",
        OrderRisk, AccountState, External, false;
    5011, "replace_field_conflict", "RejectCode::ReplaceFieldConflict", "Replace request must specify either a new price or a new quantity",
        OrderRisk, InvalidOrderContent, External, false;
    5012, "order_already_closed", "RejectCode::OrderAlreadyClosed", "Order is terminal and cannot be canceled or replaced",
        OrderRisk, InvalidOrderContent, External, false;
    5013, "target_conflict", "RejectCode::TargetConflict", "Target version does not match the version the request was based on",
        OrderRisk, InvalidOrderContent, External, false;
    5014, "target_rejected", "RejectCode::TargetRejected", "Target is not allowed: market, amount, or number of targets",
        OrderRisk, MarketRule, External, false;
    5015, "risk_day_limit", "RejectCode::RiskDayLimit", "Order would take the day's use of the currency's trading limit above the limit",
        OrderRisk, AccountState, External, false;
    5016, "risk_above_upper", "RejectCode::RiskAboveUpper", "Buy order would take the position above its upper inventory level",
        OrderRisk, AccountState, External, false;
    5017, "risk_below_lower", "RejectCode::RiskBelowLower", "Sell order would take the position below its lower inventory level",
        OrderRisk, AccountState, External, false;
    5018, "risk_not_sellable", "RejectCode::RiskNotSellable", "Sell order exceeds the quantity the market lets the account sell now",
        OrderRisk, MarketRule, External, false;
    5019, "risk_market_order", "RejectCode::RiskMarketOrder", "Market order is not accepted by the market's risk rules",
        OrderRisk, MarketRule, External, false;
    5100, "insufficient_bank_balance", "ManagerErrorCode::InsufficientBankBalance", "Free bank balance does not cover the request",
        OrderRisk, AccountState, Manager, false;
    5101, "transfer_not_cancellable", "ManagerErrorCode::TransferNotCancellable", "Transfer is no longer pending and cannot be cancelled",
        OrderRisk, InvalidOrderContent, Manager, false;
    5102, "recall_exceeds_available", "ManagerErrorCode::RecallExceedsAvailable", "Recall took effect partly or not at all because the account holds less than requested",
        OrderRisk, AccountState, Manager, false;
    5103, "risk_limit_above_cash", "ManagerErrorCode::RiskLimitAboveCash", "Trading limit amount is above the account's baseline cash in that currency",
        OrderRisk, AccountState, Manager, false;
    5104, "task_removed", "ManagerErrorCode::TaskRemoved", "Task was removed and takes no further changes",
        OrderRisk, InvalidOrderContent, Manager, false;

    // ===== E6xxx service capacity and availability =====
    6000, "service_not_ready", "RejectCode::ServiceNotReady", "Service is not ready",
        ServiceCapacity, ServiceUnavailable, External, true;
    6001, "rate_limited", "RejectCode::RateLimited", "Order submission rate limit exceeded",
        ServiceCapacity, RateAndConnectionLimit, External, true;
    6002, "too_many_connections", "RejectCode::TooManyConnections", "Connection limit exceeded",
        ServiceCapacity, RateAndConnectionLimit, External, true;
    6003, "downstream_unavailable", "RejectCode::DownstreamUnavailable", "Downstream service unavailable",
        ServiceCapacity, ServiceUnavailable, External, true;
    6005, "forward_dropped", "RejectCode::ForwardDropped", "Order was dropped during forwarding",
        ServiceCapacity, ServiceUnavailable, External, true;
    6006, "quote_subscriber_limit", "QuoteRefusal::SubscriberLimit", "Quote subscriber already has its maximum number of symbols",
        ServiceCapacity, RateAndConnectionLimit, Internal, false;
    6007, "quote_fetch_capacity", "QuoteRefusal::FetchCapacity", "Quote fetch schedule has no room for more symbols",
        ServiceCapacity, RateAndConnectionLimit, Internal, true;
    6100, "store_unavailable", "ManagerErrorCode::StoreUnavailable", "Data service cannot take the write; the request was not applied",
        ServiceCapacity, ServiceUnavailable, Manager, true;
    6101, "account_seq_exhausted", "ManagerErrorCode::AccountSeqExhausted", "Fund has no free seven-digit account number",
        ServiceCapacity, Internal, Manager, false;
    6102, "position_unavailable", "ManagerErrorCode::PositionUnavailable", "Position service query failed or timed out",
        ServiceCapacity, ServiceUnavailable, Manager, true;
    6103, "quote_unavailable", "ManagerErrorCode::QuoteUnavailable", "Quote service query failed or timed out",
        ServiceCapacity, ServiceUnavailable, Manager, true;

    // ===== E8xxx time and synchronization =====
    8000, "time_error", "KunlunError::Time", "Time error",
        Time, Internal, Internal, true;
    8001, "timestamp_expired", "KunlunError::TimestampExpired", "Timestamp exceeds allowed clock skew",
        Time, Identity, External, false;
    8002, "timeout", "KunlunError::Timeout", "Operation timed out",
        Time, ServiceUnavailable, External, true;

    // ===== E9xxx system, configuration, and internal errors =====
    9000, "internal_error", "KunlunError::Internal", "Internal error",
        System, Internal, External, false;
    9001, "unknown_error", "KunlunError::Unknown", "Unknown error",
        System, Internal, Internal, false;
    9002, "not_found", "KunlunError::NotFound", "Resource not found",
        System, Internal, Internal, false;
    9100, "config_error", "KunlunError::Config", "Configuration error",
        System, Internal, Internal, false;
    9101, "missing_env_var", "KunlunError::MissingEnvVar", "Required environment variable is missing",
        System, Internal, Internal, false;
    9200, "ledger_blocked", "ManagerErrorCode::LedgerBlocked", "Ledger store is blocked by a reconciliation mismatch, a restored database, or a fencing or sequence error",
        System, Internal, Manager, false;
    9201, "store_stale_epoch", "ManagerErrorCode::StoreStaleEpoch", "System store write carries a writer epoch that is not the newest",
        System, Internal, Internal, false;
    9202, "store_seq_gap", "ManagerErrorCode::StoreSeqGap", "System store write does not follow the store's head sequence",
        System, Internal, Internal, false;
    9203, "store_rejected", "ManagerErrorCode::StoreRejected", "System store refused the write set: table catalog violation, unbalanced postings, schema version mismatch, or a permanent database error",
        System, Internal, Manager, false;
    9204, "emergency_journal_corrupt", "ManagerErrorCode::EmergencyJournalCorrupt", "Emergency journal has a corrupt record or cannot be written",
        System, Internal, Manager, false;
    9999, "other_error", "KunlunError::Other", "Other error",
        System, Internal, Internal, false;
];

/// Looks up a numeric code by linear scan; the table is small and outside hot paths.
pub fn lookup(code: u32) -> Option<&'static ErrorCatalogEntry> {
    ERROR_CATALOG.iter().find(|e| e.code == code)
}

/// Looks up an entry by slug.
pub fn lookup_slug(slug: &str) -> Option<&'static ErrorCatalogEntry> {
    ERROR_CATALOG.iter().find(|e| e.slug == slug)
}

/// Returns the external category; unknown codes are treated as internal errors.
pub fn category_of(code: u32) -> ErrorCategory {
    lookup(code).map_or(ErrorCategory::Internal, |e| e.category)
}

/// Returns whether retry with backoff is appropriate; unknown codes are not retriable.
pub fn is_retriable(code: u32) -> bool {
    lookup(code).is_some_and(|e| e.retriable)
}

/// Returns the audience; unknown codes are internal only.
pub fn audience_of(code: u32) -> ErrorAudience {
    lookup(code).map_or(ErrorAudience::Internal, |e| e.audience)
}

/// External code string: `E` plus a four-digit, zero-padded number.
pub fn code_str(code: u32) -> String {
    format!("E{:04}", code)
}

impl KunlunError {
    /// Catalog entry for this error.
    pub fn catalog_entry(&self) -> Option<&'static ErrorCatalogEntry> {
        lookup(self.code())
    }

    /// External category for this error.
    pub fn category(&self) -> ErrorCategory {
        category_of(self.code())
    }
}

impl RejectCode {
    /// Catalog entry for this rejection code.
    pub fn catalog_entry(self) -> Option<&'static ErrorCatalogEntry> {
        lookup(self.code())
    }

    /// External category for this rejection code.
    pub fn category(self) -> ErrorCategory {
        category_of(self.code())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn all_kunlun_errors() -> Vec<KunlunError> {
        vec![
            KunlunError::Network(std::io::Error::other("x")),
            KunlunError::Connection(String::new()),
            KunlunError::ChannelConnection {
                endpoint: String::new(),
                error: String::new(),
            },
            KunlunError::ClientNotWhitelisted(String::new()),
            KunlunError::IpBlacklisted(String::new()),
            KunlunError::RequestExpired,
            KunlunError::InvalidSignature(String::new()),
            KunlunError::JsonSerialization(serde_json::from_str::<u8>("x").unwrap_err()),
            KunlunError::BinaryParsing(String::new()),
            KunlunError::ProtocolParsing(String::new()),
            KunlunError::InvalidFrameLength(String::new()),
            KunlunError::Time(String::new()),
            KunlunError::TimestampExpired {
                client: String::new(),
                diff_secs: 0,
                max_secs: 0,
            },
            KunlunError::Timeout,
            KunlunError::Internal(String::new()),
            KunlunError::Unknown(String::new()),
            KunlunError::NotFound(String::new()),
            KunlunError::Config(String::new()),
            KunlunError::MissingEnvVar(String::new()),
            KunlunError::Other(anyhow::anyhow!("x")),
        ]
    }

    #[test]
    fn catalog_has_no_duplicate_codes() {
        let mut seen = HashSet::new();
        for e in ERROR_CATALOG {
            assert!(seen.insert(e.code), "duplicate code E{:04}", e.code);
        }
    }

    #[test]
    fn catalog_slugs_are_unique_snake_case() {
        let mut seen = HashSet::new();
        for e in ERROR_CATALOG {
            assert!(seen.insert(e.slug), "duplicate slug {}", e.slug);
            assert!(
                e.slug
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "slug must be snake_case: {}",
                e.slug
            );
        }
    }

    #[test]
    fn catalog_domain_matches_thousands_digit() {
        for e in ERROR_CATALOG {
            assert_eq!(e.domain, ErrorDomain::of(e.code), "E{:04} domain mismatch", e.code);
        }
    }

    #[test]
    fn every_kunlun_error_is_catalogued_with_matching_name() {
        for err in all_kunlun_errors() {
            let entry = lookup(err.code()).unwrap_or_else(|| panic!("E{:04} not cataloged", err.code()));
            assert!(entry.error_name.starts_with("KunlunError::"), "{}", entry.error_name);
        }
    }

    #[test]
    fn every_reject_code_is_catalogued_with_matching_name() {
        for code in RejectCode::ALL {
            let entry = code
                .catalog_entry()
                .unwrap_or_else(|| panic!("{:?} not cataloged", code));
            assert_eq!(entry.audience, ErrorAudience::External);
            assert!(
                entry.error_name.starts_with("RejectCode::") || entry.error_name == "KunlunError::Internal",
                "{}",
                entry.error_name
            );
        }
    }

    #[test]
    fn target_codes_reach_clients_and_are_not_retried() {
        for (code, slug, category) in [
            (
                RejectCode::TargetConflict,
                "target_conflict",
                ErrorCategory::InvalidOrderContent,
            ),
            (RejectCode::TargetRejected, "target_rejected", ErrorCategory::MarketRule),
        ] {
            let e = code.catalog_entry().unwrap();
            assert_eq!(
                (e.slug, e.category, e.audience, e.retriable),
                (slug, category, ErrorAudience::External, false),
                "{code:?}"
            );
        }
        assert_eq!(
            (RejectCode::TargetConflict.as_u16(), RejectCode::TargetRejected.as_u16()),
            (5013, 5014)
        );
    }

    #[test]
    fn risk_refusals_reach_clients_and_are_not_retried() {
        let want = [
            (
                RejectCode::RiskDayLimit,
                5015,
                "risk_day_limit",
                ErrorCategory::AccountState,
            ),
            (
                RejectCode::RiskAboveUpper,
                5016,
                "risk_above_upper",
                ErrorCategory::AccountState,
            ),
            (
                RejectCode::RiskBelowLower,
                5017,
                "risk_below_lower",
                ErrorCategory::AccountState,
            ),
            (
                RejectCode::RiskNotSellable,
                5018,
                "risk_not_sellable",
                ErrorCategory::MarketRule,
            ),
            (
                RejectCode::RiskMarketOrder,
                5019,
                "risk_market_order",
                ErrorCategory::MarketRule,
            ),
        ];
        for (code, num, slug, category) in want {
            let e = code
                .catalog_entry()
                .unwrap_or_else(|| panic!("{code:?} not catalogued"));
            assert_eq!(
                (code.as_u16(), e.slug, e.domain, e.category, e.audience, e.retriable),
                (
                    num,
                    slug,
                    ErrorDomain::OrderRisk,
                    category,
                    ErrorAudience::External,
                    false
                ),
                "{code:?}"
            );
            assert_eq!(e.error_name, format!("RejectCode::{code:?}"));
            assert_eq!(RejectCode::from_u16(num), Some(code));
            assert_eq!(code.fix_text(), format!("K{num} {slug}"));
        }
        // The generic refusal stays for conditions without a code of their own.
        assert_eq!(RejectCode::RiskRejected.slug(), "risk_rejected");
        // Not ready (no baseline yet) remains the retriable 6000.
        assert!(is_retriable(RejectCode::ServiceNotReady.code()));
    }

    #[test]
    fn task_codes_reach_managers_only_and_are_not_retried() {
        for (num, slug, domain) in [
            (4106, "task_invalid", ErrorDomain::Protocol),
            (5104, "task_removed", ErrorDomain::OrderRisk),
        ] {
            let e = lookup(num).unwrap_or_else(|| panic!("E{num} not catalogued"));
            assert_eq!(
                (e.slug, e.domain, e.category, e.audience, e.retriable),
                (
                    slug,
                    domain,
                    ErrorCategory::InvalidOrderContent,
                    ErrorAudience::Manager,
                    false
                )
            );
            assert_eq!(lookup_slug(slug).map(|e| e.code), Some(num));
        }
    }

    #[test]
    fn lookup_helpers_fall_back_conservatively() {
        assert_eq!(category_of(4242), ErrorCategory::Internal);
        assert!(!is_retriable(4242));
        assert_eq!(audience_of(4242), ErrorAudience::Internal);
        assert_eq!(lookup_slug("unknown_market").map(|e| e.code), Some(5002));
    }

    #[test]
    fn code_str_pads_to_four_digits() {
        assert_eq!(code_str(42), "E0042");
        assert_eq!(code_str(5002), "E5002");
    }
}
