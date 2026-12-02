//! Market rules: everything that differs between markets, as pure functions over a read-only
//! view. The core keeps the state, runs the common checks and writes what a rule measured into
//! the write-ahead log; replaying the log never calls a rule, so a rule may change between
//! versions ([`MarketRules::version`]) without changing the meaning of earlier records.
//!
//! | # | Item | Method |
//! |---|---|---|
//! | 1 | which currency's limit pool an order uses | [`MarketRules::pool_ccy`] |
//! | 2 | an order's use of the pool, its reserved price, opening and closing parts, market-specific refusals | [`MarketRules::assess`] |
//! | 3 | the change of use when a fill arrives | [`MarketRules::on_fill`] |
//! | 4 | the use returned when quantity stops working | [`MarketRules::on_release`] |
//! | 5 | replace requests and their reversal | [`MarketRules::on_replace`], [`MarketRules::revert_replace`] |
//! | 6 | short positions, quantity unit | [`MarketRules::allows_short`], [`MarketRules::qty_unit`] |
//! | 7 | whether working orders cross into the next risk day | [`MarketRules::carry_over`] |
//! | 8 | baseline position and baseline cash adjustments | [`MarketRules::baseline_position`], [`MarketRules::margin_deduction`], [`MarketRules::live_baseline`] |
//! | 9 | market-specific checks of an inventory level setting | [`MarketRules::validate_levels`] |
//!
//! Every measured use is a cost `price × quantity × rate` rounded to the minor unit of the pool
//! currency: up when it is taken, down when part of it is given back, and whatever an order still
//! holds when its last opening quantity fills or stops working, so nothing is left behind by
//! rounding.

pub mod cna;
pub mod fx;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{ccy_minor_dp, Amount, Ccy, Ratio};
use kunlun_common::risk::baseline::{BaselineCash, BaselinePosition};
use kunlun_common::risk::{QtyUnit, BP_WHOLE};
use kunlun_common::risk_management::QueuedExposure;

use crate::config::RiskConfig;
use crate::reject::Refusal;
use crate::types::{OpenOrder, PendingReplace, ReplaceSpec};

pub use cna::CnaRules;
pub use fx::FxRules;

/// Currency of a pool that cannot be told from the symbol (ISO 4217 "no currency").
pub const NO_CCY: Ccy = Ccy(*b"XXX");

/// What the core knows about one symbol of the account when it measures an order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SymbolView {
    /// Position at the baseline.
    pub base_qty: i64,
    /// `base_qty + bought − sold`.
    pub qty_now: i64,
    /// Working buy quantity (including the order being replaced).
    pub wb: i64,
    /// Working sell quantity (including the order being replaced).
    pub ws: i64,
    /// Sold today.
    pub sold: i64,
    /// Sellable quantity at the baseline (A-shares T+1).
    pub sellable_base: Option<i64>,
}

/// An order to measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderInput<'a> {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: &'a str,
    /// Side.
    pub side: Side,
    /// A market order (no price).
    pub market_order: bool,
    /// Limit price (zero for a market order).
    pub price: Price,
    /// Quantity.
    pub qty: i64,
}

/// What a rule measured for an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    /// Pool the order uses.
    pub pool: Ccy,
    /// Price its use is measured at.
    pub reserved_px: Price,
    /// Part that opens a position.
    pub open: i64,
    /// Part that closes a position.
    pub close: i64,
    /// Use of the pool.
    pub usage: Amount,
    /// A market-specific refusal, checked before every other check.
    pub refusal: Option<Refusal>,
    /// What the market's own rule still lets the account sell, checked last; `None` where the
    /// market has no such rule or the order buys.
    pub sellable: Option<i64>,
}

/// The effect of one fill on an order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FillEffect {
    /// Closing quantity consumed (fills take the closing part first).
    pub close_used: i64,
    /// Opening quantity consumed.
    pub open_used: i64,
    /// Change of the use the order holds (never above zero).
    pub held_delta: Amount,
    /// Change of the pool's use (signed: a refund or a surcharge).
    pub used_delta: Amount,
}

/// Quantity that stops working and the use it gives back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReleaseEffect {
    /// Quantity that stops working: `open_back + close_back`.
    pub qty: i64,
    /// Opening part (given back first).
    pub open_back: i64,
    /// Closing part.
    pub close_back: i64,
    /// Use given back to the pool.
    pub usage_back: Amount,
}

/// What a replace request does to an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceEffect {
    /// Reserved price after the request (never below the one before).
    pub reserved_after: Price,
    /// Working quantity added now (a decrease waits for its success).
    pub leaves_delta: i64,
    /// Opening part added.
    pub open_delta: i64,
    /// Closing part added.
    pub close_delta: i64,
    /// Use of the pool added.
    pub usage_delta: Amount,
}

/// A rule's answer to a replace request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceOutcome {
    /// The market does not support replacing; the request passes untouched and downstream
    /// refuses it.
    Unsupported,
    /// The request's effect, to be checked by the core.
    Assessed(ReplaceEffect),
}

/// The reversal of a replace request that did not take effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RevertEffect {
    /// Working quantity taken back.
    pub leaves_back: i64,
    /// Opening part taken back.
    pub open_back: i64,
    /// Closing part taken back.
    pub close_back: i64,
    /// Use given back to the pool.
    pub usage_back: Amount,
    /// Reserved price afterwards.
    pub reserved_after: Price,
}

/// Baseline of one symbol as a market reads a position row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BasePosition {
    /// Baseline position.
    pub base_qty: i64,
    /// Sellable quantity at the baseline, where the market has such a rule.
    pub sellable_base: Option<i64>,
}

/// The rules of one market. Implementations are stateless; every method is a pure function of
/// its arguments and the market's configuration.
pub trait MarketRules: Send + Sync + fmt::Debug {
    /// Market.
    fn market(&self) -> Market;

    /// Version of the rules, recorded with every order they measured.
    fn version(&self) -> u32;

    /// Unit of quantities.
    fn qty_unit(&self) -> QtyUnit {
        QtyUnit::for_market(self.market())
    }

    /// Currency of the pool an order of `symbol` uses; `None` when the symbol does not tell.
    fn pool_ccy(&self, symbol: &str) -> Option<Ccy>;

    /// Whether orders of this market usually use the pool of `ccy` (for display).
    fn serves_pool(&self, ccy: Ccy) -> bool;

    /// Whether some order of this market could use the pool of `ccy` (a limit may be set for it).
    fn may_use_pool(&self, ccy: Ccy) -> bool {
        self.serves_pool(ccy)
    }

    /// Measures a new order.
    fn assess(&self, order: &OrderInput<'_>, sym: &SymbolView) -> Result<Assessment, String>;

    /// The effect of a fill of `qty` at `px`.
    fn on_fill(&self, order: &OpenOrder, qty: i64, px: &Price) -> Result<FillEffect, String>;

    /// The effect of `qty` of the order's working quantity stopping.
    fn on_release(&self, order: &OpenOrder, qty: i64) -> Result<ReleaseEffect, String>;

    /// Measures a replace request; `sym` already counts the order's working quantity.
    fn on_replace(&self, order: &OpenOrder, change: ReplaceSpec, sym: &SymbolView) -> Result<ReplaceOutcome, String>;

    /// Reverses `pending` (one of `order.pending_replaces`).
    fn revert_replace(&self, order: &OpenOrder, pending: &PendingReplace) -> Result<RevertEffect, String>;

    /// Whether positions may be short (a negative lower level).
    fn allows_short(&self) -> bool;

    /// Whether the market limits sells by a quantity of its own (A-shares T+1), shown as the
    /// symbol's sellable quantity.
    fn has_sellable_rule(&self) -> bool {
        false
    }

    /// Whether a working order crosses into the next risk day (its unfilled opening use counts on
    /// the new day) or is dropped.
    fn carry_over(&self, order: &OpenOrder) -> bool;

    /// Reads the baseline of a position row.
    fn baseline_position(&self, pos: &BaselinePosition) -> BasePosition;

    /// What this market deducts from the baseline cash of a currency.
    fn margin_deduction(&self, cash: &BaselineCash) -> Amount;

    /// Whether the baseline is the position when it was read (the market trades while the
    /// baseline is taken), so fills around that moment need the report sequence watermark.
    fn live_baseline(&self) -> bool;

    /// Market-specific checks of an inventory level (the core checks `lower ≤ upper`).
    fn validate_levels(&self, lower: i64, upper: i64) -> Result<(), String>;

    /// Estimated use of the account's queued orders of `side` (the off-hours queue pre-check).
    fn queued_usage(&self, side: Side, exposure: &QueuedExposure) -> Amount;
}

/// The rules of every market, built from the configuration.
#[derive(Debug)]
pub struct Rulebook {
    rules: BTreeMap<Market, Box<dyn MarketRules>>,
}

impl Rulebook {
    /// Rules of every market with the parameters of `config` (a market without a table takes the
    /// defaults; the mode does not matter here).
    pub fn new(config: &RiskConfig) -> Self {
        let mut rules: BTreeMap<Market, Box<dyn MarketRules>> = BTreeMap::new();
        for m in Market::ALL {
            let mc = config.market(m);
            let r: Box<dyn MarketRules> = match m {
                Market::CnA => Box::new(CnaRules::new(&mc)),
                Market::Fx => Box::new(FxRules::new(&mc)),
            };
            rules.insert(m, r);
        }
        Self { rules }
    }

    /// Rules of every market with the default parameters.
    pub fn standard() -> Self {
        Self::new(&RiskConfig::default())
    }

    /// A rulebook of the given rules, one per market (for tests and custom markets).
    pub fn from_rules(list: Vec<Box<dyn MarketRules>>) -> Self {
        Self {
            rules: list.into_iter().map(|r| (r.market(), r)).collect(),
        }
    }

    /// The rules of `market`.
    pub fn get(&self, market: Market) -> Option<&dyn MarketRules> {
        self.rules.get(&market).map(|r| r.as_ref())
    }

    /// Markets with rules.
    pub fn markets(&self) -> impl Iterator<Item = Market> + '_ {
        self.rules.keys().copied()
    }
}

// ========== Cost arithmetic shared by the rules ==========

fn rate(bp: u32) -> Result<Ratio, String> {
    Ratio::new(i64::from(bp), 4).map_err(|e| format!("rate {bp} bp: {e}"))
}

/// `price × qty × bp / 10000` rounded up to the minor unit of `ccy`.
pub fn cost_ceil(price: &Price, qty: i64, bp: u32, ccy: Ccy) -> Result<Amount, String> {
    if qty <= 0 {
        return Ok(Amount::ZERO);
    }
    let notional = Amount::of(price, qty).ok_or_else(|| format!("notional of {qty} at {price} overflows"))?;
    notional
        .mul_ratio_ceil_to(&rate(bp)?, ccy_minor_dp(ccy))
        .ok_or_else(|| format!("cost of {qty} at {price} overflows"))
}

/// `price × qty × bp / 10000` rounded down to the minor unit of `ccy`.
pub fn cost_floor(price: &Price, qty: i64, bp: u32, ccy: Ccy) -> Result<Amount, String> {
    if qty <= 0 {
        return Ok(Amount::ZERO);
    }
    let notional = Amount::of(price, qty).ok_or_else(|| format!("notional of {qty} at {price} overflows"))?;
    let exact = notional
        .mul_div_floor(i64::from(bp), i64::from(BP_WHOLE))
        .ok_or_else(|| format!("cost of {qty} at {price} overflows"))?;
    Ok(exact.floor_to(ccy_minor_dp(ccy)))
}

/// The larger of two prices by value.
pub fn max_price(a: Price, b: Price) -> Price {
    if b.cmp_value(&a) == Ordering::Greater {
        b
    } else {
        a
    }
}

/// The fill of `qty` at `px` on `order` whose use is `bp` basis points of the notional: the
/// closing part is consumed first, then the opening part; the opening part frees its share of
/// the held use (everything it holds once the last opening quantity fills) and costs the fill
/// price instead.
pub fn fill_at_rate(order: &OpenOrder, qty: i64, px: &Price, bp: u32) -> Result<FillEffect, String> {
    let qty = qty.max(0);
    let close_used = qty.min(order.close_left.max(0));
    let open_used = (qty - close_used).min(order.open_left.max(0));
    if open_used == 0 {
        return Ok(FillEffect {
            close_used,
            open_used,
            ..FillEffect::default()
        });
    }
    let share = if open_used >= order.open_left {
        order.held
    } else {
        order
            .held
            .min(cost_ceil(&order.reserved_px, open_used, bp, order.pool)?)
    };
    let cost = cost_ceil(px, open_used, bp, order.pool)?;
    Ok(FillEffect {
        close_used,
        open_used,
        held_delta: -share,
        used_delta: cost - share,
    })
}

/// `qty` of `order`'s working quantity stops: the opening part goes first and gives back its
/// share of the held use (everything once no opening quantity is left), then the closing part.
pub fn release_at_rate(order: &OpenOrder, qty: i64, bp: u32) -> Result<ReleaseEffect, String> {
    let qty = qty.clamp(0, order.leaves.max(0));
    let open_back = qty.min(order.open_left.max(0));
    let close_back = (qty - open_back).min(order.close_left.max(0));
    let usage_back = if open_back >= order.open_left {
        order.held
    } else {
        order
            .held
            .min(cost_floor(&order.reserved_px, open_back, bp, order.pool)?)
    };
    Ok(ReleaseEffect {
        qty: open_back + close_back,
        open_back,
        close_back,
        usage_back,
    })
}

/// Reverses `pending`: its added quantity (what fills left of it) stops working, the reserved
/// price falls back to the highest of its price before and the other pending requests, and the
/// order keeps the use of what is left at that price.
pub fn revert_at_rate(order: &OpenOrder, pending: &PendingReplace, bp: u32) -> Result<RevertEffect, String> {
    let open_back = pending.open_delta.clamp(0, order.open_left.max(0));
    let close_back = pending.close_delta.clamp(0, order.close_left.max(0));
    let others = order
        .pending_replaces
        .iter()
        .filter(|p| p.request_id != pending.request_id)
        .map(|p| p.reserved_after)
        .fold(pending.reserved_before, max_price);
    let reserved_after = if others.cmp_value(&order.reserved_px) == Ordering::Less {
        others
    } else {
        order.reserved_px
    };
    let open_after = order.open_left - open_back;
    let usage_back = if open_after <= 0 {
        order.held
    } else {
        let keep = cost_ceil(&reserved_after, open_after, bp, order.pool)?;
        if order.held > keep {
            order.held - keep
        } else {
            Amount::ZERO
        }
    };
    Ok(RevertEffect {
        leaves_back: open_back + close_back,
        open_back,
        close_back,
        usage_back,
        reserved_after,
    })
}

/// Splits `qty` of `side` into the part that closes a position and the part that opens one,
/// given the position and the working orders: a buy first covers the short position left after
/// the working buys, a sell first sells the long position left after the working sells.
pub fn split_open_close(side: Side, qty: i64, sym: &SymbolView) -> (i64, i64) {
    let available = match side {
        Side::Buy => sym.qty_now.saturating_add(sym.wb).saturating_neg().max(0),
        Side::Sell => sym.qty_now.saturating_sub(sym.ws).max(0),
    };
    let close = qty.min(available).max(0);
    (qty - close, close)
}

#[cfg(test)]
mod tests;
