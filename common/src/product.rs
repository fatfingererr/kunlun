//! Instrument master interface and file-backed implementation.
//!
//! [`SymbolRepository`] is the sole entry point for instrument data.
//! [`StaticSymbolRepository`] currently reads `instruments.toml`; it can later be
//! replaced with a database implementation without changing callers.
//!
//! An empty file or comment-only file is valid and means "ready with no known
//! instruments." Order routing uses its override table and symbol shape to identify
//! the market; if neither can classify it, the order is rejected.
//!
//! ```toml
//! [[instrument]]
//! symbol = "EURUSD"
//! market = "fx"
//! price_scale = 5
//! min_qty = 1000
//!
//! [[instrument]]
//! symbol = "600519"
//! market = "cna"
//! exchange = "sse"
//! price_scale = 2
//! qty_unit = 100
//! name = "Example instrument"
//! ```

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::market::{classify_symbol, Exchange, Market, MarketParams, Venue};

/// Instrument data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instrument {
    /// Instrument symbol.
    pub symbol: String,
    /// Market.
    pub market: Market,
    /// Exchange (required for A-shares; inferred from the symbol prefix if omitted).
    #[serde(default)]
    pub exchange: Option<Exchange>,
    /// Price decimal scale; defaults to the market setting.
    #[serde(default)]
    pub price_scale: Option<u8>,
    /// Quantity increment; defaults to the market's buy order lot size.
    #[serde(default)]
    pub qty_unit: Option<u64>,
    /// Minimum quantity per order.
    #[serde(default)]
    pub min_qty: Option<u64>,
    /// Maximum quantity per order.
    #[serde(default)]
    pub max_qty: Option<u64>,
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Whether trading is enabled.
    #[serde(default = "enabled_default")]
    pub enabled: bool,
}

fn enabled_default() -> bool {
    true
}

impl Instrument {
    /// Execution venue.
    pub fn venue(&self) -> Venue {
        Venue {
            market: self.market,
            exchange: self.exchange,
        }
    }

    /// Effective price precision, falling back to market parameters.
    pub fn effective_price_scale(&self, params: &MarketParams) -> u8 {
        self.price_scale.unwrap_or_else(|| params.price_scale_for(&self.symbol))
    }

    /// Infers fields from the symbol and validates consistency.
    fn normalize(mut self) -> Result<Self, String> {
        crate::wire::codec::validate_symbol(&self.symbol).map_err(|e| e.to_string())?;
        if self.market == Market::CnA {
            let from_symbol = classify_symbol(&self.symbol).exchange();
            match (self.exchange, from_symbol) {
                (None, Some(ex)) => {
                    self.exchange = Some(ex);
                }
                (None, None) => {
                    return Err(format!("{}: A-share instrument requires an exchange", self.symbol));
                }
                _ => {}
            }
        } else if self.exchange.is_some() {
            return Err(format!("{}: FX instrument must not specify an exchange", self.symbol));
        }
        if let (Some(min), Some(max)) = (self.min_qty, self.max_qty) {
            if min > max {
                return Err(format!("{}: min_qty {min} exceeds max_qty {max}", self.symbol));
            }
        }
        if self.price_scale.is_some_and(|s| s > crate::market::MAX_SCALE) {
            return Err(format!("{}: price_scale exceeds the maximum", self.symbol));
        }
        Ok(self)
    }
}

/// Instrument repository.
pub trait SymbolRepository: Send + Sync {
    /// Looks up one instrument.
    fn get(&self, symbol: &str) -> Option<Arc<Instrument>>;

    /// Returns an instrument's execution venue, or `None` if unknown.
    fn venue_of(&self, symbol: &str) -> Option<Venue> {
        self.get(symbol).map(|i| i.venue())
    }

    /// All instruments.
    fn all(&self) -> Vec<Arc<Instrument>>;

    /// Whether loading has completed; the order intake gate should remain closed until ready.
    fn is_ready(&self) -> bool;
}

/// Instrument master load error.
#[derive(Debug, thiserror::Error)]
pub enum ProductError {
    /// File read failure.
    #[error("failed to read instrument master {path}: {source}")]
    Io {
        /// Path.
        path: String,
        /// Cause.
        source: std::io::Error,
    },
    /// Invalid format.
    #[error("invalid instrument master format: {0}")]
    Parse(String),
    /// Inconsistent content.
    #[error("invalid instrument master content: {0}")]
    Invalid(String),
    /// A `${...}` reference could not be expanded
    #[error(transparent)]
    Env(#[from] crate::config::EnvError),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstrumentsFile {
    #[serde(default)]
    instrument: Vec<Instrument>,
}

/// File-backed instrument master loaded once at startup and read-only thereafter.
#[derive(Debug, Default)]
pub struct StaticSymbolRepository {
    by_symbol: HashMap<String, Arc<Instrument>>,
}

impl StaticSymbolRepository {
    /// Empty instrument master: ready with no instruments.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds from TOML content; an empty string is valid.
    pub fn from_toml_str(text: &str) -> Result<Self, ProductError> {
        let file: InstrumentsFile = toml::from_str(text).map_err(|e| ProductError::Parse(e.to_string()))?;
        Self::from_instruments(file.instrument)
    }

    /// Builds from an instrument list; duplicate symbols or inconsistent content are errors.
    pub fn from_instruments(list: Vec<Instrument>) -> Result<Self, ProductError> {
        let mut by_symbol = HashMap::with_capacity(list.len());
        for inst in list {
            let inst = inst.normalize().map_err(ProductError::Invalid)?;
            if by_symbol.contains_key(&inst.symbol) {
                return Err(ProductError::Invalid(format!(
                    "duplicate instrument symbol: {}",
                    inst.symbol
                )));
            }
            by_symbol.insert(inst.symbol.clone(), Arc::new(inst));
        }
        Ok(Self { by_symbol })
    }

    /// Load from a file, expanding `${...}` references from the environment and `.env`;
    /// a missing file means an empty instrument list.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ProductError> {
        use crate::config::ConfigError;
        let path = path.as_ref();
        match crate::config::read_config_file(path) {
            Ok(text) => Self::from_toml_str(&text),
            Err(ConfigError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => Ok(Self::empty()),
            Err(ConfigError::Io { source, .. }) => Err(ProductError::Io {
                path: path.display().to_string(),
                source,
            }),
            Err(ConfigError::Env(e)) => Err(ProductError::Env(e)),
            Err(other) => Err(ProductError::Parse(other.to_string())),
        }
    }

    /// Instrument count.
    pub fn len(&self) -> usize {
        self.by_symbol.len()
    }

    /// Whether the repository has no instruments.
    pub fn is_empty(&self) -> bool {
        self.by_symbol.is_empty()
    }
}

impl SymbolRepository for StaticSymbolRepository {
    fn get(&self, symbol: &str) -> Option<Arc<Instrument>> {
        self.by_symbol.get(symbol).cloned()
    }

    fn all(&self) -> Vec<Arc<Instrument>> {
        let mut v: Vec<_> = self.by_symbol.values().cloned().collect();
        v.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        v
    }

    fn is_ready(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[[instrument]]
symbol = "EURUSD"
market = "fx"
price_scale = 5
min_qty = 1000

[[instrument]]
symbol = "600519"
market = "cna"
qty_unit = 100

[[instrument]]
symbol = "000001"
market = "cna"
exchange = "szse"
enabled = false
"#;

    #[test]
    fn loads_sample() {
        let repo = StaticSymbolRepository::from_toml_str(SAMPLE).unwrap();
        assert_eq!(repo.len(), 3);
        assert!(repo.is_ready());
        let ms = repo.get("600519").unwrap();
        assert_eq!(ms.exchange, Some(Exchange::Sse));
        assert_eq!(repo.venue_of("600519"), Some(Venue::cna(Exchange::Sse)));
        assert_eq!(repo.venue_of("EURUSD"), Some(Venue::FX));
        assert_eq!(repo.venue_of("GBPUSD"), None);
        assert!(!repo.get("000001").unwrap().enabled);
        let all: Vec<String> = repo.all().iter().map(|i| i.symbol.clone()).collect();
        assert_eq!(all, vec!["000001", "600519", "EURUSD"]);
        let fx = MarketParams::fx_default();
        assert_eq!(repo.get("EURUSD").unwrap().effective_price_scale(&fx), 5);
    }

    #[test]
    fn empty_file_is_ready() {
        let repo = StaticSymbolRepository::from_toml_str("# no instruments yet\n").unwrap();
        assert!(repo.is_empty());
        assert!(repo.is_ready());
        let missing = StaticSymbolRepository::load("./no/such/instruments.toml").unwrap();
        assert!(missing.is_empty());
    }

    #[test]
    fn rejects_inconsistent_entries() {
        let dup = "[[instrument]]\nsymbol = \"EURUSD\"\nmarket = \"fx\"\n[[instrument]]\nsymbol = \"EURUSD\"\nmarket = \"fx\"\n";
        assert!(matches!(
            StaticSymbolRepository::from_toml_str(dup),
            Err(ProductError::Invalid(_))
        ));
        let fx_with_exchange = "[[instrument]]\nsymbol = \"EURUSD\"\nmarket = \"fx\"\nexchange = \"sse\"\n";
        assert!(StaticSymbolRepository::from_toml_str(fx_with_exchange).is_err());
        let cna_unknown = "[[instrument]]\nsymbol = \"830799\"\nmarket = \"cna\"\n";
        assert!(StaticSymbolRepository::from_toml_str(cna_unknown).is_err());
        assert!(matches!(
            StaticSymbolRepository::from_toml_str("[[instrument]]\nsymbol = 1"),
            Err(ProductError::Parse(_))
        ));
    }

    #[test]
    fn load_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("instruments.toml");
        std::fs::write(&p, SAMPLE).unwrap();
        assert_eq!(StaticSymbolRepository::load(&p).unwrap().len(), 3);
    }
}
