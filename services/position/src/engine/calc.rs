//! Figures of every PnL level, computed when read from additive quantities and the marks of the
//! symbol.
//!
//! Notation: `Q`, `C` are the signed position and its cost including unreleased opening fee and
//! tax; `Q_open`, `C_open` the same at the start of the trading day; `M` the mark; `M_prev` the
//! previous close; `cash = Σ sell notional − Σ buy notional` of the day.
//!
//! ```text
//! symbol (or any sum of symbols of the same instrument):
//!   carry      = Q_open × (M − M_prev)                 PnL of the position carried in
//!   trading    = M × (Q − Q_open) + cash               = M × (buy_qty − sell_qty) + (sell_amt − buy_amt)
//!   day_pnl    = carry + trading                       gross mark-to-market PnL of the day
//!   day_net    = day_pnl − fee − tax
//!   realized   = Σ realized of the day's fills          net of fee and tax (FIFO)
//!   unrealized = Q × M − C                             closing charges are not anticipated
//!   U_start    = Q_open × M_prev − C_open
//! order o (side s_o):
//!   day_pnl_o    = s_o × (M × fill_qty_o − fill_amt_o)
//!   unrealized_o = M × open_qty_o − open_cost_o         lots the order opened that are still open
//! carry row:
//!   day_pnl = day_net = carry ; fee = tax = realized = 0 ; unrealized = M × carry_qty − carry_cost
//! ```
//!
//! `realized` and `unrealized` already include fee and tax; `fee` and `tax` are the day's totals
//! and only enter `day_net`. The `cum_*` figures are the totals since the position was first
//! booked, including the current day; `cum_realized + unrealized` is the P&L to date
//! ([`to_date`]).
//!
//! Invariants, exact integer equalities for every (market, currency):
//!
//! | # | Invariant |
//! |---|---|
//! | I1 | symbol `day_pnl` = carry row `carry` + Σ orders `day_pnl_o` |
//! | I2 | symbol `realized` = Σ orders `realized_o` |
//! | I3 | symbol `unrealized` = carry row `unrealized` + Σ orders `unrealized_o` |
//! | I4 | symbol `fee`, `tax` = Σ orders; symbol `day_net` = carry row + Σ orders `day_net_o` |
//! | I5 | symbol `day_net` = `realized` + `unrealized` − `U_start` |
//! | I6 | every figure of a parent level = Σ of its children |
//! | I7 | a fill's `close_ch + open_ch == ch`; Σ match `close_ch` = `close_ch`; a lot closed in full releases all of its charges |
//!
//! I1–I4 hold because every fill, match, and lot is attributed to exactly one order row; I5
//! because each fill's realized PnL equals its net cash flow plus the change of `C`; I6 because the
//! figures are linear in the additive quantities and every account sees the same `M` and `M_prev`.
//! Prices enter as per-unit [`Amount`]s ([`Amount::per_unit`]), so every product is linear in the
//! quantity and the equalities hold to the last unit.

use std::iter::Sum;
use std::ops::{Add, AddAssign};

use kunlun_common::market::Price;
use kunlun_common::position::{Amount, SymbolKey};
use serde::Serialize;

use super::book::{ClassBook, DayLegs, OrderPnL};
use super::fifo::Lots;
use super::rollup::SymbolAgg;
use super::side_sign;

/// Decimal places added to the price scale for average prices.
pub const AVG_EXTRA_PLACES: u8 = 4;

/// Mark and previous close of one symbol, as used by one read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SymMarks {
    /// Current mark `M`.
    pub m: Price,
    /// Previous trading day's close `M_prev`.
    pub m_prev: Price,
}

impl SymMarks {
    /// Mark and previous close.
    pub const fn new(m: Price, m_prev: Price) -> Self {
        Self { m, m_prev }
    }
}

/// Supplies the marks of each symbol for a read. One read must see one value per symbol, so that
/// the figures of all accounts holding it add up.
pub trait MarkSource {
    /// Marks of `sym`.
    fn marks(&self, sym: &SymbolKey) -> SymMarks;
}

impl<F> MarkSource for F
where
    F: Fn(&SymbolKey) -> SymMarks,
{
    fn marks(&self, sym: &SymbolKey) -> SymMarks {
        self(sym)
    }
}

/// PnL figures of one row at any level; every field adds up across rows of the same market and
/// currency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PnlFigures {
    /// PnL of the position carried in from the previous day.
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
    /// Realized PnL of the day, net of fee and tax.
    pub realized: Amount,
    /// Unrealized PnL against a cost that includes unreleased opening fee and tax.
    pub unrealized: Amount,
    /// Signed position value at the mark.
    pub market_value: Amount,
    /// Realized PnL since first booked, including the day.
    pub cum_realized: Amount,
    /// Fee since first booked, including the day.
    pub cum_fee: Amount,
    /// Tax since first booked, including the day.
    pub cum_tax: Amount,
}

impl Add for PnlFigures {
    type Output = PnlFigures;

    fn add(self, r: PnlFigures) -> PnlFigures {
        PnlFigures {
            carry: self.carry + r.carry,
            trading: self.trading + r.trading,
            day_pnl: self.day_pnl + r.day_pnl,
            fee: self.fee + r.fee,
            tax: self.tax + r.tax,
            day_net: self.day_net + r.day_net,
            realized: self.realized + r.realized,
            unrealized: self.unrealized + r.unrealized,
            market_value: self.market_value + r.market_value,
            cum_realized: self.cum_realized + r.cum_realized,
            cum_fee: self.cum_fee + r.cum_fee,
            cum_tax: self.cum_tax + r.cum_tax,
        }
    }
}

impl AddAssign for PnlFigures {
    fn add_assign(&mut self, rhs: PnlFigures) {
        *self = *self + rhs;
    }
}

impl Sum for PnlFigures {
    fn sum<I: Iterator<Item = PnlFigures>>(iter: I) -> PnlFigures {
        iter.fold(PnlFigures::default(), Add::add)
    }
}

/// Figures of an aggregate (one book, or the sum of many books of one instrument).
pub fn agg_figures(agg: &SymbolAgg, marks: &SymMarks) -> PnlFigures {
    let m = Amount::per_unit(&marks.m);
    let m_prev = Amount::per_unit(&marks.m_prev);
    let market_value = m.saturating_mul_qty(agg.qty);
    let m_open = m.saturating_mul_qty(agg.q_open);
    let carry = m_open - m_prev.saturating_mul_qty(agg.q_open);
    let trading = market_value - m_open + agg.cash;
    let day_pnl = carry + trading;
    PnlFigures {
        carry,
        trading,
        day_pnl,
        fee: agg.fee,
        tax: agg.tax,
        day_net: day_pnl - agg.fee - agg.tax,
        realized: agg.realized,
        unrealized: market_value - agg.cost,
        market_value,
        cum_realized: agg.cum.realized + agg.realized,
        cum_fee: agg.cum.fee + agg.fee,
        cum_tax: agg.cum.tax + agg.tax,
    }
}

/// P&L to date of a row, `cum_realized + unrealized`: the series of its drawdown
/// ([`super::drawdown`]).
pub fn to_date(f: &PnlFigures) -> Amount {
    f.cum_realized + f.unrealized
}

/// Figures of one position track.
pub fn day_figures(book: &ClassBook, marks: &SymMarks) -> PnlFigures {
    agg_figures(&book.agg(), marks)
}

/// Unrealized PnL at the start of the day: `Q_open × M_prev − C_open`.
pub fn u_start(agg: &SymbolAgg, m_prev: &Price) -> Amount {
    Amount::per_unit(m_prev).saturating_mul_qty(agg.q_open) - agg.cost_open
}

/// Figures of one order of the current trading day at mark `m`.
pub fn order_figures(order: &OrderPnL, m: &Price) -> PnlFigures {
    let m = Amount::per_unit(m);
    let gross = m.saturating_mul_qty(order.fill_qty) - order.fill_amt;
    let day_pnl = if side_sign(order.side) < 0 { -gross } else { gross };
    let market_value = m.saturating_mul_qty(order.open_qty);
    PnlFigures {
        carry: Amount::ZERO,
        trading: day_pnl,
        day_pnl,
        fee: order.fee,
        tax: order.tax,
        day_net: day_pnl - order.fee - order.tax,
        realized: order.realized,
        unrealized: market_value - order.open_cost,
        market_value,
        cum_realized: order.realized,
        cum_fee: order.fee,
        cum_tax: order.tax,
    }
}

/// Figures of the carry row of one position track: the lots opened on earlier trading days, and
/// the totals of those days.
pub fn carry_figures(book: &ClassBook, marks: &SymMarks) -> PnlFigures {
    let m = Amount::per_unit(&marks.m);
    let m_prev = Amount::per_unit(&marks.m_prev);
    let carry = m.saturating_mul_qty(book.q_open) - m_prev.saturating_mul_qty(book.q_open);
    let market_value = m.saturating_mul_qty(book.carry_qty);
    PnlFigures {
        carry,
        trading: Amount::ZERO,
        day_pnl: carry,
        fee: Amount::ZERO,
        tax: Amount::ZERO,
        day_net: carry,
        realized: Amount::ZERO,
        unrealized: market_value - book.carry_cost,
        market_value,
        cum_realized: book.cum.realized,
        cum_fee: book.cum.fee,
        cum_tax: book.cum.tax,
    }
}

/// `trading` from the day's buy and sell legs: `M × (buy_qty − sell_qty) + (sell_amt − buy_amt)`;
/// equal to the `trading` of [`agg_figures`].
pub fn trading_from_legs(legs: &DayLegs, m: &Price) -> Amount {
    let m = Amount::per_unit(m);
    m.saturating_mul_qty(legs.buy_qty) - m.saturating_mul_qty(legs.sell_qty) + legs.sell_amt - legs.buy_amt
}

/// Average cost including unreleased opening fee and tax, `C ÷ Q`, truncated toward zero to
/// `price_scale + 4` places; `None` for a flat position.
pub fn avg_cost(lots: &Lots, price_scale: u8) -> Option<Price> {
    lots.cost()
        .per_qty_trunc(lots.qty(), price_scale.saturating_add(AVG_EXTRA_PLACES))
}

/// Average opening price without charges, `Σ px × qty ÷ Q`, truncated toward zero to
/// `price_scale + 4` places; `None` for a flat position.
pub fn avg_px(lots: &Lots, price_scale: u8) -> Option<Price> {
    lots.gross()
        .per_qty_trunc(lots.qty(), price_scale.saturating_add(AVG_EXTRA_PLACES))
}

#[cfg(test)]
mod tests {
    use kunlun_common::market::Market;

    use super::*;

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    #[test]
    fn aggregate_formulas() {
        // Two-day example: 2,000 carried at a cost of 206,206 (previous close 108), sold at 105
        // with a fee of 210, mark 104.
        let agg = SymbolAgg {
            q_open: 2000,
            qty: 0,
            cost_open: Amount::from_units(206_206),
            cost: Amount::ZERO,
            cash: Amount::from_units(210_000),
            realized: Amount::from_units(3584),
            fee: Amount::from_units(210),
            ..SymbolAgg::ZERO
        };
        let f = agg_figures(&agg, &SymMarks::new(px("104"), px("108")));
        assert_eq!(f.carry, Amount::from_units(-8000));
        assert_eq!(f.trading, Amount::from_units(2000));
        assert_eq!(f.day_pnl, Amount::from_units(-6000));
        assert_eq!(f.day_net, Amount::from_units(-6210));
        assert_eq!(f.unrealized, Amount::ZERO);
        assert_eq!(u_start(&agg, &px("108")), Amount::from_units(9794));
        assert_eq!(f.day_net, f.realized + f.unrealized - u_start(&agg, &px("108")));
        assert_eq!(to_date(&f), Amount::from_units(3584));
    }

    #[test]
    fn legs_and_aggregate_agree() {
        let legs = DayLegs {
            buy_qty: 3000,
            buy_amt: Amount::from_units(306_000),
            sell_qty: 1000,
            sell_amt: Amount::from_units(110_000),
        };
        assert_eq!(trading_from_legs(&legs, &px("108")), Amount::from_units(20_000));
        let agg = SymbolAgg {
            qty: 2000,
            cash: Amount::from_units(-196_000),
            ..SymbolAgg::ZERO
        };
        assert_eq!(
            agg_figures(&agg, &SymMarks::new(px("108"), px("0"))).trading,
            Amount::from_units(20_000)
        );
    }

    #[test]
    fn closures_are_mark_sources() {
        let source =
            |sym: &SymbolKey| SymMarks::new(if sym.market == Market::Fx { px("1.1") } else { px("10") }, px("9"));
        assert_eq!(source.marks(&SymbolKey::new(Market::CnA, "600000")).m, px("10"));
        assert_eq!(source.marks(&SymbolKey::new(Market::Fx, "EURUSD")).m, px("1.1"));
        let total: PnlFigures = [PnlFigures {
            fee: Amount::from_units(1),
            ..Default::default()
        }; 3]
            .into_iter()
            .sum();
        assert_eq!(total.fee, Amount::from_units(3));
    }
}
