//! Behavior settings for the simulation engine (the matching-related fields under
//! `[engine.<market>]`).
//!
//! ```toml
//! [engine.fx]
//! fill_mode = "instant"      # instant | quote_bar
//! fill_delay_ms = 0          # delay between order acknowledgment and fill
//! partial_fill_pct = 100     # percentage of the order quantity filled on the first fill
//! complete_partial = true    # whether the remainder fills again after a partial fill
//! session_check = false      # whether to check trading day and session
//!
//! [engine.fx.reference_prices]
//! EURUSD = "1.08450"         # with a reference price, limit orders fill only at the price;
//!                            # market orders fill at the reference price
//!
//! [engine.fx.chaos]
//! enabled = false
//! seed = 42
//!
//! [engine.cna.quote_bar]     # used only with fill_mode = "quote_bar"
//! rule = "touch"             # touch | conservative
//! final_only = true
//! ioc_max_bar_age_ms = 600000
//! volume_limit = true
//! max_participation_pct = 100
//! market_order = "bar_reference"   # bar_reference | reject
//! entry_window = ["09:15", "14:55"]
//! expire_deadline = "15:30"
//! cancel_mode = "immediate"
//! holidays_file = "../quote/cna_holidays.txt"
//! ```
//!
//! # Fill modes
//!
//! | `fill_mode` | Behavior |
//! |---|---|
//! | `instant` (default) | Orders fill on acknowledgment at the order or reference price (fill delay, partial fill percentage and reference prices apply) |
//! | `quote_bar` | Orders fill when complete bars of the quote service reach them ([`crate::bar_match`]); the instant-mode settings `fill_delay_ms`, `partial_fill_pct`, `complete_partial` and `reference_prices` are not used |

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::NaiveTime;
use kunlun_common::fix_protocol::decimal::parse_price;
use kunlun_common::market::params::hhmm;
use kunlun_common::market::Price;
use serde::{Deserialize, Deserializer};

use crate::bar_match::{Rule, VolumeRule};
use crate::chaos::ChaosConfig;

/// How orders fill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillMode {
    /// On acknowledgment, at the order price or the configured reference price.
    #[default]
    Instant,
    /// When complete bars pushed by the quote service reach the order.
    QuoteBar,
}

impl FillMode {
    /// Configuration value.
    pub const fn as_str(self) -> &'static str {
        match self {
            FillMode::Instant => "instant",
            FillMode::QuoteBar => "quote_bar",
        }
    }
}

/// Market orders under `quote_bar`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketOrderMode {
    /// Day market orders fill on each eligible bar at its least favourable price; IOC/FOK market
    /// orders at the close of the latest complete bar.
    #[default]
    BarReference,
    /// Market orders are rejected at precheck.
    Reject,
}

/// When a cancel takes effect under `quote_bar`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelMode {
    /// In processing order: a cancel that reaches the engine before a bar removes the order, even
    /// when the bar describes a time before the cancel.
    #[default]
    Immediate,
}

/// Settings of bar-driven matching (`[engine.<market>.quote_bar]`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuoteBarConfig {
    /// Touch rule
    pub rule: Rule,
    /// Only complete bars fill orders (`false` lets forming bars fill, for tests)
    pub final_only: bool,
    /// Oldest age (milliseconds) of the latest complete bar an IOC/FOK order is decided on
    pub ioc_max_bar_age_ms: u64,
    /// Fills are bounded by the bar's volume (a pool per bar and side shared by all orders)
    pub volume_limit: bool,
    /// Share of a bar's volume the simulator may take, in whole percent (1-100)
    pub max_participation_pct: u8,
    /// Market orders
    pub market_order: MarketOrderMode,
    /// Local times `[open, close)` during which new orders are accepted on trading days
    #[serde(deserialize_with = "time_window")]
    pub entry_window: [NaiveTime; 2],
    /// Local time at which day orders of the trading day expire when the quote service has not
    /// announced the close
    #[serde(deserialize_with = "hhmm::deserialize")]
    pub expire_deadline: NaiveTime,
    /// When a cancel takes effect
    pub cancel_mode: CancelMode,
    /// Exchange holidays, one `YYYY-MM-DD` per line (empty = none); a relative path is resolved
    /// by the service against its configuration file
    pub holidays_file: PathBuf,
}

fn hm(h: u32, m: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, 0).unwrap_or(NaiveTime::MIN)
}

impl Default for QuoteBarConfig {
    fn default() -> Self {
        Self {
            rule: Rule::Touch,
            final_only: true,
            ioc_max_bar_age_ms: 600_000,
            volume_limit: true,
            max_participation_pct: 100,
            market_order: MarketOrderMode::BarReference,
            entry_window: [hm(9, 15), hm(14, 55)],
            expire_deadline: hm(15, 30),
            cancel_mode: CancelMode::Immediate,
            holidays_file: PathBuf::new(),
        }
    }
}

impl QuoteBarConfig {
    /// Volume rule of the matcher.
    pub fn volume_rule(&self) -> VolumeRule {
        VolumeRule {
            limit: self.volume_limit,
            participation_pct: self.max_participation_pct,
        }
    }

    /// Validate the values.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_participation_pct == 0 || self.max_participation_pct > 100 {
            return Err(format!(
                "quote_bar.max_participation_pct={} must be between 1 and 100",
                self.max_participation_pct
            ));
        }
        if self.ioc_max_bar_age_ms == 0 {
            return Err("quote_bar.ioc_max_bar_age_ms must not be 0".to_string());
        }
        let [open, close] = self.entry_window;
        if open >= close {
            return Err(format!(
                "quote_bar.entry_window {open}-{close} must open before it closes"
            ));
        }
        Ok(())
    }
}

/// `["HH:MM", "HH:MM"]` (seconds optional).
fn time_window<'de, D: Deserializer<'de>>(d: D) -> Result<[NaiveTime; 2], D::Error> {
    let [open, close] = <[String; 2]>::deserialize(d)?;
    let parse = |s: &str| hhmm::parse(s).map_err(serde::de::Error::custom);
    Ok([parse(&open)?, parse(&close)?])
}

/// Engine behavior settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SimConfig {
    /// How orders fill
    pub fill_mode: FillMode,
    /// Delay in milliseconds between order acknowledgment and the (first) fill; 0 means
    /// fill immediately after acknowledgment
    pub fill_delay_ms: u64,
    /// Percentage of the order quantity covered by the first fill (1-100); 100 means
    /// fill in full
    pub partial_fill_pct: u8,
    /// After a partial fill, whether the remainder fills again after the next delay;
    /// when `false`, the remainder rests until canceled or expired
    pub complete_partial: bool,
    /// Whether to check the trading day and sessions against the market parameters
    /// (holidays not included)
    pub session_check: bool,
    /// Reference prices (symbol -> decimal string)
    pub reference_prices: BTreeMap<String, String>,
    /// Capacity of the engine command queue
    pub queue_capacity: usize,
    /// Day rollover check interval (milliseconds); also the pace of the `quote_bar` expiry
    /// deadline check
    pub day_check_interval_ms: u64,
    /// Chaos mode
    pub chaos: ChaosConfig,
    /// Bar-driven matching (`fill_mode = "quote_bar"`)
    pub quote_bar: QuoteBarConfig,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            fill_mode: FillMode::Instant,
            fill_delay_ms: 0,
            partial_fill_pct: 100,
            complete_partial: true,
            session_check: false,
            reference_prices: BTreeMap::new(),
            queue_capacity: 4096,
            day_check_interval_ms: 1_000,
            chaos: ChaosConfig::default(),
            quote_bar: QuoteBarConfig::default(),
        }
    }
}

impl SimConfig {
    /// Validate the configuration and parse the reference prices into [`Price`].
    pub fn parsed_reference_prices(&self) -> Result<BTreeMap<String, Price>, String> {
        let mut out = BTreeMap::new();
        for (symbol, text) in &self.reference_prices {
            let px =
                parse_price(text).map_err(|e| format!("reference price {symbol}={text:?} cannot be parsed: {e}"))?;
            if !px.is_positive() {
                return Err(format!("reference price {symbol}={text:?} must be greater than 0"));
            }
            out.insert(symbol.clone(), px);
        }
        Ok(out)
    }

    /// Validate the configuration values.
    pub fn validate(&self) -> Result<(), String> {
        if self.partial_fill_pct == 0 || self.partial_fill_pct > 100 {
            return Err(format!(
                "partial_fill_pct={} must be between 1 and 100",
                self.partial_fill_pct
            ));
        }
        if self.queue_capacity == 0 {
            return Err("queue_capacity must not be 0".to_string());
        }
        self.quote_bar.validate()?;
        self.parsed_reference_prices().map(|_| ())
    }

    /// Whether orders fill on bars of the quote service.
    pub fn quote_bar(&self) -> bool {
        self.fill_mode == FillMode::QuoteBar
    }

    /// Settings that are present but have no effect in the configured fill mode, for a
    /// startup warning.
    pub fn unused_settings(&self) -> Vec<String> {
        if !self.quote_bar() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.fill_delay_ms != 0 {
            out.push(format!(
                "fill_delay_ms={} is not used with fill_mode=quote_bar",
                self.fill_delay_ms
            ));
        }
        if self.partial_fill_pct != 100 {
            out.push(format!(
                "partial_fill_pct={} is not used with fill_mode=quote_bar",
                self.partial_fill_pct
            ));
        }
        if !self.complete_partial {
            out.push("complete_partial=false is not used with fill_mode=quote_bar".to_string());
        }
        if !self.reference_prices.is_empty() {
            out.push(format!(
                "reference_prices ({} symbols) are not used with fill_mode=quote_bar",
                self.reference_prices.len()
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_with_defaults() {
        let cfg: SimConfig = toml::from_str(
            r#"
fill_delay_ms = 20
partial_fill_pct = 40
[reference_prices]
EURUSD = "1.08450"
[chaos]
enabled = true
seed = 9
"#,
        )
        .unwrap();
        assert_eq!(cfg.fill_delay_ms, 20);
        assert_eq!(cfg.partial_fill_pct, 40);
        assert!(cfg.complete_partial);
        assert!(cfg.chaos.enabled);
        assert_eq!(cfg.chaos.new_and_filled_weight, 40);
        let px = cfg.parsed_reference_prices().unwrap();
        assert_eq!(px["EURUSD"], Price::new(108450, 5).unwrap());
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.fill_mode, FillMode::Instant);
        assert!(cfg.unused_settings().is_empty());
    }

    #[test]
    fn invalid_values_rejected() {
        let mut cfg = SimConfig {
            partial_fill_pct: 0,
            ..SimConfig::default()
        };
        assert!(cfg.validate().is_err());
        cfg.partial_fill_pct = 50;
        cfg.reference_prices.insert("EURUSD".into(), "abc".into());
        assert!(cfg.validate().is_err());
        assert!(toml::from_str::<SimConfig>("unknown_key = 1").is_err());
    }

    #[test]
    fn quote_bar_section() {
        let cfg: SimConfig = toml::from_str(
            r#"
fill_mode = "quote_bar"
partial_fill_pct = 50
[quote_bar]
rule = "conservative"
ioc_max_bar_age_ms = 300000
max_participation_pct = 25
market_order = "reject"
entry_window = ["09:00", "14:50:30"]
expire_deadline = "15:45"
holidays_file = "../quote/cna_holidays.txt"
"#,
        )
        .unwrap();
        assert!(cfg.quote_bar());
        let qb = &cfg.quote_bar;
        assert_eq!(
            (qb.rule, qb.final_only, qb.volume_limit, qb.cancel_mode),
            (Rule::Conservative, true, true, CancelMode::Immediate)
        );
        assert_eq!(
            qb.volume_rule(),
            VolumeRule {
                limit: true,
                participation_pct: 25
            }
        );
        assert_eq!(qb.market_order, MarketOrderMode::Reject);
        assert_eq!(
            qb.entry_window,
            [hm(9, 0), NaiveTime::from_hms_opt(14, 50, 30).unwrap()]
        );
        assert_eq!(qb.expire_deadline, hm(15, 45));
        assert_eq!(qb.holidays_file, PathBuf::from("../quote/cna_holidays.txt"));
        assert!(cfg.validate().is_ok());
        assert_eq!(
            cfg.unused_settings(),
            vec!["partial_fill_pct=50 is not used with fill_mode=quote_bar".to_string()]
        );

        let defaults = QuoteBarConfig::default();
        assert_eq!(
            (defaults.entry_window, defaults.expire_deadline),
            ([hm(9, 15), hm(14, 55)], hm(15, 30))
        );
        assert_eq!(
            (defaults.ioc_max_bar_age_ms, defaults.max_participation_pct),
            (600_000, 100)
        );
        for bad in [
            "[quote_bar]\nmax_participation_pct = 0",
            "[quote_bar]\nmax_participation_pct = 101",
            "[quote_bar]\nioc_max_bar_age_ms = 0",
            "[quote_bar]\nentry_window = [\"14:55\", \"09:15\"]",
        ] {
            let cfg: SimConfig = toml::from_str(bad).unwrap();
            assert!(cfg.validate().is_err(), "{bad}");
        }
        for bad in [
            "fill_mode = \"bars\"",
            "[quote_bar]\nentry_window = [\"25:00\", \"26:00\"]",
            "[quote_bar]\ncancel_mode = \"pending\"",
            "[quote_bar]\nvolume_pool = \"own\"",
        ] {
            assert!(toml::from_str::<SimConfig>(bad).is_err(), "{bad}");
        }
    }
}
