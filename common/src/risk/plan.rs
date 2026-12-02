//! Query kind 10 [`RiskPlan`](crate::wire::client::QueryKind::RiskPlan): the risk engine's view of
//! the account, answered by kunlun-account from the shard that owns the account; and the text of
//! notification kind 6 [`RiskChanged`](crate::wire::client::NotificationKind::RiskChanged).
//!
//! # Answer body (body kind 8)
//!
//! A `QueryResponse` with body kind 8 carries, like body kinds 3–7, `[u32 count][u8 amount_scale]`
//! and then `count` items; an answer may span several frames ([`RiskPlan::answer`]). Every item
//! starts with its kind and the length of what follows:
//!
//! ```text
//! item    [u8 item_kind][u16 len][len bytes]
//! Header  item_kind 1: [u32 day][u8 ready][i64 synced_us][u64 version]                     21 bytes
//! Pool    item_kind 2: [3B ccy][i128 base_cash][i128 adj_margin][i128 adj_funding]
//!                      [u8 limit_mode][u32 limit_pct_bp][i128 limit_amount]
//!                      [i128 limit][i128 used][i128 remaining]
//!                      [u8 source][i64 set_us][u8 clamped][u8 n][n × u8 market]     131 + n bytes
//! Symbol  item_kind 3: [u8 market][u8 mode][str8 symbol][u8 qty_unit]
//!                      [i64 base_qty][i64 lower][i64 upper]
//!                      [u8 lower_mode][i64 lower_input][u8 upper_mode][i64 upper_input]
//!                      [i64 qty_now][i64 working_buy][i64 working_sell]
//!                      [u8 has_sellable][i64 sellable][u8 source][i64 set_us]          88 + S bytes
//! Market  item_kind 4: [u8 market][u8 mode][u8 ready]                                        3 bytes
//! ```
//!
//! - Integers are big-endian; `i128` amounts carry `amount_scale` decimal places (writers use
//!   [`AMOUNT_SCALE`](crate::position::AMOUNT_SCALE), readers rescale exactly as for body kinds
//!   3–7); quantities are signed `i64` in the market's unit.
//! - A reader skips an item of a kind it does not know, and ignores bytes of a known item beyond
//!   the fields it knows, so item kinds and trailing fields can be added without breaking
//!   readers. A writer sends the one Header first, then the Markets, the Pools and the Symbols.
//! - Header: `day` is the risk day `YYYYMMDD` (0 before the first one); `ready` is 1 once the
//!   day's baseline is in place (0: the figures are the previous day's or none, and new orders of
//!   tracked markets are refused with 6000); `synced_us` is the time of the baseline (0 without
//!   one); `version` is the version of the settings applied (0: none).
//! - Market (one per market the account service's configuration lists, `off` ones included; a
//!   market not listed is `off` and has no item): `mode` 0 off, 1 shadow, 2 enforce; `ready` is 1
//!   while the market's orders are accepted: always for an `off` market (they pass untracked), for
//!   a tracked one once the risk day's baseline holds the market and the engine has not failed
//!   (0: its new orders are refused with 6000). An answer without Market items reads with
//!   [`RiskPlan::markets`] empty; a client then knows a market's mode only from its symbol rows.
//! - Pool (one per currency the account has cash in or a tracked market uses): the baseline cash
//!   `base_cash`, the unrealized loss deducted from it `adj_margin` (not below 0) and the net
//!   transfers since `adj_funding` (signed); the effective baseline is
//!   `max(0, base_cash − adj_margin + adj_funding)`. The limit as given (`limit_mode` 0 pct with
//!   `limit_pct_bp`, 1 amount with `limit_amount`; the other field is 0) and as an amount
//!   (`limit`); `used` adds up every market's use of the pool; `remaining = limit − used` (may be
//!   negative). `source` 0 default, 1 manager; `set_us` is when the manager set it (0 for the
//!   default); `clamped` is 1 when an amount above the effective baseline was cut to it. The
//!   markets whose orders use the pool and whose mode is not `off` follow as market codes (1 FX,
//!   2 A-shares).
//! - Symbol (one per tracked market and symbol the account holds, held at the baseline, has
//!   working orders in, or has a setting for): `mode` 0 off, 1 shadow, 2 enforce; `qty_unit` 0
//!   shares, 1 base-currency units; `base_qty` the baseline position; `lower` and `upper` the
//!   levels as quantities, with how they were given (`*_mode` 0 pct with signed basis points in
//!   `*_input`, 1 qty with the quantity in `*_input`; an input of 0 sets no level on its side,
//!   whose quantity is then `i64::MIN` for the lower level, 0 where short positions are not
//!   allowed, and `i64::MAX` for the upper one); `qty_now` the baseline plus the day's
//!   fills; `working_buy` and `working_sell` the open quantities of working orders; `sellable`
//!   what the market's own rule still lets the account sell, working sell orders deducted
//!   (A-shares T+1: the baseline minus the day's sells and the working sells; `has_sellable` 0
//!   where the market has no such rule); `source` and `set_us` as for a pool.
//!
//! What a client can still buy is `max(0, upper − qty_now − working_buy)`, what it can still sell
//! `max(0, qty_now − lower − working_sell)`, further capped by `sellable`. The numbers come from
//! the engine; a client shows them and does not recompute the levels.

use crate::market::Market;
use crate::position::wire::{
    get_amount, get_bool, get_ccy, get_market, put_amount, put_ccy, scale_factor, split_answer, AnswerItem,
};
use crate::position::{Amount, Ccy};
use crate::wire::client::{Notification, NotificationKind, QueryBody, QueryResponse};
use crate::wire::codec::{Reader, WireError, WriteExt};

use super::{BoundMode, LevelBound, LimitInput, LimitMode, QtyUnit, RiskDay, RiskMode, SettingSource};

/// Item kind of a [`RiskPlanHeader`].
pub const ITEM_HEADER: u8 = 1;
/// Item kind of a [`RiskPlanPool`].
pub const ITEM_POOL: u8 = 2;
/// Item kind of a [`RiskPlanSymbol`].
pub const ITEM_SYMBOL: u8 = 3;
/// Item kind of a [`RiskPlanMarket`].
pub const ITEM_MARKET: u8 = 4;
/// Bytes before an item's fields: kind and length.
pub const ITEM_PREFIX_LEN: usize = 3;
/// Bytes of a header's fields.
pub const HEADER_LEN: usize = 4 + 1 + 8 + 8;
/// Bytes of a pool's fields without its markets.
pub const POOL_FIXED_LEN: usize = 3 + 16 * 3 + 1 + 4 + 16 + 16 * 3 + 1 + 8 + 1 + 1;
/// Bytes of a symbol's fields without the symbol's characters.
pub const SYMBOL_FIXED_LEN: usize = 1 + 1 + 1 + 1 + 8 * 3 + (1 + 8) * 2 + 8 * 3 + 1 + 8 + 1 + 8;
/// Bytes of a market's fields.
pub const MARKET_LEN: usize = 1 + 1 + 1;

/// The answer's header: the risk day and whether its baseline is in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskPlanHeader {
    /// Risk day; `None` before the first one.
    pub day: Option<RiskDay>,
    /// Whether the day's baseline is in place.
    pub ready: bool,
    /// Time of the baseline (microseconds since the Unix epoch; 0 without one).
    pub synced_us: i64,
    /// Version of the settings applied (0: none).
    pub version: u64,
}

/// How the account service treats the orders of one market.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskPlanMarket {
    /// Market.
    pub market: Market,
    /// Mode of the market.
    pub mode: RiskMode,
    /// Whether the market's orders are accepted now: always for an `off` market; for a tracked
    /// one once the risk day's baseline holds the market and the engine has not failed.
    pub ready: bool,
}

/// One limit pool (account × currency).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskPlanPool {
    /// Currency.
    pub ccy: Ccy,
    /// Cash at the baseline.
    pub base_cash: Amount,
    /// Unrealized loss deducted from the baseline (not below 0).
    pub adj_margin: Amount,
    /// Net transfers since the baseline (signed).
    pub adj_funding: Amount,
    /// The limit as given.
    pub limit_input: LimitInput,
    /// The limit as an amount.
    pub limit: Amount,
    /// Use of the pool by every market.
    pub used: Amount,
    /// `limit − used`; may be negative.
    pub remaining: Amount,
    /// Where the limit comes from.
    pub source: SettingSource,
    /// When the manager set the limit (0 for the default).
    pub set_us: i64,
    /// An amount above the effective baseline was cut to it.
    pub clamped: bool,
    /// Markets whose orders use the pool and whose mode is not `off`.
    pub markets: Vec<Market>,
}

impl RiskPlanPool {
    /// The effective baseline: `max(0, base_cash − adj_margin + adj_funding)`.
    pub fn effective_base(&self) -> Amount {
        let v = self.base_cash - self.adj_margin + self.adj_funding;
        if v.is_negative() {
            Amount::ZERO
        } else {
            v
        }
    }
}

/// One symbol of a tracked market (account × market × symbol).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskPlanSymbol {
    /// Market.
    pub market: Market,
    /// Mode of the market.
    pub mode: RiskMode,
    /// Symbol.
    pub symbol: String,
    /// Unit of the quantities.
    pub qty_unit: QtyUnit,
    /// Position at the baseline.
    pub base_qty: i64,
    /// Lower level as a quantity.
    pub lower: i64,
    /// Upper level as a quantity.
    pub upper: i64,
    /// Lower level as given.
    pub lower_input: LevelBound,
    /// Upper level as given.
    pub upper_input: LevelBound,
    /// Baseline plus the day's fills.
    pub qty_now: i64,
    /// Open quantity of working buy orders.
    pub working_buy: i64,
    /// Open quantity of working sell orders.
    pub working_sell: i64,
    /// What the market's own rule still lets the account sell, working sell orders deducted;
    /// `None` where the market has no such rule.
    pub sellable: Option<i64>,
    /// Where the levels come from.
    pub source: SettingSource,
    /// When the manager set them (0 for the default).
    pub set_us: i64,
}

impl RiskPlanSymbol {
    /// Whether a lower level limits the position: one given as 0 sets none
    /// ([`LevelBound::is_unbounded`]); `lower` is then `i64::MIN`, or 0 where short positions
    /// are not allowed.
    pub fn lower_bounded(&self) -> bool {
        !self.lower_input.is_unbounded()
    }

    /// Whether an upper level limits the position: one given as 0 sets none; `upper` is then
    /// `i64::MAX`.
    pub fn upper_bounded(&self) -> bool {
        !self.upper_input.is_unbounded()
    }

    /// What the account can still buy: `max(0, upper − qty_now − working_buy)`; without an upper
    /// level ([`RiskPlanSymbol::upper_bounded`]) it saturates near `i64::MAX`.
    pub fn buyable(&self) -> i64 {
        self.upper
            .saturating_sub(self.qty_now)
            .saturating_sub(self.working_buy)
            .max(0)
    }

    /// What the account can still sell: `max(0, qty_now − lower − working_sell)`, capped by
    /// [`RiskPlanSymbol::sellable`]; without a lower level where short positions are allowed it
    /// saturates near `i64::MAX`.
    pub fn can_sell(&self) -> i64 {
        let by_level = self
            .qty_now
            .saturating_sub(self.lower)
            .saturating_sub(self.working_sell)
            .max(0);
        self.sellable.map_or(by_level, |s| by_level.min(s.max(0)))
    }
}

/// One item of a body kind 8 answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RiskPlanItem {
    /// The header (exactly one per answer).
    Header(RiskPlanHeader),
    /// A limit pool.
    Pool(RiskPlanPool),
    /// A symbol.
    Symbol(RiskPlanSymbol),
    /// A market.
    Market(RiskPlanMarket),
}

impl RiskPlanItem {
    /// Item kind on the wire.
    pub const fn kind(&self) -> u8 {
        match self {
            RiskPlanItem::Header(_) => ITEM_HEADER,
            RiskPlanItem::Pool(_) => ITEM_POOL,
            RiskPlanItem::Symbol(_) => ITEM_SYMBOL,
            RiskPlanItem::Market(_) => ITEM_MARKET,
        }
    }

    fn body_len(&self) -> usize {
        match self {
            RiskPlanItem::Header(_) => HEADER_LEN,
            RiskPlanItem::Pool(p) => POOL_FIXED_LEN + p.markets.len(),
            RiskPlanItem::Symbol(s) => SYMBOL_FIXED_LEN + s.symbol.len(),
            RiskPlanItem::Market(_) => MARKET_LEN,
        }
    }

    fn encode_body(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        match self {
            RiskPlanItem::Header(h) => {
                out.put_u32(h.day.map_or(0, RiskDay::yyyymmdd));
                out.put_u8(u8::from(h.ready));
                out.put_i64(h.synced_us);
                out.put_u64(h.version);
            }
            RiskPlanItem::Pool(p) => {
                if p.markets.len() > usize::from(u8::MAX) {
                    return Err(WireError::TooLong {
                        field: "markets",
                        max: usize::from(u8::MAX),
                        actual: p.markets.len(),
                    });
                }
                put_ccy(out, p.ccy);
                put_amount(out, p.base_cash);
                put_amount(out, p.adj_margin);
                put_amount(out, p.adj_funding);
                out.put_u8(p.limit_input.mode().as_u8());
                let (bp, amount) = match p.limit_input {
                    LimitInput::Pct { bp } => (bp, Amount::ZERO),
                    LimitInput::Amount { amount } => (0, amount),
                };
                out.put_u32(bp);
                put_amount(out, amount);
                put_amount(out, p.limit);
                put_amount(out, p.used);
                put_amount(out, p.remaining);
                out.put_u8(p.source.as_u8());
                out.put_i64(p.set_us);
                out.put_u8(u8::from(p.clamped));
                out.put_u8(p.markets.len() as u8);
                for m in &p.markets {
                    out.put_u8(m.as_u8());
                }
            }
            RiskPlanItem::Symbol(s) => {
                out.put_u8(s.market.as_u8());
                out.put_u8(s.mode.as_u8());
                out.put_str_u8("symbol", &s.symbol)?;
                out.put_u8(s.qty_unit.as_u8());
                out.put_i64(s.base_qty);
                out.put_i64(s.lower);
                out.put_i64(s.upper);
                out.put_u8(s.lower_input.mode().as_u8());
                out.put_i64(s.lower_input.input());
                out.put_u8(s.upper_input.mode().as_u8());
                out.put_i64(s.upper_input.input());
                out.put_i64(s.qty_now);
                out.put_i64(s.working_buy);
                out.put_i64(s.working_sell);
                out.put_u8(u8::from(s.sellable.is_some()));
                out.put_i64(s.sellable.unwrap_or(0));
                out.put_u8(s.source.as_u8());
                out.put_i64(s.set_us);
            }
            RiskPlanItem::Market(m) => {
                out.put_u8(m.market.as_u8());
                out.put_u8(m.mode.as_u8());
                out.put_u8(u8::from(m.ready));
            }
        }
        Ok(())
    }

    /// Decode the fields of an item of `kind` from its body; bytes after the known fields are
    /// ignored. `None` for a kind this version does not know.
    fn decode_body(kind: u8, r: &mut Reader<'_>, factor: i128) -> Result<Option<Self>, WireError> {
        let item = match kind {
            ITEM_HEADER => {
                let raw_day = r.u32()?;
                let day = match raw_day {
                    0 => None,
                    v => Some(
                        RiskDay::from_yyyymmdd(v)
                            .ok_or_else(|| WireError::invalid("day", format!("{v} is not a YYYYMMDD day")))?,
                    ),
                };
                RiskPlanItem::Header(RiskPlanHeader {
                    day,
                    ready: get_bool(r, "ready")?,
                    synced_us: r.i64()?,
                    version: r.u64()?,
                })
            }
            ITEM_POOL => {
                let ccy = get_ccy(r)?;
                let base_cash = get_amount(r, factor)?;
                let adj_margin = get_amount(r, factor)?;
                let adj_funding = get_amount(r, factor)?;
                let raw_mode = r.u8()?;
                let mode = LimitMode::from_u8(raw_mode)
                    .ok_or_else(|| WireError::invalid("limit_mode", format!("unknown limit mode {raw_mode}")))?;
                let bp = r.u32()?;
                let amount = get_amount(r, factor)?;
                let limit_input = match mode {
                    LimitMode::Pct => LimitInput::Pct { bp },
                    LimitMode::Amount => LimitInput::Amount { amount },
                };
                let limit = get_amount(r, factor)?;
                let used = get_amount(r, factor)?;
                let remaining = get_amount(r, factor)?;
                let source = get_source(r)?;
                let set_us = r.i64()?;
                let clamped = get_bool(r, "clamped")?;
                let n = usize::from(r.u8()?);
                let mut markets = Vec::with_capacity(n);
                for _ in 0..n {
                    markets.push(get_market(r)?);
                }
                RiskPlanItem::Pool(RiskPlanPool {
                    ccy,
                    base_cash,
                    adj_margin,
                    adj_funding,
                    limit_input,
                    limit,
                    used,
                    remaining,
                    source,
                    set_us,
                    clamped,
                    markets,
                })
            }
            ITEM_SYMBOL => {
                let market = get_market(r)?;
                let mode = get_mode(r)?;
                let symbol = r.symbol()?;
                let raw_unit = r.u8()?;
                let qty_unit = QtyUnit::from_u8(raw_unit)
                    .ok_or_else(|| WireError::invalid("qty_unit", format!("unknown quantity unit {raw_unit}")))?;
                let base_qty = r.i64()?;
                let lower = r.i64()?;
                let upper = r.i64()?;
                let lower_input = get_bound(r, "lower_mode")?;
                let upper_input = get_bound(r, "upper_mode")?;
                let qty_now = r.i64()?;
                let working_buy = r.i64()?;
                let working_sell = r.i64()?;
                let has_sellable = get_bool(r, "has_sellable")?;
                let raw_sellable = r.i64()?;
                RiskPlanItem::Symbol(RiskPlanSymbol {
                    market,
                    mode,
                    symbol,
                    qty_unit,
                    base_qty,
                    lower,
                    upper,
                    lower_input,
                    upper_input,
                    qty_now,
                    working_buy,
                    working_sell,
                    sellable: has_sellable.then_some(raw_sellable),
                    source: get_source(r)?,
                    set_us: r.i64()?,
                })
            }
            ITEM_MARKET => RiskPlanItem::Market(RiskPlanMarket {
                market: get_market(r)?,
                mode: get_mode(r)?,
                ready: get_bool(r, "ready")?,
            }),
            _ => {
                return Ok(None);
            }
        };
        Ok(Some(item))
    }
}

fn get_mode(r: &mut Reader<'_>) -> Result<RiskMode, WireError> {
    let v = r.u8()?;
    RiskMode::from_u8(v).ok_or_else(|| WireError::invalid("mode", format!("unknown risk mode {v}")))
}

fn get_source(r: &mut Reader<'_>) -> Result<SettingSource, WireError> {
    let v = r.u8()?;
    SettingSource::from_u8(v).ok_or_else(|| WireError::invalid("source", format!("unknown setting source {v}")))
}

fn get_bound(r: &mut Reader<'_>, field: &'static str) -> Result<LevelBound, WireError> {
    let raw = r.u8()?;
    let mode = BoundMode::from_u8(raw).ok_or_else(|| WireError::invalid(field, format!("unknown level mode {raw}")))?;
    let input = r.i64()?;
    LevelBound::from_input(mode, input)
        .ok_or_else(|| WireError::invalid(field, format!("{input} basis points are out of range")))
}

/// Read one `[u8 item_kind][u16 len][len bytes]`; `None` for an item kind this version skips.
fn read_item(r: &mut Reader<'_>, factor: i128) -> Result<Option<RiskPlanItem>, WireError> {
    let kind = r.u8()?;
    let len = usize::from(r.u16()?);
    let mut body = Reader::new(r.bytes(len)?);
    RiskPlanItem::decode_body(kind, &mut body, factor)
}

impl AnswerItem for RiskPlanItem {
    fn encoded_len(&self) -> usize {
        ITEM_PREFIX_LEN + self.body_len()
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        let len = self.body_len();
        let len16 = u16::try_from(len).map_err(|_| WireError::TooLong {
            field: "risk_plan_item",
            max: usize::from(u16::MAX),
            actual: len,
        })?;
        out.put_u8(self.kind());
        out.put_u16(len16);
        let start = out.len();
        self.encode_body(out)?;
        debug_assert_eq!(out.len() - start, len, "item length matches its fields");
        Ok(())
    }

    /// One item; an item kind this version does not know is an error here (reading a whole body
    /// skips such items instead).
    fn decode(r: &mut Reader<'_>, factor: i128) -> Result<Self, WireError> {
        let kind = r.u8()?;
        let len = usize::from(r.u16()?);
        let mut body = Reader::new(r.bytes(len)?);
        RiskPlanItem::decode_body(kind, &mut body, factor)?
            .ok_or_else(|| WireError::invalid("item_kind", format!("unknown risk plan item kind {kind}")))
    }
}

/// Read `[u8 amount_scale]` and `count` items of a body kind 8 answer, skipping item kinds this
/// version does not know.
pub(crate) fn decode_items(r: &mut Reader<'_>, count: usize) -> Result<Vec<RiskPlanItem>, WireError> {
    let factor = scale_factor(r.u8()?)?;
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        if let Some(it) = read_item(r, factor)? {
            items.push(it);
        }
    }
    Ok(items)
}

/// The risk engine's view of one account: the answer of query kind 10, assembled from the items
/// of every part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskPlan {
    /// Header.
    pub header: RiskPlanHeader,
    /// The markets the account service's configuration lists, with their modes; empty in an
    /// answer without Market items.
    pub markets: Vec<RiskPlanMarket>,
    /// Limit pools, one per currency.
    pub pools: Vec<RiskPlanPool>,
    /// Symbols of the tracked markets.
    pub symbols: Vec<RiskPlanSymbol>,
}

impl RiskPlan {
    /// The items in the order a writer sends them: header, markets, pools, symbols.
    pub fn into_items(self) -> Vec<RiskPlanItem> {
        let mut items = Vec::with_capacity(1 + self.markets.len() + self.pools.len() + self.symbols.len());
        items.push(RiskPlanItem::Header(self.header));
        items.extend(self.markets.into_iter().map(RiskPlanItem::Market));
        items.extend(self.pools.into_iter().map(RiskPlanItem::Pool));
        items.extend(self.symbols.into_iter().map(RiskPlanItem::Symbol));
        items
    }

    /// The plan of the items of every part of an answer, in any order; exactly one header.
    pub fn from_items(items: impl IntoIterator<Item = RiskPlanItem>) -> Result<Self, WireError> {
        let mut header = None;
        let (mut markets, mut pools, mut symbols) = (Vec::new(), Vec::new(), Vec::new());
        for it in items {
            match it {
                RiskPlanItem::Header(h) => {
                    if header.replace(h).is_some() {
                        return Err(WireError::invalid("risk_plan", "more than one header"));
                    }
                }
                RiskPlanItem::Pool(p) => pools.push(p),
                RiskPlanItem::Symbol(s) => symbols.push(s),
                RiskPlanItem::Market(m) => markets.push(m),
            }
        }
        let header = header.ok_or_else(|| WireError::invalid("risk_plan", "no header"))?;
        Ok(RiskPlan {
            header,
            markets,
            pools,
            symbols,
        })
    }

    /// The answer parts of request `request_id`, each within one client frame; the last has
    /// `is_last` set.
    pub fn answer(self, request_id: u32) -> Vec<QueryResponse> {
        split_answer(request_id, self.into_items(), QueryBody::RiskPlan)
    }

    /// The item of `market`; `None` for a market the configuration does not list (`off`) and in
    /// an answer without Market items.
    pub fn market(&self, market: Market) -> Option<&RiskPlanMarket> {
        self.markets.iter().find(|m| m.market == market)
    }

    /// The pool of `ccy`.
    pub fn pool(&self, ccy: Ccy) -> Option<&RiskPlanPool> {
        self.pools.iter().find(|p| p.ccy == ccy)
    }

    /// The row of `symbol` in `market`.
    pub fn symbol(&self, market: Market, symbol: &str) -> Option<&RiskPlanSymbol> {
        self.symbols.iter().find(|s| s.market == market && s.symbol == symbol)
    }
}

/// The text of notification kind 6: `risk plan changed day=2026-11-10 version=8`.
///
/// The account service sends it to every session of the account after the settings changed or a
/// new risk day started; a client reads query kind 10 again. Readers ignore further `key=value`
/// words.
///
/// ```
/// use kunlun_common::risk::{ RiskChanged, RiskDay };
///
/// let c = RiskChanged { day: "2026-11-10".parse().unwrap(), version: 8 };
/// assert_eq!(c.text(), "risk plan changed day=2026-11-10 version=8");
/// assert_eq!(RiskChanged::parse(&c.text()), Some(c));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskChanged {
    /// Risk day.
    pub day: RiskDay,
    /// Version of the settings applied (0: none).
    pub version: u64,
}

impl RiskChanged {
    /// Leading words of the text.
    pub const PREFIX: &'static str = "risk plan changed";

    /// The text.
    pub fn text(&self) -> String {
        format!("{} day={} version={}", Self::PREFIX, self.day, self.version)
    }

    /// The day and version of a text; `None` when it is not a risk change text.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix(Self::PREFIX)?;
        let (mut day, mut version) = (None, None);
        for word in rest.split_whitespace() {
            match word.split_once('=') {
                Some(("day", v)) => day = v.parse().ok(),
                Some(("version", v)) => version = v.parse().ok(),
                _ => {}
            }
        }
        Some(RiskChanged {
            day: day?,
            version: version?,
        })
    }

    /// The notification (kind 6, no market) at `ts_ms`.
    pub fn notification(&self, ts_ms: u64) -> Notification {
        Notification {
            kind: NotificationKind::RiskChanged as u16,
            market: None,
            ts_ms,
            text: self.text(),
        }
    }
}
