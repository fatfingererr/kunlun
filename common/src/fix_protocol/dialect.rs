//! Kunlun FIX 4.4 reporting dialect: encoding, validation, decoding, and deduplication keys.
//!
//! Every report entering reply is a 35=8 or 35=9 message in this dialect. Responsibilities:
//!
//! | Consumer | Functions |
//! |---|---|
//! | order (produces reports) | [`encode_exec_report`], [`encode_cancel_reject`], [`encode_output`] |
//! | reply (entry validation) | [`validate_report`] |
//! | account and client tools (decode and deduplicate) | [`decode_report`], [`dedup_key`] |
//!
//! # Header (shared by 35=8 and 35=9)
//!
//! | Tag | Value |
//! |---|---|
//! | 8 | `FIX.4.4` |
//! | 35 | `8` or `9` |
//! | 49 | `KUNLUN-FX` (FX engine) or `KUNLUN-CNA` (A-share engine) |
//! | 56 | `KUNLUN-ORD` (configurable) |
//! | 34 | Increments daily per (49,56); persisted by order and reused on resend |
//! | 43 | `Y` on resend; absent on first send |
//! | 52 | UTC `YYYYMMDD-HH:MM:SS.sss` |
//! | 57 | Four-character fund code |
//!
//! # 35=8 body
//!
//! `1` seven-digit account, `37` order_id, `11`, `41` (when 150 is 4 or 5),
//! `17` ExecID, `150`, `39`, `55` (no padding), `207` (A-shares: `XSHG`/`XSHE`),
//! `54`, `38`, `40`, `44` (limit price), `59`, `14`, `151`, `6`, `31`/`32` (150=F),
//! `60` UTC, and `58`/`103` (rejection).
//!
//! # Quantity fields (FIX 4.4)
//!
//! | Tag | Meaning |
//! |---|---|
//! | 38 OrderQty | Order quantity; new total after a successful replace (150=5), retained in terminal reports |
//! | 14 CumQty | Cumulative filled quantity |
//! | 151 LeavesQty | Remaining executable quantity |
//!
//! - Active (39=0/1/2): `38 = 14 + 151`.
//! - Terminal (150=4 canceled, C expired, 8 rejected, or 3 done for day):
//!   `151 = 0` and `14 <= 38`; canceled or expired quantity is `38 - 14`.
//!
//! [`check_quantities`] applies these rules to a decoded 35=8 report;
//! [`validate_report`] does not check quantities.
//!
//! # 35=9 body
//!
//! `1`, `37`, `11`, `41`, `39`, `434` (1 cancel, 2 replace), `102`, `58`, `60`.
//! A 35=9 report has no tag 17; deduplication uses (49,56,34).
//!
//! # Entry validation ([`validate_report`])
//!
//! Requires `8=FIX.4.4`, valid BodyLength and checksum, `35 ∈ {8, 9}`, and tags
//! 49/56/34 with numeric 34. Tag 57 must be four alphanumeric characters, tag 1
//! seven digits, and tag 37 nonempty. For 35=8, tag 17 must be nonempty and 150/39
//! must have valid FIX 4.4 values (FIX 4.2 `150=1`/`150=2` are rejected).

use chrono::{DateTime, NaiveDateTime, Utc};

use crate::account_id::FullAccount;
use crate::engine::{
    CancelReject, CxlRejResponseTo, EngineOutput, ExecReport, ExecType, OrdStatus, OrdType, Side, TimeInForce,
};
use crate::fix_protocol::builder::build_fix_message;
use crate::fix_protocol::decimal::{format_price, parse_price};
use crate::fix_protocol::exec_report::for_each_field;
use crate::fix_protocol::tags;
use crate::market::{classify_symbol, Exchange, Market, Price};

/// FIX BeginString value.
pub const BEGIN_STRING: &str = "FIX.4.4";
/// SenderCompID for the FX engine.
pub const SENDER_COMP_ID_FX: &str = "KUNLUN-FX";
/// SenderCompID for the A-share engine.
pub const SENDER_COMP_ID_CNA: &str = "KUNLUN-CNA";
/// Default TargetCompID for the order service.
pub const DEFAULT_TARGET_COMP_ID: &str = "KUNLUN-ORD";

/// SenderCompID for the given market.
pub const fn sender_comp_id(market: Market) -> &'static str {
    market.fix_sender_comp_id()
}

/// Variable fields in a report header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    /// Tag 49
    pub sender: &'a str,
    /// Tag 56
    pub target: &'a str,
    /// Tag 34
    pub seq: u64,
    /// Tag 43: `true` for a resend.
    pub poss_dup: bool,
    /// Tag 52: sending time in Unix microseconds.
    pub sending_time_us: i64,
}

impl<'a> Header<'a> {
    /// Build a header with the market's Tag 49 and the specified Tag 56.
    pub fn for_market(market: Market, target: &'a str, seq: u64, poss_dup: bool, sending_time_us: i64) -> Self {
        Self {
            sender: sender_comp_id(market),
            target,
            seq,
            poss_dup,
            sending_time_us,
        }
    }
}

/// Format Unix microseconds as a FIX UTC timestamp, `YYYYMMDD-HH:MM:SS.sss`.
pub fn format_utc_timestamp(us: i64) -> String {
    match DateTime::<Utc>::from_timestamp_micros(us) {
        Some(dt) => dt.format("%Y%m%d-%H:%M:%S%.3f").to_string(),
        None => "19700101-00:00:00.000".to_string(),
    }
}

/// Parse a FIX UTC timestamp with optional fractional seconds into Unix microseconds.
pub fn parse_utc_timestamp(s: &str) -> Option<i64> {
    NaiveDateTime::parse_from_str(s, "%Y%m%d-%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y%m%d-%H:%M:%S"))
        .ok()
        .map(|dt| dt.and_utc().timestamp_micros())
}

fn push_header(fields: &mut Vec<(u32, String)>, msg_type: &str, h: &Header<'_>, fund: &str) {
    fields.push((tags::MSG_TYPE, msg_type.to_string()));
    fields.push((tags::SENDER_COMP_ID, h.sender.to_string()));
    fields.push((tags::TARGET_COMP_ID, h.target.to_string()));
    fields.push((tags::MSG_SEQ_NUM, h.seq.to_string()));
    if h.poss_dup {
        fields.push((tags::POSS_DUP_FLAG, "Y".to_string()));
    }
    fields.push((tags::SENDING_TIME, format_utc_timestamp(h.sending_time_us)));
    fields.push((tags::TARGET_SUB_ID, fund.to_string()));
}

fn build(fields: &[(u32, String)]) -> Vec<u8> {
    let refs: Vec<(u32, &str)> = fields.iter().map(|(t, v)| (*t, v.as_str())).collect();
    build_fix_message(&refs)
}

/// Encode a 35=8 Execution Report.
pub fn encode_exec_report(er: &ExecReport, h: &Header<'_>) -> Vec<u8> {
    let mut f: Vec<(u32, String)> = Vec::with_capacity(32);
    push_header(&mut f, "8", h, er.full_account.fund_str());
    f.push((tags::ACCOUNT, er.full_account.account_str().to_string()));
    f.push((tags::ORDER_ID, er.order_id.to_string()));
    f.push((tags::CL_ORD_ID, er.client_order_id.clone()));
    if let Some(orig) = &er.orig_client_order_id {
        f.push((tags::ORIG_CL_ORD_ID, orig.clone()));
    }
    f.push((tags::EXEC_ID, er.exec_id.clone()));
    f.push((tags::EXEC_TYPE, er.exec_type.as_fix().to_string()));
    f.push((tags::ORD_STATUS, er.ord_status.as_fix().to_string()));
    f.push((tags::SYMBOL, er.symbol.clone()));
    if let Some(ex) = er.exchange {
        f.push((tags::SECURITY_EXCHANGE, ex.mic().to_string()));
    }
    f.push((tags::SIDE, er.side.as_fix().to_string()));
    f.push((tags::ORDER_QTY, er.order_qty.to_string()));
    f.push((tags::ORD_TYPE, er.ord_type.as_fix().to_string()));
    if let Some(px) = &er.price {
        f.push((tags::PRICE, format_price(px)));
    }
    f.push((tags::TIME_IN_FORCE, er.tif.as_fix().to_string()));
    f.push((tags::CUM_QTY, er.cum_qty.to_string()));
    f.push((tags::LEAVES_QTY, er.leaves_qty.to_string()));
    f.push((
        tags::AVG_PX,
        er.avg_px.as_ref().map_or_else(|| "0".to_string(), format_price),
    ));
    if er.exec_type == ExecType::Trade {
        f.push((
            tags::LAST_PX,
            er.last_px.as_ref().map_or_else(|| "0".to_string(), format_price),
        ));
        f.push((tags::LAST_QTY, er.last_qty.to_string()));
    }
    f.push((tags::TRANSACT_TIME, format_utc_timestamp(er.transact_time_us)));
    if let Some(text) = &er.text {
        f.push((tags::TEXT, text.clone()));
    }
    if let Some(reason) = er.ord_rej_reason {
        f.push((tags::ORD_REJ_REASON, reason.to_string()));
    }
    build(&f)
}

/// Encode a 35=9 Order Cancel Reject.
pub fn encode_cancel_reject(cr: &CancelReject, h: &Header<'_>) -> Vec<u8> {
    let mut f: Vec<(u32, String)> = Vec::with_capacity(20);
    push_header(&mut f, "9", h, cr.full_account.fund_str());
    f.push((tags::ACCOUNT, cr.full_account.account_str().to_string()));
    f.push((tags::ORDER_ID, cr.order_id.to_string()));
    f.push((tags::CL_ORD_ID, cr.client_order_id.clone()));
    f.push((tags::ORIG_CL_ORD_ID, cr.orig_client_order_id.clone()));
    f.push((tags::ORD_STATUS, cr.ord_status.as_fix().to_string()));
    f.push((tags::CXL_REJ_RESPONSE_TO, cr.response_to.as_fix().to_string()));
    f.push((tags::CXL_REJECT_REASON, cr.reason.to_string()));
    f.push((tags::TEXT, cr.text.clone()));
    f.push((tags::TRANSACT_TIME, format_utc_timestamp(cr.transact_time_us)));
    build(&f)
}

/// Encode the appropriate report for the engine output variant.
pub fn encode_output(out: &EngineOutput, h: &Header<'_>) -> Vec<u8> {
    match out {
        EngineOutput::Exec(er) => encode_exec_report(er, h),
        EngineOutput::CancelReject(cr) => encode_cancel_reject(cr, h),
    }
}

/// Report deduplication key from (49, 56, 34), matching [`crate::risk_management::exchange_reply_seq`].
pub fn dedup_key(sender_comp_id: &str, target_comp_id: &str, msg_seq_num: u64) -> u64 {
    crate::risk_management::exchange_reply_seq(sender_comp_id, target_comp_id, msg_seq_num)
}

/// Dialect validation error used by reply to select a dead-letter reason.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DialectError {
    /// Message does not begin with `8=FIX.4.4`.
    #[error("BeginString is not FIX.4.4")]
    NotFix44,
    /// Invalid framing, such as missing Tag 9 or 10 or a length mismatch.
    #[error("malformed message: {0}")]
    Framing(String),
    /// Checksum mismatch.
    #[error("checksum mismatch: declared {declared}, actual {actual}")]
    BadChecksum {
        /// Value declared in the message.
        declared: String,
        /// Recomputed value.
        actual: String,
    },
    /// Tag 35 is neither 8 nor 9.
    #[error("unsupported MsgType {0:?}")]
    UnsupportedMsgType(String),
    /// A required tag is missing or empty.
    #[error("missing required tag {0}")]
    MissingTag(u32),
    /// Tag 57 is not four alphanumeric characters.
    #[error("invalid fund in Tag 57: {0:?}")]
    InvalidFund(String),
    /// Tag 1 is not seven digits.
    #[error("invalid account in Tag 1: {0:?}")]
    InvalidAccount(String),
    /// Invalid field value.
    #[error("invalid value {value:?} for Tag {tag}")]
    InvalidValue {
        /// tag
        tag: u32,
        /// Field value.
        value: String,
    },
    /// Tags 38, 14, and 151 violate the FIX 4.4 quantity relationship.
    #[error("inconsistent quantities: 38={order_qty} 14={cum_qty} 151={leaves_qty} closing={closing}")]
    QtyMismatch {
        /// Tag 38
        order_qty: u64,
        /// Tag 14
        cum_qty: u64,
        /// Tag 151
        leaves_qty: u64,
        /// Whether the report closes the order.
        closing: bool,
    },
}

impl DialectError {
    /// Short reason code for the dead-letter queue.
    pub fn reason_code(&self) -> &'static str {
        match self {
            DialectError::NotFix44 | DialectError::Framing(_) | DialectError::BadChecksum { .. } => "parse_error",
            DialectError::UnsupportedMsgType(_) => "unsupported_msgtype",
            DialectError::InvalidFund(_) | DialectError::InvalidAccount(_) => "missing_57_or_1",
            DialectError::MissingTag(t) if *t == tags::TARGET_SUB_ID || *t == tags::ACCOUNT => "missing_57_or_1",
            DialectError::MissingTag(_) => "missing_tag",
            DialectError::InvalidValue { .. } | DialectError::QtyMismatch { .. } => "invalid_value",
        }
    }
}

/// Validate 35=8 quantities under FIX 4.4: active orders satisfy `38 = 14 + 151`;
/// terminal reports (4/C/8/3) require `151 = 0` and `14 <= 38`.
pub fn check_quantities(er: &ExecReport) -> Result<(), DialectError> {
    if er.qty_consistent() {
        return Ok(());
    }
    Err(DialectError::QtyMismatch {
        order_qty: er.order_qty,
        cum_qty: er.cum_qty,
        leaves_qty: er.leaves_qty,
        closing: er.is_closing(),
    })
}

/// Report message type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportType {
    /// 35=8
    ExecutionReport,
    /// 35=9
    OrderCancelReject,
}

/// Report summary that passed entry validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReport {
    /// Report type.
    pub report_type: ReportType,
    /// Tag 49
    pub sender_comp_id: String,
    /// Tag 56
    pub target_comp_id: String,
    /// Tag 34
    pub msg_seq_num: u64,
    /// Whether Tag 43 is `Y`.
    pub poss_dup: bool,
    /// Tag 57 + Tag 1
    pub full_account: FullAccount,
    /// Tag 37
    pub order_id: String,
    /// Tag 11, which may be empty.
    pub cl_ord_id: String,
    /// Tag 17 (`None` for 35=9).
    pub exec_id: Option<String>,
    /// Deduplication key from (49, 56, 34).
    pub dedup_key: u64,
}

impl ValidatedReport {
    /// Parse Tag 37 as `u64`, returning `None` if it is not numeric.
    pub fn order_id_u64(&self) -> Option<u64> {
        self.order_id.parse().ok()
    }
}

/// Validate BeginString, BodyLength, and checksum.
fn check_framing(raw: &[u8]) -> Result<(), DialectError> {
    const PREFIX: &[u8] = b"8=FIX.4.4\x01";
    if !raw.starts_with(PREFIX) {
        return Err(DialectError::NotFix44);
    }
    if raw.len() < PREFIX.len() + 7 || raw[raw.len() - 1] != 0x01 {
        return Err(DialectError::Framing("does not end with SOH".into()));
    }
    let trailer_start = raw.len() - 7;
    let trailer = &raw[trailer_start..];
    if !trailer.starts_with(b"10=") || raw[trailer_start - 1] != 0x01 {
        return Err(DialectError::Framing("trailing 10= not found".into()));
    }
    let declared = std::str::from_utf8(&trailer[3..6]).unwrap_or("").to_string();
    let sum: u32 = raw[..trailer_start].iter().map(|&b| u32::from(b)).sum();
    let actual = format!("{:03}", sum % 256);
    if declared != actual {
        return Err(DialectError::BadChecksum { declared, actual });
    }
    let rest = &raw[PREFIX.len()..];
    if !rest.starts_with(b"9=") {
        return Err(DialectError::Framing("second field is not 9=".into()));
    }
    let soh = rest
        .iter()
        .position(|&b| b == 0x01)
        .ok_or_else(|| DialectError::Framing("9= field is not terminated".into()))?;
    let body_len: usize = std::str::from_utf8(&rest[2..soh])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| DialectError::Framing("BodyLength is not a number".into()))?;
    let body_start = PREFIX.len() + soh + 1;
    if body_start > trailer_start || trailer_start - body_start != body_len {
        return Err(DialectError::Framing(format!(
            "BodyLength declares {body_len}, actual {}",
            trailer_start.saturating_sub(body_start)
        )));
    }
    Ok(())
}

/// Field map that retains only the first occurrence of each tag.
struct Fields<'a> {
    pairs: Vec<(u32, &'a str)>,
}

impl<'a> Fields<'a> {
    fn parse(raw: &'a [u8]) -> Self {
        let mut pairs: Vec<(u32, &'a str)> = Vec::with_capacity(40);
        for field in raw.split(|&b| b == 0x01) {
            let Some(eq) = field.iter().position(|&b| b == b'=') else {
                continue;
            };
            let Ok(tag_str) = std::str::from_utf8(&field[..eq]) else {
                continue;
            };
            let Ok(tag) = tag_str.parse::<u32>() else {
                continue;
            };
            let Ok(value) = std::str::from_utf8(&field[eq + 1..]) else {
                continue;
            };
            if !pairs.iter().any(|(t, _)| *t == tag) {
                pairs.push((tag, value));
            }
        }
        Self { pairs }
    }

    fn get(&self, tag: u32) -> Option<&'a str> {
        self.pairs
            .iter()
            .find(|(t, v)| *t == tag && !v.is_empty())
            .map(|(_, v)| *v)
    }

    fn require(&self, tag: u32) -> Result<&'a str, DialectError> {
        self.get(tag).ok_or(DialectError::MissingTag(tag))
    }

    fn u64(&self, tag: u32) -> Result<u64, DialectError> {
        let v = self.require(tag)?;
        v.parse().map_err(|_| DialectError::InvalidValue {
            tag,
            value: v.to_string(),
        })
    }

    fn u64_or_zero(&self, tag: u32) -> Result<u64, DialectError> {
        match self.get(tag) {
            None => Ok(0),
            Some(v) => v.parse().map_err(|_| DialectError::InvalidValue {
                tag,
                value: v.to_string(),
            }),
        }
    }

    fn price(&self, tag: u32) -> Result<Option<Price>, DialectError> {
        match self.get(tag) {
            None => Ok(None),
            Some(v) => parse_price(v).map(Some).map_err(|_| DialectError::InvalidValue {
                tag,
                value: v.to_string(),
            }),
        }
    }

    fn parsed<T>(&self, tag: u32, f: impl Fn(&str) -> Option<T>) -> Result<T, DialectError> {
        let v = self.require(tag)?;
        f(v).ok_or_else(|| DialectError::InvalidValue {
            tag,
            value: v.to_string(),
        })
    }
}

fn validate_fields(fields: &Fields<'_>) -> Result<ValidatedReport, DialectError> {
    let msg_type = fields.require(tags::MSG_TYPE)?;
    let report_type = match msg_type {
        "8" => ReportType::ExecutionReport,
        "9" => ReportType::OrderCancelReject,
        other => {
            return Err(DialectError::UnsupportedMsgType(other.to_string()));
        }
    };
    let sender = fields.require(tags::SENDER_COMP_ID)?;
    let target = fields.require(tags::TARGET_COMP_ID)?;
    let seq = fields.u64(tags::MSG_SEQ_NUM)?;
    let fund = fields.require(tags::TARGET_SUB_ID)?;
    if fund.len() != 4 || !fund.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(DialectError::InvalidFund(fund.to_string()));
    }
    let account = fields.require(tags::ACCOUNT)?;
    if account.len() != 7 || !account.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DialectError::InvalidAccount(account.to_string()));
    }
    let full_account =
        FullAccount::from_parts(fund, account).map_err(|_| DialectError::InvalidAccount(account.to_string()))?;
    let order_id = fields.require(tags::ORDER_ID)?.to_string();
    let exec_id = match report_type {
        ReportType::ExecutionReport => {
            let exec_id = fields.require(tags::EXEC_ID)?.to_string();
            // Tags 150 and 39 must use FIX 4.4 values; FIX 4.2 values such as 150=1/2 are outside this dialect.
            fields.parsed(tags::EXEC_TYPE, ExecType::from_fix)?;
            fields.parsed(tags::ORD_STATUS, OrdStatus::from_fix)?;
            Some(exec_id)
        }
        ReportType::OrderCancelReject => None,
    };
    Ok(ValidatedReport {
        report_type,
        sender_comp_id: sender.to_string(),
        target_comp_id: target.to_string(),
        msg_seq_num: seq,
        poss_dup: fields.get(tags::POSS_DUP_FLAG) == Some("Y"),
        full_account,
        order_id,
        cl_ord_id: fields.get(tags::CL_ORD_ID).unwrap_or("").to_string(),
        exec_id,
        dedup_key: dedup_key(sender, target, seq),
    })
}

/// Validate a report at the reply entry point and return its account and deduplication summary.
pub fn validate_report(raw: &[u8]) -> Result<ValidatedReport, DialectError> {
    check_framing(raw)?;
    validate_fields(&Fields::parse(raw))
}

/// Decoded report payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedReport {
    /// 35=8
    Exec(ExecReport),
    /// 35=9
    CancelReject(CancelReject),
}

fn market_of(fields: &Fields<'_>, sender: &str) -> Result<(Market, Option<Exchange>), DialectError> {
    let exchange = match fields.get(tags::SECURITY_EXCHANGE) {
        Some(mic) => Some(Exchange::from_mic(mic).ok_or_else(|| DialectError::InvalidValue {
            tag: tags::SECURITY_EXCHANGE,
            value: mic.to_string(),
        })?),
        None => None,
    };
    let market = Market::from_fix_sender_comp_id(sender)
        .or(exchange.map(Exchange::market))
        .or_else(|| fields.get(tags::SYMBOL).and_then(|s| classify_symbol(s).market()))
        .ok_or_else(|| DialectError::InvalidValue {
            tag: tags::SENDER_COMP_ID,
            value: sender.to_string(),
        })?;
    Ok((market, exchange))
}

/// Validate and decode a report into [`ExecReport`] or [`CancelReject`].
///
/// Beyond entry validation, 35=8 also requires tags 11, 54, 55, 38, 40, and 59,
/// and its quantity and price fields must be parseable.
pub fn decode_report(raw: &[u8]) -> Result<(ValidatedReport, DecodedReport), DialectError> {
    check_framing(raw)?;
    let fields = Fields::parse(raw);
    let v = validate_fields(&fields)?;
    let order_id = v.order_id_u64().ok_or_else(|| DialectError::InvalidValue {
        tag: tags::ORDER_ID,
        value: v.order_id.clone(),
    })?;
    let transact_time_us = fields
        .get(tags::TRANSACT_TIME)
        .and_then(parse_utc_timestamp)
        .unwrap_or(0);
    let decoded = match v.report_type {
        ReportType::ExecutionReport => {
            let (market, exchange) = market_of(&fields, &v.sender_comp_id)?;
            DecodedReport::Exec(ExecReport {
                exec_id: v.exec_id.clone().unwrap_or_default(),
                order_id,
                full_account: v.full_account,
                client_order_id: fields.require(tags::CL_ORD_ID)?.to_string(),
                orig_client_order_id: fields.get(tags::ORIG_CL_ORD_ID).map(str::to_string),
                market,
                exchange,
                symbol: fields.require(tags::SYMBOL)?.to_string(),
                side: fields.parsed(tags::SIDE, Side::from_fix)?,
                ord_type: fields.parsed(tags::ORD_TYPE, OrdType::from_fix)?,
                tif: fields.parsed(tags::TIME_IN_FORCE, TimeInForce::from_fix)?,
                exec_type: fields.parsed(tags::EXEC_TYPE, ExecType::from_fix)?,
                ord_status: fields.parsed(tags::ORD_STATUS, OrdStatus::from_fix)?,
                order_qty: fields.u64(tags::ORDER_QTY)?,
                price: fields.price(tags::PRICE)?,
                last_qty: fields.u64_or_zero(tags::LAST_QTY)?,
                last_px: fields.price(tags::LAST_PX)?,
                cum_qty: fields.u64_or_zero(tags::CUM_QTY)?,
                leaves_qty: fields.u64_or_zero(tags::LEAVES_QTY)?,
                avg_px: fields.price(tags::AVG_PX)?.filter(|p| !p.is_zero()),
                text: fields.get(tags::TEXT).map(str::to_string),
                ord_rej_reason: match fields.get(tags::ORD_REJ_REASON) {
                    None => None,
                    Some(r) => Some(r.parse().map_err(|_| DialectError::InvalidValue {
                        tag: tags::ORD_REJ_REASON,
                        value: r.to_string(),
                    })?),
                },
                transact_time_us,
            })
        }
        ReportType::OrderCancelReject => {
            // A 35=9 message has no Tag 207 or 55. If Tag 49 differs from the default
            // SenderCompID (configurable in order's `[report]`), the market is unknown.
            // Treat it as FX; market selection affects only the deduplication trading date.
            let market = market_of(&fields, &v.sender_comp_id)
                .map(|(m, _)| m)
                .unwrap_or(Market::Fx);
            DecodedReport::CancelReject(CancelReject {
                order_id,
                full_account: v.full_account,
                client_order_id: fields.require(tags::CL_ORD_ID)?.to_string(),
                orig_client_order_id: fields.get(tags::ORIG_CL_ORD_ID).unwrap_or("").to_string(),
                market,
                ord_status: fields.parsed(tags::ORD_STATUS, OrdStatus::from_fix)?,
                response_to: fields.parsed(tags::CXL_REJ_RESPONSE_TO, CxlRejResponseTo::from_fix)?,
                reason: fields.u64_or_zero(tags::CXL_REJECT_REASON)? as u16,
                text: fields.get(tags::TEXT).unwrap_or("").to_string(),
                transact_time_us,
            })
        }
    };
    Ok((v, decoded))
}

/// Read the first (tag, value) pair in a report for callers that need only a few fields.
pub fn first_field(raw: &[u8], tag: u32) -> Option<String> {
    let mut out = None;
    for_each_field(raw, |t, v| {
        if out.is_none() && t == tag {
            out = Some(v.to_string());
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::cxl_rej_reason;
    use crate::error::RejectCode;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn fx_fill() -> ExecReport {
        ExecReport {
            exec_id: "F202601050000000003".into(),
            order_id: 100001,
            full_account: fa(),
            client_order_id: "CL-1".into(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::Trade,
            ord_status: OrdStatus::PartiallyFilled,
            order_qty: 100_000,
            price: Some(Price::new(108345, 5).unwrap()),
            last_qty: 40_000,
            last_px: Some(Price::new(108340, 5).unwrap()),
            cum_qty: 40_000,
            leaves_qty: 60_000,
            avg_px: Some(Price::new(108340, 5).unwrap()),
            text: None,
            ord_rej_reason: None,
            transact_time_us: 1_767_600_000_123_000,
        }
    }

    fn cna_reject() -> ExecReport {
        ExecReport {
            exec_id: "A202601050000000001".into(),
            order_id: 200001,
            full_account: "B0020000002".parse().unwrap(),
            client_order_id: "CL-2".into(),
            orig_client_order_id: None,
            market: Market::CnA,
            exchange: Some(Exchange::Sse),
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type: ExecType::Rejected,
            ord_status: OrdStatus::Rejected,
            order_qty: 150,
            price: Some(Price::new(168800, 2).unwrap()),
            last_qty: 0,
            last_px: None,
            cum_qty: 0,
            leaves_qty: 0,
            avg_px: None,
            text: Some(RejectCode::InvalidQuantity.fix_text()),
            ord_rej_reason: Some(crate::engine::ord_rej_reason::OTHER),
            transact_time_us: 1_767_600_000_000_000,
        }
    }

    fn header(market: Market, seq: u64) -> Header<'static> {
        Header::for_market(market, DEFAULT_TARGET_COMP_ID, seq, false, 1_767_600_000_500_000)
    }

    #[test]
    fn exec_report_round_trip() {
        let er = fx_fill();
        let raw = encode_exec_report(&er, &header(Market::Fx, 42));
        let text = String::from_utf8_lossy(&raw).replace('\x01', "|");
        assert!(text.starts_with("8=FIX.4.4|9="), "{text}");
        assert!(
            text.contains(
                "|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=42|52=20260105-08:00:00.500|57=A001|1=0000001|37=100001|"
            ),
            "{text}"
        );
        assert!(text.contains("|44=1.08345|"), "{text}");
        assert!(text.contains("|31=1.08340|32=40000|"), "{text}");
        assert!(!text.contains("|43="), "{text}");
        assert!(!text.contains("|207="), "{text}");

        let v = validate_report(&raw).unwrap();
        assert_eq!(v.report_type, ReportType::ExecutionReport);
        assert_eq!(v.full_account, er.full_account);
        assert_eq!(v.msg_seq_num, 42);
        assert_eq!(v.dedup_key, dedup_key("KUNLUN-FX", "KUNLUN-ORD", 42));
        assert_eq!(v.order_id_u64(), Some(100001));

        let (_, decoded) = decode_report(&raw).unwrap();
        let mut expected = er.clone();
        expected.transact_time_us = 1_767_600_000_123_000;
        assert_eq!(decoded, DecodedReport::Exec(expected));
    }

    #[test]
    fn cna_reject_round_trip_with_exchange_and_poss_dup() {
        let er = cna_reject();
        let h = Header {
            poss_dup: true,
            ..header(Market::CnA, 7)
        };
        let raw = encode_exec_report(&er, &h);
        let text = String::from_utf8_lossy(&raw).replace('\x01', "|");
        assert!(text.contains("|49=KUNLUN-CNA|"), "{text}");
        assert!(text.contains("|43=Y|"), "{text}");
        assert!(text.contains("|207=XSHG|"), "{text}");
        assert!(text.contains("|58=K5004 invalid_quantity|103=99|"), "{text}");
        let (v, decoded) = decode_report(&raw).unwrap();
        assert!(v.poss_dup);
        assert_eq!(decoded, DecodedReport::Exec(er));
    }

    #[test]
    fn cancel_report_keeps_order_qty_and_zero_leaves() {
        // Canceled after a partial fill: 38 is order quantity, 14 is cumulative fill, and 151 is zero.
        let mut er = fx_fill();
        er.exec_type = ExecType::Canceled;
        er.ord_status = OrdStatus::Canceled;
        er.orig_client_order_id = Some("CL-1".into());
        er.client_order_id = "CX-1".into();
        er.leaves_qty = 0;
        assert_eq!(check_quantities(&er), Ok(()));
        assert_eq!(er.closed_qty(), 60_000);
        let raw = encode_exec_report(&er, &header(Market::Fx, 43));
        let text = String::from_utf8_lossy(&raw).replace('\x01', "|");
        assert!(text.contains("|150=4|39=4|"), "{text}");
        assert!(text.contains("|38=100000|"), "{text}");
        assert!(text.contains("|14=40000|151=0|"), "{text}");
        let (_, decoded) = decode_report(&raw).unwrap();
        let DecodedReport::Exec(back) = decoded else {
            panic!("expected 35=8")
        };
        assert_eq!(check_quantities(&back), Ok(()));

        // A terminal report with leaves quantity, or an active report that violates the quantity equation, is inconsistent.
        let mut bad = er.clone();
        bad.leaves_qty = 60_000;
        assert!(matches!(
            check_quantities(&bad),
            Err(DialectError::QtyMismatch { closing: true, .. })
        ));
        let mut live = fx_fill();
        live.leaves_qty = 1;
        assert_eq!(check_quantities(&live).unwrap_err().reason_code(), "invalid_value");
    }

    #[test]
    fn custom_sender_comp_id_still_decodes() {
        // order's [report] can override Tag 49. For 35=8, infer the market from Tag 207 or symbol format;
        // for 35=9, fall back to FX.
        let er = cna_reject();
        let h = Header {
            sender: "ACME-CN",
            ..header(Market::CnA, 9)
        };
        let (_, decoded) = decode_report(&encode_exec_report(&er, &h)).unwrap();
        assert!(matches!(decoded, DecodedReport::Exec(ref x) if x.market == Market::CnA));
        let cr = CancelReject {
            order_id: 1,
            full_account: fa(),
            client_order_id: "X".into(),
            orig_client_order_id: "Y".into(),
            market: Market::CnA,
            ord_status: OrdStatus::New,
            response_to: CxlRejResponseTo::Cancel,
            reason: cxl_rej_reason::TOO_LATE,
            text: "too late".into(),
            transact_time_us: 0,
        };
        let h = Header {
            sender: "ACME-CN",
            ..header(Market::CnA, 10)
        };
        let (v, decoded) = decode_report(&encode_cancel_reject(&cr, &h)).unwrap();
        assert_eq!(v.sender_comp_id, "ACME-CN");
        assert!(matches!(decoded, DecodedReport::CancelReject(ref x) if x.market == Market::Fx && x.order_id == 1));
    }

    #[test]
    fn cancel_reject_round_trip() {
        let cr = CancelReject {
            order_id: 200001,
            full_account: fa(),
            client_order_id: "RP-1".into(),
            orig_client_order_id: "CL-2".into(),
            market: Market::CnA,
            ord_status: OrdStatus::New,
            response_to: CxlRejResponseTo::Replace,
            reason: cxl_rej_reason::OTHER,
            text: RejectCode::ReplaceNotSupported.fix_text(),
            transact_time_us: 1_767_600_000_000_000,
        };
        let raw = encode_output(&EngineOutput::CancelReject(cr.clone()), &header(Market::CnA, 8));
        let v = validate_report(&raw).unwrap();
        assert_eq!(v.report_type, ReportType::OrderCancelReject);
        assert_eq!(v.exec_id, None);
        let (_, decoded) = decode_report(&raw).unwrap();
        assert_eq!(decoded, DecodedReport::CancelReject(cr));
    }

    fn rebuild(fields: &[(u32, &str)]) -> Vec<u8> {
        build_fix_message(fields)
    }

    fn base_fields() -> Vec<(u32, &'static str)> {
        vec![
            (35, "8"),
            (49, "KUNLUN-FX"),
            (56, "KUNLUN-ORD"),
            (34, "1"),
            (52, "20260105-00:00:00.000"),
            (57, "A001"),
            (1, "0000001"),
            (37, "1"),
            (11, "CL"),
            (17, "F1"),
            (150, "0"),
            (39, "0"),
        ]
    }

    #[test]
    fn validation_checklist() {
        assert!(validate_report(&rebuild(&base_fields())).is_ok());

        let mut raw = rebuild(&base_fields());
        let n = raw.len();
        raw[n - 2] = if raw[n - 2] == b'0' { b'1' } else { b'0' };
        assert!(matches!(validate_report(&raw), Err(DialectError::BadChecksum { .. })));

        let mut v42 = rebuild(&base_fields());
        v42[8] = b'2';
        assert_eq!(validate_report(&v42), Err(DialectError::NotFix44));

        let with = |tag: u32, value: &'static str| {
            let f: Vec<(u32, &str)> = base_fields()
                .into_iter()
                .map(|(t, v)| if t == tag { (t, value) } else { (t, v) })
                .collect();
            validate_report(&rebuild(&f))
        };
        let without = |tag: u32| {
            let f: Vec<(u32, &str)> = base_fields().into_iter().filter(|(t, _)| *t != tag).collect();
            validate_report(&rebuild(&f))
        };
        assert_eq!(with(35, "D"), Err(DialectError::UnsupportedMsgType("D".into())));
        assert_eq!(without(49), Err(DialectError::MissingTag(49)));
        assert_eq!(without(56), Err(DialectError::MissingTag(56)));
        assert_eq!(without(34), Err(DialectError::MissingTag(34)));
        assert_eq!(with(57, "A01"), Err(DialectError::InvalidFund("A01".into())));
        assert_eq!(with(1, "000001X"), Err(DialectError::InvalidAccount("000001X".into())));
        assert_eq!(without(37), Err(DialectError::MissingTag(37)));
        // FIX 4.2 ExecType values 1/2 and unknown Tag 39 values are outside this dialect.
        assert_eq!(
            with(150, "1"),
            Err(DialectError::InvalidValue {
                tag: 150,
                value: "1".into()
            })
        );
        assert_eq!(
            with(150, "2"),
            Err(DialectError::InvalidValue {
                tag: 150,
                value: "2".into()
            })
        );
        assert_eq!(
            with(39, "Z"),
            Err(DialectError::InvalidValue {
                tag: 39,
                value: "Z".into()
            })
        );
        assert_eq!(without(17), Err(DialectError::MissingTag(17)));
        assert_eq!(without(150), Err(DialectError::MissingTag(150)));
        assert_eq!(without(39), Err(DialectError::MissingTag(39)));
        assert_eq!(without(57).unwrap_err().reason_code(), "missing_57_or_1");
        assert_eq!(
            with(34, "x").unwrap_err(),
            DialectError::InvalidValue {
                tag: 34,
                value: "x".into()
            }
        );

        let mut cxl: Vec<(u32, &str)> = base_fields()
            .into_iter()
            .filter(|(t, _)| *t != 17 && *t != 150)
            .collect();
        cxl[0] = (35, "9");
        assert!(validate_report(&rebuild(&cxl)).is_ok());
    }

    #[test]
    fn framing_errors() {
        let good = rebuild(&base_fields());
        assert!(matches!(
            validate_report(&good[..good.len() - 1]),
            Err(DialectError::Framing(_))
        ));
        let text = String::from_utf8(good.clone()).unwrap();
        let tampered = text.replacen("9=", "9=1", 1);
        assert!(validate_report(tampered.as_bytes()).is_err());
    }

    #[test]
    fn timestamps() {
        assert_eq!(format_utc_timestamp(0), "19700101-00:00:00.000");
        assert_eq!(
            parse_utc_timestamp("20260105-08:00:00.123"),
            Some(1_767_600_000_123_000)
        );
        assert_eq!(parse_utc_timestamp("20260105-08:00:00"), Some(1_767_600_000_000_000));
        assert_eq!(parse_utc_timestamp("bad"), None);
    }

    #[test]
    fn first_field_lookup() {
        let raw = encode_exec_report(&fx_fill(), &header(Market::Fx, 1));
        assert_eq!(first_field(&raw, 57).as_deref(), Some("A001"));
        assert_eq!(first_field(&raw, 9999), None);
    }
}
