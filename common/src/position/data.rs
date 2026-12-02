//! K17 payload: one [`PositionBatch`] of position records that kunlun-position sends to
//! kunlun-data for the database.
//!
//! # Wire format
//!
//! ```text
//! payload = [0x13 PayloadKind::PositionBatch][UTF-8 JSON of one PositionBatch]
//! ```
//!
//! ```json
//! { "boot_id": 4611686018427387904, "service": "position", "batch_seq": 42,
//!   "fills":   [ { "exec_id": "A20261030000000123", "trading_day": 20261030, "market": 2,
//!                  "full_account": "A0010000001", "fund": "A001", "symbol": "600519", "trade_class": 0,
//!                  "order_id": 9002, "side": 1, "qty": 1000, "px": "106", "amount": "106000",
//!                  "fee": "106", "tax": "0", "ch_source": "config", "ccy": "CNY",
//!                  "transact_us": 1793334000000000, "applied_us": 1793334000001200, "source": "live" } ],
//!   "matches": [ { "close_exec_id": "…125", "open_exec_id": "…121", "rev": 0, "trading_day": 20261030,
//!                  "market": 2, "full_account": "A0010000001", "symbol": "600519", "trade_class": 0,
//!                  "close_order_id": 9003, "open_order_id": 9001, "open_day": 20261030, "qty": 1000,
//!                  "open_px": "100", "close_px": "110", "open_fee": "100", "open_tax": "0",
//!                  "close_fee": "110", "close_tax": "0", "cost": "100100", "realized": "9790" } ],
//!   "pnl":     [ { "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": 3,
//!                  "node_key": "S|A0010000001|600519|0", "fund": "A001", "full_account": "A0010000001",
//!                  "symbol": "600519", "trade_class": 0, "version": 1793334000500000, "is_final": false,
//!                  "revision": 0, "q_open": 0, "qty": 2000, "cost": "206206", "avg_cost": "103.103",
//!                  "avg_px": "103", "mark": "108", "mark_kind": "last_trade", "mark_ts_us": 1793334000400000,
//!                  "carry": "0", "trading": "20000", "day_pnl": "20000", "fee": "416", "tax": "0",
//!                  "day_net": "19584", "realized": "9790", "unrealized": "9794",
//!                  "cum_realized": "9790", "cum_fee": "416", "cum_tax": "0",
//!                  "intraday": { "round_qty": 1000, "round_buy_amt": "100000", "round_sell_amt": "110000",
//!                                "open_qty": 1000, "open_cost": "106000" },
//!                  "round": { "since_day": 20261030, "lc": "109.890000", "lc_qty": 1000, "lc_amt": "110000",
//!                             "lc_fee": "110", "lc_tax": "0", "ended_qty": 0 },
//!                  "drawdown": { "since_day": 20261030, "base": "0", "peak": "19584", "mdd": "0",
//!                                "capital": "10000000" } } ],
//!   "history": [ { "…": "the fields of a pnl record", "as_of_us": 1793334060000000 } ],
//!   "marks":   [ { "trading_day": 20261030, "market": 2, "symbol": "600519", "mark": "108",
//!                  "kind": "last_trade", "ts_us": 1793334000400000, "prev_close": "105" } ],
//!   "lots":    [ { "trading_day": 20261030, "market": 2, "full_account": "A0010000001",
//!                  "symbol": "600519", "trade_class": 0, "open_exec_id": "…121", "revision": 0,
//!                  "open_day": 20261030, "open_order_id": 9001, "qty": 1000, "open_px": "100",
//!                  "open_fee": "100", "open_tax": "0", "close_mark": "108" } ],
//!   "target_events": [ { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519",
//!                  "ccy": "CNY", "rev": 5, "base_rev": 4, "trading_day": 20261030, "action": "expire",
//!                  "prev_side": 1, "prev_amount": "3000000", "source": "rollover", "ts_us": 1793380860000000,
//!                  "day_buy_qty": 1800, "day_buy_amt": "3072600", "day_sell_qty": 200,
//!                  "day_sell_amt": "342400" } ] }
//! ```
//!
//! | List | Record | Table | Natural key |
//! |---|---|---|---|
//! | `fills` | [`FillRecord`]: one fill with its fee, tax, and charge source | `position_fill` | `exec_id` |
//! | `matches` | [`MatchRecord`]: one fill closing (part of) one FIFO lot | `position_fifo_match` | `(close_exec_id, open_exec_id, rev)` |
//! | `pnl` | [`PnlRecord`]: latest figures of one node of one level | `position_pnl` | `(trading_day, market, level, node_key, ccy)`, newest `version` wins |
//! | `history` | [`HistoryRecord`]: a sample of a node's figures | `position_pnl_history` | the `pnl` key and `as_of_us` |
//! | `marks` | [`MarkRecord`]: the mark a symbol's figures were computed with | `position_mark` | `(trading_day, market, symbol)`, newest `ts_us` wins |
//! | `lots` | [`LotRecord`]: one open lot at the end of a trading day | `position_lot_eod` | `(trading_day, market, full_account, symbol, trade_class, open_exec_id, revision)` |
//! | `target_events` | [`TargetEventRecord`]: one change of a client's trading target (set, clear, expiry at the rollover, revision of an expired target's day totals) | `position_target_event` | `(full_account, market, symbol, rev, revision)` |
//!
//! - Every list may be omitted when empty; optional record fields are omitted when unset.
//! - Unknown fields are ignored, so a sender may add optional fields without breaking older
//!   receivers. Required fields are enforced: a record without one fails the whole payload.
//! - Amounts and prices are decimal strings ([`Amount`], at most ten decimal places);
//!   quantities and identifiers are integers. Fee and tax are always two separate fields;
//!   `realized` and `unrealized` already include them, and `day_net = day_pnl − fee − tax`.
//! - Codes: `market` 1 FX, 2 A-shares; `level` 0 total … 4 order ([`PnlLevel`]); `trade_class`
//!   0 cash, 1 margin buy, 2 short sale; `side` and `prev_side` 1 buy, 2 sell; `mark_kind` and
//!   `kind` the [`MarkKind`] names; `ch_source` `config` or `report`; a target event's `action`
//!   one of [`TARGET_ACTIONS`] and its `source` one of [`TARGET_SOURCES`].
//! - A symbol row (level 3) carries `intraday`, the day's fills of its track matched against each
//!   other ([`IntradayFigures`]), and `round`, the round of the track ([`RoundCosts`]): the
//!   position since it last left zero (`since_day`; 0 for a position held before tracking
//!   started, and when no round runs), the closes of that round (`lc_qty`, `lc_amt`, `lc_fee`,
//!   `lc_tax`) with their liquidation cost `lc` (net of the closing fee and tax for a long round,
//!   plus them for a short one), and the last round that ended on the row's trading day
//!   (`ended_lc`, `ended_qty`). `round` is omitted when the track has neither a running round nor
//!   a round that ended on the day, and on every other level. The established cost of the round
//!   is `avg_cost`.
//! - A row of the total, a fund, an account, or a symbol (levels 0 to 3) carries `drawdown`, the
//!   drawdown of the node's P&L to date `cum_realized + unrealized` ([`DrawdownRecord`]; see
//!   [`super::drawdown`]). Its window is the running round of a symbol row's track, and for the
//!   other levels the node's series since its first close: `since_day`, the trading day the window
//!   started; `base`, the P&L to date then; `peak`, the highest P&L to date of the window; `mdd`,
//!   the largest fall from it. `peak` and `mdd` include the row's own point: the close on
//!   `is_final` rows, the row's mark on the others. `capital` is the denominator of the max
//!   drawdown percentage: the account's net cash allocations in the row's currency (a symbol row
//!   takes its account's), their sum for a fund or the total. A symbol row also carries the round
//!   that ended on the row's trading day: `ended_mdd`, its max drawdown, and `ended_pnl`, its P&L.
//!   The window fields are omitted while the node has no window, `capital` without a cash record,
//!   the ended fields when no round ended, and `drawdown` itself when the node has neither a window
//!   nor a round that ended, and on order rows.
//! - Every row carries `market_value`, the signed value of its position at the row's mark (the
//!   close on `is_final` rows).
//! - A row of the total, a fund, or an account (levels 0 to 2) carries the summary of its day:
//!   `cash` ([`CashSums`]), the sums over the node's accounts of their cash in the row's currency
//!   (`transfers`, the cash allocated minus the cash recalled; `flows`, the cash the A-share fills
//!   moved; `cash`, `transfers + flows` plus the FX PnL realized since first booked), omitted
//!   when none of them has a cash record; `intraday_sum` ([`IntradaySum`]), the sums over the
//!   node's tracks of their `intraday`: `realized`, the round trips' `round_sell_amt −
//!   round_buy_amt`, and `unrealized`, the unmatched rest at each track's mark,
//!   `open_qty × mark − open_cost` (gross of fee and tax), with `partial` set when a track that
//!   traded on the day no longer keeps every fill of it (its share is then left out); and
//!   `session`, whether the row's trading day is a trading day of its market by the position
//!   service's trading calendar (a trading weekday that is not a holiday).
//!
//! ```json
//! { "trading_day": 20261126, "market": 2, "ccy": "CNY", "level": 1, "node_key": "F|A001", "fund": "A001",
//!   "version": 1795622700000000, "is_final": true, "revision": 0, "mark_kind": "none",
//!   "carry": "24000", "trading": "5900", "day_pnl": "29900", "fee": "0", "tax": "0", "day_net": "29900",
//!   "realized": "19500", "unrealized": "123000", "cum_realized": "19500", "cum_fee": "0", "cum_tax": "0",
//!   "market_value": "5978000", "accounts": 2,
//!   "cash": { "transfers": "7900000", "flows": "-5835500", "cash": "2064500" },
//!   "intraday_sum": { "realized": "1400", "unrealized": "4500", "partial": false },
//!   "session": true }
//! ```
//!
//! # Target events
//!
//! A target's version `rev` rises by one with every `set`, `clear`, and `expire` of its
//! (account, market, symbol) and is never reused. A `revise` keeps the `rev` of the `expire` it
//! corrects and numbers itself with `revision` (1, 2, …; 0 on every other action), so the final
//! day totals of an expired target are those of the row with the highest `revision` of its
//! `rev`. `expire` and `revise` carry the day's buy and sell totals of every trade class
//! (`day_buy_qty` … `day_sell_amt`); `session_id`, `request_id`, and `note` are set on a client's
//! changes only.
//!
//! # Reading FIFO matches
//!
//! A track's day can be rebuilt in ExecID order (a fill that arrived out of order, or a late fill
//! of an earlier kept day); every rebuild writes the day's complete match set again with the next
//! `rev`, and a rebuild may leave a day with no match at all. The symbol row of the track and day
//! in `position_pnl` (`level` 3, `node_key` `S|{account}|{symbol}|{class}`) carries the revision
//! its figures belong to in `fifo_rev`, for its live and its final (`is_final`) figures. The
//! matches of a track and day are the `position_fifo_match` rows of that `trading_day`, market,
//! account, symbol, and trade class with `rev = fifo_rev` of that symbol row; rows of other
//! revisions are superseded.
//!
//! Shares recalled from an account at a cost basis are closed without a fill: each lot taken is
//! one match with `close_exec_id` `RECALL-{txn_uid}`, `close_order_id` 0, `close_px` the cost
//! basis, and no closing fee or tax (`realized` = `close_px × qty − cost`). Such a match belongs
//! to the day's start: it is written again with every rebuild of its day, and its `realized` is
//! part of `cum_realized` (the realized PnL of earlier days), not of the day's `realized`.
//!
//! # Identity and idempotency
//!
//! Every record carries its natural key, and kunlun-data writes the immutable records (fills,
//! matches, history samples, end-of-day lots, target events) with insert-ignore and the latest-value records
//! (PnL nodes, marks) with an upsert that only replaces an older `version` (or `ts_us`). Resending
//! a payload, or the same records in a later payload, is therefore always safe. `boot_id` and
//! `batch_seq` identify a payload in logs and dead-letter records only.
//!
//! # Limits
//!
//! | Field | Rule | When broken |
//! |---|---|---|
//! | `boot_id` | `1..=`[`MAX_BOOT_ID`] | the whole batch is rejected |
//! | batch `service` | 1 to [`MAX_SERVICE_CHARS`] characters, no control characters | the whole batch is rejected |
//! | codes (`market`, `level`, `trade_class`, `side`, `prev_side`, mark kinds, `ch_source`, `action`, target `source`) | a known value | that record is rejected |
//! | `exec_id`, `open_exec_id`, `close_exec_id` | 1 to [`MAX_EXEC_ID_CHARS`] characters | that record is rejected |
//! | `symbol` | 1 to [`MAX_SYMBOL_CHARS`] characters | that record is rejected |
//! | `node_key` | 1 to [`MAX_NODE_KEY_CHARS`] characters, prefix of its level (`T`, `B\|`, `A\|`, `S\|`, `O\|` or `C\|`) | that record is rejected |
//! | `full_account`, `fund`, `ccy` | an 11-character account, its 4-character fund, three uppercase letters | that record is rejected |
//! | trading days | a `YYYYMMDD` date | that record is rejected |
//! | amounts | below `10^28` in absolute value (`DECIMAL(38,10)`) | that record is rejected |
//! | `order_id`, `version`, `revision`, `fifo_rev`, `accounts`, `session_id` | within the signed column (`BIGINT`, `INT`) | that record is rejected |
//! | `fifo_rev` | 0 except on symbol rows (level 3) | that record is rejected |
//! | `round` | only on symbol rows (level 3); `since_day` 0 or a `YYYYMMDD` date; `lc_amt`, `lc_fee`, `lc_tax` as amounts above; `lc_qty`, `ended_qty` not negative | that record is rejected |
//! | `drawdown` | not on order rows (level 4); `since_day`, `base`, `peak`, `mdd` all set or all omitted, `since_day` a `YYYYMMDD` date; `ended_mdd` and `ended_pnl` both set or both omitted, only on symbol rows; `mdd`, `ended_mdd` not negative; every amount as amounts above | that record is rejected |
//! | `cash`, `intraday_sum`, `session` | only on total, fund, and account rows (levels 0 to 2); every amount as amounts above | that record is rejected |
//! | target `rev`, `base_rev`, `revision` | `rev` at least 1, `base_rev` below `rev`; `revision` at least 1 on a `revise`, 0 otherwise | that record is rejected |
//! | target `note` | at most [`MAX_TARGET_NOTE_LEN`] bytes | that record is rejected |

use serde::{Deserialize, Serialize};

use super::drawdown::{DrawdownEnded, DrawdownWindow};
use super::types::{Amount, MarkKind, PnlLevel, AMOUNT_SCALE};
use super::wire::{IntradayFigures, RoundCosts};
use crate::account_id::{FullAccount, FUND_LEN};
use crate::data_log::{MAX_BOOT_ID, MAX_SERVICE_CHARS};
use crate::market::Market;
use crate::payload_kind::PayloadKind;
use crate::wire::client::MAX_TARGET_NOTE_LEN;

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// The cash of the accounts behind a total, fund, or account row, in the row's currency: the sums
/// of their cash records (decimal strings). A field missing from a record reads as 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CashSums {
    /// Cash allocated minus cash recalled.
    pub transfers: Amount,
    /// Cash moved by A-share fills (full settlement): sells minus buys, minus fee and tax.
    pub flows: Amount,
    /// `transfers + flows` plus the FX PnL realized since first booked.
    pub cash: Amount,
}

/// The day's fills of the tracks behind a total, fund, or account row, each track's matched
/// against each other ([`IntradayFigures`]), added up (decimal strings, gross of fee and tax).
/// A field missing from a record reads as 0 (`false`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntradaySum {
    /// The round trips realized: `Σ round_sell_amt − round_buy_amt`.
    pub realized: Amount,
    /// The unmatched rest at each track's mark: `Σ open_qty × mark − open_cost`.
    pub unrealized: Amount,
    /// Whether a track that traded on the day no longer keeps every fill of it, so its share is
    /// left out of both sums.
    pub partial: bool,
}

impl IntradaySum {
    /// Adds a track's figures `f` at its mark `mark` (per unit), or, without them (`None`: the
    /// track no longer keeps every fill of its day), marks the sum partial.
    pub fn add(&mut self, f: Option<&IntradayFigures>, mark: Amount) {
        match f {
            Some(f) => {
                self.realized += f.realized();
                self.unrealized += f.unrealized_at(mark);
            }
            None => self.partial = true,
        }
    }
}

/// `action` of a [`TargetEventRecord`].
pub const TARGET_ACTIONS: [&str; 4] = ["set", "clear", "expire", "revise"];
/// `source` of a [`TargetEventRecord`].
pub const TARGET_SOURCES: [&str; 3] = ["client", "manager", "rollover"];

/// Maximum length (characters) of an ExecID.
pub const MAX_EXEC_ID_CHARS: usize = 64;
/// Maximum length (characters) of a symbol.
pub const MAX_SYMBOL_CHARS: usize = 16;
/// Maximum length (characters) of a node key.
pub const MAX_NODE_KEY_CHARS: usize = 64;
/// Maximum length (characters) of a fill source (`live`, `fix_log`, `seed`).
pub const MAX_SOURCE_CHARS: usize = 16;
/// Largest absolute amount a `DECIMAL(38,10)` column holds, as the raw [`Amount`] value
/// (`10^38` units of `10^-10`).
pub const MAX_AMOUNT_RAW: u128 = 100_000_000_000_000_000_000_000_000_000_000_000_000;

/// One fill with its fee and tax.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillRecord {
    /// ExecID (FIX Tag 17).
    pub exec_id: String,
    /// Trading day of the fill's market (`YYYYMMDD`).
    pub trading_day: u32,
    /// Market code.
    pub market: u8,
    /// Account.
    pub full_account: String,
    /// Fund of the account.
    pub fund: String,
    /// Symbol.
    pub symbol: String,
    /// Trade class code.
    pub trade_class: u8,
    /// Order ID (FIX Tag 37).
    pub order_id: u64,
    /// Side code.
    pub side: u8,
    /// Quantity (positive).
    pub qty: i64,
    /// Price.
    pub px: Amount,
    /// Notional `px × qty`.
    pub amount: Amount,
    /// Fee.
    pub fee: Amount,
    /// Tax.
    pub tax: Amount,
    /// Where fee and tax came from: `config` or `report`.
    pub ch_source: String,
    /// Trade currency.
    pub ccy: String,
    /// Transaction time (UTC unix microseconds).
    pub transact_us: i64,
    /// Time the position service applied the fill (UTC unix microseconds).
    pub applied_us: i64,
    /// How the fill arrived: `live`, `fix_log`, or `seed`.
    pub source: String,
}

/// One fill closing (part of) one FIFO lot, or one lot taken by a recall at a cost basis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchRecord {
    /// ExecID of the closing fill; `RECALL-{txn_uid}` for a recall at a cost basis.
    pub close_exec_id: String,
    /// ExecID of the fill that opened the lot.
    pub open_exec_id: String,
    /// FIFO revision of the position track for the day; readers take the highest.
    #[serde(default)]
    pub rev: u32,
    /// Trading day of the closing fill.
    pub trading_day: u32,
    /// Market code.
    pub market: u8,
    /// Account.
    pub full_account: String,
    /// Symbol.
    pub symbol: String,
    /// Trade class code.
    pub trade_class: u8,
    /// Order of the closing fill; 0 for a recall at a cost basis.
    pub close_order_id: u64,
    /// Order that opened the lot.
    pub open_order_id: u64,
    /// Trading day the lot was opened.
    pub open_day: u32,
    /// Quantity closed (positive).
    pub qty: i64,
    /// Opening price.
    pub open_px: Amount,
    /// Closing price; the cost basis for a recall.
    pub close_px: Amount,
    /// Opening fee released from the lot.
    pub open_fee: Amount,
    /// Opening tax released from the lot.
    pub open_tax: Amount,
    /// Closing fee assigned to this match.
    pub close_fee: Amount,
    /// Closing tax assigned to this match.
    pub close_tax: Amount,
    /// Signed cost released from the lot, opening charges included.
    pub cost: Amount,
    /// Realized PnL, net of the opening and closing fee and tax.
    pub realized: Amount,
}

/// Figures of one node of one level for one (market, currency).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlRecord {
    /// Trading day of the market (`YYYYMMDD`).
    pub trading_day: u32,
    /// Market code.
    pub market: u8,
    /// Currency.
    pub ccy: String,
    /// Level code.
    pub level: u8,
    /// Node key: `T`, `F|{fund}`, `A|{account}`, `S|{account}|{symbol}|{class}`,
    /// `C|{account}|{symbol}|{class}` (carry row), or `O|{order_id}`.
    pub node_key: String,
    /// Fund (fund level and below).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Account (account level and below).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<String>,
    /// Symbol (symbol and order levels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Trade class code (symbol and order levels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_class: Option<u8>,
    /// Order ID (order rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<u64>,
    /// Engine-wide increasing version of the figures; a stored row is only replaced by a newer one.
    pub version: u64,
    /// Whether these are the final figures of the trading day.
    #[serde(default)]
    pub is_final: bool,
    /// Corrections of the final figures after the end of the day.
    #[serde(default)]
    pub revision: u32,
    /// FIFO revision of the track's day the figures belong to (symbol level; 0 elsewhere): the
    /// FIFO matches of the track and day are the ones with this `rev`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fifo_rev: u32,
    /// Quantity at the start of the day (symbol level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q_open: Option<i64>,
    /// Quantity (symbol level; open quantity of a carry or order row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<i64>,
    /// Cost of that quantity, fee and tax included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Amount>,
    /// Average cost, fee and tax included (symbol level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost: Option<Amount>,
    /// Average opening price without charges (symbol level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_px: Option<Amount>,
    /// Mark (symbol and order levels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Amount>,
    /// Source of the mark ([`MarkKind`] name; `none` for aggregate levels).
    pub mark_kind: String,
    /// Time of the mark's source price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_ts_us: Option<i64>,
    /// PnL of the quantity carried in from the previous day.
    pub carry: Amount,
    /// PnL of the day's trades.
    pub trading: Amount,
    /// Gross mark-to-market PnL of the day (`carry + trading`).
    pub day_pnl: Amount,
    /// Fees of the day.
    pub fee: Amount,
    /// Taxes of the day.
    pub tax: Amount,
    /// `day_pnl − fee − tax`.
    pub day_net: Amount,
    /// Realized PnL of the day, net of fee and tax.
    pub realized: Amount,
    /// Unrealized PnL against the fee- and tax-inclusive cost.
    pub unrealized: Amount,
    /// Realized PnL since the position was opened.
    pub cum_realized: Amount,
    /// Fees since the position was opened.
    pub cum_fee: Amount,
    /// Taxes since the position was opened.
    pub cum_tax: Amount,
    /// Signed position value at the mark (every level); omitted by a sender that does not send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_value: Option<Amount>,
    /// Accounts behind the row (fund and total levels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<u32>,
    /// The day's fills of the track matched against each other, first in, first out (symbol rows;
    /// [`IntradayFigures`]); omitted on other levels and when the service no longer keeps every
    /// fill of the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intraday: Option<IntradayFigures>,
    /// The round of the track and its liquidation cost (symbol rows; [`RoundCosts`]); omitted on
    /// other levels and when the track has neither a running round nor a round that ended on the
    /// day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<RoundCosts>,
    /// The drawdown of the node's P&L to date ([`DrawdownRecord`]); omitted on order rows and when
    /// the node has neither a drawdown window nor a round that ended on the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawdown: Option<DrawdownRecord>,
    /// The cash of the node's accounts in the row's currency (total, fund, and account rows;
    /// [`CashSums`]); omitted on other levels and when none of the accounts has a cash record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash: Option<CashSums>,
    /// The day's fills of the node's tracks matched against each other, added up (total, fund, and
    /// account rows; [`IntradaySum`]); omitted on other levels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intraday_sum: Option<IntradaySum>,
    /// Whether the row's trading day is a trading day of its market (total, fund, and account
    /// rows); omitted on other levels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<bool>,
}

/// The `drawdown` object of a PnL row: the node's drawdown window with the row's own point
/// included, the denominator of its percentage, and on symbol rows the round that ended on the
/// row's trading day (see [`super::drawdown`]). Every field is omitted when unset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownRecord {
    /// Trading day (`YYYYMMDD`) the window started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_day: Option<u32>,
    /// P&L to date (`cum_realized + unrealized`) when the window started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Amount>,
    /// Highest P&L to date of the window, the row's own point included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak: Option<Amount>,
    /// Largest fall of the P&L to date from `peak`, the row's own point included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mdd: Option<Amount>,
    /// Denominator of the max drawdown percentage: the account's net cash allocations in the row's
    /// currency, their sum for a fund or the total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capital: Option<Amount>,
    /// Max drawdown of the round that ended on the row's trading day (symbol rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_mdd: Option<Amount>,
    /// P&L of that round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_pnl: Option<Amount>,
}

impl DrawdownRecord {
    /// The object of a node with `window` (its `peak` and `mdd` already including the row's own
    /// point), `capital`, and the round that `ended` on the row's trading day; `None` when there is
    /// neither a window nor a round that ended.
    pub fn of(window: Option<&DrawdownWindow>, capital: Option<Amount>, ended: Option<&DrawdownEnded>) -> Option<Self> {
        if window.is_none() && ended.is_none() {
            return None;
        }
        Some(DrawdownRecord {
            since_day: window.map(|w| w.since_day),
            base: window.map(|w| w.base),
            peak: window.map(|w| w.peak),
            mdd: window.map(|w| w.mdd),
            capital,
            ended_mdd: ended.map(|e| e.mdd),
            ended_pnl: ended.map(|e| e.pnl),
        })
    }

    /// The window; `None` unless `since_day`, `base`, `peak`, and `mdd` are all set.
    pub fn window(&self) -> Option<DrawdownWindow> {
        Some(DrawdownWindow {
            since_day: self.since_day?,
            base: self.base?,
            peak: self.peak?,
            mdd: self.mdd?,
        })
    }

    /// The round that ended; `None` unless `ended_mdd` and `ended_pnl` are both set.
    pub fn ended(&self) -> Option<DrawdownEnded> {
        Some(DrawdownEnded {
            mdd: self.ended_mdd?,
            pnl: self.ended_pnl?,
        })
    }
}

/// A sample of one node's figures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRecord {
    /// Time of the sample (UTC unix microseconds).
    pub as_of_us: i64,
    /// The figures.
    #[serde(flatten)]
    pub pnl: PnlRecord,
}

/// The mark of one symbol on one trading day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkRecord {
    /// Trading day of the market (`YYYYMMDD`).
    pub trading_day: u32,
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Mark.
    pub mark: Amount,
    /// Source ([`MarkKind`] name).
    pub kind: String,
    /// Time of the source price (UTC unix microseconds); a stored row is only replaced by a newer one.
    pub ts_us: i64,
    /// Previous trading day's close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_close: Option<Amount>,
    /// Close frozen at the end of the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<Amount>,
}

/// One open FIFO lot at the end of a trading day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotRecord {
    /// Trading day that ended (`YYYYMMDD`).
    pub trading_day: u32,
    /// Market code.
    pub market: u8,
    /// Account.
    pub full_account: String,
    /// Symbol.
    pub symbol: String,
    /// Trade class code.
    pub trade_class: u8,
    /// ExecID of the fill that opened the lot.
    pub open_exec_id: String,
    /// Corrections of the end-of-day lots after the end of the day.
    #[serde(default)]
    pub revision: u32,
    /// Trading day the lot was opened.
    pub open_day: u32,
    /// Order that opened the lot.
    pub open_order_id: u64,
    /// Signed remaining quantity.
    pub qty: i64,
    /// Opening price.
    pub open_px: Amount,
    /// Opening fee not yet released.
    pub open_fee: Amount,
    /// Opening tax not yet released.
    pub open_tax: Amount,
    /// Close the day was valued at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_mark: Option<Amount>,
}

/// One change of a client's trading target (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetEventRecord {
    /// Account.
    pub full_account: String,
    /// Fund of the account.
    pub fund: String,
    /// Market code.
    pub market: u8,
    /// Symbol.
    pub symbol: String,
    /// Currency of the amounts.
    pub ccy: String,
    /// Version of the target after the change; a `revise` keeps the version of its `expire`.
    pub rev: u32,
    /// Revision of an expired target's day totals, from 1 on a `revise`; 0 otherwise.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub revision: u32,
    /// Version the change was based on (`rev − 1` for `expire` and `revise`).
    pub base_rev: u32,
    /// Trading day the target belongs to (`YYYYMMDD`).
    pub trading_day: u32,
    /// What happened: `set`, `clear`, `expire`, or `revise`.
    pub action: String,
    /// Side code of the target after a `set`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<u8>,
    /// Amount of the target after a `set`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Amount>,
    /// Side code of the target the change replaced or ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_side: Option<u8>,
    /// Amount of the target the change replaced or ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_amount: Option<Amount>,
    /// Who made the change: `client`, `manager`, or `rollover`.
    pub source: String,
    /// Dispatch session of the client that made the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u64>,
    /// `request_id` of the client's request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u32>,
    /// The client's note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Time kunlun-position applied the change (UTC unix microseconds).
    pub ts_us: i64,
    /// Quantity bought on the target day, every trade class added up (`expire`, `revise`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_buy_qty: Option<i64>,
    /// Notional bought on the target day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_buy_amt: Option<Amount>,
    /// Quantity sold on the target day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_sell_qty: Option<i64>,
    /// Notional sold on the target day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_sell_amt: Option<Amount>,
}

/// One K17 payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionBatch {
    /// Sender process identity, in `1..=`[`MAX_BOOT_ID`].
    pub boot_id: u64,
    /// Sending service, e.g. `position`.
    pub service: String,
    /// Payload number within `boot_id`.
    #[serde(default)]
    pub batch_seq: u64,
    /// `position_fill` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fills: Vec<FillRecord>,
    /// `position_fifo_match` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<MatchRecord>,
    /// `position_pnl` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pnl: Vec<PnlRecord>,
    /// `position_pnl_history` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoryRecord>,
    /// `position_mark` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<MarkRecord>,
    /// `position_lot_eod` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lots: Vec<LotRecord>,
    /// `position_target_event` records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_events: Vec<TargetEventRecord>,
}

impl PositionBatch {
    /// Empty batch.
    pub fn new(boot_id: u64, service: impl Into<String>, batch_seq: u64) -> Self {
        Self {
            boot_id,
            service: service.into(),
            batch_seq,
            fills: Vec::new(),
            matches: Vec::new(),
            pnl: Vec::new(),
            history: Vec::new(),
            marks: Vec::new(),
            lots: Vec::new(),
            target_events: Vec::new(),
        }
    }

    /// Number of records.
    pub fn len(&self) -> usize {
        self.fills.len()
            + self.matches.len()
            + self.pnl.len()
            + self.history.len()
            + self.marks.len()
            + self.lots.len()
            + self.target_events.len()
    }

    /// Whether the batch has no records.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Envelope payload: `[0x13][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(64 + self.len() * 320);
        out.push(PayloadKind::PositionBatch.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the batch-level rules. Record rules are checked
    /// separately (`validate` of each record), so that one bad record does not reject the others.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let (&kind, body) = payload.split_first().ok_or(DecodeError::Empty)?;
        if kind != PayloadKind::PositionBatch.as_u8() {
            return Err(DecodeError::Kind(kind));
        }
        let batch: Self = serde_json::from_slice(body).map_err(|e| DecodeError::Json(e.to_string()))?;
        batch.validate()?;
        Ok(batch)
    }

    /// Check the batch-level rules.
    pub fn validate(&self) -> Result<(), DecodeError> {
        if self.boot_id == 0 || self.boot_id > MAX_BOOT_ID {
            return Err(DecodeError::Invalid(format!(
                "boot_id {} is outside 1..={MAX_BOOT_ID}",
                self.boot_id
            )));
        }
        check_text("service", &self.service, MAX_SERVICE_CHARS).map_err(DecodeError::Invalid)
    }
}

/// Why a payload is not a usable [`PositionBatch`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The payload has no bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte is not `PayloadKind::PositionBatch`.
    #[error("payload kind {0:#04x} is not PositionBatch (0x13)")]
    Kind(u8),
    /// The body is not a JSON `PositionBatch`, for example a record without a required field.
    #[error("payload is not a PositionBatch: {0}")]
    Json(String),
    /// The batch decoded but breaks a batch-level rule.
    #[error("invalid PositionBatch: {0}")]
    Invalid(String),
}

impl DecodeError {
    /// Reason code for dead-letter records and counters.
    pub const fn reason(&self) -> &'static str {
        match self {
            DecodeError::Empty => "empty_payload",
            DecodeError::Kind(_) => "unsupported_payload_kind",
            DecodeError::Json(_) => "bad_json",
            DecodeError::Invalid(_) => "invalid_batch",
        }
    }
}

/// Dead-letter reason of a record that breaks the record rules.
pub const REASON_INVALID_ROW: &str = "invalid_position_row";

// ========== Field rules ==========

fn check_text(field: &str, value: &str, max: usize) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    let chars = value.chars().count();
    if chars > max {
        return Err(format!("{field} has {chars} characters; at most {max} are allowed"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{field} contains a control character"));
    }
    Ok(())
}

fn check_market(v: u8) -> Result<(), String> {
    Market::from_u8(v)
        .map(|_| ())
        .ok_or_else(|| format!("market {v} is not a known market code (1 FX, 2 A-shares)"))
}

fn check_class(v: u8) -> Result<(), String> {
    if v <= 2 {
        Ok(())
    } else {
        Err(format!("trade_class {v} is not a known trade class (0, 1, 2)"))
    }
}

fn check_day(field: &str, v: u32) -> Result<(), String> {
    let (y, m, d) = (v / 10_000, (v / 100) % 100, v % 100);
    if (1970..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) {
        Ok(())
    } else {
        Err(format!("{field} {v} is not a YYYYMMDD date"))
    }
}

fn check_amount(field: &str, a: &Amount) -> Result<(), String> {
    if a.0.unsigned_abs() < MAX_AMOUNT_RAW {
        Ok(())
    } else {
        Err(format!("{field} {a} does not fit DECIMAL(38,{AMOUNT_SCALE})"))
    }
}

fn check_opt_amount(field: &str, a: &Option<Amount>) -> Result<(), String> {
    a.as_ref().map_or(Ok(()), |a| check_amount(field, a))
}

fn check_signed(field: &str, v: u64) -> Result<(), String> {
    if i64::try_from(v).is_ok() {
        Ok(())
    } else {
        Err(format!("{field} {v} exceeds the signed 64-bit range"))
    }
}

fn check_int(field: &str, v: u32) -> Result<(), String> {
    if i32::try_from(v).is_ok() {
        Ok(())
    } else {
        Err(format!("{field} {v} exceeds the signed 32-bit range"))
    }
}

fn check_account(field: &str, v: &str) -> Result<FullAccount, String> {
    v.parse::<FullAccount>()
        .map_err(|e| format!("{field} {v:?} is not an account: {e}"))
}

fn check_fund(v: &str, account: Option<&FullAccount>) -> Result<(), String> {
    if v.len() != FUND_LEN || !v.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(format!("fund {v:?} is not a {FUND_LEN}-character fund code"));
    }
    match account {
        Some(a) if a.fund_str() != v => Err(format!("fund {v:?} is not the fund of {a}")),
        _ => Ok(()),
    }
}

fn check_ccy(v: &str) -> Result<(), String> {
    if v.len() == 3 && v.bytes().all(|b| b.is_ascii_uppercase()) {
        Ok(())
    } else {
        Err(format!("ccy {v:?} is not three uppercase letters"))
    }
}

fn check_mark_kind(field: &str, v: &str) -> Result<(), String> {
    mark_kind_code(v)
        .map(|_| ())
        .ok_or_else(|| format!("{field} {v:?} is not a known mark source"))
}

/// Code of a [`MarkKind`] name; `None` for an unknown name.
pub fn mark_kind_code(name: &str) -> Option<u8> {
    (0..=u8::MAX)
        .map_while(MarkKind::from_u8)
        .find(|k| k.as_str() == name)
        .map(MarkKind::as_u8)
}

fn check_amounts(fields: &[(&str, &Amount)]) -> Result<(), String> {
    fields.iter().try_for_each(|(f, a)| check_amount(f, a))
}

/// The rules of a round. Its liquidation costs need none: a price always fits `DECIMAL(38,10)`
/// (its mantissa is an `i64`; places beyond the tenth are dropped when stored, as for the other
/// prices), and a long round closed below its charges has a negative one.
fn check_round(r: &RoundCosts) -> Result<(), String> {
    if r.since_day != 0 {
        check_day("round.since_day", r.since_day)?;
    }
    for (field, q) in [("round.lc_qty", r.lc_qty), ("round.ended_qty", r.ended_qty)] {
        if q < 0 {
            return Err(format!("{field} {q} must not be negative"));
        }
    }
    check_amounts(&[
        ("round.lc_amt", &r.lc_amt),
        ("round.lc_fee", &r.lc_fee),
        ("round.lc_tax", &r.lc_tax),
    ])
}

/// The rules of a drawdown on a row of `level` (an order row has none).
fn check_drawdown(d: &DrawdownRecord, level: PnlLevel) -> Result<(), String> {
    if [d.base.is_some(), d.peak.is_some(), d.mdd.is_some()]
        .iter()
        .any(|&set| set != d.since_day.is_some())
    {
        return Err("drawdown.since_day, base, peak, and mdd must be set together".into());
    }
    if let Some(day) = d.since_day {
        check_day("drawdown.since_day", day)?;
    }
    if d.ended_mdd.is_some() != d.ended_pnl.is_some() {
        return Err("drawdown.ended_mdd and ended_pnl must be set together".into());
    }
    if d.ended_mdd.is_some() && level != PnlLevel::Symbol {
        return Err(format!(
            "drawdown.ended_mdd is only set at level symbol, not {}",
            level.as_str()
        ));
    }
    for (field, m) in [("drawdown.mdd", d.mdd), ("drawdown.ended_mdd", d.ended_mdd)] {
        if let Some(m) = m.filter(|m| m.is_negative()) {
            return Err(format!("{field} {m} must not be negative"));
        }
    }
    [
        ("drawdown.base", &d.base),
        ("drawdown.peak", &d.peak),
        ("drawdown.mdd", &d.mdd),
        ("drawdown.capital", &d.capital),
        ("drawdown.ended_mdd", &d.ended_mdd),
        ("drawdown.ended_pnl", &d.ended_pnl),
    ]
    .iter()
    .try_for_each(|(field, a)| check_opt_amount(field, a))
}

/// The rules of the day summary (`cash`, `intraday_sum`, `session`) of a row of `level`: only the
/// total, fund, and account levels carry it.
fn check_day_summary(r: &PnlRecord, level: PnlLevel) -> Result<(), String> {
    let aggregate = matches!(level, PnlLevel::Total | PnlLevel::Fund | PnlLevel::Account);
    for (field, set) in [
        ("cash", r.cash.is_some()),
        ("intraday_sum", r.intraday_sum.is_some()),
        ("session", r.session.is_some()),
    ] {
        if set && !aggregate {
            return Err(format!(
                "{field} is only set at levels total to account, not {}",
                level.as_str()
            ));
        }
    }
    if let Some(c) = &r.cash {
        check_amounts(&[
            ("cash.transfers", &c.transfers),
            ("cash.flows", &c.flows),
            ("cash.cash", &c.cash),
        ])?;
    }
    if let Some(i) = &r.intraday_sum {
        check_amounts(&[
            ("intraday_sum.realized", &i.realized),
            ("intraday_sum.unrealized", &i.unrealized),
        ])?;
    }
    Ok(())
}

impl FillRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_text("exec_id", &self.exec_id, MAX_EXEC_ID_CHARS)?;
        check_day("trading_day", self.trading_day)?;
        check_market(self.market)?;
        let account = check_account("full_account", &self.full_account)?;
        check_fund(&self.fund, Some(&account))?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        check_class(self.trade_class)?;
        check_signed("order_id", self.order_id)?;
        if !matches!(self.side, 1 | 2) {
            return Err(format!("side {} is not a known side (1 buy, 2 sell)", self.side));
        }
        if self.qty <= 0 {
            return Err(format!("qty {} must be positive", self.qty));
        }
        check_amounts(&[
            ("px", &self.px),
            ("amount", &self.amount),
            ("fee", &self.fee),
            ("tax", &self.tax),
        ])?;
        if !matches!(self.ch_source.as_str(), "config" | "report") {
            return Err(format!("ch_source {:?} is not config or report", self.ch_source));
        }
        check_ccy(&self.ccy)?;
        check_text("source", &self.source, MAX_SOURCE_CHARS)
    }
}

impl MatchRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_text("close_exec_id", &self.close_exec_id, MAX_EXEC_ID_CHARS)?;
        check_text("open_exec_id", &self.open_exec_id, MAX_EXEC_ID_CHARS)?;
        check_int("rev", self.rev)?;
        check_day("trading_day", self.trading_day)?;
        check_market(self.market)?;
        check_account("full_account", &self.full_account)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        check_class(self.trade_class)?;
        check_signed("close_order_id", self.close_order_id)?;
        check_signed("open_order_id", self.open_order_id)?;
        check_day("open_day", self.open_day)?;
        if self.qty <= 0 {
            return Err(format!("qty {} must be positive", self.qty));
        }
        check_amounts(&[
            ("open_px", &self.open_px),
            ("close_px", &self.close_px),
            ("open_fee", &self.open_fee),
            ("open_tax", &self.open_tax),
            ("close_fee", &self.close_fee),
            ("close_tax", &self.close_tax),
            ("cost", &self.cost),
            ("realized", &self.realized),
        ])
    }
}

impl PnlRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_day("trading_day", self.trading_day)?;
        check_market(self.market)?;
        check_ccy(&self.ccy)?;
        let level = PnlLevel::from_u8(self.level)
            .ok_or_else(|| format!("level {} is not a known level (0 to 4)", self.level))?;
        check_text("node_key", &self.node_key, MAX_NODE_KEY_CHARS)?;
        let prefixes: &[&str] = match level {
            PnlLevel::Total => &["T"],
            PnlLevel::Fund => &["F|"],
            PnlLevel::Account => &["A|"],
            PnlLevel::Symbol => &["S|"],
            PnlLevel::Order => &["O|", "C|"],
        };
        let prefix_ok = if level == PnlLevel::Total {
            self.node_key == "T"
        } else {
            prefixes.iter().any(|p| self.node_key.starts_with(p))
        };
        if !prefix_ok {
            return Err(format!(
                "node_key {:?} does not belong to level {}",
                self.node_key,
                level.as_str()
            ));
        }
        let account = self
            .full_account
            .as_deref()
            .map(|a| check_account("full_account", a))
            .transpose()?;
        if let Some(b) = &self.fund {
            check_fund(b, account.as_ref())?;
        }
        if let Some(s) = &self.symbol {
            check_text("symbol", s, MAX_SYMBOL_CHARS)?;
        }
        if let Some(c) = self.trade_class {
            check_class(c)?;
        }
        if let Some(o) = self.order_id {
            check_signed("order_id", o)?;
        }
        let needs: &[(&str, bool)] = match level {
            PnlLevel::Total => &[],
            PnlLevel::Fund => &[("fund", self.fund.is_some())],
            PnlLevel::Account => &[("full_account", account.is_some())],
            PnlLevel::Symbol | PnlLevel::Order => &[
                ("full_account", account.is_some()),
                ("symbol", self.symbol.is_some()),
                ("trade_class", self.trade_class.is_some()),
            ],
        };
        if let Some((field, _)) = needs.iter().find(|(_, present)| !present) {
            return Err(format!("{field} is required at level {}", level.as_str()));
        }
        check_signed("version", self.version)?;
        if self.version == 0 {
            return Err("version must be positive".into());
        }
        check_int("revision", self.revision)?;
        check_int("fifo_rev", self.fifo_rev)?;
        if self.fifo_rev != 0 && level != PnlLevel::Symbol {
            return Err(format!("fifo_rev is only set at level symbol, not {}", level.as_str()));
        }
        if let Some(r) = &self.round {
            if level != PnlLevel::Symbol {
                return Err(format!("round is only set at level symbol, not {}", level.as_str()));
            }
            check_round(r)?;
        }
        if let Some(d) = &self.drawdown {
            if level == PnlLevel::Order {
                return Err(format!(
                    "drawdown is only set at levels total to symbol, not {}",
                    level.as_str()
                ));
            }
            check_drawdown(d, level)?;
        }
        check_day_summary(self, level)?;
        if let Some(n) = self.accounts {
            check_int("accounts", n)?;
        }
        check_opt_amount("market_value", &self.market_value)?;
        check_opt_amount("cost", &self.cost)?;
        check_opt_amount("avg_cost", &self.avg_cost)?;
        check_opt_amount("avg_px", &self.avg_px)?;
        check_opt_amount("mark", &self.mark)?;
        check_mark_kind("mark_kind", &self.mark_kind)?;
        check_amounts(&[
            ("carry", &self.carry),
            ("trading", &self.trading),
            ("day_pnl", &self.day_pnl),
            ("fee", &self.fee),
            ("tax", &self.tax),
            ("day_net", &self.day_net),
            ("realized", &self.realized),
            ("unrealized", &self.unrealized),
            ("cum_realized", &self.cum_realized),
            ("cum_fee", &self.cum_fee),
            ("cum_tax", &self.cum_tax),
        ])
    }
}

impl HistoryRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        self.pnl.validate()
    }
}

impl MarkRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_day("trading_day", self.trading_day)?;
        check_market(self.market)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        check_amount("mark", &self.mark)?;
        check_mark_kind("kind", &self.kind)?;
        check_opt_amount("prev_close", &self.prev_close)?;
        check_opt_amount("close", &self.close)
    }
}

impl LotRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        check_day("trading_day", self.trading_day)?;
        check_market(self.market)?;
        check_account("full_account", &self.full_account)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        check_class(self.trade_class)?;
        check_text("open_exec_id", &self.open_exec_id, MAX_EXEC_ID_CHARS)?;
        check_int("revision", self.revision)?;
        check_day("open_day", self.open_day)?;
        check_signed("open_order_id", self.open_order_id)?;
        if self.qty == 0 {
            return Err("qty must not be zero".into());
        }
        check_amounts(&[
            ("open_px", &self.open_px),
            ("open_fee", &self.open_fee),
            ("open_tax", &self.open_tax),
        ])?;
        check_opt_amount("close_mark", &self.close_mark)
    }
}

fn check_opt_side(field: &str, v: Option<u8>) -> Result<(), String> {
    match v {
        None | Some(1 | 2) => Ok(()),
        Some(s) => Err(format!("{field} {s} is not a known side (1 buy, 2 sell)")),
    }
}

impl TargetEventRecord {
    /// Check the record rules (see the module documentation); the error names the field.
    pub fn validate(&self) -> Result<(), String> {
        let account = check_account("full_account", &self.full_account)?;
        check_fund(&self.fund, Some(&account))?;
        check_market(self.market)?;
        check_text("symbol", &self.symbol, MAX_SYMBOL_CHARS)?;
        check_ccy(&self.ccy)?;
        if self.rev == 0 {
            return Err("rev must be at least 1".into());
        }
        if self.base_rev >= self.rev {
            return Err(format!("base_rev {} must be below rev {}", self.base_rev, self.rev));
        }
        check_day("trading_day", self.trading_day)?;
        if !TARGET_ACTIONS.contains(&self.action.as_str()) {
            return Err(format!("action {:?} is not set, clear, expire, or revise", self.action));
        }
        match (self.action.as_str(), self.revision) {
            ("revise", 0) => {
                return Err("revision must be at least 1 on a revise".into());
            }
            ("revise", _) | (_, 0) => {}
            (action, r) => {
                return Err(format!("revision {r} is only set on a revise, not on {action}"));
            }
        }
        check_opt_side("side", self.side)?;
        check_opt_amount("amount", &self.amount)?;
        check_opt_side("prev_side", self.prev_side)?;
        check_opt_amount("prev_amount", &self.prev_amount)?;
        if !TARGET_SOURCES.contains(&self.source.as_str()) {
            return Err(format!("source {:?} is not client, manager, or rollover", self.source));
        }
        if let Some(s) = self.session_id {
            check_signed("session_id", s)?;
        }
        if let Some(n) = self.note.as_ref().filter(|n| n.len() > MAX_TARGET_NOTE_LEN) {
            return Err(format!(
                "note has {} bytes; at most {MAX_TARGET_NOTE_LEN} are allowed",
                n.len()
            ));
        }
        check_opt_amount("day_buy_amt", &self.day_buy_amt)?;
        check_opt_amount("day_sell_amt", &self.day_sell_amt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn fill() -> FillRecord {
        FillRecord {
            exec_id: "A20261030000000123".into(),
            trading_day: 20261030,
            market: 2,
            full_account: "A0010000001".into(),
            fund: "A001".into(),
            symbol: "600519".into(),
            trade_class: 0,
            order_id: 9002,
            side: 1,
            qty: 1000,
            px: a("106.00"),
            amount: a("106000"),
            fee: a("106"),
            tax: a("0"),
            ch_source: "config".into(),
            ccy: "CNY".into(),
            transact_us: 1_793_334_000_000_000,
            applied_us: 1_793_334_000_001_200,
            source: "live".into(),
        }
    }

    fn matched() -> MatchRecord {
        MatchRecord {
            close_exec_id: "A20261030000000125".into(),
            open_exec_id: "A20261030000000121".into(),
            rev: 0,
            trading_day: 20261030,
            market: 2,
            full_account: "A0010000001".into(),
            symbol: "600519".into(),
            trade_class: 0,
            close_order_id: 9003,
            open_order_id: 9001,
            open_day: 20261030,
            qty: 1000,
            open_px: a("100"),
            close_px: a("110"),
            open_fee: a("100"),
            open_tax: a("0"),
            close_fee: a("110"),
            close_tax: a("0"),
            cost: a("100100"),
            realized: a("9790"),
        }
    }

    fn pnl() -> PnlRecord {
        PnlRecord {
            trading_day: 20261030,
            market: 2,
            ccy: "CNY".into(),
            level: 3,
            node_key: "S|A0010000001|600519|0".into(),
            fund: Some("A001".into()),
            full_account: Some("A0010000001".into()),
            symbol: Some("600519".into()),
            trade_class: Some(0),
            order_id: None,
            version: 1_793_334_000_500_000,
            is_final: false,
            revision: 0,
            fifo_rev: 2,
            q_open: Some(0),
            qty: Some(2000),
            cost: Some(a("206206")),
            avg_cost: Some(a("103.103")),
            avg_px: Some(a("103")),
            mark: Some(a("108")),
            mark_kind: "last_trade".into(),
            mark_ts_us: Some(1_793_334_000_400_000),
            carry: a("0"),
            trading: a("20000"),
            day_pnl: a("20000"),
            fee: a("416"),
            tax: a("0"),
            day_net: a("19584"),
            realized: a("9790"),
            unrealized: a("9794"),
            cum_realized: a("9790"),
            cum_fee: a("416"),
            cum_tax: a("0"),
            market_value: Some(a("216000")),
            accounts: None,
            intraday: None,
            round: Some(round()),
            drawdown: Some(drawdown()),
            cash: None,
            intraday_sum: None,
            session: None,
        }
    }

    /// A running round with a drawdown of 6,500 after a round that ended on the day.
    fn drawdown() -> DrawdownRecord {
        DrawdownRecord {
            since_day: Some(20261030),
            base: Some(a("0")),
            peak: Some(a("5459.1")),
            mdd: Some(a("6500")),
            capital: Some(a("1000000")),
            ended_mdd: Some(a("6000")),
            ended_pnl: Some(a("1429.1")),
        }
    }

    /// 1,000 of the 2,000 bought on the day sold at 110 with a fee of 110.
    fn round() -> RoundCosts {
        RoundCosts {
            since_day: 20261030,
            lc: Some("109.890000".parse().unwrap()),
            lc_qty: 1000,
            lc_amt: a("110000"),
            lc_fee: a("110"),
            lc_tax: a("0"),
            ended_lc: None,
            ended_qty: 0,
        }
    }

    fn total() -> PnlRecord {
        PnlRecord {
            level: 0,
            node_key: "T".into(),
            fund: None,
            full_account: None,
            symbol: None,
            trade_class: None,
            q_open: None,
            qty: None,
            cost: None,
            avg_cost: None,
            avg_px: None,
            mark: None,
            mark_kind: "none".into(),
            mark_ts_us: None,
            accounts: Some(1),
            fifo_rev: 0,
            round: None,
            drawdown: Some(DrawdownRecord {
                ended_mdd: None,
                ended_pnl: None,
                peak: Some(a("19584")),
                mdd: Some(a("0")),
                capital: Some(a("30000000")),
                ..drawdown()
            }),
            cash: Some(CashSums {
                transfers: a("30000000"),
                flows: a("-96416"),
                cash: a("29903584"),
            }),
            intraday_sum: Some(IntradaySum {
                realized: a("10000"),
                unrealized: a("2000"),
                partial: false,
            }),
            session: Some(true),
            ..pnl()
        }
    }

    fn mark() -> MarkRecord {
        MarkRecord {
            trading_day: 20261030,
            market: 2,
            symbol: "600519".into(),
            mark: a("108"),
            kind: "quote".into(),
            ts_us: 1_793_334_000_400_000,
            prev_close: Some(a("105")),
            close: None,
        }
    }

    fn lot() -> LotRecord {
        LotRecord {
            trading_day: 20261030,
            market: 2,
            full_account: "A0010000001".into(),
            symbol: "600519".into(),
            trade_class: 0,
            open_exec_id: "A20261030000000121".into(),
            revision: 0,
            open_day: 20261030,
            open_order_id: 9001,
            qty: 1000,
            open_px: a("100"),
            open_fee: a("100"),
            open_tax: a("0"),
            close_mark: Some(a("108")),
        }
    }

    /// The three target events of the protocol specification: a client's set, the expiry at the
    /// rollover, and a revision of the expired target's day totals after a late fill.
    fn target_event_specs() -> [serde_json::Value; 3] {
        [
            serde_json::json!({ "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
                "rev": 4, "base_rev": 3, "trading_day": 20261106, "action": "set", "side": 1, "amount": "3000000",
                "prev_side": 2, "prev_amount": "500000", "source": "client", "session_id": 7_340_032_000_001_u64,
                "request_id": 12, "note": "分三天建仓", "ts_us": 1_793_930_112_000_000_i64 }),
            serde_json::json!({ "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
                "rev": 5, "base_rev": 4, "trading_day": 20261106, "action": "expire", "side": null, "amount": null,
                "prev_side": 1, "prev_amount": "3000000", "source": "rollover", "ts_us": 1_793_980_200_000_000_i64,
                "day_buy_qty": 1800, "day_buy_amt": "3072600", "day_sell_qty": 200, "day_sell_amt": "342400" }),
            serde_json::json!({ "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
                "rev": 5, "revision": 1, "base_rev": 4, "trading_day": 20261106, "action": "revise", "side": null,
                "amount": null, "prev_side": 1, "prev_amount": "3000000", "source": "rollover", "ts_us": 1_793_981_000_000_000_i64,
                "day_buy_qty": 1900, "day_buy_amt": "3243600", "day_sell_qty": 200, "day_sell_amt": "342400" }),
        ]
    }

    fn target_set() -> TargetEventRecord {
        serde_json::from_value(target_event_specs()[0].clone()).unwrap()
    }

    fn batch() -> PositionBatch {
        let mut b = PositionBatch::new(4_611_686_018_427_387_904, "position", 42);
        b.fills.push(fill());
        b.matches.push(matched());
        b.pnl.push(pnl());
        b.pnl.push(total());
        b.history.push(HistoryRecord {
            as_of_us: 1_793_334_060_000_000,
            pnl: pnl(),
        });
        b.marks.push(mark());
        b.lots.push(lot());
        b.target_events.push(target_set());
        b
    }

    #[test]
    fn batch_round_trips_with_the_kind_prefix() {
        let b = batch();
        let payload = b.encode().unwrap();
        assert_eq!(payload[0], 0x13);
        assert_eq!(PayloadKind::split(&payload).unwrap().0, PayloadKind::PositionBatch);
        let back = PositionBatch::decode(&payload).unwrap();
        assert_eq!(back, b);
        assert_eq!(back.len(), 8);
        assert!(!back.is_empty());
        for r in &back.fills {
            r.validate().unwrap();
        }
        back.matches[0].validate().unwrap();
        back.pnl.iter().for_each(|r| r.validate().unwrap());
        back.history[0].validate().unwrap();
        back.marks[0].validate().unwrap();
        back.lots[0].validate().unwrap();
        back.target_events[0].validate().unwrap();

        // Amounts are decimal strings, codes are integers, and a history record carries the
        // pnl fields next to as_of_us.
        let v: serde_json::Value = serde_json::from_slice(&payload[1..]).unwrap();
        assert_eq!(v["fills"][0]["px"], "106");
        assert_eq!(v["fills"][0]["market"], 2);
        assert_eq!(v["fills"][0]["side"], 1);
        assert_eq!(v["pnl"][0]["level"], 3);
        assert_eq!(v["pnl"][0]["avg_cost"], "103.103");
        assert_eq!(v["history"][0]["node_key"], "S|A0010000001|600519|0");
        assert_eq!(v["history"][0]["as_of_us"], 1_793_334_060_000_000_i64);
        assert!(v["pnl"][1].get("mark").is_none(), "unset options are omitted");
        assert_eq!(v["pnl"][0]["fifo_rev"], 2);
        assert!(v["pnl"][1].get("fifo_rev").is_none(), "a zero FIFO revision is omitted");
        let mut old = v.clone();
        old["pnl"][0].as_object_mut().unwrap().remove("fifo_rev");
        let back: PositionBatch = serde_json::from_value(old).unwrap();
        assert_eq!(back.pnl[0].fifo_rev, 0, "records without the field read as revision 0");
        assert_eq!(
            (
                v["target_events"][0]["side"].as_u64(),
                v["target_events"][0]["amount"].as_str()
            ),
            (Some(1), Some("3000000"))
        );
        let mut old = v.clone();
        old.as_object_mut().unwrap().remove("target_events");
        let back: PositionBatch = serde_json::from_value(old).unwrap();
        assert!(
            back.target_events.is_empty(),
            "a batch without target events reads as an empty list"
        );
    }

    #[test]
    fn symbol_rows_carry_their_round_and_older_records_still_parse() {
        let b = batch();
        let v: serde_json::Value = serde_json::from_slice(&b.encode().unwrap()[1..]).unwrap();
        let want = serde_json::json!({ "since_day": 20261030, "lc": "109.890000", "lc_qty": 1000, "lc_amt": "110000",
            "lc_fee": "110", "lc_tax": "0", "ended_qty": 0 });
        assert_eq!(v["pnl"][0]["round"], want, "the symbol row");
        assert_eq!(v["history"][0]["round"], want, "a history sample of the symbol row");
        assert!(v["pnl"][1].get("round").is_none(), "the total row has none");
        // A record of a sender without rounds reads as a record without one.
        let mut old = v.clone();
        old["pnl"][0].as_object_mut().unwrap().remove("round");
        old["history"][0].as_object_mut().unwrap().remove("round");
        let back: PositionBatch = serde_json::from_value(old).unwrap();
        assert_eq!((back.pnl[0].round, back.history[0].pnl.round), (None, None));
        back.pnl[0].validate().unwrap();
        // A round that ended on the day on a flat track: no running round, the ended one's cost.
        let mut ended = v;
        ended["pnl"][0]["round"] = serde_json::json!({ "since_day": 0, "lc_qty": 0, "lc_amt": "0", "lc_fee": "0", "lc_tax": "0",
            "ended_lc": "109.890000", "ended_qty": 2000 });
        let back: PositionBatch = serde_json::from_value(ended).unwrap();
        let r = back.pnl[0].round.unwrap();
        assert_eq!(
            (r.since_day, r.lc, r.ended_lc, r.ended_qty),
            (0, None, Some("109.890000".parse().unwrap()), 2000)
        );
        back.pnl[0].validate().unwrap();
        // A malformed cost fails the payload like any malformed field.
        let mut bad = serde_json::to_value(batch()).unwrap();
        bad["pnl"][0]["round"]["lc"] = serde_json::json!("1.2.3");
        let mut p = vec![0x13];
        p.extend_from_slice(&serde_json::to_vec(&bad).unwrap());
        assert_eq!(PositionBatch::decode(&p).unwrap_err().reason(), "bad_json");
    }

    #[test]
    fn pnl_rows_carry_their_drawdown_and_older_records_still_parse() {
        let b = batch();
        let v: serde_json::Value = serde_json::from_slice(&b.encode().unwrap()[1..]).unwrap();
        let want = serde_json::json!({ "since_day": 20261030, "base": "0", "peak": "5459.1", "mdd": "6500", "capital": "1000000",
            "ended_mdd": "6000", "ended_pnl": "1429.1" });
        assert_eq!(v["pnl"][0]["drawdown"], want, "the symbol row");
        assert_eq!(v["history"][0]["drawdown"], want, "a history sample of the symbol row");
        assert_eq!(
            v["pnl"][1]["drawdown"],
            serde_json::json!({ "since_day": 20261030, "base": "0", "peak": "19584", "mdd": "0", "capital": "30000000" }),
            "the total row: no round that ended"
        );
        // A record of a sender without drawdowns reads as a record without one.
        let mut old = v.clone();
        old["pnl"][0].as_object_mut().unwrap().remove("drawdown");
        old["history"][0].as_object_mut().unwrap().remove("drawdown");
        let back: PositionBatch = serde_json::from_value(old).unwrap();
        assert_eq!((back.pnl[0].drawdown, back.history[0].pnl.drawdown), (None, None));
        back.pnl[0].validate().unwrap();
        // A flat track that ended a round on the day: no window, the round that ended only.
        let mut flat = v;
        flat["pnl"][0]["drawdown"] =
            serde_json::json!({ "capital": "1000000", "ended_mdd": "6000", "ended_pnl": "1429.1" });
        let back: PositionBatch = serde_json::from_value(flat).unwrap();
        let d = back.pnl[0].drawdown.unwrap();
        assert_eq!(
            (d.window(), d.ended()),
            (
                None,
                Some(DrawdownEnded {
                    mdd: a("6000"),
                    pnl: a("1429.1")
                })
            )
        );
        back.pnl[0].validate().unwrap();
        // The round that ended belongs to symbol rows only.
        let mut t = total();
        t.drawdown.as_mut().unwrap().ended_mdd = Some(a("1"));
        t.drawdown.as_mut().unwrap().ended_pnl = Some(a("1"));
        assert!(t.validate().unwrap_err().starts_with("drawdown.ended_mdd"));
        // A malformed amount fails the payload like any malformed field.
        let mut bad = serde_json::to_value(batch()).unwrap();
        bad["pnl"][0]["drawdown"]["mdd"] = serde_json::json!("1.2.3");
        let mut p = vec![0x13];
        p.extend_from_slice(&serde_json::to_vec(&bad).unwrap());
        assert_eq!(PositionBatch::decode(&p).unwrap_err().reason(), "bad_json");
    }

    #[test]
    fn aggregate_rows_carry_their_day_summary_and_older_records_still_parse() {
        let b = batch();
        let v: serde_json::Value = serde_json::from_slice(&b.encode().unwrap()[1..]).unwrap();
        assert_eq!(
            (
                v["pnl"][0]["market_value"].as_str(),
                v["pnl"][1]["market_value"].as_str()
            ),
            (Some("216000"), Some("216000"))
        );
        assert_eq!(
            v["pnl"][1]["cash"],
            serde_json::json!({ "transfers": "30000000", "flows": "-96416", "cash": "29903584" })
        );
        assert_eq!(
            v["pnl"][1]["intraday_sum"],
            serde_json::json!({ "realized": "10000", "unrealized": "2000", "partial": false })
        );
        assert_eq!(v["pnl"][1]["session"], true);
        for key in ["cash", "intraday_sum", "session"] {
            assert!(v["pnl"][0].get(key).is_none(), "the symbol row has no {key}");
        }
        // A record of a sender without them reads as a record without them.
        let mut old = v.clone();
        for key in ["market_value", "cash", "intraday_sum", "session"] {
            old["pnl"][1].as_object_mut().unwrap().remove(key);
            old["pnl"][0].as_object_mut().unwrap().remove(key);
        }
        let back: PositionBatch = serde_json::from_value(old).unwrap();
        let t = &back.pnl[1];
        assert_eq!(
            (t.market_value, t.cash, t.intraday_sum, t.session),
            (None, None, None, None)
        );
        t.validate().unwrap();
        back.pnl[0].validate().unwrap();
        // Parts missing from an object read as zero.
        let mut part = v;
        part["pnl"][1]["cash"] = serde_json::json!({ "flows": "-1" });
        part["pnl"][1]["intraday_sum"] = serde_json::json!({ "partial": true });
        let back: PositionBatch = serde_json::from_value(part).unwrap();
        assert_eq!(
            back.pnl[1].cash,
            Some(CashSums {
                flows: a("-1"),
                ..CashSums::default()
            })
        );
        assert_eq!(
            back.pnl[1].intraday_sum,
            Some(IntradaySum {
                partial: true,
                ..IntradaySum::default()
            })
        );
        // The fund and account levels carry it too; a symbol or order row does not.
        for (level, key) in [(1, "F|A001"), (2, "A|A0010000001")] {
            let mut r = total();
            (r.level, r.node_key, r.fund) = (level, key.into(), Some("A001".into()));
            r.full_account = (level == 2).then(|| "A0010000001".into());
            r.validate().unwrap();
        }
        let mut order = total();
        (
            order.level,
            order.node_key,
            order.full_account,
            order.symbol,
            order.trade_class,
            order.drawdown,
        ) = (
            4,
            "O|9001".into(),
            Some("A0010000001".into()),
            Some("600519".into()),
            Some(0),
            None,
        );
        assert!(order.validate().unwrap_err().starts_with("cash"));
    }

    #[test]
    fn intraday_sums_add_the_round_trips_and_the_rest_at_each_mark() {
        // 1,000 bought at 100 and sold at 110; 1,000 bought at 106 left, marked at 108. Another
        // track sold 300 at 1,715 unmatched, marked at 1,708; a third does not know its fills.
        let one = IntradayFigures {
            round_qty: 1000,
            round_buy_amt: a("100000"),
            round_sell_amt: a("110000"),
            open_qty: 1000,
            open_cost: a("106000"),
        };
        let two = IntradayFigures {
            round_qty: 0,
            round_buy_amt: a("0"),
            round_sell_amt: a("0"),
            open_qty: -300,
            open_cost: a("-514500"),
        };
        let mut s = IntradaySum::default();
        s.add(Some(&one), a("108"));
        s.add(Some(&two), a("1708"));
        assert_eq!(
            s,
            IntradaySum {
                realized: a("10000"),
                unrealized: a("4100"),
                partial: false
            }
        );
        s.add(None, a("1"));
        assert_eq!(
            s,
            IntradaySum {
                realized: a("10000"),
                unrealized: a("4100"),
                partial: true
            },
            "only the known tracks are added"
        );
    }

    #[test]
    fn drawdown_records_are_built_from_the_window_and_the_round_that_ended() {
        let window = DrawdownWindow {
            since_day: 20261030,
            base: a("0"),
            peak: a("5459.1"),
            mdd: a("6500"),
        };
        let ended = DrawdownEnded {
            mdd: a("6000"),
            pnl: a("1429.1"),
        };
        let d = DrawdownRecord::of(Some(&window), Some(a("1000000")), Some(&ended)).unwrap();
        assert_eq!(d, drawdown());
        assert_eq!((d.window(), d.ended()), (Some(window), Some(ended)));
        let only_window = DrawdownRecord::of(Some(&window), None, None).unwrap();
        assert_eq!(
            (only_window.window(), only_window.ended(), only_window.capital),
            (Some(window), None, None)
        );
        assert_eq!(
            DrawdownRecord::of(None, Some(a("1000000")), None),
            None,
            "nothing to say"
        );
        assert_eq!(
            serde_json::to_value(DrawdownRecord::default()).unwrap(),
            serde_json::json!({})
        );
    }

    #[test]
    fn target_events_have_the_specified_shape() {
        for spec in target_event_specs() {
            let r: TargetEventRecord = serde_json::from_value(spec.clone()).unwrap();
            r.validate().unwrap_or_else(|e| panic!("{spec}: {e}"));
            // Written back, the record is the specification without its null fields.
            let mut want = spec.clone();
            want.as_object_mut().unwrap().retain(|_, v| !v.is_null());
            assert_eq!(serde_json::to_value(&r).unwrap(), want);
        }
        let [set, expire, revise] =
            target_event_specs().map(|v| serde_json::from_value::<TargetEventRecord>(v).unwrap());
        assert_eq!(
            (set.revision, set.side, set.session_id, set.note.as_deref()),
            (0, Some(1), Some(7_340_032_000_001), Some("分三天建仓"))
        );
        assert_eq!(
            (
                expire.side,
                expire.amount,
                expire.session_id,
                expire.request_id,
                expire.note
            ),
            (None, None, None, None, None)
        );
        assert_eq!(
            (expire.day_buy_qty, expire.day_sell_amt),
            (Some(1800), Some(a("342400")))
        );
        assert_eq!(
            (revise.rev, revise.revision, revise.base_rev),
            (expire.rev, 1, expire.base_rev),
            "a revision keeps the version of its expiry"
        );
        assert!(
            !serde_json::to_string(&set).unwrap().contains("revision"),
            "a zero revision is omitted"
        );
    }

    #[test]
    fn empty_lists_are_omitted_and_unknown_fields_ignored() {
        let b = PositionBatch::new(7, "position", 1);
        assert!(b.is_empty());
        let payload = b.encode().unwrap();
        assert_eq!(&payload[1..], br#"{"boot_id":7,"service":"position","batch_seq":1}"#);
        assert_eq!(PositionBatch::decode(&payload).unwrap(), b);

        let mut v = serde_json::to_value(batch()).unwrap();
        v["future"] = serde_json::json!(1);
        v["fills"][0]["extra"] = serde_json::json!("x");
        v["pnl"][0]["future_figure"] = serde_json::json!("1");
        v["pnl"][1]["cash"]["future_part"] = serde_json::json!("2");
        let mut p = vec![0x13];
        p.extend_from_slice(&serde_json::to_vec(&v).unwrap());
        assert_eq!(PositionBatch::decode(&p).unwrap(), batch());
    }

    #[test]
    fn decode_errors_are_classified() {
        assert_eq!(PositionBatch::decode(&[]).unwrap_err().reason(), "empty_payload");
        for kind in [0x01, 0x10, 0x11, 0x12] {
            let err = PositionBatch::decode(&[kind, b'{', b'}']).unwrap_err();
            assert_eq!(err, DecodeError::Kind(kind));
            assert_eq!(err.reason(), "unsupported_payload_kind");
        }
        // A required field missing in one record, a malformed amount, or a wrong type fails the payload.
        let mut missing = serde_json::to_value(batch()).unwrap();
        missing["fills"][0].as_object_mut().unwrap().remove("exec_id");
        let mut bad_amount = serde_json::to_value(batch()).unwrap();
        bad_amount["pnl"][0]["fee"] = serde_json::json!("1.2.3");
        let mut precise = serde_json::to_value(batch()).unwrap();
        precise["marks"][0]["mark"] = serde_json::json!("1.00000000001");
        for v in [missing, bad_amount, precise] {
            let mut p = vec![0x13];
            p.extend_from_slice(&serde_json::to_vec(&v).unwrap());
            assert_eq!(PositionBatch::decode(&p).unwrap_err().reason(), "bad_json", "{v}");
        }
        for body in [&b"not json"[..], b"{}", br#"{"boot_id":1}"#] {
            let mut p = vec![0x13];
            p.extend_from_slice(body);
            assert_eq!(PositionBatch::decode(&p).unwrap_err().reason(), "bad_json");
        }
        for (boot_id, service) in [(0, "position"), (MAX_BOOT_ID + 1, "position"), (1, ""), (1, "p\nos")] {
            let err = PositionBatch::decode(&PositionBatch::new(boot_id, service, 0).encode().unwrap()).unwrap_err();
            assert_eq!(err.reason(), "invalid_batch", "{boot_id} {service:?}");
        }
    }

    #[test]
    fn record_rules_name_the_field() {
        type Case<T> = (fn(&mut T), &'static str);
        let fills: Vec<Case<FillRecord>> = vec![
            (|r| r.exec_id.clear(), "exec_id"),
            (|r| r.exec_id = "x".repeat(MAX_EXEC_ID_CHARS + 1), "exec_id"),
            (|r| r.trading_day = 20261301, "trading_day"),
            (|r| r.market = 3, "market"),
            (|r| r.full_account = "A001".into(), "full_account"),
            (|r| r.fund = "B002".into(), "fund"),
            (|r| r.symbol = "s".repeat(MAX_SYMBOL_CHARS + 1), "symbol"),
            (|r| r.trade_class = 3, "trade_class"),
            (|r| r.order_id = u64::MAX, "order_id"),
            (|r| r.side = 0, "side"),
            (|r| r.qty = 0, "qty"),
            (|r| r.fee = Amount(i128::MAX), "fee"),
            (|r| r.ch_source = "broker".into(), "ch_source"),
            (|r| r.ccy = "cny".into(), "ccy"),
            (|r| r.source = String::new(), "source"),
        ];
        for (mutate, field) in fills {
            let mut r = fill();
            mutate(&mut r);
            let err = r.validate().unwrap_err();
            assert!(err.starts_with(field), "{field}: {err}");
        }
        let pnls: Vec<Case<PnlRecord>> = vec![
            (|r| r.level = 5, "level"),
            (|r| r.node_key = "A|A0010000001".into(), "node_key"),
            (|r| r.node_key.clear(), "node_key"),
            (|r| r.full_account = None, "full_account"),
            (|r| r.trade_class = None, "trade_class"),
            (|r| r.version = 0, "version"),
            (|r| r.version = u64::MAX, "version"),
            (|r| r.revision = u32::MAX, "revision"),
            (|r| r.fifo_rev = u32::MAX, "fifo_rev"),
            (|r| r.mark_kind = "guess".into(), "mark_kind"),
            (|r| r.avg_cost = Some(Amount(-(MAX_AMOUNT_RAW as i128))), "avg_cost"),
            (|r| r.cum_tax = Amount(i128::MIN), "cum_tax"),
            (|r| r.fund = Some("A00".into()), "fund"),
            (|r| r.round.as_mut().unwrap().since_day = 20261301, "round.since_day"),
            (|r| r.round.as_mut().unwrap().lc_qty = -1, "round.lc_qty"),
            (|r| r.round.as_mut().unwrap().ended_qty = -1000, "round.ended_qty"),
            (|r| r.round.as_mut().unwrap().lc_amt = Amount(i128::MAX), "round.lc_amt"),
            (
                |r| r.round.as_mut().unwrap().lc_tax = Amount(-(MAX_AMOUNT_RAW as i128)),
                "round.lc_tax",
            ),
            (
                |r| r.drawdown.as_mut().unwrap().since_day = Some(20261301),
                "drawdown.since_day",
            ),
            (|r| r.drawdown.as_mut().unwrap().since_day = None, "drawdown.since_day"),
            (|r| r.drawdown.as_mut().unwrap().peak = None, "drawdown.since_day"),
            (|r| r.drawdown.as_mut().unwrap().mdd = Some(a("-0.01")), "drawdown.mdd"),
            (
                |r| r.drawdown.as_mut().unwrap().base = Some(Amount(MAX_AMOUNT_RAW as i128)),
                "drawdown.base",
            ),
            (
                |r| r.drawdown.as_mut().unwrap().capital = Some(Amount(i128::MIN)),
                "drawdown.capital",
            ),
            (|r| r.drawdown.as_mut().unwrap().ended_pnl = None, "drawdown.ended_mdd"),
            (
                |r| r.drawdown.as_mut().unwrap().ended_mdd = Some(a("-6000")),
                "drawdown.ended_mdd",
            ),
            (
                |r| r.drawdown.as_mut().unwrap().ended_pnl = Some(Amount(-(MAX_AMOUNT_RAW as i128))),
                "drawdown.ended_pnl",
            ),
            (|r| r.market_value = Some(Amount(i128::MAX)), "market_value"),
            (|r| r.cash = Some(CashSums::default()), "cash"),
            (|r| r.intraday_sum = Some(IntradaySum::default()), "intraday_sum"),
            (|r| r.session = Some(false), "session"),
        ];
        for (mutate, field) in pnls {
            let mut r = pnl();
            mutate(&mut r);
            let err = r.validate().unwrap_err();
            assert!(err.starts_with(field), "{field}: {err}");
        }
        // A long round closed below its charges has a negative cost, and a cost may have more
        // places than an amount: both pass.
        let mut r = pnl();
        let round = r.round.as_mut().unwrap();
        (round.lc, round.ended_lc) = ("-0.04".parse().ok(), "0.000000000001".parse().ok());
        r.validate().unwrap();
        // Level-specific keys: an order row may be a carry row; a total row is exactly "T".
        let mut carry = pnl();
        carry.level = 4;
        carry.node_key = "C|A0010000001|600519|0".into();
        assert!(
            carry.validate().unwrap_err().starts_with("fifo_rev"),
            "only symbol rows carry a FIFO revision"
        );
        carry.fifo_rev = 0;
        assert!(
            carry.validate().unwrap_err().starts_with("round"),
            "only symbol rows carry a round"
        );
        carry.round = None;
        assert!(
            carry.validate().unwrap_err().starts_with("drawdown"),
            "order rows carry no drawdown"
        );
        carry.drawdown = None;
        carry.validate().unwrap();
        let mut order = carry.clone();
        order.node_key = "O|9001".into();
        order.order_id = Some(9001);
        order.validate().unwrap();
        let mut t = total();
        t.validate().unwrap();
        t.node_key = "TT".into();
        assert!(t.validate().unwrap_err().starts_with("node_key"));
        let mut fund = total();
        fund.level = 1;
        fund.node_key = "F|A001".into();
        assert!(fund.validate().unwrap_err().starts_with("fund"));
        fund.fund = Some("A001".into());
        fund.validate().unwrap();
        fund.cash.as_mut().unwrap().flows = Amount(-(MAX_AMOUNT_RAW as i128));
        assert!(fund.validate().unwrap_err().starts_with("cash.flows"));
        fund.cash = None;
        fund.intraday_sum.as_mut().unwrap().unrealized = Amount(MAX_AMOUNT_RAW as i128);
        assert!(fund.validate().unwrap_err().starts_with("intraday_sum.unrealized"));

        let mut m = matched();
        m.qty = -1;
        assert!(m.validate().unwrap_err().starts_with("qty"));
        let mut m = matched();
        m.open_day = 1;
        assert!(m.validate().unwrap_err().starts_with("open_day"));
        let mut k = mark();
        k.kind = "x".into();
        assert!(k.validate().unwrap_err().starts_with("kind"));
        let mut l = lot();
        l.qty = 0;
        assert!(l.validate().unwrap_err().starts_with("qty"));
        let mut l = lot();
        l.qty = -500;
        l.validate().unwrap();
        let mut h = HistoryRecord {
            as_of_us: 1,
            pnl: pnl(),
        };
        h.pnl.ccy = "XX".into();
        assert!(h.validate().unwrap_err().starts_with("ccy"));

        let targets: Vec<Case<TargetEventRecord>> = vec![
            (|r| r.full_account = "A001".into(), "full_account"),
            (|r| r.fund = "B002".into(), "fund"),
            (|r| r.market = 0, "market"),
            (|r| r.market = 3, "market"),
            (|r| r.symbol.clear(), "symbol"),
            (|r| r.symbol = "s".repeat(MAX_SYMBOL_CHARS + 1), "symbol"),
            (|r| r.ccy = "cny".into(), "ccy"),
            (|r| r.rev = 0, "rev"),
            (|r| r.base_rev = r.rev, "base_rev"),
            (|r| r.trading_day = 20261301, "trading_day"),
            (|r| r.action = "move".into(), "action"),
            (|r| r.revision = 1, "revision"),
            (|r| r.action = "revise".into(), "revision"),
            (|r| r.side = Some(0), "side"),
            (|r| r.side = Some(3), "side"),
            (|r| r.amount = Some(Amount(MAX_AMOUNT_RAW as i128)), "amount"),
            (|r| r.prev_side = Some(9), "prev_side"),
            (|r| r.prev_amount = Some(Amount(i128::MIN)), "prev_amount"),
            (|r| r.source = "admin".into(), "source"),
            (|r| r.source = "none".into(), "source"),
            (|r| r.session_id = Some(u64::MAX), "session_id"),
            (|r| r.note = Some("分".repeat(22)), "note"),
            (|r| r.day_buy_amt = Some(Amount(MAX_AMOUNT_RAW as i128)), "day_buy_amt"),
            (
                |r| r.day_sell_amt = Some(Amount(-(MAX_AMOUNT_RAW as i128))),
                "day_sell_amt",
            ),
        ];
        for (mutate, field) in targets {
            let mut r = target_set();
            mutate(&mut r);
            let err = r.validate().unwrap_err();
            assert!(err.starts_with(field), "{field}: {err}");
        }
        // The edges that pass: a note of exactly the limit, no side, the largest session.
        let mut r = target_set();
        r.note = Some("x".repeat(MAX_TARGET_NOTE_LEN));
        r.side = None;
        r.session_id = Some(i64::MAX as u64);
        r.base_rev = 0;
        r.validate().unwrap();
        let mut revise: TargetEventRecord = serde_json::from_value(target_event_specs()[2].clone()).unwrap();
        revise.revision = u32::MAX;
        revise.validate().unwrap();
    }

    #[test]
    fn mark_kind_codes_follow_the_names() {
        assert_eq!(mark_kind_code("none"), Some(0));
        assert_eq!(mark_kind_code("last_trade"), Some(1));
        assert_eq!(mark_kind_code("close"), Some(4));
        assert_eq!(mark_kind_code("seed"), Some(6));
        assert_eq!(mark_kind_code("Quote"), None);
        let largest = Amount(MAX_AMOUNT_RAW as i128 - 1);
        assert!(check_amount("x", &largest).is_ok());
        assert!(check_amount("x", &Amount(-(MAX_AMOUNT_RAW as i128) + 1)).is_ok());
        assert!(check_amount("x", &Amount(MAX_AMOUNT_RAW as i128)).is_err());
    }
}
