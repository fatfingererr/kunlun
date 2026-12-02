//! Inbound payload validation.
//!
//! Validation checklist; any failure enters dead-letter and is still committed:
//!
//! - First payload byte must be `PayloadKind::FixReport` (`unsupported_payload_kind`).
//! - `8=FIX.4.4` with correct BodyLength and CheckSum (`parse_error`).
//! - `35` must be 8 or 9 (`unsupported_msgtype`).
//! - Tags 49, 56, and numeric 34 are present; 37 is nonempty; for 35=8, 17 is nonempty and
//!   150/39 have valid FIX 4.4 values (`missing_tag` / `invalid_value`; reject FIX 4.2 150=1/2).
//! - Source IP absent from `[intake] allowed_peers` (`peer_not_allowed`): skip processing and
//!   write the raw payload to dead-letter.
//! - Tag 57 has four alphanumeric characters and Tag 1 has seven digits (`missing_57_or_1`).
//!
//! Dialect validation is implemented in `kunlun_common::fix_protocol::dialect::validate_report`.

use std::net::IpAddr;

use kunlun_common::fix_protocol::dialect::{validate_report, ValidatedReport};
use kunlun_common::PayloadKind;

/// Validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// Dead-letter reason code.
    pub reason: &'static str,
    /// Details written to logs.
    pub detail: String,
}

/// Reason code for a payload discriminator other than FixReport.
pub const REASON_UNSUPPORTED_PAYLOAD_KIND: &str = "unsupported_payload_kind";

/// Reason code for a source IP outside the allowlist.
pub const REASON_PEER_NOT_ALLOWED: &str = "peer_not_allowed";

/// Extract FIX from the payload.
pub fn extract_fix(payload: &[u8]) -> Result<&[u8], Rejection> {
    match PayloadKind::split(payload) {
        Ok((PayloadKind::FixReport, fix)) => Ok(fix),
        Ok((other, _)) => Err(Rejection {
            reason: REASON_UNSUPPORTED_PAYLOAD_KIND,
            detail: format!("payload kind {:#04x}", other.as_u8()),
        }),
        Err(e) => Err(Rejection {
            reason: REASON_UNSUPPORTED_PAYLOAD_KIND,
            detail: e.to_string(),
        }),
    }
}

/// Validate a FIX message against Kunlun's FIX 4.4 report dialect.
pub fn validate_fix(fix: &[u8]) -> Result<ValidatedReport, Rejection> {
    validate_report(fix).map_err(|e| Rejection {
        reason: e.reason_code(),
        detail: e.to_string(),
    })
}

/// Check source IP against the allowlist; an empty list is unrestricted. Treat IPv4-mapped IPv6 as IPv4.
pub fn peer_allowed(allowed: &[IpAddr], peer: IpAddr) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let peer = peer.to_canonical();
    allowed.iter().any(|a| a.to_canonical() == peer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::engine::ExecReport;
    use kunlun_common::fix_protocol::build_fix_message;
    use kunlun_common::fix_protocol::dialect::{encode_exec_report, Header};
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::{ExecType, OrdStatus, OrdType, Side, TimeInForce};

    fn exec_report() -> ExecReport {
        ExecReport {
            exec_id: "F202601050000000001".into(),
            order_id: 100_001,
            full_account: "A0010000001".parse::<FullAccount>().unwrap(),
            client_order_id: "CL-1".into(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::New,
            ord_status: OrdStatus::New,
            order_qty: 100_000,
            price: Some(Price::new(108_345, 5).unwrap()),
            last_qty: 0,
            last_px: None,
            cum_qty: 0,
            leaves_qty: 100_000,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 1_767_600_000_123_000,
        }
    }

    fn valid_fix() -> Vec<u8> {
        let h = Header::for_market(Market::Fx, "KUNLUN-ORD", 7, false, 1_767_600_000_123_000);
        encode_exec_report(&exec_report(), &h)
    }

    #[test]
    fn valid_report_passes() {
        let fix = valid_fix();
        let payload = PayloadKind::FixReport.prepend(&fix);
        let body = extract_fix(&payload).unwrap();
        let v = validate_fix(body).unwrap();
        assert_eq!(v.full_account.to_string(), "A0010000001");
        assert_eq!(v.msg_seq_num, 7);
    }

    #[test]
    fn wrong_payload_kind_is_rejected() {
        let payload = PayloadKind::Ver11Reply.prepend(b"x");
        assert_eq!(
            extract_fix(&payload).unwrap_err().reason,
            REASON_UNSUPPORTED_PAYLOAD_KIND
        );
        assert_eq!(
            extract_fix(&[0x7f, 1, 2]).unwrap_err().reason,
            REASON_UNSUPPORTED_PAYLOAD_KIND
        );
        assert_eq!(extract_fix(&[]).unwrap_err().reason, REASON_UNSUPPORTED_PAYLOAD_KIND);
    }

    #[test]
    fn dialect_failures_map_to_reason_codes() {
        // Not FIX.
        assert_eq!(validate_fix(b"hello").unwrap_err().reason, "parse_error");
        // Invalid checksum.
        let mut bad = valid_fix();
        let n = bad.len();
        bad[n - 2] = if bad[n - 2] == b'0' { b'1' } else { b'0' };
        assert_eq!(validate_fix(&bad).unwrap_err().reason, "parse_error");
        // 35=D is not a report.
        let d = build_fix_message(&[
            (35, "D"),
            (49, "A"),
            (56, "B"),
            (34, "1"),
            (57, "A001"),
            (1, "0000001"),
            (37, "1"),
        ]);
        assert_eq!(validate_fix(&d).unwrap_err().reason, "unsupported_msgtype");
        // Missing 57.
        let no57 = build_fix_message(&[
            (35, "8"),
            (49, "KUNLUN-FX"),
            (56, "KUNLUN-ORD"),
            (34, "1"),
            (1, "0000001"),
            (37, "1"),
            (17, "E1"),
            (150, "0"),
            (39, "0"),
        ]);
        assert_eq!(validate_fix(&no57).unwrap_err().reason, "missing_57_or_1");
    }

    #[test]
    fn peer_whitelist() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let other: IpAddr = "0.0.0.0".parse().unwrap();
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(peer_allowed(&[], other));
        assert!(peer_allowed(&[lo], lo));
        assert!(peer_allowed(&[lo], mapped));
        assert!(!peer_allowed(&[lo], other));
    }
}
