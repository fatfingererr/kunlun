//! Single-pass field structures for 35=8 ExecutionReport and 35=9 OrderCancelReject.
//!
//! [`ExecReportFields::decode`] replaces repeated `get_fix_field(raw, N)` calls.
//! One pass over the raw bytes extracts all business fields, so callers work with
//! the decoded structure without remembering tag numbers.
//!
//! This does not use [`crate::fix_protocol::FixMessage`], which builds a
//! `HashMap<u32, String>` and is too costly on the report hot path. Fields are
//! split directly at SOH delimiters.
//!
//! Price fields retain their original strings. When numeric values are needed,
//! [`crate::fix_protocol::decimal::parse_scaled`] converts them to `(mantissa, scale)`
//! without floating-point arithmetic.

use crate::fix_protocol::tags;
use crate::order_types::{ExecType, OrdStatus};

/// Three-way wrapper for known, unknown, or missing field values.
///
/// Used for ExecType and OrdStatus: recognized values use `Known`; unrecognized
/// strings remain in `Unknown` for logging.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Tagged<T> {
    /// Recognized value.
    Known(T),
    /// Unrecognized raw string.
    Unknown(String),
    /// Tag is absent from the wire message.
    #[default]
    Missing,
}

impl<T> Tagged<T> {
    /// Whether the value is recognized.
    pub fn is_known(&self) -> bool {
        matches!(self, Self::Known(_))
    }

    /// Borrows the recognized value.
    pub fn as_known(&self) -> Option<&T> {
        match self {
            Self::Known(v) => Some(v),
            _ => None,
        }
    }

    /// Copies the recognized value.
    pub fn known(&self) -> Option<T>
    where
        T: Copy,
    {
        match self {
            Self::Known(v) => Some(*v),
            _ => None,
        }
    }
}

/// Decoded field snapshot for a 35=8 ExecutionReport.
///
/// - Numeric fields (quantities and sequence numbers) are parsed up front; failures
///   become `None`.
/// - Text fields retain their original strings without truncation at this layer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecReportFields {
    // === Header ===
    /// Tag 49 SenderCompID
    pub sender_comp_id: String,
    /// Tag 56 TargetCompID
    pub target_comp_id: String,
    /// Tag 34 MsgSeqNum
    pub msg_seq_num: Option<u64>,
    /// Tag 43 PossDupFlag is `Y`.
    pub poss_dup: bool,
    /// Tag 57 TargetSubID (four-character fund code).
    pub fund_raw: String,

    // === Identification ===
    /// Tag 11
    pub cl_ord_id: String,
    /// Tag 41
    pub orig_cl_ord_id: String,
    /// Tag 37
    pub order_id: String,
    /// Tag 17
    pub exec_id: String,

    // === Status ===
    /// Tag 150
    pub exec_type: Tagged<ExecType>,
    /// Raw tag 150 character; empty string if absent.
    pub exec_type_raw: String,
    /// Tag 39
    pub ord_status: Tagged<OrdStatus>,
    /// Raw tag 39 character.
    pub ord_status_raw: String,

    // === Instrument and order ===
    /// Tag 55
    pub symbol: String,
    /// Tag 207
    pub security_exchange: String,
    /// Tag 54
    pub side: String,
    /// Tag 40
    pub ord_type: String,
    /// Tag 59
    pub time_in_force: String,
    /// Tag 38
    pub order_qty: Option<u64>,
    /// Raw tag 44 string.
    pub price_raw: String,

    // === Executions ===
    /// Tag 14
    pub cum_qty: Option<u64>,
    /// Tag 151
    pub leaves_qty: Option<u64>,
    /// Tag 32
    pub last_qty: Option<u64>,
    /// Raw tag 31 string.
    pub last_px_raw: String,
    /// Raw tag 6 string.
    pub avg_px_raw: String,
    /// Tag 60
    pub transact_time: String,

    // === Account and rejection ===
    /// Raw tag 1 string.
    pub account_raw: String,
    /// Tag 103
    pub reject_reason: String,
    /// Tag 58
    pub text: String,
}

impl ExecReportFields {
    /// Fully decodes raw bytes for a 35=8 report.
    pub fn decode(raw: &[u8]) -> Self {
        let mut out = Self::default();
        for_each_field(raw, |tag, value| apply_field(&mut out, tag, value));
        out
    }

    /// Whether this is a rejection report (150=8 or 39=8).
    pub fn is_reject(&self) -> bool {
        matches!(self.exec_type.as_known(), Some(ExecType::Rejected))
            || matches!(self.ord_status.as_known(), Some(OrdStatus::Rejected))
    }

    /// Whether the order is in a terminal state.
    pub fn is_terminal(&self) -> bool {
        self.ord_status.known().is_some_and(OrdStatus::is_terminal)
    }

    /// Whether this is a successful order replace report (150=5).
    pub fn is_replace_ack(&self) -> bool {
        matches!(self.exec_type.as_known(), Some(ExecType::Replaced))
    }

    /// Whether this is an execution report for a trade (150=F).
    pub fn is_trade_ack(&self) -> bool {
        matches!(self.exec_type.as_known(), Some(ExecType::Trade))
    }

    /// New total order quantity in a replace report: tag 151 plus tag 14;
    /// returns `None` if either field is missing.
    pub fn replace_new_order_qty(&self) -> Option<u64> {
        match (self.leaves_qty, self.cum_qty) {
            (Some(l), Some(c)) => Some(l.saturating_add(c)),
            _ => None,
        }
    }

    /// Tag 38 as a string, or an empty string if absent.
    pub fn order_qty_str(&self) -> String {
        opt_u64_to_string(self.order_qty)
    }

    /// Tag 14 as a string.
    pub fn cum_qty_str(&self) -> String {
        opt_u64_to_string(self.cum_qty)
    }

    /// Tag 151 as a string.
    pub fn leaves_qty_str(&self) -> String {
        opt_u64_to_string(self.leaves_qty)
    }

    /// Tag 32 as a string.
    pub fn last_qty_str(&self) -> String {
        opt_u64_to_string(self.last_qty)
    }
}

/// Visits each `tag=value` field in order, skipping fields that cannot be parsed.
pub(crate) fn for_each_field(raw: &[u8], mut f: impl FnMut(u32, &str)) {
    for field in raw.split(|&b| b == crate::fix_protocol::FIX_SOH) {
        let Some(eq_pos) = field.iter().position(|&b| b == b'=') else {
            continue;
        };
        let Ok(tag_str) = std::str::from_utf8(&field[..eq_pos]) else {
            continue;
        };
        let Ok(tag) = tag_str.parse::<u32>() else {
            continue;
        };
        let Ok(value) = std::str::from_utf8(&field[eq_pos + 1..]) else {
            continue;
        };
        f(tag, value);
    }
}

fn opt_u64_to_string(v: Option<u64>) -> String {
    v.map(|n| n.to_string()).unwrap_or_default()
}

fn tagged<T>(value: &str, parse: impl Fn(&str) -> Option<T>) -> Tagged<T> {
    match parse(value) {
        Some(v) => Tagged::Known(v),
        None => Tagged::Unknown(value.to_string()),
    }
}

fn apply_field(out: &mut ExecReportFields, tag: u32, value: &str) {
    match tag {
        tags::SENDER_COMP_ID => {
            out.sender_comp_id = value.to_string();
        }
        tags::TARGET_COMP_ID => {
            out.target_comp_id = value.to_string();
        }
        tags::MSG_SEQ_NUM => {
            out.msg_seq_num = value.parse().ok();
        }
        tags::POSS_DUP_FLAG => {
            out.poss_dup = value == "Y";
        }
        tags::TARGET_SUB_ID => {
            out.fund_raw = value.to_string();
        }
        tags::CL_ORD_ID => {
            out.cl_ord_id = value.to_string();
        }
        tags::ORIG_CL_ORD_ID => {
            out.orig_cl_ord_id = value.to_string();
        }
        tags::ORDER_ID => {
            out.order_id = value.to_string();
        }
        tags::EXEC_ID => {
            out.exec_id = value.to_string();
        }
        tags::EXEC_TYPE => {
            out.exec_type_raw = value.to_string();
            out.exec_type = tagged(value, ExecType::from_fix);
        }
        tags::ORD_STATUS => {
            out.ord_status_raw = value.to_string();
            out.ord_status = tagged(value, OrdStatus::from_fix);
        }
        tags::SYMBOL => {
            out.symbol = value.to_string();
        }
        tags::SECURITY_EXCHANGE => {
            out.security_exchange = value.to_string();
        }
        tags::SIDE => {
            out.side = value.to_string();
        }
        tags::ORD_TYPE => {
            out.ord_type = value.to_string();
        }
        tags::TIME_IN_FORCE => {
            out.time_in_force = value.to_string();
        }
        tags::ORDER_QTY => {
            out.order_qty = value.parse().ok();
        }
        tags::PRICE => {
            out.price_raw = value.to_string();
        }
        tags::CUM_QTY => {
            out.cum_qty = value.parse().ok();
        }
        tags::LEAVES_QTY => {
            out.leaves_qty = value.parse().ok();
        }
        tags::LAST_QTY => {
            out.last_qty = value.parse().ok();
        }
        tags::LAST_PX => {
            out.last_px_raw = value.to_string();
        }
        tags::AVG_PX => {
            out.avg_px_raw = value.to_string();
        }
        tags::TRANSACT_TIME => {
            out.transact_time = value.to_string();
        }
        tags::ACCOUNT => {
            out.account_raw = value.to_string();
        }
        tags::ORD_REJ_REASON => {
            out.reject_reason = value.to_string();
        }
        tags::TEXT => {
            out.text = value.to_string();
        }
        _ => {}
    }
}

/// Decoded field snapshot for a 35=9 OrderCancelReject.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CancelRejectFields {
    /// Tag 49
    pub sender_comp_id: String,
    /// Tag 56
    pub target_comp_id: String,
    /// Tag 34
    pub msg_seq_num: Option<u64>,
    /// Tag 43 is `Y`.
    pub poss_dup: bool,
    /// Tag 57 (fund).
    pub fund_raw: String,
    /// Tag 11
    pub cl_ord_id: String,
    /// Tag 41
    pub orig_cl_ord_id: String,
    /// Tag 37
    pub order_id: String,
    /// Tag 39
    pub ord_status: Tagged<OrdStatus>,
    /// Raw tag 39 character.
    pub ord_status_raw: String,
    /// Tag 1
    pub account_raw: String,
    /// Tag 102 CxlRejReason
    pub cx_reject_reason: String,
    /// Tag 434 CxlRejResponseTo (`1` cancel, `2` replace).
    pub cx_reject_response_to: String,
    /// Tag 58
    pub text: String,
    /// Tag 60
    pub transact_time: String,
}

impl CancelRejectFields {
    /// Fully decodes raw bytes for a 35=9 report.
    pub fn decode(raw: &[u8]) -> Self {
        let mut out = Self::default();
        for_each_field(raw, |tag, value| match tag {
            tags::SENDER_COMP_ID => {
                out.sender_comp_id = value.to_string();
            }
            tags::TARGET_COMP_ID => {
                out.target_comp_id = value.to_string();
            }
            tags::MSG_SEQ_NUM => {
                out.msg_seq_num = value.parse().ok();
            }
            tags::POSS_DUP_FLAG => {
                out.poss_dup = value == "Y";
            }
            tags::TARGET_SUB_ID => {
                out.fund_raw = value.to_string();
            }
            tags::CL_ORD_ID => {
                out.cl_ord_id = value.to_string();
            }
            tags::ORIG_CL_ORD_ID => {
                out.orig_cl_ord_id = value.to_string();
            }
            tags::ORDER_ID => {
                out.order_id = value.to_string();
            }
            tags::ORD_STATUS => {
                out.ord_status_raw = value.to_string();
                out.ord_status = tagged(value, OrdStatus::from_fix);
            }
            tags::ACCOUNT => {
                out.account_raw = value.to_string();
            }
            tags::CXL_REJECT_REASON => {
                out.cx_reject_reason = value.to_string();
            }
            tags::CXL_REJ_RESPONSE_TO => {
                out.cx_reject_response_to = value.to_string();
            }
            tags::TEXT => {
                out.text = value.to_string();
            }
            tags::TRANSACT_TIME => {
                out.transact_time = value.to_string();
            }
            _ => {}
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fix_protocol::FIX_SOH;

    fn soh_join(fields: &[&str]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        for f in fields {
            out.extend_from_slice(f.as_bytes());
            out.push(FIX_SOH);
        }
        out
    }

    #[test]
    fn tagged_accessors() {
        let v: Tagged<u8> = Tagged::Known(5);
        assert!(v.is_known());
        assert_eq!(v.as_known(), Some(&5));
        assert_eq!(v.known(), Some(5));
        let u: Tagged<u8> = Tagged::Unknown("XX".into());
        assert!(!u.is_known());
        assert_eq!(Tagged::<u8>::default(), Tagged::Missing);
    }

    #[test]
    fn decode_extracts_header_and_identifiers() {
        let raw = soh_join(&[
            "8=FIX.4.4",
            "35=8",
            "49=KUNLUN-FX",
            "56=KUNLUN-ORD",
            "34=42",
            "43=Y",
            "57=A001",
            "1=0000001",
            "11=CL-1",
            "41=CL-0",
            "37=100001",
            "17=F2026010100000001",
            "150=0",
            "39=0",
        ]);
        let f = ExecReportFields::decode(&raw);
        assert_eq!(f.sender_comp_id, "KUNLUN-FX");
        assert_eq!(f.target_comp_id, "KUNLUN-ORD");
        assert_eq!(f.msg_seq_num, Some(42));
        assert!(f.poss_dup);
        assert_eq!(f.fund_raw, "A001");
        assert_eq!(f.account_raw, "0000001");
        assert_eq!(f.cl_ord_id, "CL-1");
        assert_eq!(f.orig_cl_ord_id, "CL-0");
        assert_eq!(f.order_id, "100001");
        assert_eq!(f.exec_type, Tagged::Known(ExecType::New));
        assert_eq!(f.ord_status, Tagged::Known(OrdStatus::New));
    }

    #[test]
    fn decode_quantities_and_prices() {
        let raw = soh_join(&[
            "35=8",
            "55=EURUSD",
            "54=1",
            "40=2",
            "59=0",
            "38=100000",
            "44=1.08345",
            "14=30000",
            "151=70000",
            "32=30000",
            "31=1.08340",
            "6=1.0834",
        ]);
        let f = ExecReportFields::decode(&raw);
        assert_eq!(f.symbol, "EURUSD");
        assert_eq!(f.order_qty, Some(100000));
        assert_eq!(f.price_raw, "1.08345");
        assert_eq!(f.cum_qty, Some(30000));
        assert_eq!(f.leaves_qty, Some(70000));
        assert_eq!(f.last_px_raw, "1.08340");
        assert_eq!(f.replace_new_order_qty(), Some(100000));
        assert_eq!(f.order_qty_str(), "100000");
    }

    #[test]
    fn decode_invalid_numbers_yield_none() {
        let raw = soh_join(&["35=8", "38=NaN", "14=abc", "151=0xFF", "34=x"]);
        let f = ExecReportFields::decode(&raw);
        assert_eq!(f.order_qty, None);
        assert_eq!(f.cum_qty, None);
        assert_eq!(f.leaves_qty, None);
        assert_eq!(f.msg_seq_num, None);
        assert_eq!(f.cum_qty_str(), "");
    }

    #[test]
    fn decode_reject_and_unknown_status() {
        let raw = soh_join(&["35=8", "150=8", "39=8", "103=1", "58=K5003 unknown_symbol"]);
        let f = ExecReportFields::decode(&raw);
        assert!(f.is_reject());
        assert!(f.is_terminal());
        assert_eq!(f.reject_reason, "1");

        let raw = soh_join(&["35=8", "150=2", "39=Q"]);
        let f = ExecReportFields::decode(&raw);
        assert!(matches!(f.exec_type, Tagged::Unknown(ref s) if s == "2"));
        assert_eq!(f.ord_status_raw, "Q");
    }

    #[test]
    fn decode_trade_flags() {
        let raw = soh_join(&["35=8", "150=F", "39=2", "207=XSHG"]);
        let f = ExecReportFields::decode(&raw);
        assert!(f.is_trade_ack());
        assert!(!f.is_replace_ack());
        assert_eq!(f.security_exchange, "XSHG");
    }

    #[test]
    fn cancel_reject_decode() {
        let raw = soh_join(&[
            "35=9",
            "49=KUNLUN-CNA",
            "34=7",
            "57=A001",
            "1=0000001",
            "11=CX-1",
            "41=CL-1",
            "37=100001",
            "39=0",
            "102=1",
            "434=1",
            "58=K5006 order_not_found",
        ]);
        let f = CancelRejectFields::decode(&raw);
        assert_eq!(f.sender_comp_id, "KUNLUN-CNA");
        assert_eq!(f.msg_seq_num, Some(7));
        assert_eq!(f.fund_raw, "A001");
        assert_eq!(f.ord_status, Tagged::Known(OrdStatus::New));
        assert_eq!(f.cx_reject_reason, "1");
        assert_eq!(f.cx_reject_response_to, "1");
    }
}
