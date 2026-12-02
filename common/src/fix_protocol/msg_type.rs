//! FIX MsgType enumeration.

/// FIX Message type
///
/// Defines the FIX 4.4 standard Message Types (MsgType, tag 35).
///
/// Design notes:
/// - The 12 known message types map to enum variants; unknown values collapse
///   into `Unknown(String)` so upper layers can still keep the original wire
///   character for logging.
/// - `parse_msg_type` and `as_str` are inverses; for any known wire value,
///   `parse_msg_type(x).as_str() == x` is guaranteed to hold.
/// - `name()` returns a human-readable name for logs / metrics, so callers
///   do not each maintain their own `mtype_name` lookup table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixMsgType {
    /// Heartbeat (MsgType=0)
    Heartbeat,
    /// TestRequest (MsgType=1)
    TestRequest,
    /// ResendRequest (MsgType=2)
    ResendRequest,
    /// SessionReject (MsgType=3): session-level rejection.
    Reject,
    /// SequenceReset (MsgType=4)
    SequenceReset,
    /// Logout (MsgType=5)
    Logout,
    /// Logon (MsgType=A)
    Logon,
    /// NewOrderSingle (MsgType=D)
    NewOrderSingle,
    /// ExecutionReport (MsgType=8)
    ExecutionReport,
    /// OrderCancelRequest (MsgType=F)
    OrderCancelRequest,
    /// OrderCancelReplaceRequest (MsgType=G): order replace request.
    OrderCancelReplaceRequest,
    /// OrderCancelReject (MsgType=9)
    OrderCancelReject,
    /// BusinessMessageReject (MsgType=j): business-level rejection.
    ///
    /// Unlike `Reject` (35=3), which reports a session protocol error, this variant
    /// reports violations of business rules for accounts, instruments, or limits.
    BusinessReject,
    /// Unknown message type.
    Unknown(String),
}

impl FixMsgType {
    /// Parses a MsgType string.
    ///
    /// # Arguments
    /// - `s`: MsgType string, such as "D", "8", or "A".
    ///
    /// # Returns
    /// The corresponding FixMsgType; unknown values become `Unknown(s.to_string())`.
    pub fn parse_msg_type(s: &str) -> Self {
        match s {
            "0" => Self::Heartbeat,
            "1" => Self::TestRequest,
            "2" => Self::ResendRequest,
            "3" => Self::Reject,
            "4" => Self::SequenceReset,
            "5" => Self::Logout,
            "A" => Self::Logon,
            "D" => Self::NewOrderSingle,
            "8" => Self::ExecutionReport,
            "F" => Self::OrderCancelRequest,
            "G" => Self::OrderCancelReplaceRequest,
            "9" => Self::OrderCancelReject,
            "j" => Self::BusinessReject,
            _ => Self::Unknown(s.to_string()),
        }
    }

    /// Returns the wire string (the actual value of tag 35).
    ///
    /// For any known wire value, `parse_msg_type(x).as_str() == x`.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Heartbeat => "0",
            Self::TestRequest => "1",
            Self::ResendRequest => "2",
            Self::Reject => "3",
            Self::SequenceReset => "4",
            Self::Logout => "5",
            Self::Logon => "A",
            Self::NewOrderSingle => "D",
            Self::ExecutionReport => "8",
            Self::OrderCancelRequest => "F",
            Self::OrderCancelReplaceRequest => "G",
            Self::OrderCancelReject => "9",
            Self::BusinessReject => "j",
            Self::Unknown(s) => s,
        }
    }

    /// Returns a human-readable name for logs and metric labels.
    ///
    /// Unlike `as_str`, returns a descriptive name such as `"NewOrderSingle"`
    /// instead of a wire character such as `"D"`. Unknown types return `"?"`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Heartbeat => "Heartbeat",
            Self::TestRequest => "TestRequest",
            Self::ResendRequest => "ResendRequest",
            Self::Reject => "SessionReject",
            Self::SequenceReset => "SequenceReset",
            Self::Logout => "Logout",
            Self::Logon => "Logon",
            Self::NewOrderSingle => "NewOrderSingle",
            Self::ExecutionReport => "ExecutionReport",
            Self::OrderCancelRequest => "OrderCancelRequest",
            Self::OrderCancelReplaceRequest => "OrderCancelReplace",
            Self::OrderCancelReject => "OrderCancelReject",
            Self::BusinessReject => "BusinessReject",
            Self::Unknown(_) => "?",
        }
    }

    /// Whether this is a session-level message used only for connection management.
    ///
    /// Session-level types are Heartbeat, TestRequest, ResendRequest, Reject,
    /// SequenceReset, Logout, and Logon. Business messages (NewOrderSingle,
    /// ExecutionReport, replace, cancel, and BusinessReject) return false.
    pub fn is_session_level(&self) -> bool {
        matches!(
            self,
            Self::Heartbeat
                | Self::TestRequest
                | Self::ResendRequest
                | Self::Reject
                | Self::SequenceReset
                | Self::Logout
                | Self::Logon
        )
    }
}
