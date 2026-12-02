//! FX rules.
//!
//! | Item | Rule |
//! |---|---|
//! | Pool | the quote currency of the pair (USD for EURUSD and GBPUSD, JPY for USDJPY); no exchange rates |
//! | Baseline cash | minus the unrealized loss of the currency's FX positions (`margin`), unless `deduct_unrealized_loss = false`; an unrealized gain is not added |
//! | Baseline position | the signed position when the baseline was read (FX trades while it is read; fills around that moment are matched by report sequence) |
//! | Opening and closing | a buy first covers the short position left after the working buys, a sell first sells the long position left after the working sells; the rest opens |
//! | Use | margin on the opening part only: `ceil_minor(open × limit price × margin rate)`; closing uses nothing and a closing fill frees nothing |
//! | Fill | consumes the closing part first; an opening fill is measured again at the fill price (a buy filled lower gets a refund, a sell filled higher pays the difference) |
//! | Release | the opening part goes first and gives back its margin, then the closing part |
//! | Replace | supported: a higher price takes more margin at the request; the reserved price never falls; an increase is measured and checked at the request, a decrease gives back on success; a rejected or unsent request is reversed |
//! | Inventory levels | short positions allowed; unit: base-currency units |
//! | Market orders | refused (5019) on both sides: there is no FX price to measure them |
//! | New risk day | working orders cross into the new day with the margin of their unfilled opening part |

use kunlun_common::market::{is_iso4217, Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{BaselineCash, BaselinePosition};
use kunlun_common::risk_management::QueuedExposure;

use super::{cost_ceil, fill_at_rate, max_price, release_at_rate, revert_at_rate, split_open_close, NO_CCY};
use super::{
    Assessment, BasePosition, FillEffect, MarketRules, OrderInput, ReleaseEffect, ReplaceEffect, ReplaceOutcome,
    RevertEffect, SymbolView,
};
use crate::config::MarketConfig;
use crate::reject;
use crate::types::{OpenOrder, PendingReplace, ReplaceSpec};

/// Version of the FX rules.
pub const FX_RULES_VERSION: u32 = 1;

/// FX rules.
#[derive(Debug, Clone)]
pub struct FxRules {
    config: MarketConfig,
}

impl FxRules {
    /// Rules with the parameters of `config`.
    pub fn new(config: &MarketConfig) -> Self {
        Self { config: config.clone() }
    }

    /// Margin rate of `symbol` in basis points.
    pub fn margin_bp(&self, symbol: &str) -> u32 {
        self.config.margin_bp_for(symbol)
    }
}

impl MarketRules for FxRules {
    fn market(&self) -> Market {
        Market::Fx
    }

    fn version(&self) -> u32 {
        FX_RULES_VERSION
    }

    fn pool_ccy(&self, symbol: &str) -> Option<Ccy> {
        Ccy::for_symbol(Market::Fx, symbol)
    }

    fn serves_pool(&self, ccy: Ccy) -> bool {
        ccy != Ccy::CNY
    }

    fn may_use_pool(&self, ccy: Ccy) -> bool {
        is_iso4217(&ccy.0)
    }

    fn assess(&self, order: &OrderInput<'_>, sym: &SymbolView) -> Result<Assessment, String> {
        let pool = self.pool_ccy(order.symbol);
        let (open, close) = split_open_close(order.side, order.qty, sym);
        let refusal = if order.market_order {
            Some(reject::market_order(Market::Fx, order.side))
        } else if pool.is_none() {
            Some(reject::no_pool(Market::Fx, order.symbol))
        } else {
            None
        };
        let pool = pool.unwrap_or(NO_CCY);
        let usage = if order.market_order {
            Amount::ZERO
        } else {
            cost_ceil(&order.price, open, self.margin_bp(order.symbol), pool)?
        };
        let reserved_px = if order.market_order { Price::ZERO } else { order.price };
        Ok(Assessment {
            pool,
            reserved_px,
            open,
            close,
            usage,
            refusal,
            sellable: None,
        })
    }

    fn on_fill(&self, order: &OpenOrder, qty: i64, px: &Price) -> Result<FillEffect, String> {
        fill_at_rate(order, qty, px, self.margin_bp(&order.symbol))
    }

    fn on_release(&self, order: &OpenOrder, qty: i64) -> Result<ReleaseEffect, String> {
        release_at_rate(order, qty, self.margin_bp(&order.symbol))
    }

    fn on_replace(&self, order: &OpenOrder, change: ReplaceSpec, sym: &SymbolView) -> Result<ReplaceOutcome, String> {
        let bp = self.margin_bp(&order.symbol);
        let effect = match change {
            ReplaceSpec::Price { price } => {
                let reserved_after = max_price(order.reserved_px, price);
                let usage_delta = if reserved_after.eq_value(&order.reserved_px) {
                    Amount::ZERO
                } else {
                    let need = cost_ceil(&reserved_after, order.open_left, bp, order.pool)?;
                    if need > order.held {
                        need - order.held
                    } else {
                        Amount::ZERO
                    }
                };
                ReplaceEffect {
                    reserved_after,
                    leaves_delta: 0,
                    open_delta: 0,
                    close_delta: 0,
                    usage_delta,
                }
            }
            ReplaceSpec::Qty { qty } => {
                let total = i64::try_from(qty).map_err(|_| format!("replace quantity {qty} is out of range"))?;
                let target = total.saturating_sub(order.filled);
                if target > order.leaves {
                    let added = target - order.leaves;
                    let (open, close) = split_open_close(order.side, added, sym);
                    let usage_delta = cost_ceil(&order.reserved_px, open, bp, order.pool)?;
                    ReplaceEffect {
                        reserved_after: order.reserved_px,
                        leaves_delta: added,
                        open_delta: open,
                        close_delta: close,
                        usage_delta,
                    }
                } else {
                    ReplaceEffect {
                        reserved_after: order.reserved_px,
                        leaves_delta: 0,
                        open_delta: 0,
                        close_delta: 0,
                        usage_delta: Amount::ZERO,
                    }
                }
            }
        };
        Ok(ReplaceOutcome::Assessed(effect))
    }

    fn revert_replace(&self, order: &OpenOrder, pending: &PendingReplace) -> Result<RevertEffect, String> {
        revert_at_rate(order, pending, self.margin_bp(&order.symbol))
    }

    fn allows_short(&self) -> bool {
        true
    }

    fn carry_over(&self, _order: &OpenOrder) -> bool {
        true
    }

    fn baseline_position(&self, pos: &BaselinePosition) -> BasePosition {
        BasePosition {
            base_qty: pos.qty,
            sellable_base: None,
        }
    }

    fn margin_deduction(&self, cash: &BaselineCash) -> Amount {
        if self.config.deduct_unrealized_loss() && cash.margin.is_positive() {
            cash.margin
        } else {
            Amount::ZERO
        }
    }

    fn live_baseline(&self) -> bool {
        true
    }

    fn validate_levels(&self, _lower: i64, _upper: i64) -> Result<(), String> {
        Ok(())
    }

    fn queued_usage(&self, _side: Side, _exposure: &QueuedExposure) -> Amount {
        Amount::ZERO
    }
}
