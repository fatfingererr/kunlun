//! Order routing: determines the execution venue (market and exchange) for a new order and
//! finds the engine responsible for that market.
//!
//! - When the message carries an explicit market (`market` is not auto), the message wins;
//!   the exchange still has to be determined for A-shares.
//! - When the message is auto, the [`market::ResolverChain`] is used.
//! - If the market cannot be determined, the exchange cannot be found for an A-share, or the
//!   engine is disabled, a [`RouteError`] is returned; intake then rejects the order with an
//!   envelope Reject so that account can release the reserved quota and notify the client.

pub mod market;

use std::collections::BTreeMap;
use std::sync::Arc;

use kunlun_common::engine::TradingEngine;
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Exchange, Market, Venue};
use kunlun_common::wire::order::OrderNew;
use tracing::debug;

use self::market::ResolverChain;

/// Routing failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    /// The market could not be determined
    #[error("{} unknown market: symbol={symbol}", RejectCode::UnknownMarket.fix_text())]
    UnknownMarket {
        /// Symbol
        symbol: String,
    },
    /// The exchange could not be determined for an A-share symbol
    #[error("{} unknown market: exchange of symbol={symbol} cannot be determined", RejectCode::UnknownMarket.fix_text())]
    UnknownExchange {
        /// Symbol
        symbol: String,
    },
    /// The engine is disabled or not configured
    #[error("{} engine {market} disabled", RejectCode::DownstreamUnavailable.fix_text())]
    EngineDisabled {
        /// Market
        market: Market,
    },
}

/// The engine and its switch for one market.
struct EngineSlot {
    engine: Arc<dyn TradingEngine>,
    enabled: bool,
}

/// The router.
pub struct Router {
    chain: ResolverChain,
    engines: BTreeMap<Market, EngineSlot>,
}

impl Router {
    /// Build with a resolver chain; engines are added afterwards via [`Router::add_engine`].
    pub fn new(chain: ResolverChain) -> Self {
        Self {
            chain,
            engines: BTreeMap::new(),
        }
    }

    /// Add (or replace) the engine for a market.
    pub fn add_engine(&mut self, engine: Arc<dyn TradingEngine>, enabled: bool) {
        self.engines.insert(engine.market(), EngineSlot { engine, enabled });
    }

    /// Determine the execution venue for a new order.
    pub fn resolve_venue(&self, msg: &OrderNew) -> Result<Venue, RouteError> {
        let resolved = self.chain.resolve(&msg.symbol, &msg.full_account);
        let venue = match msg.market {
            None => {
                let (venue, by) = resolved.ok_or_else(|| RouteError::UnknownMarket {
                    symbol: msg.symbol.clone(),
                })?;
                debug!(
                    "order.router: venue.resolved oid={} sym={} market={} by={by}",
                    msg.order_id, msg.symbol, venue.market
                );
                venue
            }
            Some(Market::Fx) => Venue::FX,
            Some(Market::CnA) => {
                let exchange = resolved
                    .and_then(|(v, _)| (v.market == Market::CnA).then_some(v.exchange).flatten())
                    .or_else(|| Exchange::from_symbol(&msg.symbol));
                Venue {
                    market: Market::CnA,
                    exchange,
                }
            }
        };
        if venue.market == Market::CnA && venue.exchange.is_none() {
            return Err(RouteError::UnknownExchange {
                symbol: msg.symbol.clone(),
            });
        }
        Ok(venue)
    }

    /// The enabled engine responsible for the given market.
    pub fn engine(&self, market: Market) -> Result<Arc<dyn TradingEngine>, RouteError> {
        match self.engines.get(&market) {
            Some(slot) if slot.enabled => Ok(slot.engine.clone()),
            _ => Err(RouteError::EngineDisabled { market }),
        }
    }

    /// The markets that are enabled.
    pub fn enabled_markets(&self) -> Vec<Market> {
        self.engines
            .iter()
            .filter(|(_, s)| s.enabled)
            .map(|(m, _)| *m)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::market::{OverrideTable, ProductDbResolver};
    use super::*;
    use kunlun_common::engine::{OrdType, Side, TimeInForce};
    use kunlun_common::market::{MarketParams, Price};
    use kunlun_sim_fx::SimConfig;

    fn msg(symbol: &str, market: Option<Market>) -> OrderNew {
        OrderNew {
            order_id: 1,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: "CL-1".into(),
            market,
            symbol: symbol.into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(100, 2).unwrap(),
            qty: 100,
        }
    }

    fn router(cna_enabled: bool) -> Router {
        let mut m = std::collections::BTreeMap::new();
        m.insert("XAUUSD".to_string(), "fx".to_string());
        m.insert("510300".to_string(), "cna.sse".to_string());
        let chain = ResolverChain::standard(OverrideTable::from_config(&m).unwrap(), ProductDbResolver::stub());
        let mut r = Router::new(chain);
        let fx = kunlun_sim_fx::new_engine(SimConfig::default(), MarketParams::fx_default()).unwrap();
        let cna = kunlun_sim_cna::new_engine(SimConfig::default(), MarketParams::cna_default()).unwrap();
        r.add_engine(Arc::new(fx), true);
        r.add_engine(Arc::new(cna), cna_enabled);
        r
    }

    #[test]
    fn auto_market_by_override_and_shape() {
        let r = router(true);
        assert_eq!(r.resolve_venue(&msg("EURUSD", None)), Ok(Venue::FX));
        assert_eq!(r.resolve_venue(&msg("XAUUSD", None)), Ok(Venue::FX));
        assert_eq!(r.resolve_venue(&msg("600519", None)), Ok(Venue::cna(Exchange::Sse)));
        assert_eq!(r.resolve_venue(&msg("300750", None)), Ok(Venue::cna(Exchange::Szse)));
        assert_eq!(r.resolve_venue(&msg("510300", None)), Ok(Venue::cna(Exchange::Sse)));
    }

    #[test]
    fn unknown_market_is_rejected_without_fallback() {
        let r = router(true);
        let err = r.resolve_venue(&msg("ABC123", None)).unwrap_err();
        assert_eq!(
            err,
            RouteError::UnknownMarket {
                symbol: "ABC123".into()
            }
        );
        let text = err.to_string();
        assert!(text.starts_with("K5002 unknown_market"), "{text}");
        assert!(text.contains("unknown market"));
        assert!(
            r.resolve_venue(&msg("512345", None)).is_err(),
            "a 51-prefixed symbol is in neither the shape table nor the override table"
        );
    }

    #[test]
    fn explicit_market_wins() {
        let r = router(true);
        // Explicitly FX: the message wins even if the symbol looks like an A-share
        assert_eq!(r.resolve_venue(&msg("600519", Some(Market::Fx))), Ok(Venue::FX));
        // Explicitly A-share: the exchange is decided by the resolver chain or the symbol prefix
        assert_eq!(
            r.resolve_venue(&msg("510300", Some(Market::CnA))),
            Ok(Venue::cna(Exchange::Sse))
        );
        assert_eq!(
            r.resolve_venue(&msg("000001", Some(Market::CnA))),
            Ok(Venue::cna(Exchange::Szse))
        );
        assert!(matches!(
            r.resolve_venue(&msg("EURUSD", Some(Market::CnA))),
            Err(RouteError::UnknownExchange { .. })
        ));
    }

    #[test]
    fn disabled_engine_is_reported() {
        let r = router(false);
        assert!(r.engine(Market::Fx).is_ok());
        let err = r.engine(Market::CnA).err().unwrap();
        assert_eq!(err, RouteError::EngineDisabled { market: Market::CnA });
        assert!(err.to_string().starts_with("K6003"));
        assert_eq!(r.enabled_markets(), vec![Market::Fx]);
    }
}
