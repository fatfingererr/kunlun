//! The common checks, in their fixed order: the market's own refusal (market orders), the limit
//! pool (5015), the upper level for a buy (5016) or the lower level for a sell (5017), and the
//! market's sellable quantity (5018). Working orders count as if they fill completely.
//!
//! - Pool: `used + usage ≤ limit`, checked only when the order uses the pool (a sell of A-shares or
//!   an FX order that only closes passes an exhausted pool).
//! - Upper level: `qty_now + working buys + q ≤ upper`.
//! - Lower level: `qty_now − working sells − q ≥ lower`.

use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};

use crate::reject::{self, Refusal};
use crate::rules::SymbolView;

/// What the checks look at besides the symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckInput<'a> {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: &'a str,
    /// Side.
    pub side: Side,
    /// Quantity added to the working orders.
    pub qty: i64,
    /// Pool currency.
    pub pool: Ccy,
    /// The pool's use now.
    pub used: Amount,
    /// The pool's limit.
    pub limit: Amount,
    /// The use the order adds.
    pub usage: Amount,
    /// Lower level.
    pub lower: i64,
    /// Upper level.
    pub upper: i64,
    /// Whether the levels are checked.
    pub levels_checked: bool,
    /// Sellable quantity (`None`: no such rule).
    pub sellable: Option<i64>,
}

/// The first refusal of the checks, after `market_refusal` (the market's own).
pub fn first_refusal(input: &CheckInput<'_>, sym: &SymbolView, market_refusal: Option<&Refusal>) -> Option<Refusal> {
    if let Some(r) = market_refusal {
        return Some(r.clone());
    }
    if input.usage.is_positive() && input.used + input.usage > input.limit {
        return Some(reject::day_limit(
            input.pool,
            input.market,
            input.used,
            input.limit,
            input.usage,
        ));
    }
    if input.levels_checked {
        let (now, q) = (i128::from(sym.qty_now), i128::from(input.qty));
        match input.side {
            Side::Buy => {
                if now + i128::from(sym.wb) + q > i128::from(input.upper) {
                    return Some(reject::above_upper(
                        input.market,
                        input.symbol,
                        sym.qty_now,
                        sym.wb,
                        input.qty,
                        input.upper,
                    ));
                }
            }
            Side::Sell => {
                if now - i128::from(sym.ws) - q < i128::from(input.lower) {
                    return Some(reject::below_lower(
                        input.market,
                        input.symbol,
                        sym.qty_now,
                        sym.ws,
                        input.qty,
                        input.lower,
                    ));
                }
            }
        }
    }
    if let Some(s) = input.sellable {
        if input.qty > s {
            return Some(reject::not_sellable(input.market, input.symbol, s, input.qty));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::error::RejectCode;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn input(side: Side, qty: i64, usage: &str) -> CheckInput<'static> {
        CheckInput {
            market: Market::CnA,
            symbol: "600519",
            side,
            qty,
            pool: Ccy::CNY,
            used: amt("510000"),
            limit: amt("600000"),
            usage: amt(usage),
            lower: 1000,
            upper: 3000,
            levels_checked: true,
            sellable: None,
        }
    }

    #[test]
    fn order_of_checks_and_boundaries() {
        let sym = SymbolView {
            base_qty: 2000,
            qty_now: 2000,
            wb: 300,
            ws: 0,
            sold: 0,
            sellable_base: Some(2000),
        };
        // Exactly at the limit and at the upper level passes.
        assert_eq!(first_refusal(&input(Side::Buy, 700, "90000"), &sym, None), None);
        // One minor unit above the limit: the pool refuses before the level is looked at.
        let r = first_refusal(&input(Side::Buy, 900, "90000.01"), &sym, None).unwrap();
        assert_eq!(r.code, RejectCode::RiskDayLimit);
        assert_eq!(
            first_refusal(&input(Side::Buy, 701, "1"), &sym, None).unwrap().code,
            RejectCode::RiskAboveUpper
        );
        // A sell uses nothing: an exhausted pool does not refuse it.
        let mut sell = input(Side::Sell, 1000, "0");
        sell.used = amt("700000");
        assert_eq!(first_refusal(&sell, &sym, None), None);
        sell.qty = 1001;
        assert_eq!(
            first_refusal(&sell, &sym, None).unwrap().code,
            RejectCode::RiskBelowLower
        );
        // The sellable check comes last.
        let mut t1 = input(Side::Sell, 900, "0");
        t1.sellable = Some(800);
        assert_eq!(
            first_refusal(&t1, &sym, None).unwrap().text,
            "risk: not_sellable market=cna symbol=600519 sellable=800 order=900"
        );
        t1.levels_checked = false;
        t1.qty = 5000;
        assert_eq!(
            first_refusal(&t1, &sym, None).unwrap().code,
            RejectCode::RiskNotSellable
        );
        // The market's own refusal comes first.
        let own = reject::market_order(Market::CnA, Side::Buy);
        assert_eq!(
            first_refusal(&input(Side::Buy, 900, "999999"), &sym, Some(&own)),
            Some(own)
        );
    }
}
