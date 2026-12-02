//! Additive quantities of a position track and the fund and total rollup.
//!
//! [`SymbolAgg`] holds everything the figures of one symbol need besides its marks, and every
//! field adds up across accounts: the fund and total levels keep one [`SymbolAgg`] per
//! (fund, symbol, trade class) and per (symbol, trade class), and the figures of a level are
//! [`agg_figures`](super::calc::agg_figures) of those sums. Because the figures are linear in
//! these fields and every account sees the same mark and previous close of a symbol, the figures
//! of a parent level equal the sum of its children exactly.
//!
//! The rollup is maintained incrementally: before a fill the ledger takes the book's
//! [`SymbolAgg`], after it takes it again, and adds the difference to the fund and the total
//! ([`Rollup::apply_delta`]). Everything is integer, so no error accumulates; [`Rollup::from_books`]
//! rebuilds the rollup from the books and [`Rollup::mismatches`] compares the two.
//!
//! A mark change touches nothing here: the price-dependent figures are computed when read.

use std::collections::BTreeMap;
use std::ops::{Add, AddAssign, Sub, SubAssign};

use kunlun_common::market::Market;
use kunlun_common::position::{Amount, FundId, PnlLevel, PositionKey, Qty, SymbolKey, TradeClass};

/// Realized PnL, fee, and tax accumulated over the trading days before the current one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CumFigures {
    /// Realized PnL (net of fee and tax).
    pub realized: Amount,
    /// Fee.
    pub fee: Amount,
    /// Tax.
    pub tax: Amount,
}

impl Add for CumFigures {
    type Output = CumFigures;

    fn add(self, rhs: CumFigures) -> CumFigures {
        CumFigures {
            realized: self.realized + rhs.realized,
            fee: self.fee + rhs.fee,
            tax: self.tax + rhs.tax,
        }
    }
}

impl Sub for CumFigures {
    type Output = CumFigures;

    fn sub(self, rhs: CumFigures) -> CumFigures {
        CumFigures {
            realized: self.realized - rhs.realized,
            fee: self.fee - rhs.fee,
            tax: self.tax - rhs.tax,
        }
    }
}

impl AddAssign for CumFigures {
    fn add_assign(&mut self, rhs: CumFigures) {
        *self = *self + rhs;
    }
}

impl SubAssign for CumFigures {
    fn sub_assign(&mut self, rhs: CumFigures) {
        *self = *self - rhs;
    }
}

/// Additive quantities of one symbol and trade class: one position track, or the sum of many.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SymbolAgg {
    /// Signed position at the start of the trading day.
    pub q_open: Qty,
    /// Signed position now.
    pub qty: Qty,
    /// Cost (with unreleased charges) at the start of the trading day.
    pub cost_open: Amount,
    /// Cost (with unreleased charges) now.
    pub cost: Amount,
    /// `Σ sell notional − Σ buy notional` of the trading day (gross of charges).
    pub cash: Amount,
    /// Realized PnL of the trading day (net of fee and tax).
    pub realized: Amount,
    /// Fee of the trading day.
    pub fee: Amount,
    /// Tax of the trading day.
    pub tax: Amount,
    /// Totals of the earlier trading days.
    pub cum: CumFigures,
}

impl SymbolAgg {
    /// All zero.
    pub const ZERO: SymbolAgg = SymbolAgg {
        q_open: 0,
        qty: 0,
        cost_open: Amount::ZERO,
        cost: Amount::ZERO,
        cash: Amount::ZERO,
        realized: Amount::ZERO,
        fee: Amount::ZERO,
        tax: Amount::ZERO,
        cum: CumFigures {
            realized: Amount::ZERO,
            fee: Amount::ZERO,
            tax: Amount::ZERO,
        },
    };

    /// Whether every field is zero.
    pub fn is_zero(&self) -> bool {
        *self == SymbolAgg::ZERO
    }

    /// Start the next trading day: the day's realized PnL, fee, and tax move into the totals,
    /// the current position and cost become the opening ones, and the day's cash flow restarts.
    pub fn roll(&mut self) {
        self.cum += CumFigures {
            realized: self.realized,
            fee: self.fee,
            tax: self.tax,
        };
        self.q_open = self.qty;
        self.cost_open = self.cost;
        self.cash = Amount::ZERO;
        self.realized = Amount::ZERO;
        self.fee = Amount::ZERO;
        self.tax = Amount::ZERO;
    }
}

impl Add for SymbolAgg {
    type Output = SymbolAgg;

    fn add(self, rhs: SymbolAgg) -> SymbolAgg {
        SymbolAgg {
            q_open: self.q_open.saturating_add(rhs.q_open),
            qty: self.qty.saturating_add(rhs.qty),
            cost_open: self.cost_open + rhs.cost_open,
            cost: self.cost + rhs.cost,
            cash: self.cash + rhs.cash,
            realized: self.realized + rhs.realized,
            fee: self.fee + rhs.fee,
            tax: self.tax + rhs.tax,
            cum: self.cum + rhs.cum,
        }
    }
}

impl Sub for SymbolAgg {
    type Output = SymbolAgg;

    fn sub(self, rhs: SymbolAgg) -> SymbolAgg {
        SymbolAgg {
            q_open: self.q_open.saturating_sub(rhs.q_open),
            qty: self.qty.saturating_sub(rhs.qty),
            cost_open: self.cost_open - rhs.cost_open,
            cost: self.cost - rhs.cost,
            cash: self.cash - rhs.cash,
            realized: self.realized - rhs.realized,
            fee: self.fee - rhs.fee,
            tax: self.tax - rhs.tax,
            cum: self.cum - rhs.cum,
        }
    }
}

impl AddAssign for SymbolAgg {
    fn add_assign(&mut self, rhs: SymbolAgg) {
        *self = *self + rhs;
    }
}

impl SubAssign for SymbolAgg {
    fn sub_assign(&mut self, rhs: SymbolAgg) {
        *self = *self - rhs;
    }
}

/// Fund and total levels: one [`SymbolAgg`] per (fund, symbol, trade class) and per
/// (symbol, trade class).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rollup {
    fund: BTreeMap<FundId, BTreeMap<(SymbolKey, TradeClass), SymbolAgg>>,
    total: BTreeMap<(SymbolKey, TradeClass), SymbolAgg>,
}

/// An entry where the incremental rollup and the recomputed one differ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollupMismatch {
    /// [`PnlLevel::Fund`] or [`PnlLevel::Total`].
    pub level: PnlLevel,
    /// Fund, for the fund level.
    pub fund: Option<FundId>,
    /// Symbol.
    pub sym: SymbolKey,
    /// Trade class.
    pub class: TradeClass,
    /// Incrementally maintained value.
    pub incremental: SymbolAgg,
    /// Value recomputed from the books.
    pub recomputed: SymbolAgg,
}

impl Rollup {
    /// Empty rollup.
    pub fn new() -> Self {
        Self::default()
    }

    /// Rollup recomputed from the books: `(position key, the book's SymbolAgg)` pairs.
    pub fn from_books<I>(books: I) -> Rollup
    where
        I: IntoIterator<Item = (PositionKey, SymbolAgg)>,
    {
        let mut out = Rollup::new();
        for (key, agg) in books {
            out.apply_delta(&key, &agg);
        }
        out
    }

    /// Add the change of one position track to its fund and to the total.
    pub fn apply_delta(&mut self, key: &PositionKey, delta: &SymbolAgg) {
        let entry = (key.sym.clone(), key.class);
        *self
            .fund
            .entry(key.fund())
            .or_default()
            .entry(entry.clone())
            .or_default() += *delta;
        *self.total.entry(entry).or_default() += *delta;
    }

    /// Roll every entry of `market` to the next trading day ([`SymbolAgg::roll`]).
    pub fn roll_market(&mut self, market: Market) {
        let entries = self
            .fund
            .values_mut()
            .flat_map(|m| m.iter_mut())
            .chain(self.total.iter_mut());
        for ((sym, _), agg) in entries {
            if sym.market == market {
                agg.roll();
            }
        }
    }

    /// Funds with at least one entry.
    pub fn funds(&self) -> impl Iterator<Item = &FundId> {
        self.fund.keys()
    }

    /// Entries of one fund.
    pub fn fund_entries(&self, fund: &FundId) -> impl Iterator<Item = (&SymbolKey, TradeClass, &SymbolAgg)> {
        self.fund
            .get(fund)
            .into_iter()
            .flat_map(|m| m.iter().map(|((sym, class), agg)| (sym, *class, agg)))
    }

    /// Entries of the total level.
    pub fn total_entries(&self) -> impl Iterator<Item = (&SymbolKey, TradeClass, &SymbolAgg)> {
        self.total.iter().map(|((sym, class), agg)| (sym, *class, agg))
    }

    /// Entries that differ from `recomputed`; a missing entry counts as zero.
    pub fn mismatches(&self, recomputed: &Rollup) -> Vec<RollupMismatch> {
        let mut out = Vec::new();
        let empty = BTreeMap::new();
        let mut funds: Vec<&FundId> = self.fund.keys().chain(recomputed.fund.keys()).collect();
        funds.sort();
        funds.dedup();
        for b in funds {
            let mine = self.fund.get(b).unwrap_or(&empty);
            let theirs = recomputed.fund.get(b).unwrap_or(&empty);
            diff_maps(mine, theirs, |(sym, class), incremental, recomputed| {
                out.push(RollupMismatch {
                    level: PnlLevel::Fund,
                    fund: Some(*b),
                    sym: sym.clone(),
                    class: *class,
                    incremental,
                    recomputed,
                });
            });
        }
        diff_maps(
            &self.total,
            &recomputed.total,
            |(sym, class), incremental, recomputed| {
                out.push(RollupMismatch {
                    level: PnlLevel::Total,
                    fund: None,
                    sym: sym.clone(),
                    class: *class,
                    incremental,
                    recomputed,
                });
            },
        );
        out
    }
}

fn diff_maps<F>(
    mine: &BTreeMap<(SymbolKey, TradeClass), SymbolAgg>,
    theirs: &BTreeMap<(SymbolKey, TradeClass), SymbolAgg>,
    mut on_diff: F,
) where
    F: FnMut(&(SymbolKey, TradeClass), SymbolAgg, SymbolAgg),
{
    for (k, a) in mine {
        let b = theirs.get(k).copied().unwrap_or_default();
        if *a != b {
            on_diff(k, *a, b);
        }
    }
    for (k, b) in theirs {
        if !mine.contains_key(k) && !b.is_zero() {
            on_diff(k, SymbolAgg::ZERO, *b);
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_common::account_id::FullAccount;

    use super::*;

    fn key(account: &str, symbol: &str) -> PositionKey {
        let fa: FullAccount = account.parse().unwrap();
        PositionKey::new(fa, SymbolKey::new(Market::CnA, symbol), TradeClass::Cash)
    }

    fn agg(qty: Qty, cost: i64, cash: i64) -> SymbolAgg {
        SymbolAgg {
            qty,
            cost: Amount::from_units(cost),
            cash: Amount::from_units(cash),
            ..SymbolAgg::ZERO
        }
    }

    #[test]
    fn deltas_add_up_per_fund_and_total() {
        let mut r = Rollup::new();
        r.apply_delta(&key("A0010000001", "600000"), &agg(2000, 206_206, -196_000));
        r.apply_delta(&key("A0010000002", "600000"), &agg(1000, 107_107, -107_000));
        r.apply_delta(&key("B0020000003", "600000"), &agg(-500, -54_445, 54_500));
        let a: Vec<_> = r.fund_entries(b"A001").collect();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].2.qty, 3000);
        assert_eq!(a[0].2.cash, Amount::from_units(-303_000));
        let t: Vec<_> = r.total_entries().collect();
        assert_eq!(t[0].2.qty, 2500);
        assert_eq!(r.funds().count(), 2);
        assert!(r.fund_entries(b"Z999").next().is_none());
    }

    #[test]
    fn recompute_matches_and_detects_drift() {
        let books = vec![
            (key("A0010000001", "600000"), agg(10, 100, -100)),
            (key("B0020000003", "000001"), agg(-5, -50, 50)),
        ];
        let mut r = Rollup::new();
        for (k, a) in &books {
            r.apply_delta(k, &(*a - SymbolAgg::ZERO));
        }
        let rebuilt = Rollup::from_books(books.clone());
        assert!(r.mismatches(&rebuilt).is_empty());
        r.apply_delta(&key("A0010000001", "600000"), &agg(1, 0, 0));
        let m = r.mismatches(&rebuilt);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].level, PnlLevel::Fund);
        assert_eq!(m[1].level, PnlLevel::Total);
        assert_eq!(m[0].incremental.qty - m[0].recomputed.qty, 1);
        // Entries missing on one side compare as zero.
        let extra = Rollup::from_books(vec![(key("C0030000004", "600000"), SymbolAgg::ZERO)]);
        assert!(Rollup::new().mismatches(&extra).is_empty());
    }

    #[test]
    fn roll_moves_the_day_into_totals() {
        let mut a = SymbolAgg {
            q_open: 0,
            qty: 2000,
            cost: Amount::from_units(206_206),
            cash: Amount::from_units(-196_000),
            realized: Amount::from_units(9790),
            fee: Amount::from_units(416),
            ..SymbolAgg::ZERO
        };
        a.roll();
        assert_eq!(
            (a.q_open, a.cost_open, a.cash, a.realized, a.fee),
            (
                2000,
                Amount::from_units(206_206),
                Amount::ZERO,
                Amount::ZERO,
                Amount::ZERO
            )
        );
        assert_eq!(
            (a.cum.realized, a.cum.fee),
            (Amount::from_units(9790), Amount::from_units(416))
        );
        let mut r = Rollup::new();
        r.apply_delta(
            &key("A0010000001", "600000"),
            &SymbolAgg {
                realized: Amount::from_units(5),
                ..SymbolAgg::ZERO
            },
        );
        r.roll_market(Market::Fx);
        assert_eq!(r.total_entries().next().unwrap().2.realized, Amount::from_units(5));
        r.roll_market(Market::CnA);
        let (_, _, t) = r.total_entries().next().unwrap();
        assert_eq!((t.realized, t.cum.realized), (Amount::ZERO, Amount::from_units(5)));
    }
}
