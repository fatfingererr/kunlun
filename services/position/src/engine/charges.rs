//! Fee and tax of a fill.
//!
//! The charges of a fill are decided once, before the fill is applied, and never change
//! afterwards: they are part of the fill record ([`Fill::ch`](super::Fill::ch) and
//! [`Fill::ch_source`](super::Fill::ch_source)). [`ChargeModel`] is the decision point;
//! [`ConfigCharges`] computes them from per-market rules:
//!
//! ```text
//! fee = rule.fee.side matches ? ⌈notional × rule.fee.rate⌉ to the currency's minor unit : 0
//! tax = rule.tax.side matches ? ⌈notional × rule.tax.rate⌉ to the currency's minor unit : 0
//! ```
//!
//! Each market has its own fee rule and tax rule, so fees and taxes of different markets are
//! never computed with each other's rates; a market without configured rules uses
//! [`MarketCharges::default`] (fee 0.1% on both sides, no tax). The product is rounded once, from
//! the exact value, up to the minor unit of the trade currency ([`CcyDp`]), so every fee and tax is
//! a whole number of minor units and never less than the exact rate times the notional.
//!
//! [`ChargeCtx::reported`] carries charges supplied by an execution report. [`ConfigCharges`]
//! ignores it and always reports [`ChargeSource::Config`]; a model that adopts reported charges
//! implements the same trait and reports [`ChargeSource::Report`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy, CcyDp, ChargeSource, Charges, Qty, Ratio};
use serde::{Deserialize, Serialize};

/// Everything a charge model may look at for one fill.
#[derive(Debug, Clone, Copy)]
pub struct ChargeCtx<'a> {
    /// Market.
    pub market: Market,
    /// Account.
    pub account: &'a FullAccount,
    /// Symbol.
    pub symbol: &'a str,
    /// Trade currency.
    pub ccy: Ccy,
    /// Side.
    pub side: Side,
    /// Fill quantity (positive).
    pub qty: Qty,
    /// Fill price.
    pub px: &'a Price,
    /// Notional `px × qty`.
    pub amount: Amount,
    /// Charges carried by the execution report, when it has them.
    pub reported: Option<Charges>,
}

/// Decides the fee and tax of a fill.
pub trait ChargeModel: Send + Sync {
    /// Charges of the fill and where they came from.
    fn charges(&self, ctx: &ChargeCtx<'_>) -> (Charges, ChargeSource);
}

/// Which sides a charge rule applies to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideFilter {
    /// Buys and sells.
    #[default]
    Both,
    /// Buys only.
    Buy,
    /// Sells only.
    Sell,
}

impl SideFilter {
    /// Whether the rule applies to `side`.
    pub const fn applies(self, side: Side) -> bool {
        matches!(
            (self, side),
            (SideFilter::Both, _) | (SideFilter::Buy, Side::Buy) | (SideFilter::Sell, Side::Sell)
        )
    }

    /// Text form: `both`, `buy`, `sell`.
    pub const fn as_str(self) -> &'static str {
        match self {
            SideFilter::Both => "both",
            SideFilter::Buy => "buy",
            SideFilter::Sell => "sell",
        }
    }
}

/// How a computed charge is rounded to the currency's minor unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rounding {
    /// Up, to the next whole minor unit.
    #[default]
    Ceil,
}

impl Rounding {
    /// Text form: `ceil`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Rounding::Ceil => "ceil",
        }
    }
}

/// Charge rule error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChargeRuleError {
    /// Rate above 100%.
    #[error("rate {0} exceeds 1")]
    RateAboveOne(Ratio),
}

/// One charge (a fee or a tax): `rate × notional` on the matching sides, rounded per `rounding`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChargeRule {
    rate: Ratio,
    side: SideFilter,
    rounding: Rounding,
}

/// 0.1%.
const DEFAULT_FEE_RATE: Ratio = match Ratio::new(1, 3) {
    Ok(r) => r,
    Err(_) => Ratio::ZERO,
};

impl ChargeRule {
    /// A rule that never charges.
    pub const ZERO: ChargeRule = ChargeRule {
        rate: Ratio::ZERO,
        side: SideFilter::Both,
        rounding: Rounding::Ceil,
    };

    /// A rule with rate `rate` (between 0 and 1) on the `side` sides, rounded up.
    pub fn new(rate: Ratio, side: SideFilter) -> Result<ChargeRule, ChargeRuleError> {
        if rate.exceeds_one() {
            return Err(ChargeRuleError::RateAboveOne(rate));
        }
        Ok(ChargeRule {
            rate,
            side,
            rounding: Rounding::Ceil,
        })
    }

    /// Rate.
    pub const fn rate(&self) -> Ratio {
        self.rate
    }

    /// Sides the rule applies to.
    pub const fn side(&self) -> SideFilter {
        self.side
    }

    /// Rounding.
    pub const fn rounding(&self) -> Rounding {
        self.rounding
    }

    /// The charge on a fill of `amount` on `side`, in a currency with `dp` minor-unit places.
    pub fn compute(&self, side: Side, amount: Amount, dp: u8) -> Amount {
        if self.rate.is_zero() || !self.side.applies(side) {
            return Amount::ZERO;
        }
        match self.rounding {
            // A rate of at most 1 with at most AMOUNT_SCALE places cannot overflow for any notional
            // the engine accepts; the bound only answers the i128 extremes.
            Rounding::Ceil => amount.mul_ratio_ceil_to(&self.rate, dp).unwrap_or(Amount::MAX),
        }
    }
}

/// Fee rule and tax rule of one market.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketCharges {
    /// Fee.
    pub fee: ChargeRule,
    /// Tax.
    pub tax: ChargeRule,
}

impl Default for MarketCharges {
    /// Fee 0.1% on both sides; no tax.
    fn default() -> Self {
        Self {
            fee: ChargeRule {
                rate: DEFAULT_FEE_RATE,
                side: SideFilter::Both,
                rounding: Rounding::Ceil,
            },
            tax: ChargeRule::ZERO,
        }
    }
}

/// Charges computed from per-market rules ([`ChargeSource::Config`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigCharges {
    markets: BTreeMap<Market, MarketCharges>,
    dp: CcyDp,
}

impl ConfigCharges {
    /// Rules per market (markets not listed use [`MarketCharges::default`]) and the minor-unit
    /// table used for rounding.
    pub fn new(markets: BTreeMap<Market, MarketCharges>, dp: CcyDp) -> Self {
        Self { markets, dp }
    }

    /// Rules of `market`.
    pub fn rules(&self, market: Market) -> MarketCharges {
        self.markets.get(&market).copied().unwrap_or_default()
    }

    /// Minor-unit table.
    pub fn dp(&self) -> &CcyDp {
        &self.dp
    }

    /// One-line description of every market's rules and the minor-unit overrides, for logs.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        for market in Market::ALL {
            let r = self.rules(market);
            let _ = write!(
                out,
                "{m}.fee={}/{} {m}.tax={}/{} ",
                r.fee.rate,
                r.fee.side.as_str(),
                r.tax.rate,
                r.tax.side.as_str(),
                m = market.as_str()
            );
        }
        let overrides = self
            .dp
            .overrides()
            .iter()
            .map(|(c, d)| format!("{c}:{d}"))
            .collect::<Vec<_>>()
            .join(",");
        let _ = write!(out, "ccy_dp=[{overrides}]");
        out
    }
}

impl ChargeModel for ConfigCharges {
    fn charges(&self, ctx: &ChargeCtx<'_>) -> (Charges, ChargeSource) {
        let rules = self.rules(ctx.market);
        let dp = self.dp.dp(ctx.ccy);
        let fee = rules.fee.compute(ctx.side, ctx.amount, dp);
        let tax = rules.tax.compute(ctx.side, ctx.amount, dp);
        (Charges { fee, tax }, ChargeSource::Config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(
        market: Market,
        account: &'a FullAccount,
        symbol: &'a str,
        ccy: Ccy,
        side: Side,
        qty: Qty,
        px: &'a Price,
    ) -> ChargeCtx<'a> {
        ChargeCtx {
            market,
            account,
            symbol,
            ccy,
            side,
            qty,
            px,
            amount: Amount::of(px, qty).unwrap(),
            reported: None,
        }
    }

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    #[test]
    fn defaults_charge_one_per_mille_on_both_sides() {
        let model = ConfigCharges::default();
        let fa: FullAccount = "A0010000001".parse().unwrap();
        // Rounded up to the minor unit of each currency.
        let cases = [
            (Market::CnA, "600000", Ccy::CNY, 100, "10.05", "1.01"),
            (Market::Fx, "EURUSD", Ccy::USD, 100_000, "1.08345", "108.35"),
            (Market::Fx, "USDJPY", Ccy::JPY, 100_000, "151.237", "15124"),
        ];
        for (market, symbol, ccy, qty, px, fee) in cases {
            let px: Price = px.parse().unwrap();
            for side in [Side::Buy, Side::Sell] {
                let (ch, src) = model.charges(&ctx(market, &fa, symbol, ccy, side, qty, &px));
                assert_eq!(ch, Charges::new(amt(fee), Amount::ZERO), "{symbol} {side:?}");
                assert_eq!(src, ChargeSource::Config);
            }
        }
    }

    #[test]
    fn markets_use_their_own_rules_and_sides() {
        let mut markets = BTreeMap::new();
        markets.insert(
            Market::CnA,
            MarketCharges {
                fee: ChargeRule::new("0.001".parse().unwrap(), SideFilter::Both).unwrap(),
                tax: ChargeRule::new("0.0005".parse().unwrap(), SideFilter::Sell).unwrap(),
            },
        );
        markets.insert(
            Market::Fx,
            MarketCharges {
                fee: ChargeRule::new("0.0002".parse().unwrap(), SideFilter::Buy).unwrap(),
                tax: ChargeRule::ZERO,
            },
        );
        let model = ConfigCharges::new(markets, CcyDp::new());
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let px: Price = "110".parse().unwrap();
        let (sell, _) = model.charges(&ctx(Market::CnA, &fa, "600000", Ccy::CNY, Side::Sell, 1000, &px));
        assert_eq!(sell, Charges::new(amt("110"), amt("55")));
        let (buy, _) = model.charges(&ctx(Market::CnA, &fa, "600000", Ccy::CNY, Side::Buy, 1000, &px));
        assert_eq!(buy, Charges::new(amt("110"), Amount::ZERO));
        let fx_px: Price = "1.10000".parse().unwrap();
        let (fx_buy, _) = model.charges(&ctx(Market::Fx, &fa, "EURUSD", Ccy::USD, Side::Buy, 1000, &fx_px));
        assert_eq!(fx_buy, Charges::new(amt("0.22"), Amount::ZERO));
        let (fx_sell, _) = model.charges(&ctx(Market::Fx, &fa, "EURUSD", Ccy::USD, Side::Sell, 1000, &fx_px));
        assert_eq!(fx_sell, Charges::ZERO);
    }

    #[test]
    fn minor_unit_overrides_change_rounding() {
        let mut dp = CcyDp::new();
        dp.set(Ccy::USD, 0).unwrap();
        let model = ConfigCharges::new(BTreeMap::new(), dp);
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let px: Price = "1.08345".parse().unwrap();
        let (ch, _) = model.charges(&ctx(Market::Fx, &fa, "EURUSD", Ccy::USD, Side::Buy, 100_000, &px));
        assert_eq!(ch.fee, amt("109"));
        assert!(model.summary().contains("ccy_dp=[USD:0]"), "{}", model.summary());
        assert!(model.summary().contains("cna.fee=0.001/both"), "{}", model.summary());
    }

    #[test]
    fn rule_validation_and_reported_charges_are_ignored() {
        assert!(ChargeRule::new("1.01".parse().unwrap(), SideFilter::Both).is_err());
        assert!(ChargeRule::new("1".parse().unwrap(), SideFilter::Both).is_ok());
        let model = ConfigCharges::default();
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let px: Price = "100".parse().unwrap();
        let mut c = ctx(Market::CnA, &fa, "600000", Ccy::CNY, Side::Buy, 2000, &px);
        c.reported = Some(Charges::new(amt("1"), amt("1")));
        assert_eq!(
            model.charges(&c),
            (Charges::new(amt("200"), Amount::ZERO), ChargeSource::Config)
        );
        assert!(SideFilter::Sell.applies(Side::Sell) && !SideFilter::Sell.applies(Side::Buy));
        assert_eq!(Rounding::Ceil.as_str(), "ceil");
    }
}
