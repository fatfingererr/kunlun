//! Binary form of the client position queries: the answers of query kinds 5–9
//! ([`QueryKind::Positions`](crate::wire::client::QueryKind::Positions),
//! [`QueryKind::AccountPnl`](crate::wire::client::QueryKind::AccountPnl),
//! [`QueryKind::OrderPnls`](crate::wire::client::QueryKind::OrderPnls),
//! [`QueryKind::Targets`](crate::wire::client::QueryKind::Targets),
//! [`QueryKind::AccountCash`](crate::wire::client::QueryKind::AccountCash)) and of a
//! [`TargetSet`], and the K15 requests that carry such a query or target change from dispatch to
//! kunlun-position.
//!
//! # Answer bodies
//!
//! A `QueryResponse` ([`crate::wire::client`]) with body kind 3 (positions), 4 (account PnL),
//! 5 (order PnL), 6 (targets), 7 (cash), 9 (positions with the day's fills matched against each
//! other, [`PositionIntraday`]), 11 (those positions with the round of each position and its
//! liquidation cost, [`PositionCosts`]), 12 (those positions with the drawdown of each round,
//! [`PositionDrawdown`]), or 13 (account PnL with the account's drawdown, [`PnlDrawdown`])
//! carries, after its `[u32 count]`, one `[u8 amount_scale]` and then `count` items.
//! Amounts ([`Amount`]) are signed 128-bit big-endian integers with `amount_scale` decimal places;
//! writers use [`AMOUNT_SCALE`], readers accept any scale up to it and rescale exactly. Prices are
//! `[i64 mantissa][u8 scale]`; an optional price is `[u8 present][i64 mantissa][u8 scale]`, all
//! zero when absent. Integers are big-endian; `str8` is a `u8` length-prefixed string.
//!
//! ```text
//! figures           [i128 carry][i128 trading][i128 day_pnl][i128 fee][i128 tax][i128 day_net]
//!                   [i128 realized][i128 unrealized][i128 market_value][i128 cum_realized]
//!                   [i128 cum_fee][i128 cum_tax]                                          192 bytes
//! PositionSnapshot  [u8 market][str8 symbol][u8 trade_class][3B ccy][u32 trading_day]
//!                   [i64 q_open][i64 qty][u32 lots][i128 cost][opt_price avg_cost]
//!                   [opt_price avg_px][opt_price mark][u8 mark_kind][i64 mark_ts_us]
//!                   [u8 mark_stale][opt_price prev_close][u32 fifo_rev][figures]
//! PositionIntraday  [PositionSnapshot][u8 present][i64 round_qty][i128 round_buy_amt]
//!                   [i128 round_sell_amt][i64 open_qty][i128 open_cost]       PositionSnapshot + 65 bytes
//! PositionCosts     [PositionIntraday][u8 present][u32 since_day][opt_price lc][i64 lc_qty]
//!                   [i128 lc_amt][i128 lc_fee][i128 lc_tax][opt_price ended_lc]
//!                   [i64 ended_qty]                                           PositionIntraday + 89 bytes
//! PositionDrawdown  [PositionCosts][u8 flags][u32 since_day][i128 base][i128 peak][i128 mdd]
//!                   [i128 ended_mdd][i128 ended_pnl]                          PositionCosts + 85 bytes
//! PnlSnapshot       [u8 market][3B ccy][u32 trading_day][u32 positions][figures]
//! PnlDrawdown       [PnlSnapshot][u8 present][u32 since_day][i128 base][i128 peak][i128 mdd]
//!                                                                             PnlSnapshot + 53 bytes
//! OrderPnlSnapshot  [u64 order_id][u32 trading_day][u8 market][str8 symbol][u8 trade_class]
//!                   [3B ccy][u8 side][u8 ord_status][u64 order_qty][u64 cum_qty][i64 fill_qty]
//!                   [i128 fill_amt][i64 open_qty][i128 open_cost][opt_price mark][u8 mark_kind]
//!                   [figures]
//! TargetSnapshot    [u8 market][str8 symbol][3B ccy][u32 trading_day][u8 side][i128 amount]
//!                   [u32 rev][i64 set_us][u64 set_session_id][u8 source][u8 prev_side]
//!                   [i128 prev_amount][u32 legs_day][i64 day_buy_qty][i128 day_buy_amt]
//!                   [i64 day_sell_qty][i128 day_sell_amt][str8 note]               117 + S + N bytes
//! CashSnapshot      [3B ccy][i128 transfers][i128 flows][i128 cash][i128 orders][i128 margin]
//!                   [i128 recallable]                                                  99 bytes
//! ```
//!
//! - `market`: 1 FX, 2 A-shares; `trade_class`: 0 cash, 1 margin buy, 2 short sell; `ccy`: three
//!   ASCII letters; `mark_kind`: [`MarkKind`] code (0 none, 1 last trade, 2 manual, 3 previous
//!   close, 4 close, 5 quote, 6 seed).
//! - A target row: `side` and `prev_side` are 0 none, 1 buy, 2 sell; `source` is a
//!   [`TargetSource`] code (0 none, 1 client, 2 manager, 3 rollover). `trading_day` is the
//!   target day when the row has a target, otherwise the market's trading day. `rev` is the
//!   version of the symbol's target (0 when never set). The four day totals belong to
//!   `legs_day` and add up every trade class (shares, and notional without charges); while the
//!   target day has not begun, `legs_day` and the totals are 0.
//! - A position row with the day's fills matched (body kind 9, asked for with query kind 5 and
//!   argument 1): the day's fills of the track matched against each other first in, first out, in
//!   ExecID order ([`IntradayFigures`]); `present` 0 (and the fields zero) when the service no
//!   longer keeps every fill of the day. A service that predates it answers argument 1 like
//!   argument 0, with body kind 3.
//! - A position row with its round (body kind 11, asked for with query kind 5 and argument 2):
//!   the row of body kind 9 followed by the round of the track ([`RoundCosts`]): the position since
//!   it last left zero, the closes of that round with their liquidation cost, and the last round
//!   that ended on the track's trading day. `present` 0 (and the fields zero) when the track has
//!   neither a running round nor a round that ended on its trading day. A service that predates
//!   it answers argument 2 like argument 0, with body kind 3.
//! - A position row with its drawdown (body kind 12, asked for with query kind 5 and argument 3):
//!   the row of body kind 11 followed by the drawdown of the track ([`DrawdownTrack`]). `flags` bit
//!   0 (`0x01`) marks the window of the running round: `since_day`, the trading day it started;
//!   `base`, the P&L to date (`cum_realized + unrealized`) when it started; `peak`, the highest
//!   P&L to date of the round, and `mdd`, the largest fall from it, both up to the last close (and
//!   the end of a round on the trading day). Bit 1 (`0x02`) marks a round that ended on the track's
//!   trading day: `ended_mdd`, its max drawdown, and `ended_pnl`, its P&L. Other bits are 0 and the
//!   fields of an absent part are zero. The window leaves out the mark of the moment: a reader
//!   extends it with the row's own P&L to date ([`DrawdownWindow::at`]). A held position without
//!   bit 0 has not been measured yet and starts at its next close. A service that predates it
//!   answers argument 3 like argument 0, with body kind 3.
//! - Account PnL with its drawdown (body kind 13, asked for with query kind 6 and argument 1): the
//!   row of body kind 4 followed by the drawdown window of the account in that market and currency,
//!   up to the last close; `present` 0 (and the fields zero) before the account's first close. A
//!   service that predates it answers argument 1 like argument 0, with body kind 4.
//! - A cash row: `cash` is `transfers + flows` plus the realized FX PnL, `orders` is held by open
//!   A-share buy orders, `margin` is the unrealized FX loss, and `recallable` is
//!   `cash − orders − margin`, never below zero.
//! - An order row with `order_id` 0 is the carry row of its position (lots opened on earlier
//!   trading days): `side` and `ord_status` are 0 and its open quantity and cost are the carried
//!   ones. Otherwise `side` is 1 buy or 2 sell and `ord_status` the ASCII code of FIX tag 39.
//! - `realized` and `unrealized` already include fee and tax; `fee` and `tax` are the day's totals
//!   and only enter `day_net` (= `day_pnl − fee − tax`). Figures of different currencies are never
//!   added up: account PnL has one row per (market, currency).
//!
//! # K15: dispatch → kunlun-position
//!
//! ```text
//! request   [0x12 PositionQuery][u64 session_id][client Query payload]
//!           [0x19 PositionTarget][u64 session_id][client TargetSet payload]
//! reply     one or more complete client frames [u32 len][0x92][QueryResponse], the last with is_last = 1;
//!           exactly one frame, with the TargetSet's request_id, for a target change
//! ```
//!
//! The request is sent with `send_request` on the `position_query` channel; kunlun-position
//! answers with `commit_with_reply`. The client `Query` or `TargetSet` payload is the one the
//! client sent, byte for byte; the reply frames are delivered to the session unchanged.

use serde::{Deserialize, Serialize};

use crate::account_id::FullAccount;
use crate::market::{Market, Price};
use crate::order_types::{OrdStatus, Side};
use crate::wire::client::{
    decode_frame, encode_frame, Downstream, MsgType, Query, QueryBody, QueryResponse, TargetSet, MAX_FRAME_LEN,
};
use crate::wire::codec::{Reader, WireError, WriteExt, OPT_PRICE_LEN};
use crate::PayloadKind;

use super::drawdown::{DrawdownEnded, DrawdownTrack, DrawdownWindow};
use super::types::{Amount, Ccy, MarkKind, Qty, TradeClass, AMOUNT_SCALE};

/// Bytes of a [`QueryResponse`] frame before its items: frame length, message type, request ID,
/// body kind, last flag, status, count, and the amount scale.
pub const ANSWER_HEADER_LEN: usize = 4 + 1 + 4 + 1 + 1 + 2 + 4 + 1;
/// Room for items in one answer frame.
pub const ANSWER_ITEMS_MAX: usize = MAX_FRAME_LEN + 4 - ANSWER_HEADER_LEN;
/// Encoded size of [`PnlAmounts`].
pub const FIGURES_LEN: usize = 12 * 16;

// ========== Field codecs ==========

pub(crate) fn put_amount(out: &mut Vec<u8>, a: Amount) {
    out.extend_from_slice(&a.0.to_be_bytes());
}

pub(crate) fn get_amount(r: &mut Reader<'_>, factor: i128) -> Result<Amount, WireError> {
    let raw = i128::from_be_bytes(r.array::<16>()?);
    raw.checked_mul(factor)
        .map(Amount)
        .ok_or_else(|| WireError::InvalidField {
            field: "amount",
            reason: format!("{raw} is out of range after rescaling"),
        })
}

pub(crate) fn put_ccy(out: &mut Vec<u8>, c: Ccy) {
    out.extend_from_slice(&c.0);
}

pub(crate) fn get_ccy(r: &mut Reader<'_>) -> Result<Ccy, WireError> {
    let raw = r.array::<3>()?;
    let s = std::str::from_utf8(&raw).map_err(|_| WireError::InvalidField {
        field: "ccy",
        reason: "not ASCII".into(),
    })?;
    Ccy::new(s).map_err(|e| WireError::InvalidField {
        field: "ccy",
        reason: e.to_string(),
    })
}

pub(crate) fn get_market(r: &mut Reader<'_>) -> Result<Market, WireError> {
    let m = r.u8()?;
    Market::from_u8(m).ok_or_else(|| WireError::InvalidField {
        field: "market",
        reason: format!("unknown market {m}"),
    })
}

fn get_class(r: &mut Reader<'_>) -> Result<TradeClass, WireError> {
    let c = r.u8()?;
    TradeClass::from_u8(c).ok_or_else(|| WireError::InvalidField {
        field: "trade_class",
        reason: format!("unknown trade class {c}"),
    })
}

fn get_mark_kind(r: &mut Reader<'_>) -> Result<MarkKind, WireError> {
    let k = r.u8()?;
    MarkKind::from_u8(k).ok_or_else(|| WireError::InvalidField {
        field: "mark_kind",
        reason: format!("unknown mark kind {k}"),
    })
}

pub(crate) fn get_bool(r: &mut Reader<'_>, field: &'static str) -> Result<bool, WireError> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(WireError::InvalidField {
            field,
            reason: format!("{other} is not 0 or 1"),
        }),
    }
}

/// A side byte that may be 0 (none).
fn get_opt_side(r: &mut Reader<'_>, field: &'static str) -> Result<Option<Side>, WireError> {
    match r.u8()? {
        0 => Ok(None),
        v => Side::from_u8(v).map(Some).ok_or_else(|| WireError::InvalidField {
            field,
            reason: format!("unknown side {v}"),
        }),
    }
}

fn get_target_source(r: &mut Reader<'_>) -> Result<TargetSource, WireError> {
    let s = r.u8()?;
    TargetSource::from_u8(s).ok_or_else(|| WireError::InvalidField {
        field: "source",
        reason: format!("unknown target source {s}"),
    })
}

fn str8_len(s: &str) -> usize {
    1 + s.len()
}

/// Factor that brings amounts of `scale` decimal places to [`AMOUNT_SCALE`].
pub(crate) fn scale_factor(scale: u8) -> Result<i128, WireError> {
    if scale > AMOUNT_SCALE {
        return Err(WireError::InvalidField {
            field: "amount_scale",
            reason: format!("{scale} exceeds {AMOUNT_SCALE}"),
        });
    }
    Ok(10i128.pow(u32::from(AMOUNT_SCALE - scale)))
}

// ========== Items ==========

/// The PnL figures of one row, as [`AMOUNT_SCALE`] fixed-point amounts; every field adds up across
/// rows of the same market and currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnlAmounts {
    /// PnL of the position carried in from the previous trading day: `Q_open × (M − M_prev)`.
    pub carry: Amount,
    /// PnL of the day's fills against the mark.
    pub trading: Amount,
    /// `carry + trading`: gross mark-to-market PnL of the day.
    pub day_pnl: Amount,
    /// Fee of the day.
    pub fee: Amount,
    /// Tax of the day.
    pub tax: Amount,
    /// `day_pnl − fee − tax`.
    pub day_net: Amount,
    /// Realized PnL of the day, net of the fee and tax of both the opening and the closing fills.
    pub realized: Amount,
    /// Unrealized PnL against a cost that includes the unreleased opening fee and tax.
    pub unrealized: Amount,
    /// Signed position value at the mark.
    pub market_value: Amount,
    /// Realized PnL since the position was first booked, including the day.
    pub cum_realized: Amount,
    /// Fee since the position was first booked, including the day.
    pub cum_fee: Amount,
    /// Tax since the position was first booked, including the day.
    pub cum_tax: Amount,
}

impl PnlAmounts {
    fn fields(&self) -> [Amount; 12] {
        [
            self.carry,
            self.trading,
            self.day_pnl,
            self.fee,
            self.tax,
            self.day_net,
            self.realized,
            self.unrealized,
            self.market_value,
            self.cum_realized,
            self.cum_fee,
            self.cum_tax,
        ]
    }

    fn encode(&self, out: &mut Vec<u8>) {
        for a in self.fields() {
            put_amount(out, a);
        }
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        Ok(PnlAmounts {
            carry: get_amount(r, factor)?,
            trading: get_amount(r, factor)?,
            day_pnl: get_amount(r, factor)?,
            fee: get_amount(r, factor)?,
            tax: get_amount(r, factor)?,
            day_net: get_amount(r, factor)?,
            realized: get_amount(r, factor)?,
            unrealized: get_amount(r, factor)?,
            market_value: get_amount(r, factor)?,
            cum_realized: get_amount(r, factor)?,
            cum_fee: get_amount(r, factor)?,
            cum_tax: get_amount(r, factor)?,
        })
    }
}

/// An item of a position query answer.
pub trait AnswerItem: Sized {
    /// Bytes of the encoded item.
    fn encoded_len(&self) -> usize;
    /// Append the encoded item.
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError>;
    /// Read one item whose amounts are multiplied by `factor` to reach [`AMOUNT_SCALE`].
    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError>;
}

/// One position track of the account (account × symbol × trade class) with its figures
/// (query kind 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionSnapshot {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub trade_class: TradeClass,
    /// Currency of the figures.
    pub ccy: Ccy,
    /// Trading day of the market (`YYYYMMDD`).
    pub trading_day: u32,
    /// Signed quantity at the start of the trading day.
    pub q_open: Qty,
    /// Signed quantity now.
    pub qty: Qty,
    /// Number of open FIFO lots.
    pub lots: u32,
    /// Cost of the open quantity, including the unreleased opening fee and tax.
    pub cost: Amount,
    /// Average cost including fee and tax (`cost ÷ qty`, price scale + 4 places, truncated);
    /// `None` when flat.
    pub avg_cost: Option<Price>,
    /// Average opening price without charges; `None` when flat.
    pub avg_px: Option<Price>,
    /// Mark the figures were computed with; `None` when no price is known.
    pub mark: Option<Price>,
    /// Source of the mark.
    pub mark_kind: MarkKind,
    /// Time of the mark's source price (microseconds since the Unix epoch; 0 without a mark).
    pub mark_ts_us: i64,
    /// Whether the mark's source is older than its freshness limit.
    pub mark_stale: bool,
    /// Previous trading day's close `M_prev`; `None` when unknown.
    pub prev_close: Option<Price>,
    /// FIFO revision of the track's trading day: the number of times the day was rebuilt in
    /// ExecID order.
    pub fifo_rev: u32,
    /// Figures.
    pub figures: PnlAmounts,
}

impl AnswerItem for PositionSnapshot {
    fn encoded_len(&self) -> usize {
        1 + str8_len(&self.symbol)
            + 1
            + 3
            + 4
            + 8
            + 8
            + 4
            + 16
            + OPT_PRICE_LEN * 3
            + 1
            + 8
            + 1
            + OPT_PRICE_LEN
            + 4
            + FIGURES_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u8(self.trade_class.as_u8());
        put_ccy(out, self.ccy);
        out.put_u32(self.trading_day);
        out.put_i64(self.q_open);
        out.put_i64(self.qty);
        out.put_u32(self.lots);
        put_amount(out, self.cost);
        out.put_opt_price(self.avg_cost);
        out.put_opt_price(self.avg_px);
        out.put_opt_price(self.mark);
        out.put_u8(self.mark_kind.as_u8());
        out.put_i64(self.mark_ts_us);
        out.put_u8(u8::from(self.mark_stale));
        out.put_opt_price(self.prev_close);
        out.put_u32(self.fifo_rev);
        self.figures.encode(out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        Ok(PositionSnapshot {
            market: get_market(r)?,
            symbol: r.symbol()?,
            trade_class: get_class(r)?,
            ccy: get_ccy(r)?,
            trading_day: r.u32()?,
            q_open: r.i64()?,
            qty: r.i64()?,
            lots: r.u32()?,
            cost: get_amount(r, factor)?,
            avg_cost: r.opt_price("avg_cost")?,
            avg_px: r.opt_price("avg_px")?,
            mark: r.opt_price("mark")?,
            mark_kind: get_mark_kind(r)?,
            mark_ts_us: r.i64()?,
            mark_stale: get_bool(r, "mark_stale")?,
            prev_close: r.opt_price("prev_close")?,
            fifo_rev: r.u32()?,
            figures: PnlAmounts::decode(r, factor)?,
        })
    }
}

/// The day's fills of one position track matched against each other, first in, first out, in
/// ExecID order, whatever the position held at the open: a fill takes the opposite side's
/// unmatched fills of the day, oldest first, and what is left of it waits for the next opposite
/// fill. The matched shares are the day's round trips; the shares left unmatched are all on one
/// side. Amounts are notionals (`px × qty`), gross of fee and tax.
///
/// - Round trips realized: `round_sell_amt − round_buy_amt` ([`IntradayFigures::realized`]).
/// - Unmatched at a mark of `m` per unit: `open_qty × m − open_cost`
///   ([`IntradayFigures::unrealized_at`]).
/// - The two add up to the day's trading figure at `m`, `sell_amt − buy_amt + (buys − sells) × m`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntradayFigures {
    /// Shares of the day's round trips (each counted once).
    pub round_qty: Qty,
    /// Notional of the buys of the round trips.
    pub round_buy_amt: Amount,
    /// Notional of the sells of the round trips.
    pub round_sell_amt: Amount,
    /// Signed shares of the day's fills left unmatched: + bought, − sold.
    pub open_qty: Qty,
    /// Signed notional of those fills: + for buys, − for sells.
    pub open_cost: Amount,
}

/// Encoded size of [`IntradayFigures`] with its presence byte.
pub const INTRADAY_LEN: usize = 1 + 8 + 16 + 16 + 8 + 16;

impl IntradayFigures {
    /// Realized PnL of the round trips, gross of fee and tax.
    pub fn realized(&self) -> Amount {
        self.round_sell_amt - self.round_buy_amt
    }

    /// PnL of the unmatched fills at `mark` per unit, gross of fee and tax.
    pub fn unrealized_at(&self, mark: Amount) -> Amount {
        mark.saturating_mul_qty(self.open_qty) - self.open_cost
    }

    fn encode(f: Option<&IntradayFigures>, out: &mut Vec<u8>) {
        let f = f.copied();
        out.put_u8(u8::from(f.is_some()));
        let f = f.unwrap_or_default();
        out.put_i64(f.round_qty);
        put_amount(out, f.round_buy_amt);
        put_amount(out, f.round_sell_amt);
        out.put_i64(f.open_qty);
        put_amount(out, f.open_cost);
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Option<IntradayFigures>, WireError> {
        let present = get_bool(r, "intraday")?;
        let f = IntradayFigures {
            round_qty: r.i64()?,
            round_buy_amt: get_amount(r, factor)?,
            round_sell_amt: get_amount(r, factor)?,
            open_qty: r.i64()?,
            open_cost: get_amount(r, factor)?,
        };
        Ok(present.then_some(f))
    }
}

/// A position with its day's fills matched against each other (query kind 5 with argument 1,
/// body kind 9); `intraday` is `None` when the service no longer keeps every fill of the day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionIntraday {
    /// The position, as query kind 5 answers it.
    pub position: PositionSnapshot,
    /// The day's fills matched against each other.
    pub intraday: Option<IntradayFigures>,
}

impl AnswerItem for PositionIntraday {
    fn encoded_len(&self) -> usize {
        self.position.encoded_len() + INTRADAY_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.position.encode(out)?;
        IntradayFigures::encode(self.intraday.as_ref(), out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let position = PositionSnapshot::decode(r, factor)?;
        Ok(PositionIntraday {
            position,
            intraday: IntradayFigures::decode(r, factor)?,
        })
    }
}

/// The round of one position track and its liquidation cost (LC).
///
/// The round is the position since it last left zero: it starts with the fill (or the lots booked
/// without a fill) that opens a position from flat and ends with the close that brings it back to
/// flat; a fill that crosses zero ends one round with its closing part and starts the next with
/// the rest. The round's established cost (EC) is the FIFO average cost of the lots still open
/// ([`PositionSnapshot::avg_cost`]); its liquidation cost is the average of the round's closing
/// fills, net of their fee and tax:
///
/// ```text
/// long round  (closed by sells): LC = (lc_amt − lc_fee − lc_tax) ÷ lc_qty
/// short round (closed by buys) : LC = (lc_amt + lc_fee + lc_tax) ÷ lc_qty
/// truncated toward zero to the symbol's price scale + 4 places, like the average cost
/// ```
///
/// A recall of shares at a cost basis counts as a close at the basis without fee or tax; a recall
/// without one closes lots at their own cost and does not enter the LC.
///
/// `since_day` 0 marks a position held before tracking started: its closes count from then on.
/// The `ended_*` fields describe the last round that ended on the track's current trading day;
/// the rollover clears them. Only position tracks (symbol rows) have a round.
///
/// In JSON (the `round` object of K17 records) the two liquidation costs are decimal strings and
/// are omitted when absent; quantities are integers and amounts decimal strings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundCosts {
    /// Trading day (`YYYYMMDD`) the running round started; 0 for a position held before tracking
    /// started, and while no round runs (the position is flat).
    pub since_day: u32,
    /// Liquidation cost of the running round; `None` while it has no closes or no round runs.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_price_text")]
    pub lc: Option<Price>,
    /// Quantity the running round closed (positive; 0 without closes).
    pub lc_qty: Qty,
    /// Notional of those closes without charges: Σ price × quantity.
    pub lc_amt: Amount,
    /// Fee of those closes.
    pub lc_fee: Amount,
    /// Tax of those closes.
    pub lc_tax: Amount,
    /// Liquidation cost of the last round that ended on the track's current trading day; `None`
    /// when none did.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_price_text")]
    pub ended_lc: Option<Price>,
    /// Quantity that round closed (positive; 0 when none ended).
    pub ended_qty: Qty,
}

/// Encoded size of [`RoundCosts`] with its presence byte.
pub const ROUND_LEN: usize = 1 + 4 + OPT_PRICE_LEN + 8 + 16 * 3 + OPT_PRICE_LEN + 8;

impl RoundCosts {
    /// Average price of the running round's closes without charges (`lc_amt ÷ lc_qty`, truncated
    /// toward zero to `scale` places); `None` without closes.
    pub fn lc_avg_px(&self, scale: u8) -> Option<Price> {
        self.lc_amt.per_qty_trunc(self.lc_qty, scale)
    }

    fn encode(c: Option<&RoundCosts>, out: &mut Vec<u8>) {
        let c = c.copied();
        out.put_u8(u8::from(c.is_some()));
        let c = c.unwrap_or_default();
        out.put_u32(c.since_day);
        out.put_opt_price(c.lc);
        out.put_i64(c.lc_qty);
        put_amount(out, c.lc_amt);
        put_amount(out, c.lc_fee);
        put_amount(out, c.lc_tax);
        out.put_opt_price(c.ended_lc);
        out.put_i64(c.ended_qty);
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Option<RoundCosts>, WireError> {
        let present = get_bool(r, "round")?;
        let c = RoundCosts {
            since_day: r.u32()?,
            lc: r.opt_price("lc")?,
            lc_qty: r.i64()?,
            lc_amt: get_amount(r, factor)?,
            lc_fee: get_amount(r, factor)?,
            lc_tax: get_amount(r, factor)?,
            ended_lc: r.opt_price("ended_lc")?,
            ended_qty: r.i64()?,
        };
        Ok(present.then_some(c))
    }
}

/// An optional [`Price`] as a decimal string in JSON.
mod opt_price_text {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::market::Price;

    pub fn serialize<S: Serializer>(p: &Option<Price>, s: S) -> Result<S::Ok, S::Error> {
        match p {
            Some(p) => s.serialize_some(&p.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Price>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|t| {
                t.parse()
                    .map_err(|e| serde::de::Error::custom(format!("price {t:?}: {e}")))
            })
            .transpose()
    }
}

/// A position with its day's fills matched against each other and its round (query kind 5 with
/// argument 2, body kind 11); `intraday` is `None` when the service no longer keeps every fill of
/// the day, `round` when the track has neither a running round nor a round that ended on its
/// trading day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionCosts {
    /// The position, as query kind 5 answers it.
    pub position: PositionSnapshot,
    /// The day's fills matched against each other.
    pub intraday: Option<IntradayFigures>,
    /// The round of the position and its liquidation cost.
    pub round: Option<RoundCosts>,
}

impl AnswerItem for PositionCosts {
    fn encoded_len(&self) -> usize {
        self.position.encoded_len() + INTRADAY_LEN + ROUND_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.position.encode(out)?;
        IntradayFigures::encode(self.intraday.as_ref(), out);
        RoundCosts::encode(self.round.as_ref(), out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let position = PositionSnapshot::decode(r, factor)?;
        let intraday = IntradayFigures::decode(r, factor)?;
        Ok(PositionCosts {
            position,
            intraday,
            round: RoundCosts::decode(r, factor)?,
        })
    }
}

/// `flags` bit of an encoded [`DrawdownTrack`]: the window of the running round follows.
pub const DRAWDOWN_FLAG_WINDOW: u8 = 0x01;
/// `flags` bit of an encoded [`DrawdownTrack`]: the round that ended on the trading day follows.
pub const DRAWDOWN_FLAG_ENDED: u8 = 0x02;
/// Encoded size of [`DrawdownTrack`] with its flags byte.
pub const DRAWDOWN_TRACK_LEN: usize = 1 + 4 + 16 * 5;
/// Encoded size of an optional [`DrawdownWindow`] with its presence byte.
pub const DRAWDOWN_WINDOW_LEN: usize = 1 + 4 + 16 * 3;

/// `[u8 flags][u32 since_day][i128 base][i128 peak][i128 mdd][i128 ended_mdd][i128 ended_pnl]`;
/// the fields of an absent part are zero.
fn encode_drawdown_track(t: &DrawdownTrack, out: &mut Vec<u8>) {
    let flags = (if t.window.is_some() { DRAWDOWN_FLAG_WINDOW } else { 0 })
        | (if t.ended.is_some() { DRAWDOWN_FLAG_ENDED } else { 0 });
    out.put_u8(flags);
    let w = t.window.unwrap_or(DrawdownWindow::start(0, Amount::ZERO));
    out.put_u32(w.since_day);
    put_amount(out, w.base);
    put_amount(out, w.peak);
    put_amount(out, w.mdd);
    let e = t.ended.unwrap_or(DrawdownEnded {
        mdd: Amount::ZERO,
        pnl: Amount::ZERO,
    });
    put_amount(out, e.mdd);
    put_amount(out, e.pnl);
}

fn decode_drawdown_track(r: &mut Reader<'_>, factor: i128) -> Result<DrawdownTrack, WireError> {
    let flags = r.u8()?;
    if flags & !(DRAWDOWN_FLAG_WINDOW | DRAWDOWN_FLAG_ENDED) != 0 {
        return Err(WireError::InvalidField {
            field: "drawdown_flags",
            reason: format!("0x{flags:02X} has bits other than 0x01 and 0x02"),
        });
    }
    let window = DrawdownWindow {
        since_day: r.u32()?,
        base: get_amount(r, factor)?,
        peak: get_amount(r, factor)?,
        mdd: get_amount(r, factor)?,
    };
    let ended = DrawdownEnded {
        mdd: get_amount(r, factor)?,
        pnl: get_amount(r, factor)?,
    };
    Ok(DrawdownTrack {
        window: (flags & DRAWDOWN_FLAG_WINDOW != 0).then_some(window),
        ended: (flags & DRAWDOWN_FLAG_ENDED != 0).then_some(ended),
    })
}

/// `[u8 present][u32 since_day][i128 base][i128 peak][i128 mdd]`, all zero when absent.
fn encode_drawdown_window(w: Option<&DrawdownWindow>, out: &mut Vec<u8>) {
    out.put_u8(u8::from(w.is_some()));
    let w = w.copied().unwrap_or(DrawdownWindow::start(0, Amount::ZERO));
    out.put_u32(w.since_day);
    put_amount(out, w.base);
    put_amount(out, w.peak);
    put_amount(out, w.mdd);
}

fn decode_drawdown_window(r: &mut Reader<'_>, factor: i128) -> Result<Option<DrawdownWindow>, WireError> {
    let present = get_bool(r, "drawdown")?;
    let w = DrawdownWindow {
        since_day: r.u32()?,
        base: get_amount(r, factor)?,
        peak: get_amount(r, factor)?,
        mdd: get_amount(r, factor)?,
    };
    Ok(present.then_some(w))
}

/// A position with its day's fills matched against each other, its round, and the drawdown of
/// the round (query kind 5 with argument 3, body kind 12): the row of [`PositionCosts`] followed
/// by a [`DrawdownTrack`]. The window's `peak` and `mdd` run up to the last close; a reader
/// extends them with the row's own P&L to date (`cum_realized + unrealized`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionDrawdown {
    /// The position, as query kind 5 answers it.
    pub position: PositionSnapshot,
    /// The day's fills matched against each other.
    pub intraday: Option<IntradayFigures>,
    /// The round of the position and its liquidation cost.
    pub round: Option<RoundCosts>,
    /// The drawdown of the running round and of the round that ended on the trading day.
    pub drawdown: DrawdownTrack,
}

impl PositionDrawdown {
    /// The row of body kind 11 and the drawdown.
    pub fn into_parts(self) -> (PositionCosts, DrawdownTrack) {
        (
            PositionCosts {
                position: self.position,
                intraday: self.intraday,
                round: self.round,
            },
            self.drawdown,
        )
    }
}

impl AnswerItem for PositionDrawdown {
    fn encoded_len(&self) -> usize {
        self.position.encoded_len() + INTRADAY_LEN + ROUND_LEN + DRAWDOWN_TRACK_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.position.encode(out)?;
        IntradayFigures::encode(self.intraday.as_ref(), out);
        RoundCosts::encode(self.round.as_ref(), out);
        encode_drawdown_track(&self.drawdown, out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let position = PositionSnapshot::decode(r, factor)?;
        let intraday = IntradayFigures::decode(r, factor)?;
        let round = RoundCosts::decode(r, factor)?;
        Ok(PositionDrawdown {
            position,
            intraday,
            round,
            drawdown: decode_drawdown_track(r, factor)?,
        })
    }
}

/// The account's figures in one (market, currency) (query kind 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnlSnapshot {
    /// Market.
    pub market: Market,
    /// Currency.
    pub ccy: Ccy,
    /// Trading day of the market (`YYYYMMDD`; 0 when the market has none yet).
    pub trading_day: u32,
    /// Position tracks behind the row.
    pub positions: u32,
    /// Figures: the sum of the account's position tracks in this market and currency.
    pub figures: PnlAmounts,
}

impl AnswerItem for PnlSnapshot {
    fn encoded_len(&self) -> usize {
        1 + 3 + 4 + 4 + FIGURES_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u8(self.market.as_u8());
        put_ccy(out, self.ccy);
        out.put_u32(self.trading_day);
        out.put_u32(self.positions);
        self.figures.encode(out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        Ok(PnlSnapshot {
            market: get_market(r)?,
            ccy: get_ccy(r)?,
            trading_day: r.u32()?,
            positions: r.u32()?,
            figures: PnlAmounts::decode(r, factor)?,
        })
    }
}

/// The account's figures in one (market, currency) with the account's drawdown window there
/// (query kind 6 with argument 1, body kind 13). The window's `peak` and `mdd` run up to the last
/// close; a reader extends them with the account's own P&L to date. `drawdown` is `None` before
/// the account's first close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PnlDrawdown {
    /// The row, as query kind 6 answers it.
    pub pnl: PnlSnapshot,
    /// The account's drawdown window in the row's market and currency.
    pub drawdown: Option<DrawdownWindow>,
}

impl AnswerItem for PnlDrawdown {
    fn encoded_len(&self) -> usize {
        self.pnl.encoded_len() + DRAWDOWN_WINDOW_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        self.pnl.encode(out)?;
        encode_drawdown_window(self.drawdown.as_ref(), out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let pnl = PnlSnapshot::decode(r, factor)?;
        Ok(PnlDrawdown {
            pnl,
            drawdown: decode_drawdown_window(r, factor)?,
        })
    }
}

/// One order row: an order of the current trading day, or the carry row of a position
/// (`order_id` 0) (query kind 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderPnlSnapshot {
    /// Order ID (FIX tag 37); 0 for the carry row.
    pub order_id: u64,
    /// Trading day of the order, or of the position for the carry row (`YYYYMMDD`).
    pub trading_day: u32,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub trade_class: TradeClass,
    /// Currency of the figures.
    pub ccy: Ccy,
    /// Side; `None` for the carry row.
    pub side: Option<Side>,
    /// Order status; `None` for the carry row.
    pub ord_status: Option<OrdStatus>,
    /// Order quantity (0 for the carry row).
    pub order_qty: u64,
    /// Cumulative filled quantity reported for the order (0 for the carry row).
    pub cum_qty: u64,
    /// Quantity filled today (0 for the carry row).
    pub fill_qty: Qty,
    /// Notional filled today, without charges.
    pub fill_amt: Amount,
    /// Signed quantity of the lots this order opened that are still open (the carry row: the
    /// carried quantity still open).
    pub open_qty: Qty,
    /// Cost of that quantity, including the unreleased opening fee and tax.
    pub open_cost: Amount,
    /// Mark the figures were computed with; `None` when no price is known.
    pub mark: Option<Price>,
    /// Source of the mark.
    pub mark_kind: MarkKind,
    /// Figures. Realized PnL belongs to the order that closed the lots; `day_pnl` measures the
    /// order's own fills against the mark.
    pub figures: PnlAmounts,
}

impl OrderPnlSnapshot {
    /// Whether this is the carry row of its position.
    pub fn is_carry_row(&self) -> bool {
        self.order_id == 0
    }
}

impl AnswerItem for OrderPnlSnapshot {
    fn encoded_len(&self) -> usize {
        8 + 4 + 1 + str8_len(&self.symbol) + 1 + 3 + 1 + 1 + 8 + 8 + 8 + 16 + 8 + 16 + OPT_PRICE_LEN + 1 + FIGURES_LEN
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u64(self.order_id);
        out.put_u32(self.trading_day);
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        out.put_u8(self.trade_class.as_u8());
        put_ccy(out, self.ccy);
        out.put_u8(self.side.map_or(0, Side::as_u8));
        out.put_u8(self.ord_status.map_or(0, OrdStatus::as_u8));
        out.put_u64(self.order_qty);
        out.put_u64(self.cum_qty);
        out.put_i64(self.fill_qty);
        put_amount(out, self.fill_amt);
        out.put_i64(self.open_qty);
        put_amount(out, self.open_cost);
        out.put_opt_price(self.mark);
        out.put_u8(self.mark_kind.as_u8());
        self.figures.encode(out);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let order_id = r.u64()?;
        let trading_day = r.u32()?;
        let market = get_market(r)?;
        let symbol = r.symbol()?;
        let trade_class = get_class(r)?;
        let ccy = get_ccy(r)?;
        let side = match r.u8()? {
            0 => None,
            v => Some(Side::from_u8(v).ok_or_else(|| WireError::InvalidField {
                field: "side",
                reason: format!("unknown side {v}"),
            })?),
        };
        let ord_status = match r.u8()? {
            0 => None,
            v => Some(OrdStatus::from_u8(v).ok_or_else(|| WireError::InvalidField {
                field: "ord_status",
                reason: format!("unknown order status 0x{v:02X}"),
            })?),
        };
        Ok(OrderPnlSnapshot {
            order_id,
            trading_day,
            market,
            symbol,
            trade_class,
            ccy,
            side,
            ord_status,
            order_qty: r.u64()?,
            cum_qty: r.u64()?,
            fill_qty: r.i64()?,
            fill_amt: get_amount(r, factor)?,
            open_qty: r.i64()?,
            open_cost: get_amount(r, factor)?,
            mark: r.opt_price("mark")?,
            mark_kind: get_mark_kind(r)?,
            figures: PnlAmounts::decode(r, factor)?,
        })
    }
}

/// Who made the latest change of a target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TargetSource {
    /// The symbol's target was never changed.
    #[default]
    None = 0,
    /// A client's `TargetSet`.
    Client = 1,
    /// A user of the manager-app.
    Manager = 2,
    /// The day rollover: the target expired, or an expired target's day totals were revised.
    Rollover = 3,
}

impl TargetSource {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(TargetSource::None),
            1 => Some(TargetSource::Client),
            2 => Some(TargetSource::Manager),
            3 => Some(TargetSource::Rollover),
            _ => None,
        }
    }

    /// Text form, as in the serde representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetSource::None => "none",
            TargetSource::Client => "client",
            TargetSource::Manager => "manager",
            TargetSource::Rollover => "rollover",
        }
    }
}

/// The trading target of one symbol of the account and the day's buy and sell totals it is
/// measured against (query kind 8, and the answer of a `TargetSet`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSnapshot {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Currency of the amounts.
    pub ccy: Ccy,
    /// Target day when the row has a target, otherwise the market's trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Side of the target; `None` without a target.
    pub side: Option<Side>,
    /// Target traded amount; zero without a target.
    pub amount: Amount,
    /// Version of the symbol's target, raised by every set, clear, and expiry; 0 when never set.
    pub rev: u32,
    /// Time of the current target's change, or of the latest change when there is no target
    /// (microseconds since the Unix epoch; 0 when never set).
    pub set_us: i64,
    /// Dispatch session that made that change (the user ID for a manager change).
    pub set_session_id: u64,
    /// Who made that change.
    pub source: TargetSource,
    /// Side before that change; `None` when there was no target.
    pub prev_side: Option<Side>,
    /// Amount before that change.
    pub prev_amount: Amount,
    /// Trading day of the four totals; 0 while the target day has not begun, the totals being 0
    /// then.
    pub legs_day: u32,
    /// Quantity bought on `legs_day`, every trade class added up.
    pub day_buy_qty: Qty,
    /// Notional bought on `legs_day`, without charges.
    pub day_buy_amt: Amount,
    /// Quantity sold on `legs_day`, every trade class added up.
    pub day_sell_qty: Qty,
    /// Notional sold on `legs_day`, without charges.
    pub day_sell_amt: Amount,
    /// Note of the current target.
    pub note: String,
}

impl TargetSnapshot {
    /// Whether the row carries an active target.
    pub fn has_target(&self) -> bool {
        self.side.is_some()
    }
}

impl AnswerItem for TargetSnapshot {
    fn encoded_len(&self) -> usize {
        1 + str8_len(&self.symbol)
            + 3
            + 4
            + 1
            + 16
            + 4
            + 8
            + 8
            + 1
            + 1
            + 16
            + 4
            + 8
            + 16
            + 8
            + 16
            + str8_len(&self.note)
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        out.put_u8(self.market.as_u8());
        out.put_str_u8("symbol", &self.symbol)?;
        put_ccy(out, self.ccy);
        out.put_u32(self.trading_day);
        out.put_u8(self.side.map_or(0, Side::as_u8));
        put_amount(out, self.amount);
        out.put_u32(self.rev);
        out.put_i64(self.set_us);
        out.put_u64(self.set_session_id);
        out.put_u8(self.source.as_u8());
        out.put_u8(self.prev_side.map_or(0, Side::as_u8));
        put_amount(out, self.prev_amount);
        out.put_u32(self.legs_day);
        out.put_i64(self.day_buy_qty);
        put_amount(out, self.day_buy_amt);
        out.put_i64(self.day_sell_qty);
        put_amount(out, self.day_sell_amt);
        out.put_str_u8("note", &self.note)
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        Ok(TargetSnapshot {
            market: get_market(r)?,
            symbol: r.symbol()?,
            ccy: get_ccy(r)?,
            trading_day: r.u32()?,
            side: get_opt_side(r, "side")?,
            amount: get_amount(r, factor)?,
            rev: r.u32()?,
            set_us: r.i64()?,
            set_session_id: r.u64()?,
            source: get_target_source(r)?,
            prev_side: get_opt_side(r, "prev_side")?,
            prev_amount: get_amount(r, factor)?,
            legs_day: r.u32()?,
            day_buy_qty: r.i64()?,
            day_buy_amt: get_amount(r, factor)?,
            day_sell_qty: r.i64()?,
            day_sell_amt: get_amount(r, factor)?,
            note: r.str_u8("note")?,
        })
    }
}

/// Cash of the account in one currency (query kind 9); the same figures as kunlun-position's
/// K27 cash rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashSnapshot {
    /// Currency.
    pub ccy: Ccy,
    /// Net of kunlun-system's allocations and recalls.
    pub transfers: Amount,
    /// Cash moved by A-share fills: sells − buys − fees − taxes.
    pub flows: Amount,
    /// `transfers + flows` plus the FX PnL realized since first booked.
    pub cash: Amount,
    /// Held by open A-share buy orders: remaining quantity × limit price.
    pub orders: Amount,
    /// Held as margin: the unrealized FX loss.
    pub margin: Amount,
    /// What a recall can take now: `cash − orders − margin`, never below zero.
    pub recallable: Amount,
}

impl AnswerItem for CashSnapshot {
    fn encoded_len(&self) -> usize {
        3 + 6 * 16
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        put_ccy(out, self.ccy);
        for a in [
            self.transfers,
            self.flows,
            self.cash,
            self.orders,
            self.margin,
            self.recallable,
        ] {
            put_amount(out, a);
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        Ok(CashSnapshot {
            ccy: get_ccy(r)?,
            transfers: get_amount(r, factor)?,
            flows: get_amount(r, factor)?,
            cash: get_amount(r, factor)?,
            orders: get_amount(r, factor)?,
            margin: get_amount(r, factor)?,
            recallable: get_amount(r, factor)?,
        })
    }
}

/// Append `[u32 count][u8 amount_scale][items]`.
pub(crate) fn encode_items<T: AnswerItem>(out: &mut Vec<u8>, items: &[T]) -> Result<(), WireError> {
    out.put_u32(items.len() as u32);
    out.put_u8(AMOUNT_SCALE);
    for it in items {
        it.encode(out)?;
    }
    Ok(())
}

/// Read `[u8 amount_scale]` and `count` items.
pub(crate) fn decode_items<T: AnswerItem>(r: &mut Reader<'_>, count: usize) -> Result<Vec<T>, WireError> {
    let factor = scale_factor(r.u8()?)?;
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        items.push(T::decode(r, factor)?);
    }
    Ok(items)
}

/// Split an answer into parts that each fit in one client frame, in order; the last part has
/// `is_last` set. An empty list gives one empty last part.
pub fn split_answer<T: AnswerItem>(
    request_id: u32,
    items: Vec<T>,
    wrap: impl Fn(Vec<T>) -> QueryBody,
) -> Vec<QueryResponse> {
    let mut parts: Vec<Vec<T>> = Vec::new();
    let mut cur: Vec<T> = Vec::new();
    let mut used = 0usize;
    for it in items {
        let n = it.encoded_len();
        if !cur.is_empty() && used + n > ANSWER_ITEMS_MAX {
            parts.push(std::mem::take(&mut cur));
            used = 0;
        }
        used += n;
        cur.push(it);
    }
    parts.push(cur);
    let last = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(i, p)| QueryResponse {
            request_id,
            is_last: i + 1 == last,
            status: 0,
            body: wrap(p),
        })
        .collect()
}

/// A one-part answer with an error status and no content.
pub fn error_answer(request_id: u32, status: u16) -> QueryResponse {
    QueryResponse {
        request_id,
        is_last: true,
        status,
        body: QueryBody::Empty,
    }
}

// ========== K15 ==========

/// K15 request: a client position query and the dispatch session it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionQuery {
    /// Dispatch session that sent the query.
    pub session_id: u64,
    /// The query.
    pub query: Query,
}

impl PositionQuery {
    /// `[0x12][u64 session_id][Query payload]`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1 + 8 + 28);
        out.put_u8(PayloadKind::PositionQuery.as_u8());
        out.put_u64(self.session_id);
        self.query.encode(&mut out);
        out
    }

    /// Decode a K15 payload, its [`PayloadKind`] byte included.
    pub fn decode(payload: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(payload);
        let kind = r.u8()?;
        if kind != PayloadKind::PositionQuery.as_u8() {
            return Err(WireError::InvalidField {
                field: "payload_kind",
                reason: format!("0x{kind:02X} is not PositionQuery"),
            });
        }
        let session_id = r.u64()?;
        let query = Query::decode(&mut r)?;
        r.finish()?;
        Ok(PositionQuery { session_id, query })
    }

    /// Account the query is about.
    pub fn account(&self) -> &FullAccount {
        &self.query.full_account
    }
}

/// K15 request: a client target change and the dispatch session it came from. The answer is one
/// client `QueryResponse` frame ([`encode_answer`]) with the `TargetSet`'s `request_id` and
/// `is_last` set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionTarget {
    /// Dispatch session that sent the change.
    pub session_id: u64,
    /// The change.
    pub set: TargetSet,
}

impl PositionTarget {
    /// `[0x19][u64 session_id][TargetSet payload]`; an error when the `TargetSet` fails its
    /// field checks.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::with_capacity(1 + 8 + 32 + self.set.symbol.len() + self.set.note.len());
        out.put_u8(PayloadKind::PositionTarget.as_u8());
        out.put_u64(self.session_id);
        self.set.encode(&mut out)?;
        Ok(out)
    }

    /// Decode a K15 payload, its [`PayloadKind`] byte included.
    pub fn decode(payload: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(payload);
        let kind = r.u8()?;
        if kind != PayloadKind::PositionTarget.as_u8() {
            return Err(WireError::InvalidField {
                field: "payload_kind",
                reason: format!("0x{kind:02X} is not PositionTarget"),
            });
        }
        let session_id = r.u64()?;
        let set = TargetSet::decode(&mut r)?;
        r.finish()?;
        Ok(PositionTarget { session_id, set })
    }

    /// Account the change is about.
    pub fn account(&self) -> &FullAccount {
        &self.set.full_account
    }
}

/// K15 reply bytes: the client frames of every part, in order.
pub fn encode_answer(parts: &[QueryResponse]) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::new();
    for p in parts {
        let mut payload = Vec::with_capacity(256);
        p.encode(&mut payload)?;
        out.extend_from_slice(&encode_frame(MsgType::QueryResponse.as_u8(), &payload)?);
    }
    Ok(out)
}

/// Parts of K15 reply bytes. Every frame must be a `QueryResponse` and there must be at least
/// one; trailing bytes that do not form a whole frame are an error.
pub fn decode_answer(bytes: &[u8]) -> Result<Vec<QueryResponse>, WireError> {
    let mut parts = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let Some((frame, used)) = decode_frame(&bytes[at..])? else {
            return Err(WireError::Truncated {
                need: 4,
                have: bytes.len() - at,
            });
        };
        match Downstream::from_raw(&frame)? {
            Downstream::QueryResponse(q) => parts.push(q),
            other => {
                return Err(WireError::InvalidField {
                    field: "answer",
                    reason: format!(
                        "message type 0x{:02X} is not a query response",
                        other.msg_type().as_u8()
                    ),
                });
            }
        }
        at += used;
    }
    if parts.is_empty() {
        return Err(WireError::InvalidField {
            field: "answer",
            reason: "no query response".into(),
        });
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::client::{QueryKind, TargetAction, Upstream};

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn a(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn figures(seed: i64) -> PnlAmounts {
        PnlAmounts {
            carry: Amount::from_units(seed),
            trading: a("20000.5"),
            day_pnl: a("-1.0000000001"),
            fee: a("416"),
            tax: Amount::ZERO,
            day_net: a("19584"),
            realized: a("-65.21"),
            unrealized: a("27.51"),
            market_value: Amount(i128::MAX / 1_000),
            cum_realized: Amount(i128::MIN / 1_000),
            cum_fee: a("0.01"),
            cum_tax: a("3"),
        }
    }

    fn position(symbol: &str) -> PositionSnapshot {
        PositionSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::CNY,
            trading_day: 20261030,
            q_open: -200,
            qty: 2000,
            lots: 2,
            cost: a("206206"),
            avg_cost: Some(px("103.1030")),
            avg_px: Some(px("103.0000")),
            mark: Some(px("108.00")),
            mark_kind: MarkKind::Quote,
            mark_ts_us: 1_793_334_000_400_000,
            mark_stale: true,
            prev_close: None,
            fifo_rev: 3,
            figures: figures(7),
        }
    }

    fn pnl() -> PnlSnapshot {
        PnlSnapshot {
            market: Market::Fx,
            ccy: Ccy::USD,
            trading_day: 20261030,
            positions: 4,
            figures: figures(-9),
        }
    }

    /// A long round since 2026-10-28 that sold 500 at 13 with fee 1.63 and tax 3.25, after a
    /// round that ended on the day at 13.80.
    fn running_round() -> RoundCosts {
        RoundCosts {
            since_day: 20261028,
            lc: Some(px("12.990240")),
            lc_qty: 500,
            lc_amt: a("6500"),
            lc_fee: a("1.63"),
            lc_tax: a("3.25"),
            ended_lc: Some(px("13.800000")),
            ended_qty: 2500,
        }
    }

    /// Only a round that ended on the day: the position is flat.
    fn ended_round() -> RoundCosts {
        RoundCosts {
            ended_lc: Some(px("18.602790")),
            ended_qty: 1000,
            ..RoundCosts::default()
        }
    }

    fn order(order_id: u64) -> OrderPnlSnapshot {
        OrderPnlSnapshot {
            order_id,
            trading_day: 20261030,
            market: Market::Fx,
            symbol: "EURUSD".into(),
            trade_class: TradeClass::Cash,
            ccy: Ccy::USD,
            side: (order_id != 0).then_some(Side::Sell),
            ord_status: (order_id != 0).then_some(OrdStatus::PartiallyFilled),
            order_qty: 120_000,
            cum_qty: 60_000,
            fill_qty: 60_000,
            fill_amt: a("65100"),
            open_qty: -20_000,
            open_cost: a("-21700.02"),
            mark: Some(px("1.08500")),
            mark_kind: MarkKind::LastTrade,
            figures: figures(1),
        }
    }

    /// A target row: with a target (buy, set by a client over an earlier sell target) or without
    /// one; odd-lot legs.
    fn target(symbol: &str, note: &str, with_target: bool) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            trading_day: 20261106,
            side: with_target.then_some(Side::Buy),
            amount: if with_target { a("3000000") } else { Amount::ZERO },
            rev: if with_target { 4 } else { 0 },
            set_us: if with_target { 1_793_930_112_000_000 } else { 0 },
            set_session_id: if with_target { 7_340_032_000_001 } else { 0 },
            source: if with_target {
                TargetSource::Client
            } else {
                TargetSource::None
            },
            prev_side: with_target.then_some(Side::Sell),
            prev_amount: if with_target { a("500000") } else { Amount::ZERO },
            legs_day: 20261106,
            day_buy_qty: 1_050,
            day_buy_amt: a("1790250.5"),
            day_sell_qty: 150,
            day_sell_amt: a("256800"),
            note: note.into(),
        }
    }

    fn cash() -> CashSnapshot {
        CashSnapshot {
            ccy: Ccy::CNY,
            transfers: a("10000000"),
            flows: a("-1705416.07"),
            cash: a("8294583.93"),
            orders: a("341000"),
            margin: Amount::ZERO,
            recallable: a("7953583.93"),
        }
    }

    fn sample_target_set() -> TargetSet {
        TargetSet {
            full_account: fa(),
            request_id: 12,
            market: Market::CnA,
            symbol: "600519".into(),
            action: TargetAction::Set,
            side: Some(Side::Buy),
            amount_minor: 300_000_000,
            base_rev: 0,
            note: "分三天建仓".into(),
        }
    }

    fn round_trip(resp: QueryResponse) {
        let frame = Downstream::QueryResponse(resp.clone()).to_frame().unwrap();
        let (raw, used) = decode_frame(&frame).unwrap().unwrap();
        assert_eq!(used, frame.len());
        assert_eq!(Downstream::from_raw(&raw).unwrap(), Downstream::QueryResponse(resp));
    }

    #[test]
    fn answers_round_trip() {
        round_trip(QueryResponse {
            request_id: 1,
            is_last: true,
            status: 0,
            body: QueryBody::Positions(vec![position("600519"), position("000001")]),
        });
        round_trip(QueryResponse {
            request_id: 2,
            is_last: false,
            status: 0,
            body: QueryBody::Pnl(vec![pnl()]),
        });
        round_trip(QueryResponse {
            request_id: 3,
            is_last: true,
            status: 0,
            body: QueryBody::OrderPnls(vec![order(0), order(9002)]),
        });
        let matched = IntradayFigures {
            round_qty: 100,
            round_buy_amt: "1000".parse().unwrap(),
            round_sell_amt: "1100".parse().unwrap(),
            open_qty: -50,
            open_cost: "-562.5".parse().unwrap(),
        };
        round_trip(QueryResponse {
            request_id: 5,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsIntraday(vec![
                PositionIntraday {
                    position: position("600519"),
                    intraday: Some(matched),
                },
                PositionIntraday {
                    position: position("000001"),
                    intraday: None,
                },
            ]),
        });
        assert_eq!(
            (matched.realized(), matched.unrealized_at("11".parse().unwrap())),
            ("100".parse().unwrap(), "12.5".parse().unwrap())
        );
        round_trip(QueryResponse {
            request_id: 6,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsCosts(vec![
                PositionCosts {
                    position: position("600519"),
                    intraday: Some(matched),
                    round: Some(running_round()),
                },
                PositionCosts {
                    position: position("000001"),
                    intraday: None,
                    round: Some(ended_round()),
                },
                PositionCosts {
                    position: position("300750"),
                    intraday: Some(matched),
                    round: None,
                },
            ]),
        });
        for body in [
            QueryBody::Positions(vec![]),
            QueryBody::Pnl(vec![]),
            QueryBody::OrderPnls(vec![]),
            QueryBody::PositionsIntraday(vec![]),
            QueryBody::PositionsCosts(vec![]),
        ] {
            round_trip(QueryResponse {
                request_id: 4,
                is_last: true,
                status: 0,
                body,
            });
        }
        // Every item is exactly as long as it says.
        let mut out = Vec::new();
        position("600519").encode(&mut out).unwrap();
        assert_eq!(out.len(), position("600519").encoded_len());
        out.clear();
        pnl().encode(&mut out).unwrap();
        assert_eq!(out.len(), pnl().encoded_len());
        out.clear();
        order(5).encode(&mut out).unwrap();
        assert_eq!(out.len(), order(5).encoded_len());
        for round in [Some(running_round()), None] {
            out.clear();
            let item = PositionCosts {
                position: position("600519"),
                intraday: None,
                round,
            };
            item.encode(&mut out).unwrap();
            assert_eq!(
                (out.len(), item.encoded_len()),
                (position("600519").encoded_len() + INTRADAY_LEN + 89, out.len())
            );
        }
    }

    #[test]
    fn position_costs_layout_matches_the_spec() {
        let item = |round| PositionCosts {
            position: position("600519"),
            intraday: None,
            round,
        };
        let resp = QueryResponse {
            request_id: 8,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsCosts(vec![item(Some(running_round()))]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        assert_eq!(payload[4], 11, "body kind of positions with their rounds");
        assert_eq!(payload[12], AMOUNT_SCALE, "amount scale");
        // The round follows the position row and the intraday figures.
        let at = 13 + position("600519").encoded_len() + INTRADAY_LEN;
        let round = &payload[at..];
        assert_eq!(round.len(), ROUND_LEN);
        assert_eq!(round[0], 1, "present");
        assert_eq!(&round[1..5], &20261028u32.to_be_bytes(), "since_day");
        let opt_price = |mantissa: i64, scale: u8| [&[1u8][..], &mantissa.to_be_bytes(), &[scale]].concat();
        assert_eq!(&round[5..15], opt_price(12_990_240, 6).as_slice(), "lc 12.990240");
        assert_eq!(&round[15..23], &500i64.to_be_bytes(), "lc_qty");
        assert_eq!(&round[23..39], &a("6500").0.to_be_bytes(), "lc_amt");
        assert_eq!(&round[39..55], &a("1.63").0.to_be_bytes(), "lc_fee");
        assert_eq!(&round[55..71], &a("3.25").0.to_be_bytes(), "lc_tax");
        assert_eq!(
            &round[71..81],
            opt_price(13_800_000, 6).as_slice(),
            "ended_lc 13.800000"
        );
        assert_eq!(&round[81..89], &2500i64.to_be_bytes(), "ended_qty");
        // Without a round: present 0 and every field zero.
        let resp = QueryResponse {
            request_id: 8,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsCosts(vec![item(None)]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        assert_eq!(&payload[at..], &[0u8; ROUND_LEN]);
        // A presence flag other than 0 or 1 is an error, and so is a missing byte.
        let mut bad = payload.clone();
        bad[at] = 2;
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &bad).is_err());
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &payload[..payload.len() - 1]).is_err());
        // The client's hover price: the closes without charges.
        assert_eq!(running_round().lc_avg_px(6), Some(px("13.000000")));
        assert_eq!(ended_round().lc_avg_px(6), None);
    }

    #[test]
    fn older_position_bodies_still_decode() {
        // A service that predates the rounds answers argument 2 with body kind 3, or, knowing
        // argument 1 only, its body kind 9: both still decode, byte for byte as before.
        let plain = QueryResponse {
            request_id: 9,
            is_last: true,
            status: 0,
            body: QueryBody::Positions(vec![position("600519")]),
        };
        let payload = Downstream::QueryResponse(plain.clone()).encode_payload().unwrap();
        assert_eq!((payload[4], payload.len()), (3, 13 + position("600519").encoded_len()));
        assert_eq!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap(),
            Downstream::QueryResponse(plain)
        );
        let intraday = QueryResponse {
            request_id: 9,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsIntraday(vec![PositionIntraday {
                position: position("600519"),
                intraday: None,
            }]),
        };
        let payload = Downstream::QueryResponse(intraday.clone()).encode_payload().unwrap();
        assert_eq!(
            (payload[4], payload.len()),
            (9, 13 + position("600519").encoded_len() + INTRADAY_LEN)
        );
        assert_eq!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap(),
            Downstream::QueryResponse(intraday)
        );
        // A body kind 9 is not read as kind 11: the round is not there.
        let mut relabelled = payload;
        relabelled[4] = 11;
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &relabelled).is_err());
    }

    /// The drawdown of a running round (since 2026-11-19, a fall of 6,500 from 5,459.10) after a
    /// round that ended on the day with a drawdown of 6,000 and a P&L of 1,429.10.
    fn running_track() -> DrawdownTrack {
        DrawdownTrack {
            window: Some(DrawdownWindow {
                since_day: 20261119,
                base: Amount::ZERO,
                peak: a("5459.1"),
                mdd: a("6500"),
            }),
            ended: Some(DrawdownEnded {
                mdd: a("6000"),
                pnl: a("1429.1"),
            }),
        }
    }

    fn drawdown_row(symbol: &str, round: Option<RoundCosts>, drawdown: DrawdownTrack) -> PositionDrawdown {
        PositionDrawdown {
            position: position(symbol),
            intraday: None,
            round,
            drawdown,
        }
    }

    fn account_window() -> DrawdownWindow {
        DrawdownWindow {
            since_day: 20261113,
            base: a("-12.5"),
            peak: a("5459.1"),
            mdd: a("6000"),
        }
    }

    #[test]
    fn drawdown_answers_round_trip() {
        let matched = IntradayFigures {
            round_qty: 100,
            round_buy_amt: a("1000"),
            round_sell_amt: a("1100"),
            open_qty: -50,
            open_cost: a("-562.5"),
        };
        let ended_only = DrawdownTrack {
            window: None,
            ..running_track()
        };
        let window_only = DrawdownTrack {
            ended: None,
            ..running_track()
        };
        let rows = vec![
            PositionDrawdown {
                position: position("600519"),
                intraday: Some(matched),
                round: Some(running_round()),
                drawdown: running_track(),
            },
            PositionDrawdown {
                position: position("000001"),
                intraday: None,
                round: Some(ended_round()),
                drawdown: ended_only,
            },
            PositionDrawdown {
                position: position("002594"),
                intraday: Some(matched),
                round: Some(running_round()),
                drawdown: window_only,
            },
            PositionDrawdown {
                position: position("300750"),
                intraday: Some(matched),
                round: None,
                drawdown: DrawdownTrack::default(),
            },
        ];
        round_trip(QueryResponse {
            request_id: 20,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsDrawdown(rows.clone()),
        });
        let pnl_rows = vec![
            PnlDrawdown {
                pnl: pnl(),
                drawdown: Some(account_window()),
            },
            PnlDrawdown {
                pnl: pnl(),
                drawdown: None,
            },
        ];
        round_trip(QueryResponse {
            request_id: 21,
            is_last: false,
            status: 0,
            body: QueryBody::PnlDrawdown(pnl_rows.clone()),
        });
        for body in [QueryBody::PositionsDrawdown(vec![]), QueryBody::PnlDrawdown(vec![])] {
            round_trip(QueryResponse {
                request_id: 22,
                is_last: true,
                status: 0,
                body,
            });
        }
        // Every item is exactly as long as it says: the rows of bodies 11 and 4 and 85 or 53 bytes.
        assert_eq!((DRAWDOWN_TRACK_LEN, DRAWDOWN_WINDOW_LEN), (85, 53));
        for row in &rows {
            let mut out = Vec::new();
            row.encode(&mut out).unwrap();
            let costs = PositionCosts {
                position: row.position.clone(),
                intraday: row.intraday,
                round: row.round,
            };
            assert_eq!((out.len(), row.encoded_len()), (costs.encoded_len() + 85, out.len()));
        }
        for row in &pnl_rows {
            let mut out = Vec::new();
            row.encode(&mut out).unwrap();
            assert_eq!((out.len(), row.encoded_len()), (pnl().encoded_len() + 53, out.len()));
        }
        // The row of body kind 11 and the drawdown, apart.
        let (costs, drawdown) = rows[0].clone().into_parts();
        assert_eq!(
            costs,
            PositionCosts {
                position: position("600519"),
                intraday: Some(matched),
                round: Some(running_round())
            }
        );
        assert_eq!(drawdown, running_track());
    }

    #[test]
    fn position_drawdown_layout_matches_the_spec() {
        let payload_of = |drawdown: DrawdownTrack| {
            let resp = QueryResponse {
                request_id: 8,
                is_last: true,
                status: 0,
                body: QueryBody::PositionsDrawdown(vec![drawdown_row("600519", Some(running_round()), drawdown)]),
            };
            Downstream::QueryResponse(resp).encode_payload().unwrap()
        };
        let payload = payload_of(running_track());
        assert_eq!(payload[4], 12, "body kind of positions with their drawdowns");
        assert_eq!(payload[12], AMOUNT_SCALE, "amount scale");
        // The row of body kind 11 comes first, byte for byte.
        let costs = QueryResponse {
            request_id: 8,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsCosts(vec![PositionCosts {
                position: position("600519"),
                intraday: None,
                round: Some(running_round()),
            }]),
        };
        let costs = Downstream::QueryResponse(costs).encode_payload().unwrap();
        let at = 13 + position("600519").encoded_len() + INTRADAY_LEN + ROUND_LEN;
        assert_eq!((&payload[13..at], at), (&costs[13..], costs.len()));
        let dd = &payload[at..];
        assert_eq!(dd.len(), DRAWDOWN_TRACK_LEN);
        assert_eq!(dd[0], 0x03, "flags: window and a round that ended");
        assert_eq!(&dd[1..5], &20261119u32.to_be_bytes(), "since_day");
        assert_eq!(&dd[5..21], &0i128.to_be_bytes(), "base");
        assert_eq!(&dd[21..37], &a("5459.1").0.to_be_bytes(), "peak");
        assert_eq!(&dd[37..53], &a("6500").0.to_be_bytes(), "mdd");
        assert_eq!(&dd[53..69], &a("6000").0.to_be_bytes(), "ended_mdd");
        assert_eq!(&dd[69..85], &a("1429.1").0.to_be_bytes(), "ended_pnl");
        // Only the window: flags 0x01 and the ended fields zero.
        let window_only = payload_of(DrawdownTrack {
            ended: None,
            ..running_track()
        });
        assert_eq!(
            (window_only[at], &window_only[at + 1..at + 53], &window_only[at + 53..]),
            (0x01, &dd[1..53], &[0u8; 32][..])
        );
        // Only a round that ended (a flat track): flags 0x02 and the window fields zero.
        let ended_only = payload_of(DrawdownTrack {
            window: None,
            ..running_track()
        });
        assert_eq!(
            (ended_only[at], &ended_only[at + 1..at + 53], &ended_only[at + 53..]),
            (0x02, &[0u8; 52][..], &dd[53..])
        );
        // Neither: every byte zero.
        assert_eq!(&payload_of(DrawdownTrack::default())[at..], &[0u8; DRAWDOWN_TRACK_LEN]);
        // Flag bits other than 0x01 and 0x02 are an error, and so is a missing byte.
        let decode = |p: &[u8]| Downstream::decode(MsgType::QueryResponse.as_u8(), p);
        for flags in [0x04, 0x80, 0x07] {
            let mut bad = payload.clone();
            bad[at] = flags;
            assert!(
                matches!(
                    decode(&bad),
                    Err(WireError::InvalidField {
                        field: "drawdown_flags",
                        ..
                    })
                ),
                "flags 0x{flags:02X}"
            );
        }
        assert!(decode(&payload[..payload.len() - 1]).is_err());
        let mut long = payload.clone();
        long.push(0);
        assert!(matches!(decode(&long), Err(WireError::TrailingBytes(1))));
    }

    #[test]
    fn pnl_drawdown_layout_matches_the_spec() {
        let payload_of = |drawdown: Option<DrawdownWindow>| {
            let resp = QueryResponse {
                request_id: 7,
                is_last: true,
                status: 0,
                body: QueryBody::PnlDrawdown(vec![PnlDrawdown { pnl: pnl(), drawdown }]),
            };
            Downstream::QueryResponse(resp).encode_payload().unwrap()
        };
        let payload = payload_of(Some(account_window()));
        assert_eq!(payload[4], 13, "body kind of account PnL with its drawdown");
        // The row of body kind 4 comes first, byte for byte.
        let plain = Downstream::QueryResponse(QueryResponse {
            request_id: 7,
            is_last: true,
            status: 0,
            body: QueryBody::Pnl(vec![pnl()]),
        })
        .encode_payload()
        .unwrap();
        let at = 25 + FIGURES_LEN;
        assert_eq!((&payload[13..at], at), (&plain[13..], plain.len()));
        let dd = &payload[at..];
        assert_eq!(dd.len(), DRAWDOWN_WINDOW_LEN);
        assert_eq!(dd[0], 1, "present");
        assert_eq!(&dd[1..5], &20261113u32.to_be_bytes(), "since_day");
        assert_eq!(&dd[5..21], &a("-12.5").0.to_be_bytes(), "base");
        assert_eq!(&dd[21..37], &a("5459.1").0.to_be_bytes(), "peak");
        assert_eq!(&dd[37..53], &a("6000").0.to_be_bytes(), "mdd");
        // Before the account's first close: present 0 and every field zero.
        assert_eq!(&payload_of(None)[at..], &[0u8; DRAWDOWN_WINDOW_LEN]);
        let decode = |p: &[u8]| Downstream::decode(MsgType::QueryResponse.as_u8(), p);
        let mut bad = payload.clone();
        bad[at] = 2;
        assert!(decode(&bad).is_err(), "a presence flag other than 0 or 1");
        assert!(decode(&payload[..payload.len() - 1]).is_err());
        // A smaller amount scale rescales the window like the figures.
        let row = PnlDrawdown {
            pnl: PnlSnapshot {
                figures: PnlAmounts {
                    fee: a("416"),
                    ..PnlAmounts::default()
                },
                ..pnl()
            },
            drawdown: Some(account_window()),
        };
        let resp = QueryResponse {
            request_id: 7,
            is_last: true,
            status: 0,
            body: QueryBody::PnlDrawdown(vec![row]),
        };
        let mut small = Downstream::QueryResponse(resp).encode_payload().unwrap();
        small[12] = 2;
        let Ok(Downstream::QueryResponse(QueryResponse {
            body: QueryBody::PnlDrawdown(rows),
            ..
        })) = decode(&small)
        else {
            panic!("account PnL with its drawdown");
        };
        assert_eq!(rows[0].drawdown.map(|w| w.mdd), Some(Amount(a("6000").0 * 100_000_000)));
    }

    #[test]
    fn older_bodies_are_not_read_as_drawdowns() {
        let decode = |p: &[u8]| Downstream::decode(MsgType::QueryResponse.as_u8(), p);
        // Bodies 11 and 4 decode as before; relabelled 12 and 13 they lack the drawdown bytes.
        let costs = QueryResponse {
            request_id: 9,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsCosts(vec![PositionCosts {
                position: position("600519"),
                intraday: None,
                round: Some(running_round()),
            }]),
        };
        let mut payload = Downstream::QueryResponse(costs.clone()).encode_payload().unwrap();
        assert_eq!(
            (payload[4], payload.len()),
            (11, 13 + position("600519").encoded_len() + INTRADAY_LEN + ROUND_LEN)
        );
        assert_eq!(decode(&payload).unwrap(), Downstream::QueryResponse(costs));
        payload[4] = 12;
        assert!(decode(&payload).is_err());
        let plain = QueryResponse {
            request_id: 9,
            is_last: true,
            status: 0,
            body: QueryBody::Pnl(vec![pnl()]),
        };
        let mut payload = Downstream::QueryResponse(plain.clone()).encode_payload().unwrap();
        assert_eq!((payload[4], payload.len()), (4, 13 + pnl().encoded_len()));
        assert_eq!(decode(&payload).unwrap(), Downstream::QueryResponse(plain));
        payload[4] = 13;
        assert!(decode(&payload).is_err());
        // And the reverse: bodies 12 and 13 read as 11 and 4 leave the drawdown bytes over.
        let dd = QueryResponse {
            request_id: 9,
            is_last: true,
            status: 0,
            body: QueryBody::PositionsDrawdown(vec![drawdown_row("600519", None, running_track())]),
        };
        let mut payload = Downstream::QueryResponse(dd).encode_payload().unwrap();
        payload[4] = 11;
        assert!(matches!(decode(&payload), Err(WireError::TrailingBytes(85))));
        let dd = QueryResponse {
            request_id: 9,
            is_last: true,
            status: 0,
            body: QueryBody::PnlDrawdown(vec![PnlDrawdown {
                pnl: pnl(),
                drawdown: None,
            }]),
        };
        let mut payload = Downstream::QueryResponse(dd).encode_payload().unwrap();
        payload[4] = 4;
        assert!(matches!(decode(&payload), Err(WireError::TrailingBytes(53))));
    }

    #[test]
    fn split_answer_keeps_drawdown_answers_within_the_limit() {
        let items: Vec<PositionDrawdown> = (0..600)
            .map(|i| drawdown_row(&format!("{i:06}"), Some(running_round()), running_track()))
            .collect();
        let parts = split_answer(9, items, QueryBody::PositionsDrawdown);
        assert!(parts.len() > 1, "{} parts", parts.len());
        let mut seen = 0;
        for (i, p) in parts.iter().enumerate() {
            assert_eq!(p.is_last, i + 1 == parts.len());
            let frame = Downstream::QueryResponse(p.clone()).to_frame().unwrap();
            assert!(frame.len() <= MAX_FRAME_LEN + 4, "{}", frame.len());
            let QueryBody::PositionsDrawdown(v) = &p.body else {
                panic!("not a drawdown answer");
            };
            seen += v.len();
        }
        assert_eq!(seen, 600);
        assert_eq!(decode_answer(&encode_answer(&parts).unwrap()).unwrap(), parts);
    }

    #[test]
    fn round_costs_are_json_with_decimal_prices() {
        let v = serde_json::to_value(running_round()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "since_day": 20261028, "lc": "12.990240", "lc_qty": 500, "lc_amt": "6500", "lc_fee": "1.63",
                "lc_tax": "3.25", "ended_lc": "13.800000", "ended_qty": 2500 })
        );
        assert_eq!(serde_json::from_value::<RoundCosts>(v).unwrap(), running_round());
        // Absent costs are left out and read back as absent.
        let v = serde_json::to_value(ended_round()).unwrap();
        assert!(v.get("lc").is_none() && v["ended_lc"] == "18.602790", "{v}");
        assert_eq!(serde_json::from_value::<RoundCosts>(v).unwrap(), ended_round());
        let null: RoundCosts = serde_json::from_value(
            serde_json::json!({ "since_day": 0, "lc": null, "lc_qty": 0, "lc_amt": "0", "lc_fee": "0", "lc_tax": "0", "ended_qty": 0 })
        ).unwrap();
        assert_eq!(null, RoundCosts::default());
        assert!(serde_json::from_value::<RoundCosts>(serde_json::json!({ "since_day": 0, "lc": "1.2.3", "lc_qty": 0, "lc_amt": "0", "lc_fee": "0", "lc_tax": "0", "ended_qty": 0 })).is_err());
    }

    #[test]
    fn body_layout_matches_the_spec() {
        let resp = QueryResponse {
            request_id: 7,
            is_last: true,
            status: 0,
            body: QueryBody::Pnl(vec![pnl()]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        assert_eq!(&payload[..4], &7u32.to_be_bytes());
        assert_eq!(payload[4], 4, "body kind of account PnL");
        assert_eq!(&payload[8..12], &1u32.to_be_bytes(), "count");
        assert_eq!(payload[12], AMOUNT_SCALE, "amount scale");
        assert_eq!(payload[13], Market::Fx.as_u8());
        assert_eq!(&payload[14..17], b"USD");
        assert_eq!(&payload[17..21], &20261030u32.to_be_bytes());
        assert_eq!(&payload[21..25], &4u32.to_be_bytes());
        // carry = −9 units, an i128 big-endian at scale 10.
        assert_eq!(&payload[25..41], &(-9i128 * 10i128.pow(10)).to_be_bytes());
        assert_eq!(payload.len(), 25 + FIGURES_LEN);
    }

    #[test]
    fn smaller_amount_scales_are_rescaled_and_larger_ones_refused() {
        let small = PnlSnapshot {
            figures: PnlAmounts {
                fee: a("416"),
                market_value: a("12.5"),
                ..PnlAmounts::default()
            },
            ..pnl()
        };
        let resp = QueryResponse {
            request_id: 7,
            is_last: true,
            status: 0,
            body: QueryBody::Pnl(vec![small]),
        };
        let mut payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        // Rewrite as scale 2: every amount keeps its mantissa, which now means 10^8 times more.
        payload[12] = 2;
        let Downstream::QueryResponse(back) = Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap()
        else {
            panic!("not a query response");
        };
        let QueryBody::Pnl(rows) = back.body else {
            panic!("not account PnL");
        };
        assert_eq!(rows[0].figures.fee, Amount(a("416").0 * 100_000_000));
        assert_eq!(rows[0].figures.market_value, Amount(a("12.5").0 * 100_000_000));
        // A scale above ours is refused, and so is a mantissa that no longer fits once rescaled.
        payload[12] = AMOUNT_SCALE + 1;
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).is_err());
        let resp = QueryResponse {
            request_id: 7,
            is_last: true,
            status: 0,
            body: QueryBody::Pnl(vec![pnl()]),
        };
        let mut payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        payload[12] = 2;
        assert!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).is_err(),
            "market_value overflows when rescaled"
        );
    }

    #[test]
    fn malformed_items_are_errors() {
        let resp = QueryResponse {
            request_id: 1,
            is_last: true,
            status: 0,
            body: QueryBody::Positions(vec![position("600519")]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        // market byte right after the amount scale
        let mut bad = payload.clone();
        bad[13] = 9;
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &bad).is_err());
        // truncated
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &payload[..payload.len() - 1]).is_err());
        // trailing byte
        let mut long = payload.clone();
        long.push(0);
        assert!(matches!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), &long),
            Err(WireError::TrailingBytes(1))
        ));
        // presence flag of avg_cost: market 1 + symbol 7 + class 1 + ccy 3 + day 4 + q_open 8 + qty 8 + lots 4 + cost 16
        let mut flag = payload;
        flag[13 + 1 + 7 + 1 + 3 + 4 + 8 + 8 + 4 + 16] = 2;
        assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &flag).is_err());
    }

    #[test]
    fn split_answer_keeps_every_frame_within_the_limit() {
        let items: Vec<PositionSnapshot> = (0..600).map(|i| position(&format!("{i:06}"))).collect();
        let n = items.len();
        let parts = split_answer(9, items, QueryBody::Positions);
        assert!(parts.len() > 1, "{} parts", parts.len());
        let mut seen = 0;
        for (i, p) in parts.iter().enumerate() {
            assert_eq!(p.is_last, i + 1 == parts.len());
            let frame = Downstream::QueryResponse(p.clone()).to_frame().unwrap();
            assert!(frame.len() <= MAX_FRAME_LEN + 4, "{}", frame.len());
            if let QueryBody::Positions(v) = &p.body {
                seen += v.len();
            }
        }
        assert_eq!(seen, n);
        let empty = split_answer(9, Vec::<PnlSnapshot>::new(), QueryBody::Pnl);
        assert_eq!(
            empty,
            vec![QueryResponse {
                request_id: 9,
                is_last: true,
                status: 0,
                body: QueryBody::Pnl(vec![])
            }]
        );
        assert_eq!(error_answer(3, 5006).body, QueryBody::Empty);
    }

    #[test]
    fn k15_request_and_reply() {
        let q = Query {
            full_account: fa(),
            request_id: 42,
            kind: QueryKind::OrderPnls(9002),
        };
        let req = PositionQuery {
            session_id: 0x0102_0304_0506_0708,
            query: q.clone(),
        };
        let bytes = req.encode();
        assert_eq!(bytes[0], 0x12);
        assert_eq!(&bytes[1..9], &0x0102_0304_0506_0708u64.to_be_bytes());
        // The rest is the client's Query payload, byte for byte.
        assert_eq!(&bytes[9..], Upstream::Query(q).encode_payload().unwrap().as_slice());
        assert_eq!(PositionQuery::decode(&bytes).unwrap(), req);
        assert_eq!(req.account(), &fa());
        assert!(PositionQuery::decode(&bytes[1..]).is_err());
        assert!(PositionQuery::decode(&bytes[..bytes.len() - 1]).is_err());

        let parts = split_answer(42, vec![order(0), order(9002)], QueryBody::OrderPnls);
        let mut reply = encode_answer(&parts).unwrap();
        assert_eq!(decode_answer(&reply).unwrap(), parts);
        let two = [error_answer(42, 0), error_answer(42, 5006)];
        assert_eq!(decode_answer(&encode_answer(&two).unwrap()).unwrap(), two);
        reply.pop();
        assert!(decode_answer(&reply).is_err());
        assert!(decode_answer(&[]).is_err());
        let heartbeat = Downstream::Heartbeat(crate::wire::client::Heartbeat { ts_ms: 1 })
            .to_frame()
            .unwrap();
        assert!(decode_answer(&heartbeat).is_err());
    }

    #[test]
    fn target_and_cash_rows_round_trip() {
        let rows = vec![
            target("600519", "", true),
            target("000001", "", false),
            target("300750", "分三天建仓", true),
        ];
        round_trip(QueryResponse {
            request_id: 12,
            is_last: true,
            status: 0,
            body: QueryBody::Targets(rows.clone()),
        });
        round_trip(QueryResponse {
            request_id: 13,
            is_last: true,
            status: 5013,
            body: QueryBody::Targets(vec![rows[0].clone()]),
        });
        round_trip(QueryResponse {
            request_id: 14,
            is_last: true,
            status: 0,
            body: QueryBody::Cash(vec![cash()]),
        });
        for body in [QueryBody::Targets(vec![]), QueryBody::Cash(vec![])] {
            round_trip(QueryResponse {
                request_id: 15,
                is_last: true,
                status: 0,
                body,
            });
        }
        // A target row is 117 + S + N bytes, a cash row 99.
        for row in &rows {
            let mut out = Vec::new();
            row.encode(&mut out).unwrap();
            assert_eq!(out.len(), 117 + row.symbol.len() + row.note.len());
            assert_eq!(out.len(), row.encoded_len());
        }
        let mut out = Vec::new();
        cash().encode(&mut out).unwrap();
        assert_eq!((out.len(), cash().encoded_len()), (99, 99));
        assert!(rows[0].has_target() && !rows[1].has_target());
        // Without a target: side, source and previous side are 0 on the wire.
        let mut out = Vec::new();
        rows[1].encode(&mut out).unwrap();
        assert_eq!((out[9 + 6], out[46 + 6], out[47 + 6]), (0, 0, 0));
    }

    #[test]
    fn target_body_layout_matches_the_spec() {
        let resp = QueryResponse {
            request_id: 12,
            is_last: true,
            status: 0,
            body: QueryBody::Targets(vec![target("600519", "x", true)]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        assert_eq!(payload[4], 6, "body kind of targets");
        assert_eq!(payload[12], AMOUNT_SCALE, "amount scale");
        let row = &payload[13..];
        assert_eq!(row.len(), 117 + 6 + 1);
        assert_eq!(&row[..8], &[2, 6, b'6', b'0', b'0', b'5', b'1', b'9']);
        assert_eq!(&row[8..11], b"CNY");
        assert_eq!(&row[11..15], &20261106u32.to_be_bytes());
        assert_eq!(row[15], 1, "side buy");
        assert_eq!(&row[16..32], &(3_000_000i128 * 10i128.pow(10)).to_be_bytes());
        assert_eq!(&row[32..36], &4u32.to_be_bytes(), "rev");
        assert_eq!(row[52], 1, "source client");
        assert_eq!(row[53], 2, "previous side sell");
        assert_eq!(&row[70..74], &20261106u32.to_be_bytes(), "legs_day");
        assert_eq!(&row[74..82], &1_050i64.to_be_bytes(), "day_buy_qty");
        assert_eq!(&row[98..106], &150i64.to_be_bytes(), "day_sell_qty");
        assert_eq!(&row[106..122], &a("256800").0.to_be_bytes(), "day_sell_amt");
        assert_eq!(&row[122..], &[1, b'x'], "note");
        let resp = QueryResponse {
            request_id: 14,
            is_last: true,
            status: 0,
            body: QueryBody::Cash(vec![cash()]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        assert_eq!(payload[4], 7, "body kind of cash");
        assert_eq!(&payload[13..16], b"CNY");
        assert_eq!(
            &payload[16..32],
            &(10_000_000i128 * 10i128.pow(10)).to_be_bytes(),
            "transfers"
        );
        assert_eq!(&payload[96..112], &a("7953583.93").0.to_be_bytes(), "recallable");
        assert_eq!(payload.len(), 13 + 99);
    }

    #[test]
    fn malformed_target_rows_are_errors() {
        let resp = QueryResponse {
            request_id: 1,
            is_last: true,
            status: 0,
            body: QueryBody::Targets(vec![target("600519", "", true)]),
        };
        let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
        let decode = |p: &[u8]| Downstream::decode(MsgType::QueryResponse.as_u8(), p);
        // side, source and previous side: 13 + 15, 13 + 52, 13 + 53
        for (at, value) in [(28, 3), (65, 4), (66, 9)] {
            let mut bad = payload.clone();
            bad[at] = value;
            assert!(decode(&bad).is_err(), "byte {at} = {value}");
        }
        assert!(decode(&payload[..payload.len() - 1]).is_err());
        let mut long = payload.clone();
        long.push(0);
        assert!(matches!(decode(&long), Err(WireError::TrailingBytes(1))));
        for s in [
            TargetSource::None,
            TargetSource::Client,
            TargetSource::Manager,
            TargetSource::Rollover,
        ] {
            assert_eq!(TargetSource::from_u8(s.as_u8()), Some(s));
            assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{}\"", s.as_str()));
        }
        assert_eq!(TargetSource::from_u8(4), None);
    }

    #[test]
    fn split_answer_keeps_large_target_answers_within_the_limit() {
        let n = 3_000;
        let items: Vec<TargetSnapshot> = (0..n)
            .map(|i| target(&format!("{i:06}"), "分三天建仓", i % 2 == 0))
            .collect();
        let parts = split_answer(9, items, QueryBody::Targets);
        assert!(parts.len() > 1, "{} parts", parts.len());
        let mut seen = 0;
        for (i, p) in parts.iter().enumerate() {
            assert_eq!(p.is_last, i + 1 == parts.len());
            let frame = Downstream::QueryResponse(p.clone()).to_frame().unwrap();
            assert!(frame.len() <= MAX_FRAME_LEN + 4, "{}", frame.len());
            let QueryBody::Targets(v) = &p.body else {
                panic!("not a target answer");
            };
            seen += v.len();
        }
        assert_eq!(seen, n);
        assert_eq!(decode_answer(&encode_answer(&parts).unwrap()).unwrap(), parts);
    }

    #[test]
    fn k15_target_request_and_reply() {
        let req = PositionTarget {
            session_id: 0x0102_0304_0506_0708,
            set: sample_target_set(),
        };
        let bytes = req.encode().unwrap();
        assert_eq!(bytes[0], 0x19);
        assert_eq!(&bytes[1..9], &0x0102_0304_0506_0708u64.to_be_bytes());
        // The rest is the client's TargetSet payload, byte for byte.
        assert_eq!(
            &bytes[9..],
            Upstream::TargetSet(req.set.clone())
                .encode_payload()
                .unwrap()
                .as_slice()
        );
        assert_eq!(PositionTarget::decode(&bytes).unwrap(), req);
        assert_eq!(req.account(), &fa());
        assert!(PositionTarget::decode(&bytes[1..]).is_err());
        assert!(PositionTarget::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut long = bytes.clone();
        long.push(0);
        assert!(PositionTarget::decode(&long).is_err());
        // A position query is not a target change, and the reverse.
        let q = PositionQuery {
            session_id: 1,
            query: Query {
                full_account: fa(),
                request_id: 1,
                kind: QueryKind::Targets,
            },
        };
        assert!(PositionTarget::decode(&q.encode()).is_err());
        assert!(PositionQuery::decode(&bytes).is_err());
        // An invalid change does not encode.
        let bad = PositionTarget {
            session_id: 1,
            set: TargetSet {
                action: TargetAction::Clear,
                ..sample_target_set()
            },
        };
        assert!(bad.encode().is_err());

        // The answer: one QueryResponse with the TargetSet's request_id.
        let parts = split_answer(12, vec![target("600519", "分三天建仓", true)], QueryBody::Targets);
        assert_eq!(parts.len(), 1);
        let reply = encode_answer(&parts).unwrap();
        assert_eq!(decode_answer(&reply).unwrap(), parts);
        let conflict = [QueryResponse {
            request_id: 12,
            is_last: true,
            status: 5013,
            body: QueryBody::Targets(vec![target("600519", "", true)]),
        }];
        assert_eq!(decode_answer(&encode_answer(&conflict).unwrap()).unwrap(), conflict);
    }
}
