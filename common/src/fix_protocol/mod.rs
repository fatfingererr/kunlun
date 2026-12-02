//! FIX 4.4 message handling: framing, parsing, building, and the Kunlun reporting dialect.
//!
//! FIX provides its own length through BodyLength (tag 9), so no external framing
//! is needed. BeginString (tag 8) and BodyLength determine each message boundary.
//!
//! ```text
//! 8=FIX.4.4\x01  9=100\x01  35=8\x01...other fields...\x01  10=123\x01
//! │              │          │                           │
//! │              │          └─ Body (length specified by tag 9) ─┘
//! │              └─ BodyLength
//! └─ BeginString
//! ```
//!
//! Total length is `len("8=...SOH") + len("9=...SOH") + body_length + 7`;
//! the final seven bytes are `10=XXX\x01`.
//!
//! Submodules:
//! - `framing`, `message`, `msg_type`, `stream`: Framing and parsing.
//! - `builder`: Lightweight message builder and linear tag lookup.
//! - `pretty`: Structural checks and log-friendly rendering.
//! - `exec_report`: Single-pass 35=8/35=9 field decoding.
//! - `identifiers`: Newtypes for fund, account, and order identifiers.
//! - `decimal`: Price formatting and parsing with `(mantissa, scale)`, without floats.
//! - `dialect`: Kunlun FIX 4.4 reporting dialect encoding, validation, and deduplication keys.
//! - `dedup`: trading day of a report and the reply dedup set grouped by trading day.

#[cfg(test)]
use std::collections::HashMap;

pub mod builder;
pub mod decimal;
pub mod dedup;
pub mod dialect;
pub mod exec_report;
pub mod identifiers;
pub mod pretty;
pub mod tags;

mod framing;
mod message;
mod msg_type;
mod stream;

pub use builder::{build_fix_message, field_lookup_bytes};
pub use pretty::{find_frame_end, is_valid_fix_44, pretty_fix};

/// FIX field delimiter (SOH, ASCII 0x01), defined in [`crate::calc::framing`].
pub use crate::calc::framing::FIX_SOH;

pub use framing::{compute_checksum, is_fix_packet};
pub(crate) use framing::{extract_checksum, find_soh, is_checksum_tag, parse_body_length};
pub use message::{FixMessage, FixPacket};
pub use msg_type::FixMsgType;
pub use stream::FixStreamParser;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_fix_packet() {
        // Valid FIX packet.
        assert!(is_fix_packet(b"8=FIX.4.4\x019=100\x01..."));

        // Non-FIX packet.
        assert!(!is_fix_packet(b"102..."));
        assert!(!is_fix_packet(b"7"));
        assert!(!is_fix_packet(b"9"));

        // Boundary cases.
        assert!(!is_fix_packet(b"8")); // One character.
        assert!(!is_fix_packet(b"")); // Empty data.
        assert!(is_fix_packet(b"8=")); // Exactly two characters.
    }

    #[test]
    fn test_fix_msg_type_from_str() {
        assert_eq!(FixMsgType::parse_msg_type("D"), FixMsgType::NewOrderSingle);
        assert_eq!(FixMsgType::parse_msg_type("8"), FixMsgType::ExecutionReport);
        assert_eq!(FixMsgType::parse_msg_type("A"), FixMsgType::Logon);
        assert_eq!(FixMsgType::parse_msg_type("5"), FixMsgType::Logout);
        assert_eq!(
            FixMsgType::parse_msg_type("UNKNOWN"),
            FixMsgType::Unknown("UNKNOWN".to_string())
        );
    }

    #[test]
    fn test_parse_msg_type_g() {
        // MsgType=G is OrderCancelReplaceRequest.
        assert_eq!(FixMsgType::parse_msg_type("G"), FixMsgType::OrderCancelReplaceRequest);
    }

    #[test]
    fn test_fix_msg_type_to_str() {
        assert_eq!(FixMsgType::NewOrderSingle.as_str(), "D");
        assert_eq!(FixMsgType::ExecutionReport.as_str(), "8");
        assert_eq!(FixMsgType::Logon.as_str(), "A");
        assert_eq!(FixMsgType::Unknown("XYZ".to_string()).as_str(), "XYZ");
    }

    #[test]
    fn test_as_str_g() {
        assert_eq!(FixMsgType::OrderCancelReplaceRequest.as_str(), "G");
    }

    // ============ Stream parser tests ============

    #[test]
    fn test_find_soh() {
        let data = b"8=FIX.4.4\x019=100\x01";
        assert_eq!(find_soh(data, 0), Some(10)); // After "8=FIX.4.4\x01".
        assert_eq!(find_soh(data, 10), Some(16)); // After "9=100\x01" (five chars plus SOH).
        assert_eq!(find_soh(data, 16), None); // Not found.
    }

    #[test]
    fn test_parse_body_length() {
        assert_eq!(parse_body_length(b"9=123").unwrap(), 123);
        assert_eq!(parse_body_length(b"9=5").unwrap(), 5);
        assert!(parse_body_length(b"10=123").is_err()); // Wrong tag.
        assert!(parse_body_length(b"9=abc").is_err()); // Nonnumeric value.
    }

    #[test]
    fn test_is_checksum_tag() {
        assert!(is_checksum_tag(b"10=123\x01"));
        assert!(!is_checksum_tag(b"9=100\x01"));
        assert!(!is_checksum_tag(b"1"));
    }

    #[test]
    fn test_stream_parser_basic() {
        let mut parser = FixStreamParser::new();

        // Simulate a complete message: 8=FIX.4.4\x01 9=5\x01 35=A\x01 10=163\x01.
        // BeginString: "8=FIX.4.4\x01" = 10 bytes
        // BodyLength: "9=5\x01" = 4 bytes (9=5 + SOH)
        // Body: "35=A\x01" = 5 bytes
        // CheckSum: "10=163\x01" = 7 bytes
        // Total: 10 + 4 + 5 + 7 = 26 bytes
        let data = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        parser.append(data);

        let msg = parser.try_parse_next().unwrap();
        assert!(msg.is_some());

        let msg = msg.unwrap();
        assert_eq!(msg.body_length, 5);
        assert_eq!(msg.raw_bytes.len(), 26); // 10 + 4 + 5 + 7

        assert!(parser.is_empty());
    }

    #[test]
    fn test_stream_parser_partial_then_complete() {
        let mut parser = FixStreamParser::new();

        // First pass: only partial data received.
        parser.append(b"8=FIX.4.4\x019=5\x01");
        assert!(parser.try_parse_next().unwrap().is_none()); // More data needed.

        // Second pass: remaining data received.
        parser.append(b"35=A\x0110=163\x01");
        let msg = parser.try_parse_next().unwrap();
        assert!(msg.is_some());
    }

    #[test]
    fn test_stream_parser_multiple_messages() {
        let mut parser = FixStreamParser::new();

        // Two concatenated messages.
        parser.append(
            b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01\
              8=FIX.4.4\x019=5\x0135=0\x0110=161\x01",
        );

        let messages = parser.parse_all_available().unwrap();
        assert_eq!(messages.len(), 2);
        assert!(parser.is_empty());
    }

    #[test]
    fn test_fix_packet_parse_single() {
        let data = b"8=FIX.4.4\x019=5\x0135=D\x0110=162\x01";
        let packet = FixPacket::parse(data).unwrap();
        assert_eq!(packet.message_count(), 1);
    }

    #[test]
    fn test_fix_packet_parse_multiple() {
        let data = b"8=FIX.4.4\x019=5\x0135=D\x0110=162\x01\
                     8=FIX.4.4\x019=5\x0135=8\x0110=158\x01";
        let packet = FixPacket::parse(data).unwrap();
        assert_eq!(packet.message_count(), 2);
    }

    #[test]
    fn test_fix_packet_parse_empty() {
        let data = b"";
        let result = FixPacket::parse(data);
        assert!(result.is_err());
    }

    #[test]
    fn test_fix_packet_parse_trailing_garbage() {
        let data = b"8=FIX.4.4\x019=5\x0135=D\x0110=162\x01garbage";
        let result = FixPacket::parse(data);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        // Invalid trailing data reports an invalid FIX prefix or unparsed bytes,
        // because parse_all_available attempts to parse the remainder.
        assert!(
            err_msg.contains("invalid FIX prefix") || err_msg.contains("unparsed bytes"),
            "Expected error about invalid FIX format, got: {}",
            err_msg
        );
    }

    // ============ Message parsing and serialization tests ============

    #[test]
    fn test_compute_checksum() {
        // Example: 8=FIX.4.4\x01 9=5\x01 35=A\x01.
        let data = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        let checksum = compute_checksum(data);

        // Verify that the checksum has three digits.
        assert_eq!(checksum.len(), 3);
        assert!(checksum.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn test_extract_checksum() {
        let data = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        let checksum = extract_checksum(data).unwrap();
        assert_eq!(checksum, "163");
    }

    #[test]
    fn test_fix_message_parse_basic() {
        let data = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        let msg = FixMessage::parse(data).unwrap();

        assert_eq!(msg.begin_string, "FIX.4.4");
        assert_eq!(msg.body_length, 5);
        assert_eq!(msg.msg_type, FixMsgType::Logon);
        assert_eq!(msg.checksum, "163");
    }

    #[test]
    fn test_fix_message_parse_with_fields() {
        // 8=FIX.4.4\x01 9=20\x01 35=D\x01 49=SENDER\x01 56=TARGET\x01 10=XXX\x01
        let data = b"8=FIX.4.4\x019=20\x0135=D\x0149=SENDER\x0156=TARGET\x0110=000\x01";
        let msg = FixMessage::parse(data).unwrap();

        assert_eq!(msg.msg_type, FixMsgType::NewOrderSingle);
        assert_eq!(msg.get_field(tags::SENDER_COMP_ID), Some("SENDER"));
        assert_eq!(msg.get_field(tags::TARGET_COMP_ID), Some("TARGET"));
    }

    #[test]
    fn test_fix_message_verify_checksum() {
        // Use a correctly computed checksum: build and serialize a simple message first.
        let fields = HashMap::new();
        let msg = FixMessage {
            begin_string: "FIX.4.4".to_string(),
            body_length: 5,
            msg_type: FixMsgType::Logon,
            fields,
            checksum: "000".to_string(),
            raw_bytes: Vec::new(),
        };

        let serialized = msg.serialize();
        let parsed = FixMessage::parse(&serialized).unwrap();

        // The serialized message should have the correct checksum.
        assert!(parsed.verify_checksum());
    }

    #[test]
    fn test_fix_message_serialize_round_trip() {
        let data = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        let msg = FixMessage::parse(data).unwrap();

        let serialized = msg.serialize();
        let msg2 = FixMessage::parse(&serialized).unwrap();

        assert_eq!(msg.begin_string, msg2.begin_string);
        assert_eq!(msg.msg_type, msg2.msg_type);
        // Fields may match even when their order differs.
        assert_eq!(msg.fields.len(), msg2.fields.len());
    }

    #[test]
    fn test_stream_parser_with_full_parse() {
        let mut parser = FixStreamParser::new();

        // Complete FIX message.
        let data = b"8=FIX.4.4\x019=5\x0135=A\x0110=163\x01";
        parser.append(data);

        let msg = parser.try_parse_next().unwrap().unwrap();

        // Verify complete parsing.
        assert_eq!(msg.begin_string, "FIX.4.4");
        assert_eq!(msg.msg_type, FixMsgType::Logon);
        assert_eq!(msg.body_length, 5);
    }

    // ============================================================
    // Tags module: sanity checks for expanded tag constants.
    // ============================================================

    #[test]
    fn tags_match_fix_4_4_standard_numbers() {
        // Standard header and trailer.
        assert_eq!(tags::BEGIN_STRING, 8);
        assert_eq!(tags::BODY_LENGTH, 9);
        assert_eq!(tags::CHECK_SUM, 10);
        assert_eq!(tags::MSG_TYPE, 35);
        assert_eq!(tags::MSG_SEQ_NUM, 34);
        // CompID / SubID
        assert_eq!(tags::SENDER_COMP_ID, 49);
        assert_eq!(tags::SENDER_SUB_ID, 50);
        assert_eq!(tags::TARGET_COMP_ID, 56);
        assert_eq!(tags::TARGET_SUB_ID, 57);
        // Sending / encrypt / poss dup
        assert_eq!(tags::SENDING_TIME, 52);
        assert_eq!(tags::POSS_DUP_FLAG, 43);
        assert_eq!(tags::POSS_RESEND, 97);
        assert_eq!(tags::ENCRYPT_METHOD, 98);
    }

    #[test]
    fn tags_cover_session_level_message_fields() {
        assert_eq!(tags::BEGIN_SEQ_NO, 7);
        assert_eq!(tags::END_SEQ_NO, 16);
        assert_eq!(tags::REF_SEQ_NUM, 45);
        assert_eq!(tags::NEW_SEQ_NO, 36);
        assert_eq!(tags::HEART_BT_INT, 108);
        assert_eq!(tags::TEST_REQ_ID, 112);
        assert_eq!(tags::GAP_FILL_FLAG, 123);
        assert_eq!(tags::RESET_SEQ_NUM_FLAG, 141);
        assert_eq!(tags::TEXT, 58);
        assert_eq!(tags::RAW_DATA_LENGTH, 95);
        assert_eq!(tags::RAW_DATA, 96);
    }

    #[test]
    fn tags_cover_business_and_exec_report_fields() {
        assert_eq!(tags::ACCOUNT, 1);
        assert_eq!(tags::AVG_PX, 6);
        assert_eq!(tags::CL_ORD_ID, 11);
        assert_eq!(tags::CUM_QTY, 14);
        assert_eq!(tags::EXEC_ID, 17);
        assert_eq!(tags::LAST_PX, 31);
        assert_eq!(tags::LAST_QTY, 32);
        assert_eq!(tags::ORDER_ID, 37);
        assert_eq!(tags::ORDER_QTY, 38);
        assert_eq!(tags::ORD_STATUS, 39);
        assert_eq!(tags::ORD_TYPE, 40);
        assert_eq!(tags::ORIG_CL_ORD_ID, 41);
        assert_eq!(tags::PRICE, 44);
        assert_eq!(tags::SIDE, 54);
        assert_eq!(tags::SYMBOL, 55);
        assert_eq!(tags::TIME_IN_FORCE, 59);
        assert_eq!(tags::TRANSACT_TIME, 60);
        assert_eq!(tags::ORD_REJ_REASON, 103);
        assert_eq!(tags::EXEC_TYPE, 150);
        assert_eq!(tags::LEAVES_QTY, 151);
    }

    #[test]
    fn tags_cover_cancel_reject_and_session_reject_fields() {
        // Tags associated with 35=9 OrderCancelReject.
        assert_eq!(tags::CXL_REJ_RESPONSE_TO, 434);
        assert_eq!(tags::CXL_REJECT_REASON, 102);
        // Tags associated with 35=3 SessionReject.
        assert_eq!(tags::REF_TAG_ID, 371);
        assert_eq!(tags::REF_MSG_TYPE, 372);
        assert_eq!(tags::SESSION_REJECT_REASON, 373);
    }

    #[test]
    fn tags_cover_dialect_specific_fields() {
        assert_eq!(tags::SECURITY_EXCHANGE, 207);
        assert_eq!(tags::ORD_REJ_REASON, 103);
        assert_eq!(tags::CXL_REJECT_REASON, 102);
    }

    #[test]
    fn tags_no_accidental_duplicates_among_business_set() {
        // Check that common business tags are unique with a HashSet.
        let xs = [
            tags::ACCOUNT,
            tags::AVG_PX,
            tags::CL_ORD_ID,
            tags::CUM_QTY,
            tags::EXEC_ID,
            tags::LAST_PX,
            tags::LAST_QTY,
            tags::ORDER_ID,
            tags::ORDER_QTY,
            tags::ORD_STATUS,
            tags::ORD_TYPE,
            tags::ORIG_CL_ORD_ID,
            tags::PRICE,
            tags::SIDE,
            tags::SYMBOL,
            tags::TIME_IN_FORCE,
            tags::TRANSACT_TIME,
            tags::EXEC_TYPE,
            tags::LEAVES_QTY,
            tags::TEXT,
        ];
        let unique: std::collections::HashSet<u32> = xs.iter().copied().collect();
        assert_eq!(unique.len(), xs.len());
    }

    // ============================================================
    // FixMsgType: round trip, BusinessReject, name, and is_session_level tests.
    // ============================================================

    #[test]
    fn fix_msg_type_round_trip_all_known_variants() {
        // For every known wire value, parse(x).as_str() must equal x.
        for wire in &["0", "1", "2", "3", "4", "5", "A", "D", "8", "F", "G", "9", "j"] {
            let parsed = FixMsgType::parse_msg_type(wire);
            assert_eq!(parsed.as_str(), *wire);
            // It must not be Unknown.
            assert!(!matches!(parsed, FixMsgType::Unknown(_)));
        }
    }

    #[test]
    fn fix_msg_type_business_reject_lowercase_j() {
        // 35=j BusinessMessageReject is lowercase and differs from 35=J.
        assert_eq!(FixMsgType::parse_msg_type("j"), FixMsgType::BusinessReject);
        // Uppercase "J" is not BusinessReject and should be Unknown.
        match FixMsgType::parse_msg_type("J") {
            FixMsgType::Unknown(s) => assert_eq!(s, "J"),
            other => panic!("expected Unknown(\"J\"), got {:?}", other),
        }
    }

    #[test]
    fn fix_msg_type_name_returns_human_label() {
        assert_eq!(FixMsgType::Heartbeat.name(), "Heartbeat");
        assert_eq!(FixMsgType::Logon.name(), "Logon");
        assert_eq!(FixMsgType::NewOrderSingle.name(), "NewOrderSingle");
        assert_eq!(FixMsgType::ExecutionReport.name(), "ExecutionReport");
        assert_eq!(FixMsgType::OrderCancelRequest.name(), "OrderCancelRequest");
        assert_eq!(FixMsgType::OrderCancelReplaceRequest.name(), "OrderCancelReplace");
        assert_eq!(FixMsgType::OrderCancelReject.name(), "OrderCancelReject");
        assert_eq!(FixMsgType::BusinessReject.name(), "BusinessReject");
        assert_eq!(FixMsgType::Reject.name(), "SessionReject");
        // Unknown type names are "?" and do not expose the raw wire value.
        assert_eq!(FixMsgType::Unknown("XYZ".into()).name(), "?");
    }

    #[test]
    fn fix_msg_type_is_session_level_classifies_correctly() {
        // session-level
        for v in &[
            FixMsgType::Heartbeat,
            FixMsgType::TestRequest,
            FixMsgType::ResendRequest,
            FixMsgType::Reject,
            FixMsgType::SequenceReset,
            FixMsgType::Logout,
            FixMsgType::Logon,
        ] {
            assert!(v.is_session_level(), "{:?} should be session-level", v);
        }
        // business-level
        for v in &[
            FixMsgType::NewOrderSingle,
            FixMsgType::ExecutionReport,
            FixMsgType::OrderCancelRequest,
            FixMsgType::OrderCancelReplaceRequest,
            FixMsgType::OrderCancelReject,
            FixMsgType::BusinessReject,
        ] {
            assert!(!v.is_session_level(), "{:?} should be business-level", v);
        }
        // Unknown is not considered session-level.
        assert!(!FixMsgType::Unknown("X".into()).is_session_level());
    }

    #[test]
    fn fix_msg_type_unknown_preserves_original_wire_text() {
        // Unknown must retain the complete raw string for logging.
        for raw in &["Z", "AB", "?", "", "k"] {
            let v = FixMsgType::parse_msg_type(raw);
            match v {
                FixMsgType::Unknown(s) => assert_eq!(s, *raw),
                other => panic!("expected Unknown({:?}), got {:?}", raw, other),
            }
        }
    }

    #[test]
    fn fix_msg_type_eq_is_meaningful_for_unknown() {
        // Unknown carries a value, and equality compares its string.
        assert_eq!(FixMsgType::Unknown("AA".into()), FixMsgType::Unknown("AA".into()));
        assert!(FixMsgType::Unknown("AA".into()) != FixMsgType::Unknown("BB".into()));
    }

    #[test]
    fn fix_msg_type_distinguishes_session_reject_from_business_reject() {
        // FIX 4.4 uses separate rejection types: 35=3 for session-level errors
        // and 35=j for business-level errors.
        let session_reject = FixMsgType::parse_msg_type("3");
        let business_reject = FixMsgType::parse_msg_type("j");
        assert!(session_reject != business_reject);
        assert_eq!(session_reject.as_str(), "3");
        assert_eq!(business_reject.as_str(), "j");
    }
}
