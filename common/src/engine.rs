//! Matching engine interface and internal report structures emitted by engines.
//!
//! After receiving a K5 order, the order service sends it to the matching
//! [`TradingEngine`] for its market (one each for FX and A-shares). A single actor
//! per engine processes orders and produces [`EngineOutput`]:
//!
//! ```text
//! K5 OrderNew/Cancel/Replace → MarketResolver → TradingEngine::{precheck, submit, cancel, replace}
//!     → EngineOutput{ ExecReport | CancelReject } (sent through mpsc)
//!     → write journal first → encode FIX dialect (fix_protocol::dialect) → reply
//! ```
//!
//! [`ExecReport`] and [`CancelReject`] are the sole interface between the engine
//! and FIX dialect. Engines do not handle FIX strings; the dialect encoder does not
//! handle matching logic. Account services and utilities can decode received FIX
//! into the same structures with `fix_protocol::dialect::decode_report`.

use chrono::NaiveDate;

use crate::account_id::FullAccount;
use crate::error::RejectCode;
use crate::market::{Exchange, Market, Price};
use crate::wire::order::{OrderCancel, OrderNew, OrderReplace};

pub use crate::order_types::{ExecType, OrdStatus, OrdType, Side, TimeInForce};

/// Common FIX tag 103 OrdRejReason values.
pub mod ord_rej_reason {
    /// Broker／Exchange option
    pub const BROKER_OPTION: u16 = 0;
    /// Unknown symbol
    pub const UNKNOWN_SYMBOL: u16 = 1;
    /// Order exceeds limit
    pub const EXCEEDS_LIMIT: u16 = 3;
    /// Unknown order
    pub const UNKNOWN_ORDER: u16 = 5;
    /// Duplicate order
    pub const DUPLICATE_ORDER: u16 = 6;
    /// Other
    pub const OTHER: u16 = 99;
}

/// Common FIX tag 102 CxlRejReason values.
pub mod cxl_rej_reason {
    /// Too late to cancel
    pub const TOO_LATE: u16 = 0;
    /// Unknown order
    pub const UNKNOWN_ORDER: u16 = 1;
    /// Order already in pending status
    pub const ALREADY_PENDING: u16 = 3;
    /// Other
    pub const OTHER: u16 = 99;
}

/// Engine-generated execution report (internal representation of 35=8).
///
/// # Quantity fields (FIX 4.4)
///
/// | Field | Meaning |
/// |---|---|
/// | `order_qty` (38) | Order quantity; new total after a successful replace |
/// | `cum_qty` (14) | Cumulative filled quantity |
/// | `leaves_qty` (151) | Remaining executable quantity |
///
/// - For an active order (such as status 39=0/1/2): `38 = 14 + 151`.
/// - For a terminal order (150 or 39 is 4 canceled, C expired, 8 rejected, or
///   3 done for day): `151 = 0` and `14 <= 38`. Canceled or expired quantity is
///   `38 - 14` (see [`ExecReport::closed_qty`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecReport {
    /// Tag 17: `{F|A}{yyyymmdd}{seq}`, unique by market and day (see [`format_exec_id`]).
    pub exec_id: String,
    /// Tag 37: Order ID.
    pub order_id: u64,
    /// Tags 57 and 1: Account ID.
    pub full_account: FullAccount,
    /// Tag 11: Client order ID that triggered this report; for cancel or replace,
    /// the request's own ID.
    pub client_order_id: String,
    /// Tag 41: Original client order ID (required when 150 is 4 or 5).
    pub orig_client_order_id: Option<String>,
    /// Market (determines tag 49).
    pub market: Market,
    /// Tag 207: Required for A-shares.
    pub exchange: Option<Exchange>,
    /// Tag 55
    pub symbol: String,
    /// Tag 54
    pub side: Side,
    /// Tag 40
    pub ord_type: OrdType,
    /// Tag 59
    pub tif: TimeInForce,
    /// Tag 150
    pub exec_type: ExecType,
    /// Tag 39
    pub ord_status: OrdStatus,
    /// Tag 38: Order quantity; new total after a successful replace, retained in terminal reports.
    pub order_qty: u64,
    /// Tag 44: Limit price; `None` for a market order.
    pub price: Option<Price>,
    /// Tag 32: Quantity filled in this execution; zero for nontrade reports.
    pub last_qty: u64,
    /// Tag 31: Price of this execution (required for 150=F).
    pub last_px: Option<Price>,
    /// Tag 14: Cumulative filled quantity.
    pub cum_qty: u64,
    /// Tag 151: Remaining executable quantity; `order_qty - cum_qty` while active, zero when terminal.
    pub leaves_qty: u64,
    /// Tag 6: Average fill price; `None` without fills (encoded as zero).
    pub avg_px: Option<Price>,
    /// Tag 58: Explanatory text, required for rejection; preferably begins with [`RejectCode::fix_text`].
    pub text: Option<String>,
    /// Tag 103: Required when 150=8 (see [`ord_rej_reason`]).
    pub ord_rej_reason: Option<u16>,
    /// Tag 60: UTC time in Unix microseconds.
    pub transact_time_us: i64,
}

impl ExecReport {
    /// Whether the report is terminal: tag 150 or 39 indicates canceled, expired,
    /// rejected, or done for day.
    pub fn is_closing(&self) -> bool {
        matches!(
            self.exec_type,
            ExecType::Canceled | ExecType::Expired | ExecType::Rejected | ExecType::DoneForDay
        ) || matches!(
            self.ord_status,
            OrdStatus::Canceled | OrdStatus::Expired | OrdStatus::Rejected | OrdStatus::DoneForDay
        )
    }

    /// Checks FIX 4.4 quantity relationships: active `38 = 14 + 151`; terminal
    /// `151 = 0` and `14 <= 38`.
    pub fn qty_consistent(&self) -> bool {
        if self.is_closing() {
            self.leaves_qty == 0 && self.cum_qty <= self.order_qty
        } else {
            self.cum_qty.checked_add(self.leaves_qty) == Some(self.order_qty)
        }
    }

    /// Quantity no longer executable after a terminal cancel, expiry, or rejection
    /// (`38 - 14`); zero for nonterminal reports.
    pub fn closed_qty(&self) -> u64 {
        if self.is_closing() {
            self.order_qty.saturating_sub(self.cum_qty)
        } else {
            0
        }
    }
}

/// Request type referenced by a 35=9 response (tag 434).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CxlRejResponseTo {
    /// `1`: Cancel request rejected.
    Cancel,
    /// `2`: Replace request rejected.
    Replace,
}

impl CxlRejResponseTo {
    /// Tag 434 value.
    pub const fn as_fix(self) -> &'static str {
        match self {
            CxlRejResponseTo::Cancel => "1",
            CxlRejResponseTo::Replace => "2",
        }
    }

    /// Decodes a tag 434 value.
    pub fn from_fix(s: &str) -> Option<Self> {
        match s {
            "1" => Some(CxlRejResponseTo::Cancel),
            "2" => Some(CxlRejResponseTo::Replace),
            _ => None,
        }
    }
}

/// Cancel or replace rejection (internal representation of 35=9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelReject {
    /// Tag 37: Original order ID.
    pub order_id: u64,
    /// Tag 57 + Tag 1
    pub full_account: FullAccount,
    /// Tag 11: Client order ID of the cancel or replace request.
    pub client_order_id: String,
    /// Tag 41: Original client order ID.
    pub orig_client_order_id: String,
    /// Market (determines tag 49).
    pub market: Market,
    /// Tag 39: Current status of the original order.
    pub ord_status: OrdStatus,
    /// Tag 434
    pub response_to: CxlRejResponseTo,
    /// Tag 102 (see [`cxl_rej_reason`]).
    pub reason: u16,
    /// Tag 58
    pub text: String,
    /// Tag 60: UTC time in Unix microseconds.
    pub transact_time_us: i64,
}

/// Engine output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineOutput {
    /// 35=8
    Exec(ExecReport),
    /// 35=9
    CancelReject(CancelReject),
}

impl EngineOutput {
    /// Order ID.
    pub fn order_id(&self) -> u64 {
        match self {
            EngineOutput::Exec(r) => r.order_id,
            EngineOutput::CancelReject(r) => r.order_id,
        }
    }

    /// Account.
    pub fn full_account(&self) -> &FullAccount {
        match self {
            EngineOutput::Exec(r) => &r.full_account,
            EngineOutput::CancelReject(r) => &r.full_account,
        }
    }

    /// Market.
    pub fn market(&self) -> Market {
        match self {
            EngineOutput::Exec(r) => r.market,
            EngineOutput::CancelReject(r) => r.market,
        }
    }
}

/// Sender for engine output; the actor sends reports to the journal and report channel through it.
pub type ReportSender = tokio::sync::mpsc::Sender<EngineOutput>;

/// Synchronous precheck failure: the caller generates a 150=8 rejection without entering the engine actor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {text}")]
pub struct EngineReject {
    /// Rejection code.
    pub code: RejectCode,
    /// Tag 103
    pub ord_rej_reason: u16,
    /// Explanation.
    pub text: String,
}

impl EngineReject {
    /// Constructs a rejection.
    pub fn new(code: RejectCode, ord_rej_reason: u16, text: impl Into<String>) -> Self {
        Self {
            code,
            ord_rej_reason,
            text: text.into(),
        }
    }
}

/// Engine is stopped and cannot accept requests.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("engine {market} is stopped")]
pub struct EngineDown {
    /// Market.
    pub market: Market,
}

/// Journal event replayed at startup to restore the order book, ExecID sequence,
/// and order state without generating a new report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalEvent {
    /// Accepted new order.
    Accepted(OrderNew),
    /// Accepted cancel request.
    CancelAccepted(OrderCancel),
    /// Accepted replace request.
    ReplaceAccepted(OrderReplace),
    /// Sent report.
    Report(EngineOutput),
}

/// Matching engine.
///
/// Recommended implementation: one actor task per engine. `submit`, `cancel`, and
/// `replace` send commands over mpsc; the actor handles them in order and emits
/// reports through [`ReportSender`], preserving report order within a market.
#[async_trait::async_trait]
pub trait TradingEngine: Send + Sync + 'static {
    /// Market served by this engine.
    fn market(&self) -> Market;

    /// Synchronous precheck of precision, lot size, trading session, and price band;
    /// the caller generates a rejection report on failure.
    fn precheck(&self, cmd: &OrderNew) -> Result<(), EngineReject>;

    /// Submits a new order.
    async fn submit(&self, cmd: OrderNew) -> Result<(), EngineDown>;

    /// Submits a new order accepted at `accepted_us` (UTC unix microseconds: the time the order
    /// service journaled it). Engines that do not use acceptance times treat it as
    /// [`TradingEngine::submit`].
    async fn submit_at(&self, cmd: OrderNew, accepted_us: i64) -> Result<(), EngineDown> {
        let _ = accepted_us;
        self.submit(cmd).await
    }

    /// Submits a cancel request.
    async fn cancel(&self, cmd: OrderCancel) -> Result<(), EngineDown>;

    /// Submits a replace request.
    async fn replace(&self, cmd: OrderReplace) -> Result<(), EngineDown>;

    /// Replays journal events at startup.
    fn replay(&mut self, ev: &JournalEvent);

    /// Replays one journal event written at `ts_us` (UTC unix microseconds; for
    /// [`JournalEvent::Accepted`] the acceptance time). Engines that do not use the time treat
    /// it as [`TradingEngine::replay`].
    fn replay_at(&mut self, ev: &JournalEvent, ts_us: i64) {
        let _ = ts_us;
        self.replay(ev);
    }
}

/// Formats an ExecID as `{F|A}{yyyymmdd}{seq:010}`.
///
/// ```
/// use chrono::NaiveDate;
/// use kunlun_common::engine::format_exec_id;
/// use kunlun_common::market::Market;
///
/// let d = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
/// assert_eq!(format_exec_id(Market::Fx, d, 42), "F202601050000000042");
/// ```
pub fn format_exec_id(market: Market, trading_date: NaiveDate, seq: u64) -> String {
    format!(
        "{}{}{:010}",
        market.exec_id_prefix(),
        trading_date.format("%Y%m%d"),
        seq
    )
}

/// Parses market, trading date, and sequence from an ExecID; returns `None` if malformed.
pub fn parse_exec_id(exec_id: &str) -> Option<(Market, NaiveDate, u64)> {
    let mut chars = exec_id.chars();
    let market = match chars.next()? {
        'F' => Market::Fx,
        'A' => Market::CnA,
        _ => {
            return None;
        }
    };
    let rest = chars.as_str();
    if rest.len() < 9 || !rest.is_char_boundary(8) {
        return None;
    }
    let date = NaiveDate::parse_from_str(&rest[..8], "%Y%m%d").ok()?;
    let seq = rest[8..].parse().ok()?;
    Some((market, date, seq))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_id_round_trip() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let id = format_exec_id(Market::CnA, d, 7);
        assert_eq!(id, "A202601050000000007");
        assert_eq!(parse_exec_id(&id), Some((Market::CnA, d, 7)));
        assert_eq!(parse_exec_id("X202601050000000007"), None);
        assert_eq!(parse_exec_id("F2026"), None);
    }

    fn report(exec_type: ExecType, ord_status: OrdStatus, qty: u64, cum: u64, leaves: u64) -> ExecReport {
        ExecReport {
            exec_id: String::new(),
            order_id: 1,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: "c".into(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: "EURUSD".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type,
            ord_status,
            order_qty: qty,
            price: None,
            last_qty: 0,
            last_px: None,
            cum_qty: cum,
            leaves_qty: leaves,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 0,
        }
    }

    #[test]
    fn fix44_quantity_rules() {
        // Active: 38 = 14 + 151.
        assert!(report(ExecType::New, OrdStatus::New, 1000, 0, 1000).qty_consistent());
        assert!(report(ExecType::Trade, OrdStatus::PartiallyFilled, 1000, 300, 700).qty_consistent());
        assert!(!report(ExecType::Trade, OrdStatus::PartiallyFilled, 1000, 300, 600).qty_consistent());
        assert!(report(ExecType::Trade, OrdStatus::Filled, 1000, 1000, 0).qty_consistent());
        assert!(report(ExecType::Replaced, OrdStatus::PartiallyFilled, 800, 300, 500).qty_consistent());
        // Terminal: 151 = 0 and 14 <= 38; canceled quantity = 38 - 14.
        let cxl = report(ExecType::Canceled, OrdStatus::Canceled, 1000, 300, 0);
        assert!(cxl.is_closing() && cxl.qty_consistent());
        assert_eq!(cxl.closed_qty(), 700);
        let exp = report(ExecType::Expired, OrdStatus::Expired, 1000, 0, 0);
        assert_eq!(exp.closed_qty(), 1000);
        assert!(report(ExecType::Rejected, OrdStatus::Rejected, 1000, 0, 0).qty_consistent());
        assert!(
            !report(ExecType::Canceled, OrdStatus::Canceled, 1000, 300, 700).qty_consistent(),
            "tag 151 must be zero when terminal"
        );
        assert!(
            !report(ExecType::Canceled, OrdStatus::Canceled, 300, 1000, 0).qty_consistent(),
            "tag 14 cannot exceed tag 38"
        );
        assert_eq!(
            report(ExecType::Trade, OrdStatus::PartiallyFilled, 1000, 300, 700).closed_qty(),
            0
        );
    }

    #[test]
    fn cxl_rej_response_to_values() {
        assert_eq!(
            CxlRejResponseTo::from_fix(CxlRejResponseTo::Replace.as_fix()),
            Some(CxlRejResponseTo::Replace)
        );
        assert_eq!(CxlRejResponseTo::from_fix("3"), None);
    }

    #[test]
    fn engine_reject_display() {
        let r = EngineReject::new(RejectCode::UnknownSymbol, ord_rej_reason::UNKNOWN_SYMBOL, "XYZ");
        assert_eq!(r.to_string(), "E5003 unknown_symbol: XYZ");
        assert_eq!(EngineDown { market: Market::Fx }.to_string(), "engine fx is stopped");
    }
}
