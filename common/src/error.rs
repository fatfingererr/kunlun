//! Unified error types.
//!
//! - [`KunlunError`]: Framework errors for connections, protocol parsing, configuration,
//!   time, and internals. Each variant has a fixed code.
//! - [`RejectCode`]: Client-visible business rejection codes for login, order content,
//!   market state, and service capacity, carried in client `Reject` messages and FIX Tag 58.
//!
//! Both code sets are registered in [`crate::error_catalog::ERROR_CATALOG`]. Add new
//! variants to that catalog or the catalog coverage test will fail.
//!
//! # Code ranges
//!
//! The thousands digit identifies the affected layer:
//!
//! | Range | Domain |
//! |---|---|
//! | 1000–1999 | Connections and transport |
//! | 2000–2999 | Authentication and authorization |
//! | 3000–3999 | Signatures |
//! | 4000–4999 | Protocol and data parsing |
//! | 5000–5999 | Orders and risk controls |
//! | 6000–6999 | Service capacity and availability |
//! | 8000–8999 | Time and synchronization |
//! | 9000–9999 | System, configuration, and internal errors |

use thiserror::Error;

/// Unified framework error type.
///
/// Service handlers and bootstrap code return this type. `#[from]` wraps lower-level
/// errors while preserving the cause chain.
#[derive(Error, Debug)]
pub enum KunlunError {
    /// E1000: Network or I/O error.
    #[error("[E1000] network error: {0}")]
    Network(#[from] std::io::Error),

    /// E1002: Connection failure, with a reason such as handshake timeout or peer rejection.
    #[error("[E1002] connection failed: {0}")]
    Connection(String),

    /// E1100: Internal channel connection failure over RedundantChannel, UDS, or loopback TCP.
    #[error("[E1100] internal channel connection failed: endpoint={endpoint}, error={error}")]
    ChannelConnection {
        /// Peer address or socket path.
        endpoint: String,
        /// Failure reason.
        error: String,
    },

    /// E2100: Client is absent from the access list.
    #[error("[E2100] client is not on the access list: {0}")]
    ClientNotWhitelisted(String),

    /// E2101: Source IP is blocked.
    #[error("[E2101] IP address blocked by blacklist: {0}")]
    IpBlacklisted(String),

    /// E2103: Request has expired.
    #[error("[E2103] request expired")]
    RequestExpired,

    /// E3004: Invalid signature.
    #[error("[E3004] invalid signature: {0}")]
    InvalidSignature(String),

    /// E4000: JSON serialization or deserialization error.
    #[error("[E4000] JSON serialization error: {0}")]
    JsonSerialization(#[from] serde_json::Error),

    /// E4001: Binary data parse error, such as truncated input, invalid fields, or CRC mismatch.
    #[error("[E4001] binary parse error: {0}")]
    BinaryParsing(String),

    /// E4002: Protocol parse error, such as unsupported version or field ordering.
    #[error("[E4002] protocol parse error: {0}")]
    ProtocolParsing(String),

    /// E4003: Invalid frame length.
    #[error("[E4003] invalid frame length: {0}")]
    InvalidFrameLength(String),

    /// E8000: Time-related error, such as invalid time zone, format, or clock state.
    #[error("[E8000] time error: {0}")]
    Time(String),

    /// E8001: Timestamp exceeds permitted clock skew.
    #[error("[E8001] timestamp outside allowed skew: client={client}, diff={diff_secs}s, max={max_secs}s")]
    TimestampExpired {
        /// Identifier of the requesting client.
        client: String,
        /// Difference from server time in seconds.
        diff_secs: u64,
        /// Maximum permitted difference in seconds.
        max_secs: u64,
    },

    /// E8002: Operation timed out.
    #[error("[E8002] operation timed out")]
    Timeout,

    /// E9000: Internal logic error in an unexpected state.
    #[error("[E9000] internal error: {0}")]
    Internal(String),

    /// E9001: Unclassified error.
    #[error("[E9001] unknown error: {0}")]
    Unknown(String),

    /// E9002: Resource not found.
    #[error("[E9002] resource not found: {0}")]
    NotFound(String),

    /// E9100: Configuration file or value error.
    #[error("[E9100] configuration error: {0}")]
    Config(String),

    /// E9101: Required environment variable is missing.
    #[error("[E9101] missing required environment variable: {0}")]
    MissingEnvVar(String),

    /// E9999: Wrap `anyhow::Error` for callers without a dedicated typed error.
    #[error("[E9999] other error: {0}")]
    Other(#[from] anyhow::Error),
}

impl KunlunError {
    /// Numeric code.
    ///
    /// ```
    /// use kunlun_common::error::KunlunError;
    ///
    /// let err = KunlunError::Connection("timeout".to_string());
    /// assert_eq!(err.code(), 1002);
    /// ```
    pub fn code(&self) -> u32 {
        match self {
            Self::Network(_) => 1000,
            Self::Connection(_) => 1002,
            Self::ChannelConnection { .. } => 1100,
            Self::ClientNotWhitelisted(_) => 2100,
            Self::IpBlacklisted(_) => 2101,
            Self::RequestExpired => 2103,
            Self::InvalidSignature(_) => 3004,
            Self::JsonSerialization(_) => 4000,
            Self::BinaryParsing(_) => 4001,
            Self::ProtocolParsing(_) => 4002,
            Self::InvalidFrameLength(_) => 4003,
            Self::Time(_) => 8000,
            Self::TimestampExpired { .. } => 8001,
            Self::Timeout => 8002,
            Self::Internal(_) => 9000,
            Self::Unknown(_) => 9001,
            Self::NotFound(_) => 9002,
            Self::Config(_) => 9100,
            Self::MissingEnvVar(_) => 9101,
            Self::Other(_) => 9999,
        }
    }

    /// Public string code (`E` followed by four digits).
    ///
    /// ```
    /// use kunlun_common::error::KunlunError;
    ///
    /// let err = KunlunError::Connection("timeout".to_string());
    /// assert_eq!(err.code_str(), "E1002");
    /// ```
    pub fn code_str(&self) -> String {
        crate::error_catalog::code_str(self.code())
    }

    /// Whether a backoff retry is appropriate, as defined by the catalog for both code and type.
    pub fn is_retryable(&self) -> bool {
        crate::error_catalog::is_retriable(self.code())
    }

    /// Convert to an HTTP admin response: `(status_code, JSON)`.
    ///
    /// ```
    /// use kunlun_common::error::KunlunError;
    ///
    /// let err = KunlunError::ClientNotWhitelisted("test".to_string());
    /// let (status, json) = err.to_http_response();
    /// assert_eq!(status, 403);
    /// assert_eq!(json["code"], "E2100");
    /// ```
    pub fn to_http_response(&self) -> (u16, serde_json::Value) {
        let (status_code, error_code) = match self {
            Self::ClientNotWhitelisted(_) => (403, "NOT_WHITELISTED"),
            Self::IpBlacklisted(_) => (403, "BLACKLISTED"),
            Self::InvalidSignature(_) => (401, "INVALID_SIGNATURE"),
            Self::RequestExpired | Self::TimestampExpired { .. } => (408, "REQUEST_EXPIRED"),
            Self::InvalidFrameLength(_) => (400, "INVALID_FRAME"),
            Self::BinaryParsing(_) => (400, "INVALID_DATA"),
            Self::ProtocolParsing(_) => (400, "INVALID_PROTOCOL"),
            Self::NotFound(_) => (404, "NOT_FOUND"),
            Self::Timeout => (504, "TIMEOUT"),
            _ => (500, "INTERNAL_ERROR"),
        };
        let body = serde_json::json!({
            "code": self.code_str(),
            "error_code": error_code,
            "message": self.to_string(),
        });
        (status_code, body)
    }
}

/// Framework `Result` alias.
pub type Result<T> = std::result::Result<T, KunlunError>;

/// Business rejection code carried in client `Reject` messages, `OrderStatus`
/// rejection reasons, and FIX Tag 58 text prefixes.
///
/// Published numeric values are permanent because clients branch on them; assign
/// a new number for each new condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum RejectCode {
    /// Login failed; unknown account, wrong password, and bad signature share one code.
    LoginFailed = 2200,
    /// Account disabled.
    AccountDisabled = 2201,
    /// Account lacks trading permission for the market.
    MarketNotPermitted = 2202,
    /// Source IP or user is absent from the DMA access list.
    DmaNotPermitted = 2203,
    /// Login timestamp exceeds permitted clock skew.
    LoginTimestampSkew = 2204,
    /// Business message sent before login.
    NotLoggedIn = 2205,
    /// Order account differs from the session's bound account.
    SessionAccountMismatch = 2206,
    /// Unsupported message type.
    UnsupportedMessage = 4004,
    /// Invalid field format or value range.
    InvalidField = 4005,
    /// Invalid account format: four alphanumeric fund characters and seven account digits required.
    InvalidAccount = 5001,
    /// Unable to identify the order's market.
    UnknownMarket = 5002,
    /// Unknown or malformed instrument symbol.
    UnknownSymbol = 5003,
    /// Invalid quantity: zero, not a whole trading lot, or above the per-order limit.
    InvalidQuantity = 5004,
    /// Invalid price: missing on a limit order, excessive precision, or nonpositive.
    InvalidPrice = 5005,
    /// Original order not found.
    OrderNotFound = 5006,
    /// Reserved: duplicate client order ID. No service produces it; ClOrdIDs are server-assigned
    /// and unique within the trading day.
    DuplicateClientOrderId = 5007,
    /// Market does not support order replacement.
    ReplaceNotSupported = 5008,
    /// Market is no longer accepting orders.
    MarketHalted = 5009,
    /// Rejected by risk controls.
    RiskRejected = 5010,
    /// Replace request must change either price or quantity, but not both.
    ReplaceFieldConflict = 5011,
    /// Terminal order cannot be canceled or replaced.
    OrderAlreadyClosed = 5012,
    /// Target version does not match the version the request was based on; the answer carries
    /// the current target.
    TargetConflict = 5013,
    /// Target is not allowed: market, amount, or number of targets.
    TargetRejected = 5014,
    /// The order's use of its currency's limit pool would take the day's use above the limit.
    /// Text: `risk: day_limit ccy=… market=… used=… limit=… order=…`.
    RiskDayLimit = 5015,
    /// A buy order would take the position, with the working buy orders, above the upper
    /// inventory level. Text: `risk: above_upper market=… symbol=… qty=… working=… order=… upper=…`.
    RiskAboveUpper = 5016,
    /// A sell order would take the position, with the working sell orders, below the lower
    /// inventory level. Text: `risk: below_lower market=… symbol=… qty=… working=… order=… lower=…`.
    RiskBelowLower = 5017,
    /// A sell order exceeds what the market's own rule lets the account sell now (A-shares:
    /// shares bought today are not sellable). Text: `risk: not_sellable market=… symbol=… sellable=… order=…`.
    RiskNotSellable = 5018,
    /// The market's risk rules do not take this market order (A-shares: a market buy; FX: any
    /// market order). Text: `risk: market_order market=… side=buy|sell`.
    RiskMarketOrder = 5019,
    /// Service not ready: instrument or client data unloaded, or downstream disconnected.
    ServiceNotReady = 6000,
    /// Order submission rate exceeds its limit.
    RateLimited = 6001,
    /// Connection count exceeds its limit.
    TooManyConnections = 6002,
    /// Downstream service unavailable.
    DownstreamUnavailable = 6003,
    /// Order dropped during forwarding or rejected by downstream.
    ForwardDropped = 6005,
    /// Internal error.
    Internal = 9000,
}

impl RejectCode {
    /// All variants for catalog coverage tests and tooling enumeration.
    pub const ALL: &'static [RejectCode] = &[
        RejectCode::LoginFailed,
        RejectCode::AccountDisabled,
        RejectCode::MarketNotPermitted,
        RejectCode::DmaNotPermitted,
        RejectCode::LoginTimestampSkew,
        RejectCode::NotLoggedIn,
        RejectCode::SessionAccountMismatch,
        RejectCode::UnsupportedMessage,
        RejectCode::InvalidField,
        RejectCode::InvalidAccount,
        RejectCode::UnknownMarket,
        RejectCode::UnknownSymbol,
        RejectCode::InvalidQuantity,
        RejectCode::InvalidPrice,
        RejectCode::OrderNotFound,
        RejectCode::DuplicateClientOrderId,
        RejectCode::ReplaceNotSupported,
        RejectCode::MarketHalted,
        RejectCode::RiskRejected,
        RejectCode::ReplaceFieldConflict,
        RejectCode::OrderAlreadyClosed,
        RejectCode::TargetConflict,
        RejectCode::TargetRejected,
        RejectCode::RiskDayLimit,
        RejectCode::RiskAboveUpper,
        RejectCode::RiskBelowLower,
        RejectCode::RiskNotSellable,
        RejectCode::RiskMarketOrder,
        RejectCode::ServiceNotReady,
        RejectCode::RateLimited,
        RejectCode::TooManyConnections,
        RejectCode::DownstreamUnavailable,
        RejectCode::ForwardDropped,
        RejectCode::Internal,
    ];

    /// Numeric code.
    pub const fn code(self) -> u32 {
        self as u16 as u32
    }

    /// Wire-level `u16` value.
    pub const fn as_u16(self) -> u16 {
        self as u16
    }

    /// Decode a wire value, returning `None` for an unknown code.
    pub fn from_u16(v: u16) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_u16() == v)
    }

    /// Stable machine-readable name matching the catalog slug.
    pub fn slug(self) -> &'static str {
        crate::error_catalog::lookup(self.code()).map_or("unknown", |e| e.slug)
    }

    /// Prefix for FIX Tag 58 text, such as `K5002 unknown_market`.
    pub fn fix_text(self) -> String {
        format!("K{:04} {}", self.code(), self.slug())
    }
}

impl std::fmt::Display for RejectCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "E{:04} {}", self.code(), self.slug())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_and_code_str_agree() {
        let err = KunlunError::Internal("x".into());
        assert_eq!(err.code(), 9000);
        assert_eq!(err.code_str(), "E9000");
        assert!(err.to_string().starts_with("[E9000]"));
    }

    #[test]
    fn io_error_converts_into_network() {
        let io = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        let err: KunlunError = io.into();
        assert_eq!(err.code(), 1000);
        assert!(err.is_retryable());
    }

    #[test]
    fn anyhow_converts_into_other() {
        let err: KunlunError = anyhow::anyhow!("boom").into();
        assert_eq!(err.code(), 9999);
        assert!(!err.is_retryable());
    }

    #[test]
    fn http_response_mapping() {
        let (status, json) = KunlunError::ProtocolParsing("bad".into()).to_http_response();
        assert_eq!(status, 400);
        assert_eq!(json["error_code"], "INVALID_PROTOCOL");
        let (status, _) = KunlunError::Timeout.to_http_response();
        assert_eq!(status, 504);
    }

    #[test]
    fn reject_code_round_trips_through_u16() {
        for code in RejectCode::ALL {
            assert_eq!(RejectCode::from_u16(code.as_u16()), Some(*code));
        }
        assert_eq!(RejectCode::from_u16(1), None);
    }

    #[test]
    fn reject_code_fix_text_has_prefix_and_slug() {
        assert_eq!(RejectCode::UnknownMarket.fix_text(), "K5002 unknown_market");
        assert_eq!(
            RejectCode::ReplaceNotSupported.to_string(),
            "E5008 replace_not_supported"
        );
    }
}
