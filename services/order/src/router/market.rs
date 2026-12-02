//! Market resolver chain: config override table -> symbol shape -> product file (reserved).
//!
//! Each [`MarketResolver`] answers only "I know" or "I don't know"; the chain asks in order
//! and the first one that knows wins. When none of them knows, the caller rejects the order
//! and does **not** fall back to any default market: the engine rules for FX and A-shares
//! differ too much, and a wrong guess would produce incorrect fills.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{classify_symbol, Exchange, Market, Venue};
use kunlun_common::product::SymbolRepository;

/// Market resolver.
pub trait MarketResolver: Send + Sync {
    /// Name (for logging).
    fn name(&self) -> &'static str;

    /// Resolve the execution venue of a symbol; returns `None` when unknown.
    fn resolve(&self, symbol: &str, account: &FullAccount) -> Option<Venue>;
}

/// Config override table (`[router.symbol_overrides]`), for symbols whose shape cannot be
/// classified or that need special handling.
#[derive(Debug, Clone, Default)]
pub struct OverrideTable {
    map: HashMap<String, Venue>,
}

impl OverrideTable {
    /// Build from config; values are `fx`, `cna`, or `cna.<exchange>` (the exchange accepts
    /// `sse`/`szse` or a MIC).
    ///
    /// When the value is `cna`, the exchange is inferred from the symbol prefix; if it cannot
    /// be inferred, this is treated as a config error.
    pub fn from_config(entries: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut map = HashMap::with_capacity(entries.len());
        for (symbol, value) in entries {
            let venue = parse_venue(symbol, value)?;
            map.insert(symbol.clone(), venue);
        }
        Ok(Self { map })
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

fn parse_venue(symbol: &str, value: &str) -> Result<Venue, String> {
    let v = value.trim();
    let (market_part, exchange_part) = match v.split_once('.') {
        Some((m, e)) => (m, Some(e)),
        None => (v, None),
    };
    let market = Market::parse(market_part)
        .ok_or_else(|| format!("[router.symbol_overrides] {symbol}={value:?}: unknown market"))?;
    match (market, exchange_part) {
        (Market::Fx, None) => Ok(Venue::FX),
        (Market::Fx, Some(_)) => Err(format!(
            "[router.symbol_overrides] {symbol}={value:?}: FX does not take an exchange"
        )),
        (Market::CnA, Some(e)) => {
            let ex = Exchange::parse(e)
                .ok_or_else(|| format!("[router.symbol_overrides] {symbol}={value:?}: unknown exchange"))?;
            Ok(Venue::cna(ex))
        }
        (Market::CnA, None) => {
            let ex = Exchange::from_symbol(symbol).ok_or_else(|| {
                format!("[router.symbol_overrides] {symbol}={value:?}: exchange cannot be inferred from the symbol; write cna.sse or cna.szse")
            })?;
            Ok(Venue::cna(ex))
        }
    }
}

impl MarketResolver for OverrideTable {
    fn name(&self) -> &'static str {
        "override"
    }

    fn resolve(&self, symbol: &str, _account: &FullAccount) -> Option<Venue> {
        self.map.get(symbol).copied()
    }
}

/// Symbol shape: 6 digits means an A-share (the prefix decides the exchange), 6 ISO 4217
/// letters means FX.
#[derive(Debug, Clone, Copy, Default)]
pub struct SymbolShapeResolver;

impl MarketResolver for SymbolShapeResolver {
    fn name(&self) -> &'static str {
        "shape"
    }

    fn resolve(&self, symbol: &str, _account: &FullAccount) -> Option<Venue> {
        let shape = classify_symbol(symbol);
        match shape.market()? {
            Market::Fx => Some(Venue::FX),
            Market::CnA => shape.exchange().map(Venue::cna),
        }
    }
}

/// Product file resolver (reserved): backed by a product file or database later on; without
/// a product file configured, it never knows.
#[derive(Clone, Default)]
pub struct ProductDbResolver {
    repo: Option<Arc<dyn SymbolRepository>>,
}

impl ProductDbResolver {
    /// No product file attached.
    pub fn stub() -> Self {
        Self { repo: None }
    }

    /// Attach a product file.
    pub fn with_repository(repo: Arc<dyn SymbolRepository>) -> Self {
        Self { repo: Some(repo) }
    }
}

impl MarketResolver for ProductDbResolver {
    fn name(&self) -> &'static str {
        "product_db"
    }

    fn resolve(&self, symbol: &str, _account: &FullAccount) -> Option<Venue> {
        let repo = self.repo.as_ref()?;
        if !repo.is_ready() {
            return None;
        }
        repo.venue_of(symbol)
    }
}

/// Resolver chain.
pub struct ResolverChain {
    resolvers: Vec<Box<dyn MarketResolver>>,
}

impl ResolverChain {
    /// Compose a chain in order.
    pub fn new(resolvers: Vec<Box<dyn MarketResolver>>) -> Self {
        Self { resolvers }
    }

    /// Standard chain: override table -> symbol shape -> product file.
    pub fn standard(overrides: OverrideTable, product: ProductDbResolver) -> Self {
        Self::new(vec![
            Box::new(overrides),
            Box::new(SymbolShapeResolver),
            Box::new(product),
        ])
    }

    /// Ask in order; returns the first resolution together with the resolver's name.
    pub fn resolve(&self, symbol: &str, account: &FullAccount) -> Option<(Venue, &'static str)> {
        self.resolvers
            .iter()
            .find_map(|r| r.resolve(symbol, account).map(|v| (v, r.name())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn overrides() -> OverrideTable {
        let mut m = BTreeMap::new();
        m.insert("XAUUSD".to_string(), "fx".to_string());
        m.insert("510300".to_string(), "cna.sse".to_string());
        m.insert("159915".to_string(), "cna.XSHE".to_string());
        m.insert("600000".to_string(), "cna".to_string());
        OverrideTable::from_config(&m).unwrap()
    }

    #[test]
    fn override_values_parse() {
        let t = overrides();
        assert_eq!(t.len(), 4);
        assert_eq!(t.resolve("XAUUSD", &fa()), Some(Venue::FX));
        assert_eq!(t.resolve("510300", &fa()), Some(Venue::cna(Exchange::Sse)));
        assert_eq!(t.resolve("159915", &fa()), Some(Venue::cna(Exchange::Szse)));
        assert_eq!(t.resolve("600000", &fa()), Some(Venue::cna(Exchange::Sse)));
        assert_eq!(t.resolve("EURUSD", &fa()), None);
    }

    #[test]
    fn override_errors() {
        let bad = |k: &str, v: &str| {
            let mut m = BTreeMap::new();
            m.insert(k.to_string(), v.to_string());
            OverrideTable::from_config(&m)
        };
        assert!(bad("XAUUSD", "bond").is_err());
        assert!(bad("XAUUSD", "fx.sse").is_err());
        assert!(
            bad("510300", "cna").is_err(),
            "the exchange cannot be inferred from a 51-prefixed symbol"
        );
        assert!(bad("510300", "cna.nyse").is_err());
    }

    #[test]
    fn chain_order_and_unknown() {
        let chain = ResolverChain::standard(overrides(), ProductDbResolver::stub());
        assert_eq!(chain.resolve("EURUSD", &fa()), Some((Venue::FX, "shape")));
        assert_eq!(
            chain.resolve("600519", &fa()),
            Some((Venue::cna(Exchange::Sse), "shape"))
        );
        assert_eq!(
            chain.resolve("000001", &fa()),
            Some((Venue::cna(Exchange::Szse), "shape"))
        );
        assert_eq!(chain.resolve("XAUUSD", &fa()).map(|(_, n)| n), Some("override"));
        assert_eq!(
            chain.resolve("510300", &fa()),
            Some((Venue::cna(Exchange::Sse), "override"))
        );
        assert_eq!(chain.resolve("ABC123", &fa()), None);
        assert_eq!(chain.resolve("USDUSD", &fa()), None);
        assert_eq!(chain.resolve("510300X", &fa()), None);
    }

    #[test]
    fn product_db_resolver_uses_repository() {
        use kunlun_common::product::StaticSymbolRepository;
        let repo =
            StaticSymbolRepository::from_toml_str("[[instrument]]\nsymbol = \"BTCUSD\"\nmarket = \"fx\"\n").unwrap();
        let r = ProductDbResolver::with_repository(Arc::new(repo));
        assert_eq!(r.resolve("BTCUSD", &fa()), Some(Venue::FX));
        assert_eq!(ProductDbResolver::stub().resolve("BTCUSD", &fa()), None);
        let chain = ResolverChain::standard(OverrideTable::default(), r);
        assert_eq!(chain.resolve("BTCUSD", &fa()), Some((Venue::FX, "product_db")));
    }
}
