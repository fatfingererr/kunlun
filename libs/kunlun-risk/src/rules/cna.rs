//! A-share rules.
//!
//! | Item | Rule |
//! |---|---|
//! | Pool | CNY |
//! | Baseline position | the cash-class `q_open` (the position before the day's trading); a negative one counts as zero; it is also the T+1 sellable baseline |
//! | Baseline cash | no adjustment |
//! | Buy | use `limit price × quantity` (plus `fee_reserve_bp`); a fill costs `fill price × quantity` instead of its reserved share; a release gives back `reserved price × quantity` |
//! | Sell | no use; a sell fill does not free anything (the limit is a gross daily amount) |
//! | Inventory levels | no short positions (lower level not below zero); unit shares; no lot rounding |
//! | T+1 | a sell may not exceed `sellable baseline − sold today − working sells` (5018) |
//! | Market orders | a market buy is refused (5019); a market sell is checked for its quantity only |
//! | Replace | not supported (downstream refuses it) |
//! | New risk day | working orders are dropped: A-share day orders have all ended |

use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{BaselineCash, BaselinePosition, BP_WHOLE};
use kunlun_common::risk_management::QueuedExposure;

use super::{cost_ceil, fill_at_rate, release_at_rate, revert_at_rate};
use super::{
    Assessment, BasePosition, FillEffect, MarketRules, OrderInput, ReleaseEffect, ReplaceOutcome, RevertEffect,
    SymbolView,
};
use crate::config::{MarketConfig, MarketOrderPolicy};
use crate::reject;
use crate::types::{OpenOrder, PendingReplace, ReplaceSpec};

/// Version of the A-share rules.
pub const CNA_RULES_VERSION: u32 = 1;

/// A-share rules.
#[derive(Debug, Clone)]
pub struct CnaRules {
    market_order: MarketOrderPolicy,
    sellable_check: bool,
    fee_reserve_bp: u32,
}

impl CnaRules {
    /// Rules with the parameters of `config`.
    pub fn new(config: &MarketConfig) -> Self {
        Self {
            market_order: config.market_order_for(Market::CnA),
            sellable_check: config.sellable_check(),
            fee_reserve_bp: config.fee_reserve_bp().min(BP_WHOLE),
        }
    }

    /// Basis points of the notional a buy uses.
    fn rate_bp(&self) -> u32 {
        BP_WHOLE + self.fee_reserve_bp
    }
}

impl MarketRules for CnaRules {
    fn market(&self) -> Market {
        Market::CnA
    }

    fn version(&self) -> u32 {
        CNA_RULES_VERSION
    }

    fn pool_ccy(&self, _symbol: &str) -> Option<Ccy> {
        Some(Ccy::CNY)
    }

    fn serves_pool(&self, ccy: Ccy) -> bool {
        ccy == Ccy::CNY
    }

    fn assess(&self, order: &OrderInput<'_>, sym: &SymbolView) -> Result<Assessment, String> {
        let reserved_px = if order.market_order { Price::ZERO } else { order.price };
        match order.side {
            Side::Buy => {
                let refusal = order.market_order.then(|| reject::market_order(Market::CnA, Side::Buy));
                let usage = if order.market_order {
                    Amount::ZERO
                } else {
                    cost_ceil(&order.price, order.qty, self.rate_bp(), Ccy::CNY)?
                };
                Ok(Assessment {
                    pool: Ccy::CNY,
                    reserved_px,
                    open: order.qty,
                    close: 0,
                    usage,
                    refusal,
                    sellable: None,
                })
            }
            Side::Sell => {
                let refusal = (order.market_order && self.market_order == MarketOrderPolicy::Reject)
                    .then(|| reject::market_order(Market::CnA, Side::Sell));
                let sellable = if self.sellable_check {
                    Some(
                        sym.sellable_base
                            .unwrap_or(0)
                            .saturating_sub(sym.sold)
                            .saturating_sub(sym.ws),
                    )
                } else {
                    None
                };
                Ok(Assessment {
                    pool: Ccy::CNY,
                    reserved_px,
                    open: 0,
                    close: order.qty,
                    usage: Amount::ZERO,
                    refusal,
                    sellable,
                })
            }
        }
    }

    fn on_fill(&self, order: &OpenOrder, qty: i64, px: &Price) -> Result<FillEffect, String> {
        fill_at_rate(order, qty, px, self.rate_bp())
    }

    fn on_release(&self, order: &OpenOrder, qty: i64) -> Result<ReleaseEffect, String> {
        release_at_rate(order, qty, self.rate_bp())
    }

    fn on_replace(
        &self,
        _order: &OpenOrder,
        _change: ReplaceSpec,
        _sym: &SymbolView,
    ) -> Result<ReplaceOutcome, String> {
        Ok(ReplaceOutcome::Unsupported)
    }

    fn revert_replace(&self, order: &OpenOrder, pending: &PendingReplace) -> Result<RevertEffect, String> {
        revert_at_rate(order, pending, self.rate_bp())
    }

    fn allows_short(&self) -> bool {
        false
    }

    fn has_sellable_rule(&self) -> bool {
        self.sellable_check
    }

    fn carry_over(&self, _order: &OpenOrder) -> bool {
        false
    }

    fn baseline_position(&self, pos: &BaselinePosition) -> BasePosition {
        let base = pos.q_open.max(0);
        BasePosition {
            base_qty: base,
            sellable_base: Some(base),
        }
    }

    fn margin_deduction(&self, _cash: &BaselineCash) -> Amount {
        Amount::ZERO
    }

    fn live_baseline(&self) -> bool {
        false
    }

    fn validate_levels(&self, lower: i64, _upper: i64) -> Result<(), String> {
        if lower < 0 {
            return Err(format!(
                "lower level {lower} is below zero; A-shares cannot be sold short"
            ));
        }
        Ok(())
    }

    fn queued_usage(&self, side: Side, exposure: &QueuedExposure) -> Amount {
        if side != Side::Buy || exposure.buy_notional <= 0 {
            return Amount::ZERO;
        }
        Amount::from_scaled(exposure.buy_notional, QueuedExposure::NOTIONAL_SCALE)
            .and_then(|n| n.mul_div_floor(i64::from(self.rate_bp()), i64::from(BP_WHOLE)))
            .map_or(Amount::MAX, |a| a.ceil_to(2))
    }
}
