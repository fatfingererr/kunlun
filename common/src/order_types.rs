//! Enums shared by orders and reports: side, order type, time in force, execution
//! type, and order status.
//!
//! Each enum provides two representations:
//! - Wire value (`u8`): the binary value used by client frames and the K4/K5 internal
//!   protocols.
//! - FIX character (`&'static str`): the tag value in FIX 4.4 reports.
//!
//! Wire values deliberately match the FIX values (e.g. side is 1/2 in both); only
//! [`ExecType`] and [`OrdStatus`] differ, because FIX uses alphanumeric characters and
//! the wire value takes that character's ASCII code.

use serde::{Deserialize, Serialize};

/// Order side (FIX tag 54).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    /// Buy.
    Buy,
    /// Sell.
    Sell,
}

impl Side {
    /// Wire value: 1 for buy, 2 for sell.
    pub const fn as_u8(self) -> u8 {
        match self {
            Side::Buy => 1,
            Side::Sell => 2,
        }
    }

    /// Decodes a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Side::Buy),
            2 => Some(Side::Sell),
            _ => None,
        }
    }

    /// Returns the FIX tag 54 value.
    pub const fn as_fix(self) -> &'static str {
        match self {
            Side::Buy => "1",
            Side::Sell => "2",
        }
    }

    /// Decodes a FIX tag 54 value.
    pub fn from_fix(s: &str) -> Option<Self> {
        match s {
            "1" => Some(Side::Buy),
            "2" => Some(Side::Sell),
            _ => None,
        }
    }
}

/// Order type (FIX tag 40).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrdType {
    /// Market order.
    Market,
    /// Limit order.
    Limit,
}

impl OrdType {
    /// Wire value: 1 for market, 2 for limit.
    pub const fn as_u8(self) -> u8 {
        match self {
            OrdType::Market => 1,
            OrdType::Limit => 2,
        }
    }

    /// Decodes a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(OrdType::Market),
            2 => Some(OrdType::Limit),
            _ => None,
        }
    }

    /// Returns the FIX tag 40 value.
    pub const fn as_fix(self) -> &'static str {
        match self {
            OrdType::Market => "1",
            OrdType::Limit => "2",
        }
    }

    /// Decodes a FIX tag 40 value.
    pub fn from_fix(s: &str) -> Option<Self> {
        match s {
            "1" => Some(OrdType::Market),
            "2" => Some(OrdType::Limit),
            _ => None,
        }
    }
}

/// Time in force (FIX tag 59).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TimeInForce {
    /// Day order.
    Day,
    /// Immediate or cancel: cancel any unfilled quantity.
    Ioc,
    /// Fill or kill: execute the full quantity immediately or cancel the order.
    Fok,
}

impl TimeInForce {
    /// Wire value: 0 for Day, 3 for IOC, 4 for FOK (matching FIX tag 59).
    pub const fn as_u8(self) -> u8 {
        match self {
            TimeInForce::Day => 0,
            TimeInForce::Ioc => 3,
            TimeInForce::Fok => 4,
        }
    }

    /// Decodes a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(TimeInForce::Day),
            3 => Some(TimeInForce::Ioc),
            4 => Some(TimeInForce::Fok),
            _ => None,
        }
    }

    /// Returns the FIX tag 59 value.
    pub const fn as_fix(self) -> &'static str {
        match self {
            TimeInForce::Day => "0",
            TimeInForce::Ioc => "3",
            TimeInForce::Fok => "4",
        }
    }

    /// Decodes a FIX tag 59 value.
    pub fn from_fix(s: &str) -> Option<Self> {
        match s {
            "0" => Some(TimeInForce::Day),
            "3" => Some(TimeInForce::Ioc),
            "4" => Some(TimeInForce::Fok),
            _ => None,
        }
    }
}

/// Execution type (FIX tag 150).
///
/// The reporting dialect emits only `New`, `Rejected`, `Trade`, `Canceled`, `Replaced`,
/// and `Expired`. Other variants retain their FIX 4.4 meanings so the parser can
/// recognize and log them instead of treating them as unknown values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecType {
    /// `0`: New order acknowledgment.
    New,
    /// `3`: Done for day.
    DoneForDay,
    /// `4`: Canceled.
    Canceled,
    /// `5`: Replaced.
    Replaced,
    /// `6`: Pending cancel.
    PendingCancel,
    /// `8`: Rejected.
    Rejected,
    /// `A`: Pending new.
    PendingNew,
    /// `C`: Expired (unfilled IOC/FOK quantity canceled or a Day order expired).
    Expired,
    /// `D`: Restated.
    Restated,
    /// `E`: Pending replace.
    PendingReplace,
    /// `F`: Trade execution.
    Trade,
    /// `H`: Trade canceled.
    TradeCancel,
}

impl ExecType {
    /// Returns the FIX tag 150 value.
    pub const fn as_fix(self) -> &'static str {
        match self {
            ExecType::New => "0",
            ExecType::DoneForDay => "3",
            ExecType::Canceled => "4",
            ExecType::Replaced => "5",
            ExecType::PendingCancel => "6",
            ExecType::Rejected => "8",
            ExecType::PendingNew => "A",
            ExecType::Expired => "C",
            ExecType::Restated => "D",
            ExecType::PendingReplace => "E",
            ExecType::Trade => "F",
            ExecType::TradeCancel => "H",
        }
    }

    /// Decodes a FIX tag 150 value; FIX 4.2 values `1` and `2` are not accepted.
    pub fn from_fix(s: &str) -> Option<Self> {
        Some(match s {
            "0" => ExecType::New,
            "3" => ExecType::DoneForDay,
            "4" => ExecType::Canceled,
            "5" => ExecType::Replaced,
            "6" => ExecType::PendingCancel,
            "8" => ExecType::Rejected,
            "A" => ExecType::PendingNew,
            "C" => ExecType::Expired,
            "D" => ExecType::Restated,
            "E" => ExecType::PendingReplace,
            "F" => ExecType::Trade,
            "H" => ExecType::TradeCancel,
            _ => {
                return None;
            }
        })
    }

    /// Wire value: the ASCII code of the FIX character.
    pub const fn as_u8(self) -> u8 {
        self.as_fix().as_bytes()[0]
    }

    /// Decodes a wire value.
    pub fn from_u8(v: u8) -> Option<Self> {
        let buf = [v];
        std::str::from_utf8(&buf).ok().and_then(Self::from_fix)
    }
}

/// Order status (FIX tag 39).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrdStatus {
    /// `0`: New order.
    New,
    /// `1`: Partially filled.
    PartiallyFilled,
    /// `2`: Filled.
    Filled,
    /// `3`: Done for day.
    DoneForDay,
    /// `4`: Canceled.
    Canceled,
    /// `6`: Pending cancel.
    PendingCancel,
    /// `8`: Rejected.
    Rejected,
    /// `A`: Pending new.
    PendingNew,
    /// `C`: Expired.
    Expired,
    /// `E`: Pending replace.
    PendingReplace,
}

impl OrdStatus {
    /// Returns the FIX tag 39 value.
    pub const fn as_fix(self) -> &'static str {
        match self {
            OrdStatus::New => "0",
            OrdStatus::PartiallyFilled => "1",
            OrdStatus::Filled => "2",
            OrdStatus::DoneForDay => "3",
            OrdStatus::Canceled => "4",
            OrdStatus::PendingCancel => "6",
            OrdStatus::Rejected => "8",
            OrdStatus::PendingNew => "A",
            OrdStatus::Expired => "C",
            OrdStatus::PendingReplace => "E",
        }
    }

    /// Decodes a FIX tag 39 value.
    pub fn from_fix(s: &str) -> Option<Self> {
        Some(match s {
            "0" => OrdStatus::New,
            "1" => OrdStatus::PartiallyFilled,
            "2" => OrdStatus::Filled,
            "3" => OrdStatus::DoneForDay,
            "4" => OrdStatus::Canceled,
            "6" => OrdStatus::PendingCancel,
            "8" => OrdStatus::Rejected,
            "A" => OrdStatus::PendingNew,
            "C" => OrdStatus::Expired,
            "E" => OrdStatus::PendingReplace,
            _ => {
                return None;
            }
        })
    }

    /// Wire value: the ASCII code of the FIX character.
    pub const fn as_u8(self) -> u8 {
        self.as_fix().as_bytes()[0]
    }

    /// Decodes a wire value.
    pub fn from_u8(v: u8) -> Option<Self> {
        let buf = [v];
        std::str::from_utf8(&buf).ok().and_then(Self::from_fix)
    }

    /// Whether this is a terminal state: filled, canceled, rejected, expired, or done for day.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            OrdStatus::Filled | OrdStatus::Canceled | OrdStatus::Rejected | OrdStatus::Expired | OrdStatus::DoneForDay
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_round_trips() {
        for s in [Side::Buy, Side::Sell] {
            assert_eq!(Side::from_u8(s.as_u8()), Some(s));
            assert_eq!(Side::from_fix(s.as_fix()), Some(s));
        }
        assert_eq!(Side::from_u8(0), None);
    }

    #[test]
    fn ord_type_and_tif_round_trip() {
        for t in [OrdType::Market, OrdType::Limit] {
            assert_eq!(OrdType::from_u8(t.as_u8()), Some(t));
            assert_eq!(OrdType::from_fix(t.as_fix()), Some(t));
        }
        for t in [TimeInForce::Day, TimeInForce::Ioc, TimeInForce::Fok] {
            assert_eq!(TimeInForce::from_u8(t.as_u8()), Some(t));
            assert_eq!(TimeInForce::from_fix(t.as_fix()), Some(t));
        }
        assert_eq!(TimeInForce::from_u8(1), None);
    }

    #[test]
    fn exec_type_rejects_fix42_fill_values() {
        assert_eq!(ExecType::from_fix("1"), None);
        assert_eq!(ExecType::from_fix("2"), None);
        assert_eq!(ExecType::from_fix("F"), Some(ExecType::Trade));
        assert_eq!(ExecType::from_u8(b'C'), Some(ExecType::Expired));
        assert_eq!(ExecType::Trade.as_u8(), b'F');
    }

    #[test]
    fn ord_status_terminal_flags() {
        assert!(OrdStatus::Filled.is_terminal());
        assert!(OrdStatus::Expired.is_terminal());
        assert!(!OrdStatus::PartiallyFilled.is_terminal());
        assert_eq!(
            OrdStatus::from_u8(OrdStatus::Canceled.as_u8()),
            Some(OrdStatus::Canceled)
        );
    }
}
