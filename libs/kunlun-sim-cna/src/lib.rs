//! A-share simulation matching engine.
//!
//! Reuses the actor core of `kunlun-sim-core` (fill on price touch, partial fills,
//! IOC/FOK, chaos mode, day-rollover expiry) and provides only the A-share-specific rules:
//!
//! - Price tick of 0.01 (market parameter `price_scale = 2`).
//! - Buy orders must be a multiple of 100 shares (market parameter `buy_lot_size`); otherwise
//!   rejected with 103=99.
//! - The exchange is inferred from the symbol prefix (Tag 207: SSE `XSHG`, SZSE `XSHE`).
//! - The session check can be toggled (`session_check`, off by default).
//! - Order replacement is not supported in the first version (market parameter
//!   `replace_supported = false`): always replies with 35=9 (434=2, 102=99).
//! - Price limits are not checked in the first version; the [`PriceLimitRule`] interface is
//!   kept and will be implemented once previous close data is available.

use std::sync::Arc;

use kunlun_common::engine::EngineReject;
use kunlun_common::market::{Exchange, Market, MarketParams};
use kunlun_common::wire::order::OrderNew;
use kunlun_sim_core::{Clock, MarketRules, SimEngine};

pub use kunlun_sim_core::{ChaosConfig, SimConfig};

/// Price limit (price band) rule.
pub trait PriceLimitRule: Send + Sync + 'static {
    /// Checks whether the limit price falls within the allowed price band.
    fn check(&self, cmd: &OrderNew, exchange: Option<Exchange>) -> Result<(), EngineReject>;
}

/// Does not check price limits.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPriceLimit;

impl PriceLimitRule for NoPriceLimit {
    fn check(&self, _cmd: &OrderNew, _exchange: Option<Exchange>) -> Result<(), EngineReject> {
        Ok(())
    }
}

/// A-share market rules.
#[derive(Clone)]
pub struct CnaRules {
    price_limit: Arc<dyn PriceLimitRule>,
}

impl Default for CnaRules {
    fn default() -> Self {
        Self {
            price_limit: Arc::new(NoPriceLimit),
        }
    }
}

impl CnaRules {
    /// Specifies the price limit rule.
    pub fn with_price_limit(price_limit: Arc<dyn PriceLimitRule>) -> Self {
        Self { price_limit }
    }
}

impl MarketRules for CnaRules {
    fn market(&self) -> Market {
        Market::CnA
    }

    fn exchange_of(&self, symbol: &str) -> Option<Exchange> {
        Exchange::from_symbol(symbol)
    }

    fn check(&self, cmd: &OrderNew, _params: &MarketParams) -> Result<(), EngineReject> {
        self.price_limit.check(cmd, Exchange::from_symbol(&cmd.symbol))
    }
}

/// A-share simulation engine.
pub type CnaSimEngine = SimEngine<CnaRules>;

/// Creates an A-share simulation engine with the system clock and default rules.
pub fn new_engine(cfg: SimConfig, params: MarketParams) -> Result<CnaSimEngine, String> {
    SimEngine::new(CnaRules::default(), params, cfg)
}

/// Creates an A-share simulation engine with the given time source and rules.
pub fn new_engine_with(
    rules: CnaRules,
    cfg: SimConfig,
    params: MarketParams,
    clock: Clock,
) -> Result<CnaSimEngine, String> {
    SimEngine::with_clock(rules, params, cfg, clock)
}

#[cfg(test)]
mod tests;
