//! Write-ahead log records.
//!
//! A record is one `cache_wal` frame (`cache_id` [`CACHE_ID`], `op` from [`op`]) whose payload is
//! `[u64 LE lsn][JSON]`. Records carry what the checks and the market rules computed (uses,
//! reserved prices, opening and closing parts, levels as numbers), so applying one
//! ([`crate::apply::apply`]) never calls a rule. A reader skips an `op` it does not know (its LSN
//! still counts), so record types can be added without breaking older readers.
//!
//! | op | Record | Written when | Idempotency key |
//! |---|---|---|---|
//! | 1 | [`DayStarted`] | the baseline of a new risk day arrives | the day is already current |
//! | 2 | [`MarketBaselineAdded`] | a tracked market's positions arrive later in the day | `(day, market)` |
//! | 3 | [`SettingsApplied`] | newer settings of an account, or settings cleared | `(day, version)` not above the applied one |
//! | 4 | [`OrderHeld`] | a new order passes (or would be refused in shadow mode) | the order is known |
//! | 5 | [`OrderRejected`] | a new order or a replace request is refused | — (audit) |
//! | 6 | [`Filled`] | a fill report | `(order, reply_seq)` applied |
//! | 7 | [`Released`] | working quantity stops (cancel, expiry, rejection, failed forwarding) | the order's terminal release applied |
//! | 8 | [`Replaced`] | a replace request passes | `(order, request)` seen |
//! | 9 | [`ReplaceSettled`] | a replace succeeds, is rejected or definitely was not sent | the pending request is gone |
//! | 10 | [`QueueChecked`] | the off-hours queue pre-check refuses an order | — (audit) |
//! | 11 | [`CheckpointMark`] | first record of every log generation | — (marker) |

use serde::{Deserialize, Serialize};

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{LevelBound, LimitInput, RiskDay, RiskSettings, SettingSource};

use crate::reject::Refusal;
use crate::types::{ReplaceSpec, SettingsKey};

/// `cache_id` of every record.
pub const CACHE_ID: u8 = 1;

/// Operation bytes.
pub mod op {
    /// [`super::DayStarted`].
    pub const DAY_STARTED: u8 = 1;
    /// [`super::MarketBaselineAdded`].
    pub const MARKET_BASELINE_ADDED: u8 = 2;
    /// [`super::SettingsApplied`].
    pub const SETTINGS_APPLIED: u8 = 3;
    /// [`super::OrderHeld`].
    pub const ORDER_HELD: u8 = 4;
    /// [`super::OrderRejected`].
    pub const ORDER_REJECTED: u8 = 5;
    /// [`super::Filled`].
    pub const FILLED: u8 = 6;
    /// [`super::Released`].
    pub const RELEASED: u8 = 7;
    /// [`super::Replaced`].
    pub const REPLACED: u8 = 8;
    /// [`super::ReplaceSettled`].
    pub const REPLACE_SETTLED: u8 = 9;
    /// [`super::QueueChecked`].
    pub const QUEUE_CHECKED: u8 = 10;
    /// [`super::CheckpointMark`].
    pub const CHECKPOINT: u8 = 11;
}

/// Name of an operation byte; `None` for one this version does not know.
pub fn op_name(op: u8) -> Option<&'static str> {
    Some(match op {
        op::DAY_STARTED => "day_started",
        op::MARKET_BASELINE_ADDED => "market_baseline_added",
        op::SETTINGS_APPLIED => "settings_applied",
        op::ORDER_HELD => "order_held",
        op::ORDER_REJECTED => "order_rejected",
        op::FILLED => "filled",
        op::RELEASED => "released",
        op::REPLACED => "replaced",
        op::REPLACE_SETTLED => "replace_settled",
        op::QUEUE_CHECKED => "queue_checked",
        op::CHECKPOINT => "checkpoint",
        _ => {
            return None;
        }
    })
}

/// A refusal as recorded: the numeric code and the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusalRecord {
    /// Rejection code.
    pub code: u16,
    /// Text.
    pub text: String,
}

impl RefusalRecord {
    /// The record of `r`.
    pub fn of(r: &Refusal) -> Self {
        Self {
            code: r.code.as_u16(),
            text: r.text.clone(),
        }
    }

    /// The refusal; an unknown code reads as 5010.
    pub fn refusal(&self) -> Refusal {
        Refusal::new(
            RejectCode::from_u16(self.code).unwrap_or(RejectCode::RiskRejected),
            self.text.clone(),
        )
    }
}

/// One pool at the start of a risk day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolInit {
    /// Currency.
    pub ccy: Ccy,
    /// Baseline cash.
    pub base_cash: Amount,
    /// Deducted unrealized loss.
    pub adj_margin: Amount,
    /// Net transfers since the baseline.
    pub adj_funding: Amount,
    /// The limit as given.
    pub input: LimitInput,
    /// Where it comes from.
    pub source: SettingSource,
    /// When the manager set it.
    pub set_us: i64,
    /// The limit as an amount.
    pub limit: Amount,
    /// The amount was cut to the effective baseline.
    pub clamped: bool,
    /// Use carried into the day (orders crossing from the previous day).
    pub used: Amount,
}

/// One symbol at the start of a risk day or when its market's baseline arrives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolInit {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Baseline position.
    pub base_qty: i64,
    /// Sellable baseline (markets with a sell rule).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sellable_base: Option<i64>,
    /// Bought since the baseline.
    pub bought: i64,
    /// Sold since the baseline.
    pub sold: i64,
    /// Working buys.
    pub wb: i64,
    /// Working sells.
    pub ws: i64,
    /// Lower level.
    pub lower: i64,
    /// Upper level.
    pub upper: i64,
    /// Lower level as given.
    pub lower_input: LevelBound,
    /// Upper level as given.
    pub upper_input: LevelBound,
    /// Where the levels come from.
    pub source: SettingSource,
    /// When the manager set them.
    pub set_us: i64,
}

/// One account at the start of a risk day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDay {
    /// Account.
    pub account: FullAccount,
    /// Report sequence watermark of the position service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_seq_hwm: Option<u64>,
    /// Every pool of the account.
    pub pools: Vec<PoolInit>,
    /// Every symbol of the account's tracked markets.
    pub symbols: Vec<SymbolInit>,
    /// Orders crossing into the day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carried: Vec<u64>,
    /// Working orders dropped (their market's orders end with the day).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<u64>,
}

/// A new risk day: pools and books start over from the baseline, settings of other days fall
/// back to the defaults, and orders cross into the day or are dropped. Every account of the shard
/// is listed; an account not listed has no state afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayStarted {
    /// Risk day.
    pub day: RiskDay,
    /// Publication that started it.
    pub generation: u64,
    /// `funding` generation of the baseline.
    pub funding_generation: u64,
    /// When the baseline was read.
    pub synced_us: i64,
    /// Markets with baseline positions.
    pub markets: Vec<Market>,
    /// Accounts.
    pub accounts: Vec<AccountDay>,
}

/// One account's symbols of a market whose baseline arrived during the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMarket {
    /// Account.
    pub account: FullAccount,
    /// Every symbol of the market.
    pub symbols: Vec<SymbolInit>,
}

/// Baseline positions of a market that arrived during the day; the market's books are replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketBaselineAdded {
    /// Risk day.
    pub day: RiskDay,
    /// Market.
    pub market: Market,
    /// When the positions were read.
    pub synced_us: i64,
    /// Accounts.
    pub accounts: Vec<AccountMarket>,
}

/// Parameters of one pool after a settings change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolSet {
    /// Currency.
    pub ccy: Ccy,
    /// Net transfers since the baseline.
    pub adj_funding: Amount,
    /// The limit as given.
    pub input: LimitInput,
    /// Where it comes from.
    pub source: SettingSource,
    /// When the manager set it.
    pub set_us: i64,
    /// The limit as an amount.
    pub limit: Amount,
    /// The amount was cut to the effective baseline.
    pub clamped: bool,
}

/// Levels of one symbol after a settings change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolSet {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Lower level.
    pub lower: i64,
    /// Upper level.
    pub upper: i64,
    /// Lower level as given.
    pub lower_input: LevelBound,
    /// Upper level as given.
    pub upper_input: LevelBound,
    /// Where the levels come from.
    pub source: SettingSource,
    /// When the manager set them.
    pub set_us: i64,
}

/// Settings of an account: the intent as received and, when it belongs to the current risk day,
/// its limits and levels as numbers (every pool and every symbol of the account).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsApplied {
    /// Account.
    pub account: FullAccount,
    /// Day and version of the settings; `None` when they were cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<SettingsKey>,
    /// The settings as received; `None` when cleared (back to the defaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<RiskSettings>,
    /// Pools as numbers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pools: Vec<PoolSet>,
    /// Symbols as numbers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<SymbolSet>,
}

/// A new order held: it uses its pool and counts as working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderHeld {
    /// Account.
    pub account: FullAccount,
    /// Order ID.
    pub order_id: u64,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// A market order.
    #[serde(default)]
    pub market_order: bool,
    /// Pool.
    pub pool: Ccy,
    /// Reserved price.
    pub reserved_px: Price,
    /// Quantity.
    pub qty: i64,
    /// Opening part.
    pub open: i64,
    /// Closing part.
    pub close: i64,
    /// Use of the pool.
    pub usage: Amount,
    /// Version of the rules that measured it.
    pub rules_version: u32,
    /// The refusal shadow mode let pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_would_reject: Option<RefusalRecord>,
}

/// A refused new order or replace request (audit only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRejected {
    /// Account.
    pub account: FullAccount,
    /// Order ID (the replace request's own ID for a replace).
    pub order_id: u64,
    /// The order a refused replace request was for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace_of: Option<u64>,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// Quantity.
    pub qty: i64,
    /// Refusal.
    pub refusal: RefusalRecord,
}

/// A fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filled {
    /// Account.
    pub account: FullAccount,
    /// Order ID.
    pub order_id: u64,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// Report sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_seq: Option<u64>,
    /// When it was recorded.
    pub ts_us: i64,
    /// Fill quantity.
    pub qty: i64,
    /// Fill price.
    pub px: Price,
    /// Pool of the order; `None` for a fill of an order the engine does not hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<Ccy>,
    /// Closing quantity consumed.
    pub close_used: i64,
    /// Opening quantity consumed.
    pub open_used: i64,
    /// Change of the order's held use.
    pub held_delta: Amount,
    /// Change of the pool's use.
    pub used_delta: Amount,
    /// The fill moves the position (`false`: the baseline already contains it).
    pub counts_position: bool,
    /// Keep it for the next baseline's report-sequence matching.
    #[serde(default)]
    pub day_fill: bool,
    /// The fill is above the baseline's report sequence watermark.
    #[serde(default)]
    pub past_hwm: bool,
}

/// Working quantity that stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    /// Account.
    pub account: FullAccount,
    /// Order ID.
    pub order_id: u64,
    /// Working quantity before, as reported.
    pub before: u64,
    /// Working quantity after, as reported.
    pub after: u64,
    /// Quantity that stopped (`open_back + close_back`).
    pub qty: i64,
    /// Opening part.
    pub open_back: i64,
    /// Closing part.
    pub close_back: i64,
    /// Use given back.
    pub usage_back: Amount,
    /// Reason (`cancel`, `expired`, `new_reject`, or a release reason of the forwarding path).
    pub reason: String,
}

/// A replace request that passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replaced {
    /// Account.
    pub account: FullAccount,
    /// Order replaced.
    pub order_id: u64,
    /// ID of the replace request.
    pub request_id: u64,
    /// The change.
    pub change: ReplaceSpec,
    /// Reserved price before.
    pub reserved_before: Price,
    /// Reserved price after.
    pub reserved_after: Price,
    /// Working quantity added.
    pub leaves_delta: i64,
    /// Opening part added.
    pub open_delta: i64,
    /// Closing part added.
    pub close_delta: i64,
    /// Use added.
    pub usage_delta: Amount,
    /// The refusal shadow mode let pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_would_reject: Option<RefusalRecord>,
}

/// How a replace request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettleOutcome {
    /// It took effect (`ReplaceSuccess`); a decrease gives back here.
    Confirmed,
    /// It did not (`ReplaceReject`, or it definitely was not sent); what it added is taken back.
    Reverted,
}

/// The end of a replace request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceSettled {
    /// Account.
    pub account: FullAccount,
    /// Order replaced.
    pub order_id: u64,
    /// The pending request settled; `None` for a success that matched none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u64>,
    /// Outcome.
    pub outcome: SettleOutcome,
    /// Reason.
    pub reason: String,
    /// Report sequence of a success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_seq: Option<u64>,
    /// Working quantity taken away.
    pub leaves_back: i64,
    /// Opening part taken away.
    pub open_back: i64,
    /// Closing part taken away.
    pub close_back: i64,
    /// Use given back.
    pub usage_back: Amount,
    /// Reserved price afterwards.
    pub reserved_after: Price,
}

/// A refusal of the off-hours queue pre-check (audit only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueChecked {
    /// Account.
    pub account: FullAccount,
    /// Order ID.
    pub order_id: u64,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// Quantity.
    pub qty: i64,
    /// Refusal.
    pub refusal: RefusalRecord,
    /// Shadow mode let it pass.
    #[serde(default)]
    pub shadow: bool,
}

/// First record of log generation `gen`: the snapshot of that generation holds every record up
/// to `last_lsn` (this record carries `last_lsn` as its own LSN).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointMark {
    /// Generation.
    pub gen: u64,
    /// LSN the snapshot holds.
    pub last_lsn: u64,
}

/// One record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalRecord {
    /// op 1.
    DayStarted(DayStarted),
    /// op 2.
    MarketBaselineAdded(MarketBaselineAdded),
    /// op 3.
    SettingsApplied(SettingsApplied),
    /// op 4.
    OrderHeld(OrderHeld),
    /// op 5.
    OrderRejected(OrderRejected),
    /// op 6.
    Filled(Filled),
    /// op 7.
    Released(Released),
    /// op 8.
    Replaced(Replaced),
    /// op 9.
    ReplaceSettled(ReplaceSettled),
    /// op 10.
    QueueChecked(QueueChecked),
    /// op 11.
    Checkpoint(CheckpointMark),
}

/// Payload decoding failure.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// Shorter than the LSN.
    #[error("record payload of {0} bytes has no LSN")]
    Short(usize),
    /// The JSON does not match the operation.
    #[error("record op {op} does not decode: {source}")]
    Json {
        /// Operation byte.
        op: u8,
        /// Cause.
        source: serde_json::Error,
    },
}

/// Splits a payload into its LSN and its JSON.
pub fn split_payload(payload: &[u8]) -> Result<(u64, &[u8]), RecordError> {
    if payload.len() < 8 {
        return Err(RecordError::Short(payload.len()));
    }
    let mut lsn = [0u8; 8];
    lsn.copy_from_slice(&payload[..8]);
    Ok((u64::from_le_bytes(lsn), &payload[8..]))
}

impl WalRecord {
    /// Operation byte.
    pub fn op(&self) -> u8 {
        match self {
            WalRecord::DayStarted(_) => op::DAY_STARTED,
            WalRecord::MarketBaselineAdded(_) => op::MARKET_BASELINE_ADDED,
            WalRecord::SettingsApplied(_) => op::SETTINGS_APPLIED,
            WalRecord::OrderHeld(_) => op::ORDER_HELD,
            WalRecord::OrderRejected(_) => op::ORDER_REJECTED,
            WalRecord::Filled(_) => op::FILLED,
            WalRecord::Released(_) => op::RELEASED,
            WalRecord::Replaced(_) => op::REPLACED,
            WalRecord::ReplaceSettled(_) => op::REPLACE_SETTLED,
            WalRecord::QueueChecked(_) => op::QUEUE_CHECKED,
            WalRecord::Checkpoint(_) => op::CHECKPOINT,
        }
    }

    /// Name of the operation.
    pub fn name(&self) -> &'static str {
        op_name(self.op()).unwrap_or("unknown")
    }

    /// The account a per-account record belongs to.
    pub fn account(&self) -> Option<FullAccount> {
        Some(match self {
            WalRecord::SettingsApplied(r) => r.account,
            WalRecord::OrderHeld(r) => r.account,
            WalRecord::OrderRejected(r) => r.account,
            WalRecord::Filled(r) => r.account,
            WalRecord::Released(r) => r.account,
            WalRecord::Replaced(r) => r.account,
            WalRecord::ReplaceSettled(r) => r.account,
            WalRecord::QueueChecked(r) => r.account,
            WalRecord::DayStarted(_) | WalRecord::MarketBaselineAdded(_) | WalRecord::Checkpoint(_) => {
                return None;
            }
        })
    }

    /// The JSON of the record's fields.
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        match self {
            WalRecord::DayStarted(r) => serde_json::to_vec(r),
            WalRecord::MarketBaselineAdded(r) => serde_json::to_vec(r),
            WalRecord::SettingsApplied(r) => serde_json::to_vec(r),
            WalRecord::OrderHeld(r) => serde_json::to_vec(r),
            WalRecord::OrderRejected(r) => serde_json::to_vec(r),
            WalRecord::Filled(r) => serde_json::to_vec(r),
            WalRecord::Released(r) => serde_json::to_vec(r),
            WalRecord::Replaced(r) => serde_json::to_vec(r),
            WalRecord::ReplaceSettled(r) => serde_json::to_vec(r),
            WalRecord::QueueChecked(r) => serde_json::to_vec(r),
            WalRecord::Checkpoint(r) => serde_json::to_vec(r),
        }
    }

    /// The payload: `[u64 LE lsn][JSON]`.
    pub fn encode(&self, lsn: u64) -> Result<Vec<u8>, serde_json::Error> {
        let json = self.to_json()?;
        let mut out = Vec::with_capacity(8 + json.len());
        out.extend_from_slice(&lsn.to_le_bytes());
        out.extend_from_slice(&json);
        Ok(out)
    }

    /// Decodes the JSON of operation `op`; `None` for an operation this version does not know.
    pub fn decode(op: u8, json: &[u8]) -> Result<Option<WalRecord>, RecordError> {
        let wrap = |source| RecordError::Json { op, source };
        Ok(Some(match op {
            op::DAY_STARTED => WalRecord::DayStarted(serde_json::from_slice(json).map_err(wrap)?),
            op::MARKET_BASELINE_ADDED => WalRecord::MarketBaselineAdded(serde_json::from_slice(json).map_err(wrap)?),
            op::SETTINGS_APPLIED => WalRecord::SettingsApplied(serde_json::from_slice(json).map_err(wrap)?),
            op::ORDER_HELD => WalRecord::OrderHeld(serde_json::from_slice(json).map_err(wrap)?),
            op::ORDER_REJECTED => WalRecord::OrderRejected(serde_json::from_slice(json).map_err(wrap)?),
            op::FILLED => WalRecord::Filled(serde_json::from_slice(json).map_err(wrap)?),
            op::RELEASED => WalRecord::Released(serde_json::from_slice(json).map_err(wrap)?),
            op::REPLACED => WalRecord::Replaced(serde_json::from_slice(json).map_err(wrap)?),
            op::REPLACE_SETTLED => WalRecord::ReplaceSettled(serde_json::from_slice(json).map_err(wrap)?),
            op::QUEUE_CHECKED => WalRecord::QueueChecked(serde_json::from_slice(json).map_err(wrap)?),
            op::CHECKPOINT => WalRecord::Checkpoint(serde_json::from_slice(json).map_err(wrap)?),
            _ => {
                return Ok(None);
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trip_and_unknown_op() {
        let rec = WalRecord::Checkpoint(CheckpointMark { gen: 3, last_lsn: 41 });
        let payload = rec.encode(41).unwrap();
        let (lsn, json) = split_payload(&payload).unwrap();
        assert_eq!(lsn, 41);
        assert_eq!(WalRecord::decode(rec.op(), json).unwrap(), Some(rec.clone()));
        assert_eq!(rec.name(), "checkpoint");
        assert!(WalRecord::decode(200, json).unwrap().is_none());
        assert!(op_name(200).is_none());
        assert!(matches!(split_payload(&[1, 2, 3]), Err(RecordError::Short(3))));
        assert!(matches!(
            WalRecord::decode(op::FILLED, b"{}"),
            Err(RecordError::Json { op: 6, .. })
        ));
    }

    #[test]
    fn refusal_record_keeps_code_and_text() {
        let r = crate::reject::market_order(Market::Fx, Side::Buy);
        let rec = RefusalRecord::of(&r);
        assert_eq!(rec.code, 5019);
        assert_eq!(rec.refusal(), r);
        assert_eq!(
            RefusalRecord {
                code: 1,
                text: "x".into()
            }
            .refusal()
            .code,
            RejectCode::RiskRejected
        );
    }
}
