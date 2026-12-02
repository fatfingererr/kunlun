// FIX 4.4 tag number constants. Declared centrally to avoid magic numbers
// scattered everywhere; callers use `use kunlun_common::fix_protocol::tags`
// and reference them by semantic name.

// === Standard header and trailer ===
pub const BEGIN_STRING: u32 = 8;
pub const BODY_LENGTH: u32 = 9;
pub const CHECK_SUM: u32 = 10;
pub const MSG_TYPE: u32 = 35;
pub const MSG_SEQ_NUM: u32 = 34;
pub const SENDER_COMP_ID: u32 = 49;
/// SenderSubID: carries the 4-digit fund code on order entry; omitted on reports.
pub const SENDER_SUB_ID: u32 = 50;
pub const TARGET_COMP_ID: u32 = 56;
/// TargetSubID: carries the 4-digit fund code on reports.
pub const TARGET_SUB_ID: u32 = 57;
pub const SENDING_TIME: u32 = 52;
/// PossDupFlag: `Y` on resends.
pub const POSS_DUP_FLAG: u32 = 43;
pub const POSS_RESEND: u32 = 97;
pub const ENCRYPT_METHOD: u32 = 98;

// === Session layer ===
pub const BEGIN_SEQ_NO: u32 = 7;
pub const END_SEQ_NO: u32 = 16;
pub const REF_SEQ_NUM: u32 = 45;
pub const NEW_SEQ_NO: u32 = 36;
pub const HEART_BT_INT: u32 = 108;
pub const TEST_REQ_ID: u32 = 112;
pub const GAP_FILL_FLAG: u32 = 123;
pub const RESET_SEQ_NUM_FLAG: u32 = 141;
/// Text: reject reason or explanatory text.
pub const TEXT: u32 = 58;
/// RawDataLength (length of the Logon authentication data)
pub const RAW_DATA_LENGTH: u32 = 95;
/// RawData (Logon authentication data)
pub const RAW_DATA: u32 = 96;

// === Business messages and reports ===
/// Account: 7-digit account number.
pub const ACCOUNT: u32 = 1;
pub const AVG_PX: u32 = 6;
pub const CL_ORD_ID: u32 = 11;
pub const CUM_QTY: u32 = 14;
pub const EXEC_ID: u32 = 17;
pub const LAST_PX: u32 = 31;
pub const LAST_QTY: u32 = 32;
/// OrderID: kunlun's `order_id` (u64 as a decimal string).
pub const ORDER_ID: u32 = 37;
pub const ORDER_QTY: u32 = 38;
pub const ORD_STATUS: u32 = 39;
pub const ORD_TYPE: u32 = 40;
pub const ORIG_CL_ORD_ID: u32 = 41;
pub const PRICE: u32 = 44;
pub const SIDE: u32 = 54;
pub const SYMBOL: u32 = 55;
pub const TIME_IN_FORCE: u32 = 59;
pub const TRANSACT_TIME: u32 = 60;
pub const ORD_REJ_REASON: u32 = 103;
pub const EXEC_TYPE: u32 = 150;
pub const LEAVES_QTY: u32 = 151;
/// SecurityExchange: required on A-share reports (`XSHG` / `XSHE`).
pub const SECURITY_EXCHANGE: u32 = 207;

// === 35=9 OrderCancelReject ===
pub const CXL_REJ_RESPONSE_TO: u32 = 434;
pub const CXL_REJECT_REASON: u32 = 102;

// === 35=3 Reject ===
pub const REF_TAG_ID: u32 = 371;
pub const REF_MSG_TYPE: u32 = 372;
pub const SESSION_REJECT_REASON: u32 = 373;
