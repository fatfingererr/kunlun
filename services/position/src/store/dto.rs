//! Serialized forms of the engine's records, shared by the WAL and the snapshot.
//!
//! Every type is plain JSON: amounts and prices are decimal strings (prices keep their scale,
//! `"108.00"` stays `"108.00"`), accounts are their 11-character text, markets `fx` / `cna`; the
//! records of trading targets write sides as `buy` / `sell` ([`side_str`], [`opt_side_str`]).
//! Conversions back into engine types validate what JSON cannot express (non-empty ids,
//! parsable values) and report the first problem as text.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::{
    fund_id_str, Amount, Ccy, ChargeSource, Charges, DrawdownTrack, DrawdownWindow, FundId, OrderKey, PnlLevel,
    PositionKey, Qty, SymbolKey, TradeClass,
};
use kunlun_common::quote::QuoteStatus;
use serde::{Deserialize, Serialize};

use crate::engine::book::{BasisClose, ClassBook, DayBooks, DayLegs, LedgerState, OrderPnL, SymbolPosition};
use crate::engine::day::EodDayState;
use crate::engine::drawdown::{DayRange, DdStep, DrawdownNode, Extremes, NodeWindows};
use crate::engine::fifo::{FillEffect, Lot, Lots, Match};
use crate::engine::mark::{DayClose, MarkEntry, MarkState, QuoteEntry};
use crate::engine::rollup::CumFigures;
use crate::engine::round::{Leg, Round};
use crate::engine::{Fill, FillSource, OrderEvent};

/// `Price` as its decimal string, keeping the scale.
pub mod price_str {
    use kunlun_common::market::Price;
    use serde::{de, Deserialize, Deserializer, Serializer};

    /// Serialize as a decimal string.
    pub fn serialize<S: Serializer>(p: &Price, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(p)
    }

    /// Parse a decimal string.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Price, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(de::Error::custom)
    }
}

/// `Side` as `buy` or `sell`.
pub mod side_str {
    use kunlun_common::order_types::Side;
    use serde::{de, Deserialize, Deserializer, Serializer};

    /// Text form of `side`.
    pub fn text(side: Side) -> &'static str {
        match side {
            Side::Buy => "buy",
            Side::Sell => "sell",
        }
    }

    /// Side of a text form.
    pub fn parse(s: &str) -> Option<Side> {
        match s {
            "buy" => Some(Side::Buy),
            "sell" => Some(Side::Sell),
            _ => None,
        }
    }

    /// Serialize as `buy` or `sell`.
    pub fn serialize<S: Serializer>(side: &Side, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(text(*side))
    }

    /// Parse `buy` or `sell`.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Side, D::Error> {
        let s = String::deserialize(d)?;
        parse(&s).ok_or_else(|| de::Error::custom(format!("side {s:?} is not buy or sell")))
    }
}

/// `Option<Side>` as `buy`, `sell`, or `null`.
pub mod opt_side_str {
    use kunlun_common::order_types::Side;
    use serde::{de, Deserialize, Deserializer, Serializer};

    /// Serialize as `buy`, `sell`, or `null`.
    pub fn serialize<S: Serializer>(side: &Option<Side>, s: S) -> Result<S::Ok, S::Error> {
        match side {
            Some(side) => s.serialize_str(super::side_str::text(*side)),
            None => s.serialize_none(),
        }
    }

    /// Parse `buy`, `sell`, or `null` (a missing field is `None` with `#[serde(default)]`).
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Side>, D::Error> {
        match Option::<String>::deserialize(d)? {
            None => Ok(None),
            Some(s) => super::side_str::parse(&s)
                .map(Some)
                .ok_or_else(|| de::Error::custom(format!("side {s:?} is not buy or sell"))),
        }
    }
}

fn sym(market: Market, symbol: &str) -> Result<SymbolKey, String> {
    if symbol.is_empty() {
        return Err("empty symbol".into());
    }
    Ok(SymbolKey::new(market, symbol))
}

/// One fill as applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillDto {
    /// ExecID.
    pub exec_id: String,
    /// Sequence number within the market and day.
    pub exec_seq: u64,
    /// Trading day.
    pub trading_day: u32,
    /// Order ID.
    pub order_id: u64,
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub class: TradeClass,
    /// Trade currency.
    pub ccy: Ccy,
    /// Side.
    pub side: Side,
    /// Quantity.
    pub qty: Qty,
    /// Price.
    #[serde(with = "price_str")]
    pub px: Price,
    /// Notional.
    pub amount: Amount,
    /// Fee.
    pub fee: Amount,
    /// Tax.
    pub tax: Amount,
    /// Where fee and tax came from.
    pub ch_source: ChargeSource,
    /// Transaction time.
    pub transact_time_us: i64,
    /// Cumulative filled quantity of the order.
    pub cum_qty: u64,
    /// Order quantity.
    pub order_qty: u64,
    /// `live`, `fix_log`, or `seed`.
    pub source: String,
}

impl From<&Fill> for FillDto {
    fn from(f: &Fill) -> Self {
        Self {
            exec_id: f.exec_id.to_string(),
            exec_seq: f.exec_seq,
            trading_day: f.trading_day,
            order_id: f.order_id,
            account: f.key.account,
            market: f.key.sym.market,
            symbol: f.key.sym.symbol.to_string(),
            class: f.key.class,
            ccy: f.ccy,
            side: f.side,
            qty: f.qty,
            px: f.px,
            amount: f.amount,
            fee: f.ch.fee,
            tax: f.ch.tax,
            ch_source: f.ch_source,
            transact_time_us: f.transact_time_us,
            cum_qty: f.cum_qty,
            order_qty: f.order_qty,
            source: f.source.as_str().to_string(),
        }
    }
}

impl TryFrom<FillDto> for Fill {
    type Error = String;

    fn try_from(d: FillDto) -> Result<Fill, String> {
        if d.exec_id.is_empty() {
            return Err("empty ExecID".into());
        }
        let source = FillSource::parse(&d.source).ok_or_else(|| format!("unknown fill source {:?}", d.source))?;
        Ok(Fill {
            exec_id: Arc::from(d.exec_id),
            exec_seq: d.exec_seq,
            trading_day: d.trading_day,
            order_id: d.order_id,
            key: PositionKey::new(d.account, sym(d.market, &d.symbol)?, d.class),
            ccy: d.ccy,
            side: d.side,
            qty: d.qty,
            px: d.px,
            amount: d.amount,
            ch: Charges::new(d.fee, d.tax),
            ch_source: d.ch_source,
            transact_time_us: d.transact_time_us,
            cum_qty: d.cum_qty,
            order_qty: d.order_qty,
            source,
        })
    }
}

/// One open lot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotDto {
    /// ExecID of the opening fill.
    pub open_exec_id: String,
    /// Trading day of the opening order.
    pub open_order_day: u32,
    /// Opening order.
    pub open_order_id: u64,
    /// Trading day the lot was opened.
    pub open_day: u32,
    /// Signed remaining quantity.
    pub qty: Qty,
    /// Opening price.
    #[serde(with = "price_str")]
    pub px: Price,
    /// Unreleased opening fee.
    pub fee: Amount,
    /// Unreleased opening tax.
    pub tax: Amount,
}

impl From<&Lot> for LotDto {
    fn from(l: &Lot) -> Self {
        Self {
            open_exec_id: l.open_exec_id.to_string(),
            open_order_day: l.open_order.trading_day,
            open_order_id: l.open_order.order_id,
            open_day: l.open_day,
            qty: l.qty,
            px: l.px,
            fee: l.ch.fee,
            tax: l.ch.tax,
        }
    }
}

impl From<LotDto> for Lot {
    fn from(d: LotDto) -> Self {
        Lot {
            open_exec_id: Arc::from(d.open_exec_id),
            open_order: OrderKey::new(d.open_order_day, d.open_order_id),
            open_day: d.open_day,
            qty: d.qty,
            px: d.px,
            ch: Charges::new(d.fee, d.tax),
        }
    }
}

/// One fill closing (part of) one lot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchDto {
    /// ExecID of the opening fill.
    pub open_exec_id: String,
    /// Opening order.
    pub open_order_id: u64,
    /// Trading day of the opening order.
    pub open_order_day: u32,
    /// Trading day the lot was opened.
    pub open_day: u32,
    /// Quantity closed.
    pub qty: Qty,
    /// Opening price.
    #[serde(with = "price_str")]
    pub open_px: Price,
    /// Closing price.
    #[serde(with = "price_str")]
    pub close_px: Price,
    /// Opening fee released.
    pub open_fee: Amount,
    /// Opening tax released.
    pub open_tax: Amount,
    /// Closing fee assigned.
    pub close_fee: Amount,
    /// Closing tax assigned.
    pub close_tax: Amount,
    /// Signed cost released.
    pub cost: Amount,
    /// Realized PnL, net of fee and tax.
    pub realized: Amount,
}

impl From<&Match> for MatchDto {
    fn from(m: &Match) -> Self {
        Self {
            open_exec_id: m.open_exec_id.to_string(),
            open_order_id: m.open_order.order_id,
            open_order_day: m.open_order.trading_day,
            open_day: m.open_day,
            qty: m.qty,
            open_px: m.open_px,
            close_px: m.close_px,
            open_fee: m.open_ch.fee,
            open_tax: m.open_ch.tax,
            close_fee: m.close_ch.fee,
            close_tax: m.close_ch.tax,
            cost: m.cost,
            realized: m.realized,
        }
    }
}

/// FIFO effect of one fill.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectDto {
    /// Realized PnL of the fill.
    pub realized: Amount,
    /// Lots closed, oldest first.
    pub matches: Vec<MatchDto>,
    /// Lot opened.
    pub opened: Option<LotDto>,
    /// Charges on the closing quantity.
    pub close_ch: Charges,
    /// Charges on the opening quantity.
    pub open_ch: Charges,
}

impl From<&FillEffect> for EffectDto {
    fn from(e: &FillEffect) -> Self {
        Self {
            realized: e.realized,
            matches: e.matches.iter().map(MatchDto::from).collect(),
            opened: e.opened.as_ref().map(LotDto::from),
            close_ch: e.close_ch,
            open_ch: e.open_ch,
        }
    }
}

/// An order status change without a fill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderEventDto {
    /// Trading day of the order.
    pub trading_day: u32,
    /// Order ID.
    pub order_id: u64,
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub class: TradeClass,
    /// Side.
    pub side: Side,
    /// Status after the event.
    pub status: OrdStatus,
    /// Order quantity.
    pub order_qty: u64,
    /// Cumulative filled quantity.
    pub cum_qty: u64,
    /// Limit price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub px: Option<String>,
}

impl From<&OrderEvent> for OrderEventDto {
    fn from(e: &OrderEvent) -> Self {
        Self {
            trading_day: e.key.trading_day,
            order_id: e.key.order_id,
            account: e.pos.account,
            market: e.pos.sym.market,
            symbol: e.pos.sym.symbol.to_string(),
            class: e.pos.class,
            side: e.side,
            status: e.status,
            order_qty: e.order_qty,
            cum_qty: e.cum_qty,
            px: e.px.map(|p| p.to_string()),
        }
    }
}

fn opt_price(p: Option<String>) -> Result<Option<Price>, String> {
    p.map(|s| s.parse::<Price>().map_err(|e| format!("price {s:?}: {e}")))
        .transpose()
}

impl TryFrom<OrderEventDto> for OrderEvent {
    type Error = String;

    fn try_from(d: OrderEventDto) -> Result<OrderEvent, String> {
        Ok(OrderEvent {
            key: OrderKey::new(d.trading_day, d.order_id),
            pos: PositionKey::new(d.account, sym(d.market, &d.symbol)?, d.class),
            side: d.side,
            status: d.status,
            order_qty: d.order_qty,
            cum_qty: d.cum_qty,
            px: opt_price(d.px)?,
        })
    }
}

/// One order of a trading day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderDto {
    /// Trading day.
    pub trading_day: u32,
    /// Order ID.
    pub order_id: u64,
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub class: TradeClass,
    /// Side.
    pub side: Side,
    /// Latest status.
    pub status: OrdStatus,
    /// Order quantity.
    pub order_qty: u64,
    /// Cumulative filled quantity reported.
    pub cum_qty: u64,
    /// Quantity filled.
    pub fill_qty: Qty,
    /// Notional filled.
    pub fill_amt: Amount,
    /// Fee.
    pub fee: Amount,
    /// Tax.
    pub tax: Amount,
    /// Realized PnL.
    pub realized: Amount,
    /// Open quantity of the lots it opened.
    pub open_qty: Qty,
    /// Cost of those lots.
    pub open_cost: Amount,
    /// Fills applied.
    pub fills: u32,
    /// Limit price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub px: Option<String>,
}

impl From<&OrderPnL> for OrderDto {
    fn from(o: &OrderPnL) -> Self {
        Self {
            trading_day: o.key.trading_day,
            order_id: o.key.order_id,
            account: o.pos.account,
            market: o.pos.sym.market,
            symbol: o.pos.sym.symbol.to_string(),
            class: o.pos.class,
            side: o.side,
            status: o.status,
            order_qty: o.order_qty,
            cum_qty: o.cum_qty,
            fill_qty: o.fill_qty,
            fill_amt: o.fill_amt,
            fee: o.fee,
            tax: o.tax,
            realized: o.realized,
            open_qty: o.open_qty,
            open_cost: o.open_cost,
            fills: o.fills,
            px: o.px.map(|p| p.to_string()),
        }
    }
}

impl TryFrom<OrderDto> for OrderPnL {
    type Error = String;

    fn try_from(d: OrderDto) -> Result<OrderPnL, String> {
        Ok(OrderPnL {
            key: OrderKey::new(d.trading_day, d.order_id),
            pos: PositionKey::new(d.account, sym(d.market, &d.symbol)?, d.class),
            side: d.side,
            status: d.status,
            order_qty: d.order_qty,
            cum_qty: d.cum_qty,
            fill_qty: d.fill_qty,
            fill_amt: d.fill_amt,
            fee: d.fee,
            tax: d.tax,
            realized: d.realized,
            open_qty: d.open_qty,
            open_cost: d.open_cost,
            fills: d.fills,
            px: opt_price(d.px)?,
        })
    }
}

/// Closes of a round ([`Leg`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegDto {
    /// Quantity closed.
    pub qty: Qty,
    /// Notional of the closes.
    pub amt: Amount,
    /// Fee of the closes.
    pub fee: Amount,
    /// Tax of the closes.
    pub tax: Amount,
}

impl From<&Leg> for LegDto {
    fn from(l: &Leg) -> Self {
        Self {
            qty: l.qty,
            amt: l.amt,
            fee: l.fee,
            tax: l.tax,
        }
    }
}

impl From<LegDto> for Leg {
    fn from(d: LegDto) -> Self {
        Leg {
            qty: d.qty,
            amt: d.amt,
            fee: d.fee,
            tax: d.tax,
        }
    }
}

/// The round that ended on the book's day: its side and closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedRoundDto {
    /// `1` long, `-1` short.
    pub side: i8,
    /// Closes of the round.
    pub lc: LegDto,
}

/// The round of a position track ([`Round`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundDto {
    /// Trading day the running round started; 0 for a position held before tracking started.
    pub since_day: u32,
    /// `1` long, `-1` short, `0` while no round runs.
    pub side: i8,
    /// Closes of the running round.
    pub lc: LegDto,
    /// The round that ended on the book's day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_today: Option<EndedRoundDto>,
}

impl From<&Round> for RoundDto {
    fn from(r: &Round) -> Self {
        Self {
            since_day: r.since_day,
            side: r.side,
            lc: LegDto::from(&r.lc),
            ended_today: r.ended_today.map(|(side, lc)| EndedRoundDto {
                side,
                lc: LegDto::from(&lc),
            }),
        }
    }
}

impl TryFrom<RoundDto> for Round {
    type Error = String;

    fn try_from(d: RoundDto) -> Result<Round, String> {
        let side = |s: i8| {
            if (-1..=1).contains(&s) {
                Ok(s)
            } else {
                Err(format!("round side {s} is not -1, 0, or 1"))
            }
        };
        let ended_today = match d.ended_today {
            Some(e) if e.side == 0 => return Err("an ended round has side 0".into()),
            Some(e) => Some((side(e.side)?, Leg::from(e.lc))),
            None => None,
        };
        Ok(Round {
            since_day: d.since_day,
            side: side(d.side)?,
            lc: Leg::from(d.lc),
            ended_today,
        })
    }
}

/// Lots taken out of a book at a basis price on its day ([`BasisClose`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasisCloseDto {
    /// Identity of the close (the closing ExecID of its matches).
    pub close_id: String,
    /// Price per share the lots left at.
    #[serde(with = "price_str")]
    pub px: Price,
    /// The lots taken, oldest first, at their own cost.
    pub lots: Vec<LotDto>,
}

impl From<&BasisClose> for BasisCloseDto {
    fn from(c: &BasisClose) -> Self {
        Self {
            close_id: c.close_id.to_string(),
            px: c.px,
            lots: c.lots.iter().map(LotDto::from).collect(),
        }
    }
}

impl TryFrom<BasisCloseDto> for BasisClose {
    type Error = String;

    fn try_from(d: BasisCloseDto) -> Result<BasisClose, String> {
        if d.close_id.is_empty() {
            return Err("a close at a basis without an identity".into());
        }
        Ok(BasisClose {
            close_id: Arc::from(d.close_id),
            px: d.px,
            lots: d.lots.into_iter().map(Lot::from).collect(),
        })
    }
}

/// The round of a book read without one: a position held before tracking started for a
/// position that is not flat ([`Round::of_position`]).
fn round_of(dto: Option<RoundDto>, qty: Qty) -> Result<Round, String> {
    dto.map_or_else(|| Ok(Round::of_position(qty)), Round::try_from)
}

/// One change of a track's drawdown during its day ([`DdStep`]): `{"open": "1429.1"}` or
/// `{"end": "1429.1"}`, with the P&L to date of the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DdStepDto {
    /// The position left zero.
    Open(Amount),
    /// The position came back to zero.
    End(Amount),
}

impl From<&DdStep> for DdStepDto {
    fn from(s: &DdStep) -> Self {
        match *s {
            DdStep::Open(a) => DdStepDto::Open(a),
            DdStep::End(a) => DdStepDto::End(a),
        }
    }
}

impl From<DdStepDto> for DdStep {
    fn from(d: DdStepDto) -> Self {
        match d {
            DdStepDto::Open(a) => DdStep::Open(a),
            DdStepDto::End(a) => DdStep::End(a),
        }
    }
}

/// The drawdown window of one account, fund, or the total in one market and currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDrawdownDto {
    /// `total`, `fund`, or `account`.
    pub level: PnlLevel,
    /// The fund code of a fund, the account of an account; absent for the total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Market.
    pub market: Market,
    /// Currency.
    pub ccy: Ccy,
    /// The window.
    pub window: DrawdownWindow,
}

pub(crate) fn node_dds(w: &NodeWindows) -> Vec<NodeDrawdownDto> {
    w.iter()
        .map(|((node, market, ccy), window)| {
            let key = match node {
                DrawdownNode::Total => None,
                DrawdownNode::Fund(f) => Some(fund_id_str(f).to_string()),
                DrawdownNode::Account(a) => Some(a.to_string()),
            };
            NodeDrawdownDto {
                level: node.level(),
                key,
                market: *market,
                ccy: *ccy,
                window: *window,
            }
        })
        .collect()
}

/// The fund of a fund code: four ASCII letters or digits.
fn fund_code(k: &str) -> Option<FundId> {
    let b: FundId = k.as_bytes().try_into().ok()?;
    b.iter().all(u8::is_ascii_alphanumeric).then_some(b)
}

pub(crate) fn node_windows(v: Vec<NodeDrawdownDto>) -> Result<NodeWindows, String> {
    v.into_iter()
        .map(|d| {
            let node = match (d.level, d.key.as_deref()) {
                (PnlLevel::Total, None) => DrawdownNode::Total,
                (PnlLevel::Fund, Some(k)) => {
                    DrawdownNode::Fund(fund_code(k).ok_or_else(|| format!("drawdown of fund {k:?}: not a fund code"))?)
                }
                (PnlLevel::Account, Some(k)) => {
                    DrawdownNode::Account(k.parse().map_err(|e| format!("drawdown of account {k:?}: {e}"))?)
                }
                (level, key) => {
                    return Err(format!("drawdown of a {} node with key {key:?}", level.as_str()));
                }
            };
            Ok(((node, d.market, d.ccy), d.window))
        })
        .collect()
}

/// One position track with its lots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookDto {
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade currency.
    pub ccy: Ccy,
    /// Trade class.
    pub class: TradeClass,
    /// Trading day of the day figures.
    pub day: u32,
    /// Lots, oldest first.
    pub lots: Vec<LotDto>,
    /// Opening position.
    pub q_open: Qty,
    /// Opening cost.
    pub cost_open: Amount,
    /// Carry row position.
    pub carry_qty: Qty,
    /// Carry row cost.
    pub carry_cost: Amount,
    /// Quantity bought on the day.
    pub buy_qty: Qty,
    /// Notional bought on the day.
    pub buy_amt: Amount,
    /// Quantity sold on the day.
    pub sell_qty: Qty,
    /// Notional sold on the day.
    pub sell_amt: Amount,
    /// Realized PnL of the day.
    pub realized: Amount,
    /// Fee of the day.
    pub fee: Amount,
    /// Tax of the day.
    pub tax: Amount,
    /// Realized PnL of earlier days.
    pub cum_realized: Amount,
    /// Fee of earlier days.
    pub cum_fee: Amount,
    /// Tax of earlier days.
    pub cum_tax: Amount,
    /// FIFO recomputations of the day.
    pub fifo_rev: u32,
    /// Highest ExecID sequence applied on the day.
    pub last_exec_seq: u64,
    /// Fills applied on the day.
    pub fills: u32,
    /// Lots the day started with; absent in states written before they were kept, which then
    /// cannot rebuild a day that already had fills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_lots: Option<Vec<LotDto>>,
    /// Fills of the day in ExecID order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub day_fills: Vec<FillDto>,
    /// Round of the position; absent: derived from the position ([`Round::of_position`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<RoundDto>,
    /// Round at the start of the day; absent: derived from the opening position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_open: Option<RoundDto>,
    /// Lots taken out at a basis price on the day, in the order they left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub basis_closes: Vec<BasisCloseDto>,
    /// Drawdown: the window of the running round and the round that ended on the day; absent:
    /// none (a held position starts its window at its next close).
    #[serde(default, skip_serializing_if = "DrawdownTrack::is_empty")]
    pub dd: DrawdownTrack,
    /// Drawdown at the start of the day; absent: none.
    #[serde(default, skip_serializing_if = "DrawdownTrack::is_empty")]
    pub dd_open: DrawdownTrack,
    /// Steps that made the drawdown at the start of the day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dd_start: Vec<DdStepDto>,
    /// Steps of the day after its start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dd_steps: Vec<DdStepDto>,
}

fn lots_of(v: Vec<LotDto>) -> Lots {
    let mut lots = Lots::new();
    for l in v {
        lots.push_back(Lot::from(l));
    }
    lots
}

impl BookDto {
    fn new(p: &SymbolPosition, class: TradeClass, b: &ClassBook) -> Self {
        Self {
            account: p.account,
            market: p.sym.market,
            symbol: p.sym.symbol.to_string(),
            ccy: p.ccy,
            class,
            day: b.day,
            lots: b.lots.iter().map(LotDto::from).collect(),
            q_open: b.q_open,
            cost_open: b.cost_open,
            carry_qty: b.carry_qty,
            carry_cost: b.carry_cost,
            buy_qty: b.legs.buy_qty,
            buy_amt: b.legs.buy_amt,
            sell_qty: b.legs.sell_qty,
            sell_amt: b.legs.sell_amt,
            realized: b.realized,
            fee: b.fee,
            tax: b.tax,
            cum_realized: b.cum.realized,
            cum_fee: b.cum.fee,
            cum_tax: b.cum.tax,
            fifo_rev: b.fifo_rev,
            last_exec_seq: b.last_exec_seq,
            fills: b.fills,
            open_lots: Some(b.open_lots.iter().map(LotDto::from).collect()),
            day_fills: b.day_fills.iter().map(FillDto::from).collect(),
            round: Some(RoundDto::from(&b.round)),
            round_open: Some(RoundDto::from(&b.round_open)),
            basis_closes: b.basis_closes.iter().map(BasisCloseDto::from).collect(),
            dd: b.dd,
            dd_open: b.dd_open,
            dd_start: b.dd_start.iter().map(DdStepDto::from).collect(),
            dd_steps: b.dd_steps.iter().map(DdStepDto::from).collect(),
        }
    }

    fn book(self) -> Result<ClassBook, String> {
        let lots = lots_of(self.lots);
        let round = round_of(self.round, lots.qty())?;
        let round_open = round_of(self.round_open, self.q_open)?;
        let open_lots = match self.open_lots {
            Some(v) => lots_of(v),
            // Without fills on the day the current lots are the opening lots.
            None if self.fills == 0 => lots.clone(),
            None => Lots::new(),
        };
        let day_fills = self
            .day_fills
            .into_iter()
            .map(Fill::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        let basis_closes = self
            .basis_closes
            .into_iter()
            .map(BasisClose::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ClassBook {
            day: self.day,
            lots,
            q_open: self.q_open,
            cost_open: self.cost_open,
            carry_qty: self.carry_qty,
            carry_cost: self.carry_cost,
            legs: DayLegs {
                buy_qty: self.buy_qty,
                buy_amt: self.buy_amt,
                sell_qty: self.sell_qty,
                sell_amt: self.sell_amt,
            },
            realized: self.realized,
            fee: self.fee,
            tax: self.tax,
            cum: CumFigures {
                realized: self.cum_realized,
                fee: self.cum_fee,
                tax: self.cum_tax,
            },
            fifo_rev: self.fifo_rev,
            last_exec_seq: self.last_exec_seq,
            fills: self.fills,
            open_lots,
            day_fills,
            round,
            round_open,
            basis_closes,
            dd: self.dd,
            dd_open: self.dd_open,
            dd_start: self.dd_start.into_iter().map(DdStep::from).collect(),
            dd_steps: self.dd_steps.into_iter().map(DdStep::from).collect(),
        })
    }
}

/// An ExecID kept for duplicate detection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecSeenDto {
    /// ExecID.
    pub exec_id: String,
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: u32,
}

/// Trading day of one market.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketDayDto {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: u32,
}

/// Trading days of one market whose ExecIDs are kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenDaysDto {
    /// Market.
    pub market: Market,
    /// Trading days.
    pub days: Vec<u32>,
}

/// The books and orders of one market at the end of a kept day ([`DayBooks`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayBooksDto {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: u32,
    /// Position tracks at the end of the day.
    pub books: Vec<BookDto>,
    /// Orders of the day.
    pub orders: Vec<OrderDto>,
    /// Closes of the day; absent: unknown (the day's close is never taken again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closes: Option<Vec<SymPriceDto>>,
    /// Price ranges of the day; absent: none (the day's closes take no adverse point).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extremes: Option<Vec<RangeDto>>,
    /// Drawdown windows of the accounts, funds, and total before the day's close.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_dd: Vec<NodeDrawdownDto>,
}

fn books_of<'a>(positions: impl Iterator<Item = &'a SymbolPosition>) -> Vec<BookDto> {
    positions
        .flat_map(|p| p.classes.iter().map(move |(c, b)| BookDto::new(p, *c, b)))
        .collect()
}

fn positions_of(books: Vec<BookDto>) -> Result<Vec<SymbolPosition>, String> {
    let mut positions: BTreeMap<(FullAccount, SymbolKey), SymbolPosition> = BTreeMap::new();
    for b in books {
        let key = sym(b.market, &b.symbol)?;
        let (account, ccy, class) = (b.account, b.ccy, b.class);
        let p = positions
            .entry((account, key.clone()))
            .or_insert_with(|| SymbolPosition {
                account,
                sym: key,
                ccy,
                classes: BTreeMap::new(),
            });
        if p.ccy != ccy {
            return Err(format!("{account} {}: books in {} and {ccy}", p.sym, p.ccy));
        }
        p.classes.insert(class, b.book()?);
    }
    Ok(positions.into_values().collect())
}

impl From<&DayBooks> for DayBooksDto {
    fn from(h: &DayBooks) -> Self {
        Self {
            market: h.market,
            day: h.day,
            books: books_of(h.positions.values()),
            orders: h.orders.values().map(OrderDto::from).collect(),
            closes: h.closes.as_ref().map(prices_of),
            extremes: h.extremes.as_ref().map(ranges_of),
            node_dd: node_dds(&h.node_dd),
        }
    }
}

impl TryFrom<DayBooksDto> for DayBooks {
    type Error = String;

    fn try_from(d: DayBooksDto) -> Result<DayBooks, String> {
        let positions = positions_of(d.books)?
            .into_iter()
            .map(|p| ((p.account, p.sym.clone()), p))
            .collect();
        let orders = d
            .orders
            .into_iter()
            .map(|o| OrderPnL::try_from(o).map(|o| (o.key, o)))
            .collect::<Result<_, _>>()?;
        let closes = d.closes.map(|c| price_map(d.market, c)).transpose()?;
        let extremes = d.extremes.map(|e| extremes_map(d.market, e)).transpose()?;
        Ok(DayBooks {
            market: d.market,
            day: d.day,
            positions,
            orders,
            closes,
            extremes,
            node_dd: node_windows(d.node_dd)?,
        })
    }
}

/// A [`LedgerState`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerDto {
    /// Current day of each market.
    pub days: Vec<MarketDayDto>,
    /// Position tracks.
    pub books: Vec<BookDto>,
    /// Orders of the current days.
    pub orders: Vec<OrderDto>,
    /// ExecIDs kept.
    pub exec_seen: Vec<ExecSeenDto>,
    /// Days of the kept ExecIDs.
    pub seen_days: Vec<SeenDaysDto>,
    /// Ended days kept for late fills.
    #[serde(default)]
    pub history: Vec<DayBooksDto>,
    /// Drawdown windows of the accounts, funds, and total; absent: none (every node starts its
    /// window at its next close).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_dd: Vec<NodeDrawdownDto>,
}

impl From<&LedgerState> for LedgerDto {
    fn from(s: &LedgerState) -> Self {
        Self {
            days: s
                .days
                .iter()
                .map(|(m, d)| MarketDayDto { market: *m, day: *d })
                .collect(),
            books: books_of(s.positions.iter()),
            orders: s.orders.iter().map(OrderDto::from).collect(),
            exec_seen: s
                .exec_seen
                .iter()
                .map(|(id, m, d)| ExecSeenDto {
                    exec_id: id.to_string(),
                    market: *m,
                    day: *d,
                })
                .collect(),
            seen_days: s
                .seen_days
                .iter()
                .map(|(m, days)| SeenDaysDto {
                    market: *m,
                    days: days.iter().copied().collect(),
                })
                .collect(),
            history: s.history.iter().map(DayBooksDto::from).collect(),
            node_dd: node_dds(&s.node_dd),
        }
    }
}

impl TryFrom<LedgerDto> for LedgerState {
    type Error = String;

    fn try_from(d: LedgerDto) -> Result<LedgerState, String> {
        let positions = positions_of(d.books)?;
        let orders = d
            .orders
            .into_iter()
            .map(OrderPnL::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        let history = d
            .history
            .into_iter()
            .map(DayBooks::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        let mut seen_days: BTreeMap<Market, BTreeSet<u32>> = BTreeMap::new();
        for s in d.seen_days {
            seen_days.entry(s.market).or_default().extend(s.days);
        }
        Ok(LedgerState {
            positions,
            orders,
            days: d.days.into_iter().map(|x| (x.market, x.day)).collect(),
            exec_seen: d
                .exec_seen
                .into_iter()
                .map(|x| (Arc::from(x.exec_id), x.market, x.day))
                .collect(),
            seen_days,
            history,
            node_dd: node_windows(d.node_dd)?,
        })
    }
}

/// A price of one symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymPriceDto {
    /// Symbol.
    pub symbol: String,
    /// Price.
    #[serde(with = "price_str")]
    pub px: Price,
}

pub(crate) fn prices_of(m: &BTreeMap<SymbolKey, Price>) -> Vec<SymPriceDto> {
    m.iter()
        .map(|(s, px)| SymPriceDto {
            symbol: s.symbol.to_string(),
            px: *px,
        })
        .collect()
}

pub(crate) fn price_map(market: Market, v: Vec<SymPriceDto>) -> Result<BTreeMap<SymbolKey, Price>, String> {
    v.into_iter().map(|p| Ok((sym(market, &p.symbol)?, p.px))).collect()
}

/// The price range of one symbol over one trading day ([`DayRange`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeDto {
    /// Symbol.
    pub symbol: String,
    /// Lowest price.
    #[serde(with = "price_str")]
    pub low: Price,
    /// Highest price.
    #[serde(with = "price_str")]
    pub high: Price,
}

pub(crate) fn ranges_of(e: &Extremes) -> Vec<RangeDto> {
    e.iter()
        .map(|(s, r)| RangeDto {
            symbol: s.symbol.to_string(),
            low: r.low,
            high: r.high,
        })
        .collect()
}

/// The ranges of `market` from their serialized form; a low not above zero or above its high is
/// an error.
pub(crate) fn extremes_map(market: Market, v: Vec<RangeDto>) -> Result<Extremes, String> {
    v.into_iter()
        .map(|r| {
            let range = DayRange::new(r.low, r.high)
                .ok_or_else(|| format!("range {}..{} of {} is not a price range", r.low, r.high, r.symbol))?;
            Ok((sym(market, &r.symbol)?, range))
        })
        .collect()
}

/// End-of-day marks and revision of one kept day ([`EodDayState`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EodDayDto {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: u32,
    /// Closes.
    pub closes: Vec<SymPriceDto>,
    /// Previous closes the day was measured against.
    pub prev_closes: Vec<SymPriceDto>,
    /// Symbols whose close was a manual mark.
    pub manual: Vec<String>,
    /// Newest end-of-day revision written.
    pub revision: u32,
}

impl EodDayDto {
    /// The form of `state` of `market` and `day`.
    pub fn new(market: Market, day: u32, state: &EodDayState) -> Self {
        Self {
            market,
            day,
            closes: prices_of(&state.closes),
            prev_closes: prices_of(&state.prev_closes),
            manual: state.manual.iter().map(|s| s.symbol.to_string()).collect(),
            revision: state.revision,
        }
    }

    /// The state, with its market and day.
    pub fn state(self) -> Result<((Market, u32), EodDayState), String> {
        let market = self.market;
        let manual = self.manual.iter().map(|s| sym(market, s)).collect::<Result<_, _>>()?;
        Ok((
            (market, self.day),
            EodDayState {
                closes: price_map(market, self.closes)?,
                prev_closes: price_map(market, self.prev_closes)?,
                manual,
                revision: self.revision,
            },
        ))
    }
}

/// Time stamp of the last mark record sent for one symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkStampDto {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Stamp (microseconds).
    pub ts_us: i64,
}

/// Serialized form of the mark stamps.
pub fn mark_stamps(m: &BTreeMap<SymbolKey, i64>) -> Vec<MarkStampDto> {
    m.iter()
        .map(|(k, ts)| MarkStampDto {
            market: k.market,
            symbol: k.symbol.to_string(),
            ts_us: *ts,
        })
        .collect()
}

/// Mark stamps from their serialized form.
pub fn mark_stamp_map(v: Vec<MarkStampDto>) -> Result<BTreeMap<SymbolKey, i64>, String> {
    v.into_iter()
        .map(|s| Ok((sym(s.market, &s.symbol)?, s.ts_us)))
        .collect()
}

/// One mark price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkEntryDto {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Price.
    #[serde(with = "price_str")]
    pub px: Price,
    /// Observation time.
    pub ts_us: i64,
}

/// Serialized form of a mark map.
pub fn mark_entries(m: &BTreeMap<SymbolKey, MarkEntry>) -> Vec<MarkEntryDto> {
    m.iter()
        .map(|(k, e)| MarkEntryDto {
            market: k.market,
            symbol: k.symbol.to_string(),
            px: e.price,
            ts_us: e.ts_us,
        })
        .collect()
}

/// Map of mark entries from their serialized form.
pub fn mark_map(v: Vec<MarkEntryDto>) -> Result<BTreeMap<SymbolKey, MarkEntry>, String> {
    v.into_iter()
        .map(|e| Ok((sym(e.market, &e.symbol)?, MarkEntry::new(e.px, e.ts_us))))
        .collect()
}

/// One quote price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteEntryDto {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Mark price of the quote.
    #[serde(with = "price_str")]
    pub px: Price,
    /// Time of the quote at its source.
    pub ts_us: i64,
    /// Engine time the quote was last received (0 when not recorded: stale at once).
    #[serde(default)]
    pub received_us: i64,
    /// Status the source reported.
    #[serde(default)]
    pub status: QuoteStatus,
    /// Time until which the source vouches for the price (absent: no deadline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_until_us: Option<i64>,
}

/// One official close reported by a quote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayCloseDto {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trading day of the close.
    pub day: u32,
    /// Close.
    #[serde(with = "price_str")]
    pub px: Price,
    /// Time of the quote at its source.
    pub ts_us: i64,
}

/// The high and low of one bar of a symbol's trading day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarDto {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trading day of the bar.
    pub day: u32,
    /// End of the bar (microseconds since the Unix epoch).
    pub end_us: i64,
    /// Highest price of the bar.
    #[serde(with = "price_str")]
    pub high: Price,
    /// Lowest price of the bar.
    #[serde(with = "price_str")]
    pub low: Price,
}

/// A [`MarkState`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarksDto {
    /// Manual overrides.
    pub manual: Vec<MarkEntryDto>,
    /// Quote prices.
    pub quote: Vec<QuoteEntryDto>,
    /// Last trade prices.
    pub last_trade: Vec<MarkEntryDto>,
    /// Previous closes.
    pub prev_close: Vec<MarkEntryDto>,
    /// Opening-lot prices.
    pub seed: Vec<MarkEntryDto>,
    /// Previous closes reported by quotes.
    #[serde(default)]
    pub quote_prev_close: Vec<MarkEntryDto>,
    /// Official closes reported by quotes.
    #[serde(default)]
    pub quote_close: Vec<DayCloseDto>,
    /// Bars of the symbols' trading days: their price ranges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bars: Vec<BarDto>,
}

impl From<&MarkState> for MarksDto {
    fn from(s: &MarkState) -> Self {
        Self {
            manual: mark_entries(&s.manual),
            quote: s
                .quote
                .iter()
                .map(|(k, e)| QuoteEntryDto {
                    market: k.market,
                    symbol: k.symbol.to_string(),
                    px: e.price,
                    ts_us: e.ts_us,
                    received_us: e.received_us,
                    status: e.status,
                    fresh_until_us: e.fresh_until_us,
                })
                .collect(),
            last_trade: mark_entries(&s.last_trade),
            prev_close: mark_entries(&s.prev_close),
            seed: mark_entries(&s.seed),
            quote_prev_close: mark_entries(&s.quote_prev_close),
            quote_close: s
                .quote_close
                .iter()
                .map(|(k, c)| DayCloseDto {
                    market: k.market,
                    symbol: k.symbol.to_string(),
                    day: c.day,
                    px: c.price,
                    ts_us: c.ts_us,
                })
                .collect(),
            bars: s
                .bars
                .iter()
                .flat_map(|((k, day), bars)| {
                    bars.iter().map(move |(end_us, r)| BarDto {
                        market: k.market,
                        symbol: k.symbol.to_string(),
                        day: *day,
                        end_us: *end_us,
                        high: r.high,
                        low: r.low,
                    })
                })
                .collect(),
        }
    }
}

impl TryFrom<MarksDto> for MarkState {
    type Error = String;

    fn try_from(d: MarksDto) -> Result<MarkState, String> {
        let mut bars: BTreeMap<(SymbolKey, u32), BTreeMap<i64, DayRange>> = BTreeMap::new();
        for b in d.bars {
            let range = DayRange::new(b.low, b.high)
                .ok_or_else(|| format!("bar {}..{} of {} is not a price range", b.low, b.high, b.symbol))?;
            bars.entry((sym(b.market, &b.symbol)?, b.day))
                .or_default()
                .insert(b.end_us, range);
        }
        Ok(MarkState {
            manual: mark_map(d.manual)?,
            quote: d
                .quote
                .into_iter()
                .map(|e| {
                    let entry = QuoteEntry {
                        price: e.px,
                        ts_us: e.ts_us,
                        received_us: e.received_us,
                        status: e.status,
                        fresh_until_us: e.fresh_until_us,
                    };
                    Ok((sym(e.market, &e.symbol)?, entry))
                })
                .collect::<Result<_, String>>()?,
            last_trade: mark_map(d.last_trade)?,
            prev_close: mark_map(d.prev_close)?,
            seed: mark_map(d.seed)?,
            quote_prev_close: mark_map(d.quote_prev_close)?,
            quote_close: d
                .quote_close
                .into_iter()
                .map(|c| {
                    Ok((
                        sym(c.market, &c.symbol)?,
                        DayClose {
                            day: c.day,
                            price: c.px,
                            ts_us: c.ts_us,
                        },
                    ))
                })
                .collect::<Result<_, String>>()?,
            bars,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::engine::book::{Ledger, LedgerSettings};
    use crate::engine::drawdown::Closes;

    fn fill(seq: u64, order: u64, side: Side, qty: Qty, px: &str, fee: &str) -> Fill {
        let px: Price = px.parse().unwrap();
        Fill {
            exec_id: Arc::from(format!("A20261030{seq:010}")),
            exec_seq: seq,
            trading_day: 20261030,
            order_id: order,
            key: PositionKey::new(
                "A0010000001".parse().unwrap(),
                SymbolKey::new(Market::CnA, "600519"),
                TradeClass::Cash,
            ),
            ccy: Ccy::CNY,
            side,
            qty,
            amount: Amount::of(&px, qty).unwrap(),
            px,
            ch: Charges::new(fee.parse().unwrap(), Amount::ZERO),
            ch_source: ChargeSource::Config,
            transact_time_us: 1,
            cum_qty: qty as u64,
            order_qty: qty as u64,
            source: FillSource::Live,
        }
    }

    #[test]
    fn fill_round_trips_as_json_with_decimal_strings() {
        let f = fill(7, 9001, Side::Buy, 2000, "100.00", "200.00");
        let json = serde_json::to_value(FillDto::from(&f)).unwrap();
        assert_eq!(json["px"], "100.00");
        assert_eq!(json["amount"], "200000");
        assert_eq!(json["fee"], "200");
        assert_eq!(json["account"], "A0010000001");
        assert_eq!(json["market"], "cna");
        assert_eq!(json["source"], "live");
        let back: FillDto = serde_json::from_value(json).unwrap();
        assert_eq!(Fill::try_from(back).unwrap(), f);
        let mut bad = FillDto::from(&f);
        bad.source = "elsewhere".into();
        assert!(Fill::try_from(bad).is_err());
        let mut bad = FillDto::from(&f);
        bad.symbol.clear();
        assert!(Fill::try_from(bad).is_err());
    }

    #[test]
    fn ledger_state_round_trips() {
        let mut l = Ledger::new(LedgerSettings::default());
        l.apply_fill(&fill(1, 1, Side::Buy, 2000, "100.00", "200")).unwrap();
        l.apply_fill(&fill(2, 2, Side::Buy, 1000, "106.00", "106")).unwrap();
        let effect = match l.apply_fill(&fill(3, 3, Side::Sell, 1000, "110.00", "110")).unwrap() {
            crate::engine::book::Applied::Fill(e) => *e,
            other => panic!("{other:?}"),
        };
        let e = EffectDto::from(&effect);
        assert_eq!(e.realized, Amount::from_units(9790));
        assert_eq!(e.matches.len(), 1);
        let state = l.state();
        let json = serde_json::to_string(&LedgerDto::from(&state)).unwrap();
        let back: LedgerDto = serde_json::from_str(&json).unwrap();
        assert_eq!(LedgerState::try_from(back).unwrap(), state);
    }

    /// A ledger with a running round with closes, a round that ended on the kept day, and a
    /// current day after the rollover.
    fn ledger_with_rounds() -> Ledger {
        let mut l = Ledger::new(LedgerSettings::default());
        let other = |f: Fill| Fill {
            key: PositionKey::new("A0010000002".parse().unwrap(), f.key.sym.clone(), TradeClass::Cash),
            order_id: f.order_id + 100,
            ..f
        };
        l.apply_fill(&fill(1, 1, Side::Buy, 2000, "100.00", "200")).unwrap();
        l.apply_fill(&fill(2, 2, Side::Sell, 500, "104.00", "52")).unwrap();
        l.apply_fill(&other(fill(3, 3, Side::Sell, 300, "103.00", "31")))
            .unwrap();
        l.apply_fill(&other(fill(4, 4, Side::Buy, 300, "101.00", "30")))
            .unwrap();
        l.roll(Market::CnA, NEXT, &Closes::new(), &Extremes::new()).unwrap();
        l.apply_fill(&next_day(fill(1, 5, Side::Sell, 1500, "105.00", "158")))
            .unwrap();
        l
    }

    const NEXT: u32 = 20261031;

    fn next_day(f: Fill) -> Fill {
        Fill {
            trading_day: NEXT,
            exec_id: Arc::from(format!("A{NEXT}{:010}", f.exec_seq)),
            ..f
        }
    }

    #[test]
    fn rounds_round_trip_through_the_snapshot() {
        let l = ledger_with_rounds();
        let state = l.state();
        let book = |s: &LedgerState, account: &str| {
            s.positions
                .iter()
                .find(|p| p.account.to_string() == account)
                .unwrap()
                .classes[&TradeClass::Cash]
                .clone()
        };
        let a = book(&state, "A0010000001");
        assert_eq!(
            (
                a.round.since_day,
                a.round.side,
                a.round_open.since_day,
                a.round_open.lc.qty
            ),
            (0, 0, 20261030, 500)
        );
        assert_eq!(a.round.ended_today.map(|(s, leg)| (s, leg.qty)), Some((1, 2000)));
        let kept = &state.history[0];
        let b = kept
            .positions
            .values()
            .find(|p| p.account.to_string() == "A0010000002")
            .unwrap()
            .classes[&TradeClass::Cash]
            .clone();
        assert_eq!(
            b.round.ended_today.map(|(s, leg)| (s, leg.qty)),
            Some((-1, 300)),
            "the kept day keeps its ended round"
        );

        let json = serde_json::to_value(LedgerDto::from(&state)).unwrap();
        assert_eq!(json["books"][0]["round"]["ended_today"]["side"], 1);
        assert_eq!(json["books"][0]["round_open"]["lc"]["amt"], "52000");
        let back: LedgerDto = serde_json::from_value(json).unwrap();
        assert_eq!(LedgerState::try_from(back).unwrap(), state);
        let mut bad = LedgerDto::from(&state);
        bad.books[0].round.as_mut().unwrap().side = 2;
        assert!(LedgerState::try_from(bad).unwrap_err().contains("side"));
    }

    #[test]
    fn books_without_rounds_hold_their_position_from_day_zero() {
        let state = ledger_with_rounds().state();
        let mut json = serde_json::to_value(LedgerDto::from(&state)).unwrap();
        let strip = |books: &mut Value| {
            for b in books.as_array_mut().unwrap() {
                let m = b.as_object_mut().unwrap();
                assert!(m.remove("round").is_some() && m.remove("round_open").is_some());
            }
        };
        strip(&mut json["books"]);
        strip(&mut json["history"][0]["books"]);
        let back = LedgerState::try_from(serde_json::from_value::<LedgerDto>(json).unwrap()).unwrap();
        // A position that is not flat runs a round from day 0 without closes, a flat one none;
        // everything else is read as written.
        let mut expected = state.clone();
        for p in expected
            .positions
            .iter_mut()
            .chain(expected.history.iter_mut().flat_map(|h| h.positions.values_mut()))
        {
            for b in p.classes.values_mut() {
                b.round = Round::of_position(b.qty());
                b.round_open = Round::of_position(b.q_open);
            }
        }
        assert_eq!(back, expected);
        let k = PositionKey::new(
            "A0010000001".parse().unwrap(),
            SymbolKey::new(Market::CnA, "600519"),
            TradeClass::Cash,
        );
        let held = Round {
            side: 1,
            ..Round::default()
        };
        let today = back.positions.iter().find(|p| p.account == k.account).unwrap().classes[&TradeClass::Cash].clone();
        assert_eq!(
            (today.round.clone(), today.round_open.clone()),
            (Round::default(), held.clone())
        );
        let kept = back.history[0].book(&k).unwrap().clone();
        assert_eq!((kept.round.clone(), kept.round_open.clone()), (held, Round::default()));

        // A rebuild of the day starts from the held round: its first sale is the round's close.
        let mut l = Ledger::restore(LedgerSettings::default(), back);
        assert!(matches!(
            l.apply_fill(&next_day(fill(0, 6, Side::Buy, 100, "106.00", "11"))),
            Ok(crate::engine::book::Applied::Recomputed(_))
        ));
        let b = l.book(&k).unwrap();
        // ExecID order: buy 100 (1,600 held), sell 1,500 @ 105 (100 left, still the held round).
        assert_eq!(
            (
                b.round.since_day,
                b.round.side,
                b.round.lc.qty,
                b.round.lc.amt,
                b.round.ended_today
            ),
            (0, 1, 1500, "157500".parse().unwrap(), None)
        );
    }

    #[test]
    fn closes_at_a_basis_round_trip_through_the_snapshot() {
        let mut l = ledger_with_rounds();
        let k = PositionKey::new(
            "A0010000003".parse().unwrap(),
            SymbolKey::new(Market::CnA, "600519"),
            TradeClass::Cash,
        );
        let lot = Lot {
            open_exec_id: Arc::from("XFER-T1-1"),
            open_order: OrderKey::new(20261029, 0),
            open_day: 20261029,
            qty: 1000,
            px: "9".parse().unwrap(),
            ch: Charges::ZERO,
        };
        l.open_at_basis(&k, Ccy::CNY, vec![lot], &"12.5".parse().unwrap())
            .unwrap();
        l.roll(Market::CnA, 20261101, &Closes::new(), &Extremes::new()).unwrap();
        l.close_at_basis(&k, 300, &"14".parse().unwrap(), "RECALL-T2").unwrap();
        let state = l.state();
        let json = serde_json::to_value(LedgerDto::from(&state)).unwrap();
        let books = json["books"].as_array().unwrap();
        let with: Vec<&Value> = books.iter().filter(|b| b.get("basis_closes").is_some()).collect();
        assert_eq!(with.len(), 1, "written only for a book that has them");
        assert_eq!(with[0]["basis_closes"][0]["close_id"], "RECALL-T2");
        assert_eq!(with[0]["basis_closes"][0]["px"], "14");
        assert_eq!(with[0]["basis_closes"][0]["lots"][0]["px"], "12.5");
        assert_eq!(with[0]["basis_closes"][0]["lots"][0]["qty"], 300);
        assert_eq!(with[0]["cum_realized"], "450");
        let back = LedgerState::try_from(serde_json::from_value::<LedgerDto>(json.clone()).unwrap()).unwrap();
        assert_eq!(back, state);
        let mut bad = json;
        bad["books"].as_array_mut().unwrap().iter_mut().for_each(|b| {
            if let Some(c) = b.get_mut("basis_closes") {
                c[0]["close_id"] = Value::from("");
            }
        });
        assert!(LedgerState::try_from(serde_json::from_value::<LedgerDto>(bad).unwrap())
            .unwrap_err()
            .contains("identity"));
    }

    /// A ledger whose track held 2,000 @ 100 over the close of 104 (S = 7,800), sold them the
    /// next day (the round ends at 9,590), and bought 100 @ 105 again.
    fn ledger_with_drawdown() -> Ledger {
        let mut l = Ledger::new(LedgerSettings::default());
        l.apply_fill(&fill(1, 1, Side::Buy, 2000, "100.00", "200")).unwrap();
        l.roll(
            Market::CnA,
            NEXT,
            &Closes::from([(SymbolKey::new(Market::CnA, "600519"), "104.00".parse().unwrap())]),
            &Extremes::new(),
        )
        .unwrap();
        l.apply_fill(&next_day(fill(1, 2, Side::Sell, 2000, "105.00", "210")))
            .unwrap();
        l.apply_fill(&next_day(fill(2, 3, Side::Buy, 100, "105.00", "11")))
            .unwrap();
        l
    }

    fn track() -> PositionKey {
        PositionKey::new(
            "A0010000001".parse().unwrap(),
            SymbolKey::new(Market::CnA, "600519"),
            TradeClass::Cash,
        )
    }

    #[test]
    fn drawdown_round_trips_through_the_snapshot() {
        let state = ledger_with_drawdown().state();
        let json = serde_json::to_value(LedgerDto::from(&state)).unwrap();
        let book = &json["books"][0];
        assert_eq!(
            book["dd"]["window"],
            serde_json::json!({ "since_day": NEXT, "base": "9590", "peak": "9590", "mdd": "0" })
        );
        assert_eq!(book["dd"]["ended"], serde_json::json!({ "mdd": "0", "pnl": "9590" }));
        assert_eq!(book["dd_open"]["window"]["peak"], "7800");
        assert_eq!(
            book["dd_steps"],
            serde_json::json!([{ "end": "9590" }, { "open": "9590" }])
        );
        assert!(book.get("dd_start").is_none(), "empty steps are not written");
        assert_eq!(
            json["node_dd"][0],
            serde_json::json!({ "level": "total", "market": "cna", "ccy": "CNY", "window": { "since_day": 20261030, "base": "7800", "peak": "7800", "mdd": "0" } })
        );
        assert_eq!(
            (&json["node_dd"][1]["level"], &json["node_dd"][1]["key"]),
            (&Value::from("fund"), &Value::from("A001"))
        );
        assert_eq!(
            (&json["node_dd"][2]["level"], &json["node_dd"][2]["key"]),
            (&Value::from("account"), &Value::from("A0010000001"))
        );
        let kept = &json["history"][0];
        assert_eq!(
            kept["closes"],
            serde_json::json!([{ "symbol": "600519", "px": "104.00" }])
        );
        assert!(kept.get("node_dd").is_none(), "no window before the first close");
        let back = LedgerState::try_from(serde_json::from_value::<LedgerDto>(json.clone()).unwrap()).unwrap();
        assert_eq!(back, state);
        // A node of the wrong shape is refused.
        for (field, v) in [("key", Value::from("A001")), ("level", Value::from("symbol"))] {
            let mut bad = json.clone();
            bad["node_dd"][0][field] = v;
            assert!(LedgerState::try_from(serde_json::from_value::<LedgerDto>(bad).unwrap())
                .unwrap_err()
                .contains("drawdown"));
        }
        let mut bad = json;
        bad["node_dd"][1]["key"] = Value::from("A0-1");
        assert!(LedgerState::try_from(serde_json::from_value::<LedgerDto>(bad).unwrap())
            .unwrap_err()
            .contains("fund"));
    }

    #[test]
    fn a_state_without_drawdown_starts_it_at_the_next_close() {
        let state = ledger_with_drawdown().state();
        let mut json = serde_json::to_value(LedgerDto::from(&state)).unwrap();
        let strip = |books: &mut Value| {
            for b in books.as_array_mut().unwrap() {
                let m = b.as_object_mut().unwrap();
                for f in ["dd", "dd_open", "dd_start", "dd_steps"] {
                    m.remove(f);
                }
            }
        };
        strip(&mut json["books"]);
        strip(&mut json["history"][0]["books"]);
        json.as_object_mut().unwrap().remove("node_dd");
        json["history"][0].as_object_mut().unwrap().remove("closes");
        let back = LedgerState::try_from(serde_json::from_value::<LedgerDto>(json).unwrap()).unwrap();
        // Nothing has a window: the held track has not been measured yet.
        let mut l = Ledger::restore(LedgerSettings::default(), back);
        let sym = SymbolKey::new(Market::CnA, "600519");
        assert_eq!(l.book(&track()).unwrap().dd, DrawdownTrack::default());
        assert!(l.node_windows().is_empty());
        assert_eq!(l.kept_day(Market::CnA, 20261030).unwrap().closes, None);
        // The kept day's closes are unknown: a corrected close leaves the drawdown alone.
        assert!(!l.correct_close(&sym, 20261030, "103.00".parse().unwrap()));
        // The next close starts every window there: 9,590 realized and 100 @ 105 (cost 10,511)
        // at 103 make S = 9,379.
        l.roll(
            Market::CnA,
            20261101,
            &Closes::from([(sym, "103.00".parse().unwrap())]),
            &Extremes::new(),
        )
        .unwrap();
        let start = DrawdownWindow::start(NEXT, "9379".parse().unwrap());
        assert_eq!(l.book(&track()).unwrap().dd.window, Some(start));
        assert_eq!(l.account_window(&track().account, Market::CnA, Ccy::CNY), Some(&start));
        assert_eq!(l.total_window(Market::CnA, Ccy::CNY), Some(&start));
    }

    #[test]
    fn mark_state_round_trips() {
        let mut s = MarkState::default();
        let a = SymbolKey::new(Market::CnA, "600519");
        s.last_trade.insert(
            SymbolKey::new(Market::Fx, "EURUSD"),
            MarkEntry::new("1.08345".parse().unwrap(), 5),
        );
        s.prev_close
            .insert(a.clone(), MarkEntry::new("1700.00".parse().unwrap(), 6));
        s.quote.insert(
            a.clone(),
            QuoteEntry {
                price: "1710.00".parse().unwrap(),
                ts_us: 7,
                received_us: 8,
                status: QuoteStatus::Halted,
                fresh_until_us: Some(11),
            },
        );
        s.quote.insert(
            SymbolKey::new(Market::CnA, "000001"),
            QuoteEntry {
                price: "12.30".parse().unwrap(),
                ts_us: 7,
                received_us: 8,
                status: QuoteStatus::Normal,
                fresh_until_us: None,
            },
        );
        s.quote_prev_close
            .insert(a.clone(), MarkEntry::new("1699.00".parse().unwrap(), 9));
        s.quote_close.insert(
            a,
            DayClose {
                day: 20261030,
                price: "1712.00".parse().unwrap(),
                ts_us: 10,
            },
        );
        let json = serde_json::to_string(&MarksDto::from(&s)).unwrap();
        assert!(json.contains("\"1.08345\""), "{json}");
        assert!(json.contains("\"status\":\"halted\",\"fresh_until_us\":11"), "{json}");
        assert_eq!(
            json.matches("fresh_until_us").count(),
            1,
            "absent deadlines are not written: {json}"
        );
        let back: MarksDto = serde_json::from_str(&json).unwrap();
        assert_eq!(MarkState::try_from(back).unwrap(), s);
        // A state written without the quote fields reads with quotes received at time 0 and
        // without a freshness deadline.
        let old = r#"{"manual":[],"quote":[{"market":"cna","symbol":"600519","px":"1710.00","ts_us":7}],"last_trade":[],"prev_close":[],"seed":[]}"#;
        let back = MarkState::try_from(serde_json::from_str::<MarksDto>(old).unwrap()).unwrap();
        let q = back.quote.values().next().unwrap();
        assert_eq!(
            (q.received_us, q.status, q.fresh_until_us),
            (0, QuoteStatus::Normal, None)
        );
        assert!(back.quote_close.is_empty() && back.quote_prev_close.is_empty() && back.bars.is_empty());
    }

    #[test]
    fn bars_round_trip_through_the_snapshot() {
        let mut s = MarkState::default();
        let sym = SymbolKey::new(Market::CnA, "601899");
        let r = |lo: &str, hi: &str| DayRange::new(lo.parse().unwrap(), hi.parse().unwrap()).unwrap();
        s.bars.insert(
            (sym.clone(), 20261120),
            BTreeMap::from([(1_000, r("22.90", "23.10")), (2_000, r("22.56", "23.05"))]),
        );
        s.bars
            .insert((sym, 20261123), BTreeMap::from([(1_000, r("23.70", "24.36"))]));
        let json = serde_json::to_value(MarksDto::from(&s)).unwrap();
        assert_eq!(
            json["bars"][1],
            serde_json::json!({ "market": "cna", "symbol": "601899", "day": 20261120, "end_us": 2000, "high": "23.05", "low": "22.56" })
        );
        assert_eq!(json["bars"].as_array().map(Vec::len), Some(3));
        assert_eq!(
            MarkState::try_from(serde_json::from_value::<MarksDto>(json.clone()).unwrap()).unwrap(),
            s
        );
        // Without bars nothing is written; a bar that is not a range is refused.
        assert!(serde_json::to_value(MarksDto::from(&MarkState::default()))
            .unwrap()
            .get("bars")
            .is_none());
        let mut bad = json;
        bad["bars"][0]["low"] = Value::from("30");
        assert!(MarkState::try_from(serde_json::from_value::<MarksDto>(bad).unwrap())
            .unwrap_err()
            .contains("range"));
    }
}
