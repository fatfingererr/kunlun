//! Engine configuration: the account service's `[risk]` section and one
//! `[risk.markets.<market>]` table per market.
//!
//! ```toml
//! [risk]
//! engine = "plan"                 # "plan" | "passthrough"
//! fsync_before_forward = true
//! snapshot_interval_ms = 60000
//! snapshot_every_records = 5000
//! wal_prealloc_mb = 16
//! retain_days = 10
//! baseline_retry_ms = 5000
//!
//! [risk.markets.cna]
//! mode = "shadow"                 # "off" | "shadow" | "enforce"
//! unlisted_symbol = "block"       # "block" | "allow"
//! sellable_check = true
//! market_order = "reject_buy"     # "reject_buy" | "reject"
//! fee_reserve_bp = 0
//!
//! [risk.markets.fx]
//! mode = "off"
//! unlisted_symbol = "block"
//! margin_bp = 500
//! market_order = "reject"
//! deduct_unrealized_loss = true
//! [risk.markets.fx.margin_overrides]
//! USDJPY = 300
//! ```
//!
//! A market without a table is `off`: its orders pass untracked. Keys that do not apply to a
//! market (`margin_bp` on `cna`, `sellable_check` on `fx`, …) are refused by
//! [`RiskConfig::validate`], so a typo never silently keeps a default.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use kunlun_common::market::Market;
use kunlun_common::risk::{check_level_symbol, RiskMode, BP_WHOLE};

/// Default FX margin rate: 5 % (20 times leverage).
pub const DEFAULT_MARGIN_BP: u32 = 500;

/// Which engine the account service runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    /// The risk engine of this crate.
    #[default]
    Plan,
    /// Every order passes, nothing is tracked (emergency switch).
    Passthrough,
}

/// What happens to a symbol without a setting whose baseline position is zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlistedSymbol {
    /// Its inventory levels are `[0, 0]`: nothing can be opened until a manager sets a level.
    #[default]
    Block,
    /// Its inventory levels are not checked.
    Allow,
}

/// Which market orders a market's rules refuse (code 5019).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketOrderPolicy {
    /// Every market order.
    Reject,
    /// Market buy orders; a market sell order is checked for its quantity only.
    RejectBuy,
}

/// The `[risk]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RiskConfig {
    /// Engine kind; `passthrough` treats every market as `off`.
    pub engine: EngineKind,
    /// Flush the write-ahead log before an approved order is forwarded.
    pub fsync_before_forward: bool,
    /// Checkpoint at least this often while records are written.
    pub snapshot_interval_ms: u64,
    /// Checkpoint after this many records.
    pub snapshot_every_records: u64,
    /// Preallocated size of a write-ahead log file in MiB (it doubles when full).
    pub wal_prealloc_mb: u64,
    /// Days archived write-ahead log files are kept.
    pub retain_days: u32,
    /// Wait between baseline requests that failed.
    pub baseline_retry_ms: u64,
    /// Per-market settings; a market missing here is `off`.
    pub markets: BTreeMap<Market, MarketConfig>,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            engine: EngineKind::Plan,
            fsync_before_forward: true,
            snapshot_interval_ms: 60_000,
            snapshot_every_records: 5_000,
            wal_prealloc_mb: 16,
            retain_days: 10,
            baseline_retry_ms: 5_000,
            markets: BTreeMap::new(),
        }
    }
}

impl RiskConfig {
    /// A configuration with `mode` for every market and the default parameters.
    pub fn with_modes(modes: &[(Market, RiskMode)]) -> Self {
        let mut cfg = Self::default();
        for (m, mode) in modes {
            cfg.markets.insert(
                *m,
                MarketConfig {
                    mode: *mode,
                    ..MarketConfig::default()
                },
            );
        }
        cfg
    }

    /// Mode of `market`: its table's `mode`, `off` without a table or with `engine = "passthrough"`.
    pub fn mode(&self, market: Market) -> RiskMode {
        if self.engine == EngineKind::Passthrough {
            return RiskMode::Off;
        }
        self.markets.get(&market).map_or(RiskMode::Off, |m| m.mode)
    }

    /// Markets in `shadow` or `enforce`.
    pub fn tracked_markets(&self) -> Vec<Market> {
        Market::ALL.into_iter().filter(|m| self.mode(*m).is_tracked()).collect()
    }

    /// The table of `market`, or the defaults.
    pub fn market(&self, market: Market) -> MarketConfig {
        self.markets.get(&market).cloned().unwrap_or_default()
    }

    /// Preallocated size of a write-ahead log file in bytes.
    pub fn wal_prealloc_bytes(&self) -> usize {
        usize::try_from(self.wal_prealloc_mb.max(1).saturating_mul(1024 * 1024)).unwrap_or(usize::MAX)
    }

    /// Checks value ranges and that every market table holds only the keys of its market.
    pub fn validate(&self) -> Result<(), String> {
        if self.snapshot_every_records == 0 {
            return Err("risk.snapshot_every_records must be at least 1".into());
        }
        if self.snapshot_interval_ms == 0 {
            return Err("risk.snapshot_interval_ms must be at least 1".into());
        }
        if self.wal_prealloc_mb == 0 || self.wal_prealloc_mb > 4096 {
            return Err(format!(
                "risk.wal_prealloc_mb must be 1-4096, got {}",
                self.wal_prealloc_mb
            ));
        }
        if self.baseline_retry_ms == 0 {
            return Err("risk.baseline_retry_ms must be at least 1".into());
        }
        for (m, c) in &self.markets {
            c.validate(*m).map_err(|e| format!("risk.markets.{m}: {e}"))?;
        }
        Ok(())
    }
}

/// One `[risk.markets.<market>]` table. Keys left out take the market's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketConfig {
    /// Mode.
    #[serde(default)]
    pub mode: RiskMode,
    /// Symbols without a setting and without a baseline position.
    #[serde(default)]
    pub unlisted_symbol: UnlistedSymbol,
    /// A-shares: refuse sells above the T+1 sellable quantity (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sellable_check: Option<bool>,
    /// Market orders refused (A-shares default `reject_buy`; FX allows only `reject`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_order: Option<MarketOrderPolicy>,
    /// A-shares: basis points added to a buy order's amount for fees (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_reserve_bp: Option<u32>,
    /// FX: margin rate in basis points of the notional (default 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin_bp: Option<u32>,
    /// FX: deduct the unrealized loss of FX positions from the baseline cash (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deduct_unrealized_loss: Option<bool>,
    /// FX: margin rate per currency pair, overriding `margin_bp`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub margin_overrides: BTreeMap<String, u32>,
}

impl MarketConfig {
    /// A table with `mode` and the defaults.
    pub fn with_mode(mode: RiskMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    /// A-shares: whether the T+1 sellable check runs.
    pub fn sellable_check(&self) -> bool {
        self.sellable_check.unwrap_or(true)
    }

    /// The market-order policy of `market`.
    pub fn market_order_for(&self, market: Market) -> MarketOrderPolicy {
        self.market_order.unwrap_or(match market {
            Market::CnA => MarketOrderPolicy::RejectBuy,
            Market::Fx => MarketOrderPolicy::Reject,
        })
    }

    /// A-shares: the fee reserve in basis points.
    pub fn fee_reserve_bp(&self) -> u32 {
        self.fee_reserve_bp.unwrap_or(0)
    }

    /// FX: the default margin rate in basis points.
    pub fn margin_bp(&self) -> u32 {
        self.margin_bp.unwrap_or(DEFAULT_MARGIN_BP)
    }

    /// FX: the margin rate of `symbol` in basis points.
    pub fn margin_bp_for(&self, symbol: &str) -> u32 {
        self.margin_overrides
            .get(symbol)
            .copied()
            .unwrap_or_else(|| self.margin_bp())
    }

    /// FX: whether the unrealized loss is deducted from the baseline cash.
    pub fn deduct_unrealized_loss(&self) -> bool {
        self.deduct_unrealized_loss.unwrap_or(true)
    }

    /// Checks ranges and that only the keys of `market` are present.
    pub fn validate(&self, market: Market) -> Result<(), String> {
        match market {
            Market::CnA => {
                let foreign = [
                    ("margin_bp", self.margin_bp.is_some()),
                    ("deduct_unrealized_loss", self.deduct_unrealized_loss.is_some()),
                    ("margin_overrides", !self.margin_overrides.is_empty()),
                ];
                if let Some((k, _)) = foreign.iter().find(|(_, set)| *set) {
                    return Err(format!("{k} does not apply to A-shares"));
                }
                if let Some(bp) = self.fee_reserve_bp {
                    if bp > BP_WHOLE {
                        return Err(format!("fee_reserve_bp must be 0-{BP_WHOLE}, got {bp}"));
                    }
                }
            }
            Market::Fx => {
                let foreign = [
                    ("sellable_check", self.sellable_check.is_some()),
                    ("fee_reserve_bp", self.fee_reserve_bp.is_some()),
                ];
                if let Some((k, _)) = foreign.iter().find(|(_, set)| *set) {
                    return Err(format!("{k} does not apply to FX"));
                }
                if self.market_order.is_some_and(|p| p != MarketOrderPolicy::Reject) {
                    return Err(
                        "market_order must be \"reject\" for FX (orders without a price cannot be measured)".into(),
                    );
                }
                let check_bp = |what: &str, bp: u32| -> Result<(), String> {
                    if bp == 0 || bp > BP_WHOLE {
                        return Err(format!("{what} must be 1-{BP_WHOLE}, got {bp}"));
                    }
                    Ok(())
                };
                if let Some(bp) = self.margin_bp {
                    check_bp("margin_bp", bp)?;
                }
                for (sym, bp) in &self.margin_overrides {
                    check_level_symbol(Market::Fx, sym)?;
                    check_bp(&format!("margin_overrides.{sym}"), *bp)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_full_toml() {
        let cfg = RiskConfig::default();
        assert_eq!(cfg.mode(Market::CnA), RiskMode::Off);
        assert!(cfg.tracked_markets().is_empty());
        assert_eq!(cfg.wal_prealloc_bytes(), 16 * 1024 * 1024);

        let text = r#"
            engine = "plan"
            fsync_before_forward = false
            snapshot_interval_ms = 1000
            [markets.cna]
            mode = "shadow"
            unlisted_symbol = "allow"
            fee_reserve_bp = 10
            [markets.fx]
            mode = "enforce"
            margin_bp = 400
            [markets.fx.margin_overrides]
            USDJPY = 300
        "#;
        let cfg: RiskConfig = toml::from_str(text).unwrap();
        cfg.validate().unwrap();
        assert!(!cfg.fsync_before_forward);
        assert_eq!(cfg.snapshot_every_records, 5_000);
        assert_eq!(cfg.mode(Market::CnA), RiskMode::Shadow);
        assert_eq!(cfg.tracked_markets(), vec![Market::Fx, Market::CnA]);
        let cna = cfg.market(Market::CnA);
        assert_eq!(cna.unlisted_symbol, UnlistedSymbol::Allow);
        assert!(cna.sellable_check());
        assert_eq!(cna.market_order_for(Market::CnA), MarketOrderPolicy::RejectBuy);
        assert_eq!(cna.fee_reserve_bp(), 10);
        let fx = cfg.market(Market::Fx);
        assert_eq!(fx.margin_bp_for("EURUSD"), 400);
        assert_eq!(fx.margin_bp_for("USDJPY"), 300);
        assert!(fx.deduct_unrealized_loss());
        assert_eq!(fx.market_order_for(Market::Fx), MarketOrderPolicy::Reject);

        let passthrough = RiskConfig {
            engine: EngineKind::Passthrough,
            ..cfg
        };
        assert_eq!(passthrough.mode(Market::CnA), RiskMode::Off);
    }

    #[test]
    fn refuses_unknown_and_foreign_keys() {
        assert!(toml::from_str::<RiskConfig>("snapshot_intervall_ms = 5").is_err());
        assert!(toml::from_str::<RiskConfig>("[markets.cna]\nmode = \"on\"").is_err());
        assert!(toml::from_str::<RiskConfig>("[markets.equity]\nmode = \"off\"").is_err());
        let cna_margin: RiskConfig = toml::from_str("[markets.cna]\nmargin_bp = 500").unwrap();
        assert!(cna_margin.validate().unwrap_err().contains("margin_bp"));
        let fx_sellable: RiskConfig = toml::from_str("[markets.fx]\nsellable_check = true").unwrap();
        assert!(fx_sellable.validate().is_err());
        let fx_buy_only: RiskConfig = toml::from_str("[markets.fx]\nmarket_order = \"reject_buy\"").unwrap();
        assert!(fx_buy_only.validate().is_err());
        let fx_zero: RiskConfig = toml::from_str("[markets.fx]\nmargin_bp = 0").unwrap();
        assert!(fx_zero.validate().is_err());
        let fx_bad_symbol: RiskConfig = toml::from_str("[markets.fx.margin_overrides]\nusdjpy = 300").unwrap();
        assert!(fx_bad_symbol.validate().is_err());
        let no_records = RiskConfig {
            snapshot_every_records: 0,
            ..RiskConfig::default()
        };
        assert!(no_records.validate().is_err());
    }
}
