//! FX simulated matching engine.
//!
//! First-version behavior: fill at price (when there is no market data, fill the full
//! quantity at the order price), configurable fill delay and partial fill ratio, market
//! orders require a reference price, IOC/FOK remainders expire with 150=C, DAY orders
//! expire at day rollover, and a reproducible chaos mode.
//!
//! - The price tick size depends on the currency pair: 0.001 when the quote currency is
//!   JPY, otherwise 0.00001 (taken from the market parameters `quote_ccy_scales` and
//!   `price_scale`, overridable via configuration).
//! - Quantities are in base units.
//! - Trading hours are Monday through Friday around the clock (24x5); checked only when
//!   `session_check` is enabled.
//!
//! The engine core (actor, order book, chaos mode) lives in `kunlun-sim-core`; this crate
//! only provides the FX [`MarketRules`].

use kunlun_common::market::{Exchange, Market, MarketParams};

pub use kunlun_sim_core::{system_clock, ChaosConfig, ChaosRoller, Clock, MarketRules, Outcome, SimConfig, SimEngine};

/// FX market rules: no exchange field; tick size and trading unit all come from market parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct FxRules;

impl MarketRules for FxRules {
    fn market(&self) -> Market {
        Market::Fx
    }

    fn exchange_of(&self, _symbol: &str) -> Option<Exchange> {
        None
    }
}

/// FX simulation engine.
pub type FxSimEngine = SimEngine<FxRules>;

/// Create an FX simulation engine with the system clock.
pub fn new_engine(cfg: SimConfig, params: MarketParams) -> Result<FxSimEngine, String> {
    SimEngine::new(FxRules, params, cfg)
}

#[cfg(test)]
mod tests;
