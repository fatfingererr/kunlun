//! [`RiskSettings`]: the manager's risk settings of one account for one risk day, the `risk`
//! field of its entry in the `trading` directory view ([`crate::directory::TradingEntry`]).
//!
//! ```json
//! { "version": 7, "day": "2026-11-10",
//!   "limits": [ { "ccy": "CNY", "mode": "pct", "pct_bp": 5000, "set_us": 1762740000000000 },
//!               { "ccy": "USD", "mode": "amount", "amount": "50000" } ],
//!   "funding_adj": [ { "ccy": "CNY", "amount": "-200000", "generation": 12 } ],
//!   "levels": {
//!     "cna": [ { "symbol": "000001", "lower": { "pct_bp": -2000 }, "upper": { "pct_bp": 1000 } },
//!              { "symbol": "000002", "lower": { "qty": 0 }, "upper": { "qty": 5000 } } ],
//!     "fx":  [ { "symbol": "GBPUSD", "lower": { "qty": -50000 }, "upper": { "qty": 0 } } ] } }
//! ```
//!
//! - Only what differs from the defaults is carried: a currency without a limit has 100 %, a
//!   symbol without a level has −50 % / +50 % of its absolute baseline position (and `[0, 0]` when
//!   it is not held). An account whose settings are all defaults has `risk` absent (`null`).
//! - `version` grows by one with every write of the account's settings (also a reset to the
//!   defaults); the account service applies only a version above the one it applied.
//! - `day` is the risk day the settings are published for. The limits and the levels stay the
//!   account's settings from day to day until the manager changes them or sets them back to the
//!   defaults: kunlun-system publishes them for every new risk day, stamped with that day, at the
//!   same version. The engine applies settings of its current day only.
//! - `funding_adj` is the net cash transferred to (positive) or recalled from (negative) the
//!   account per currency since the day's baseline, up to the publication `generation`; the
//!   effective baseline cash is the baseline cash plus it. It belongs to its day and is not
//!   carried into the next.
//! - `levels` is keyed by the market's text form (`cna`, `fx`); a row leaves out a side that keeps
//!   its default, and gives 0 for a side without a level ([`LevelBound::is_unbounded`]).
//!
//! The entry is part of the directory digest: both sides serialize the typed value, so amounts
//! travel in their shortest decimal form (`"50000"`, not `"50000.00"`) and absent optional fields
//! are left out. The digest check of a push covers the shape; the rules of the settings
//! ([`RiskSettings::validate`] and the market rules of the engine) are applied per account, so one
//! account's settings never stop the view from being applied.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{check_level_symbol, LevelBound, LimitInput, RiskDay};
use crate::market::Market;
use crate::position::{Amount, Ccy};

/// The limit of one currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitSetting {
    /// Currency of the pool.
    pub ccy: Ccy,
    /// The limit as given (`mode` with `pct_bp` or `amount`).
    #[serde(flatten)]
    pub input: LimitInput,
    /// When the manager set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_us: Option<i64>,
}

/// One symbol's inventory levels as a manager sends them (`risk.set_levels`): the symbol and the
/// side or sides that change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelRow {
    /// Symbol.
    pub symbol: String,
    /// Lower level; absent keeps the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<LevelBound>,
    /// Upper level; absent keeps the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<LevelBound>,
}

impl LevelRow {
    /// Checks the symbol's shape for `market` and that at least one side is given.
    pub fn validate(&self, market: Market) -> Result<(), String> {
        check_level_symbol(market, &self.symbol)?;
        if self.lower.is_none() && self.upper.is_none() {
            return Err(format!("{}: give a lower or an upper level", self.symbol));
        }
        Ok(())
    }
}

/// One symbol's inventory levels in the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelSetting {
    /// Symbol.
    pub symbol: String,
    /// Lower level; absent keeps the default (−50 %).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower: Option<LevelBound>,
    /// Upper level; absent keeps the default (+50 %).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper: Option<LevelBound>,
    /// When the manager set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_us: Option<i64>,
}

impl LevelSetting {
    /// The setting of `row`, set at `set_us`.
    pub fn from_row(row: LevelRow, set_us: Option<i64>) -> Self {
        Self {
            symbol: row.symbol,
            lower: row.lower,
            upper: row.upper,
            set_us,
        }
    }

    /// The lower level in effect: the setting or [`LevelBound::DEFAULT_LOWER`].
    pub fn lower_or_default(&self) -> LevelBound {
        self.lower.unwrap_or(LevelBound::DEFAULT_LOWER)
    }

    /// The upper level in effect: the setting or [`LevelBound::DEFAULT_UPPER`].
    pub fn upper_or_default(&self) -> LevelBound {
        self.upper.unwrap_or(LevelBound::DEFAULT_UPPER)
    }
}

/// Net cash moved to or from the account in one currency since the day's baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundingAdj {
    /// Currency.
    pub ccy: Ccy,
    /// Transfers in minus recalls (a recall counts from its publication; one the position service
    /// refused is taken back by a later adjustment).
    pub amount: Amount,
    /// The newest publication whose funding the amount includes.
    pub generation: u64,
}

/// The risk settings of one account for one risk day (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskSettings {
    /// Version of the account's settings; grows by one with every write.
    pub version: u64,
    /// Risk day the settings belong to.
    pub day: RiskDay,
    /// Limits that differ from the default, one per currency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<LimitSetting>,
    /// Cash moved since the baseline, one per currency.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub funding_adj: Vec<FundingAdj>,
    /// Inventory levels that differ from the default, per market.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub levels: BTreeMap<Market, Vec<LevelSetting>>,
}

impl RiskSettings {
    /// Settings without anything set.
    pub fn new(version: u64, day: RiskDay) -> Self {
        Self {
            version,
            day,
            limits: Vec::new(),
            funding_adj: Vec::new(),
            levels: BTreeMap::new(),
        }
    }

    /// Whether nothing differs from the defaults.
    pub fn is_default(&self) -> bool {
        self.limits.is_empty() && self.funding_adj.is_empty() && self.levels.values().all(Vec::is_empty)
    }

    /// The limit setting of `ccy`.
    pub fn limit(&self, ccy: Ccy) -> Option<&LimitSetting> {
        self.limits.iter().find(|l| l.ccy == ccy)
    }

    /// The limit in effect for `ccy`: the setting or [`LimitInput::DEFAULT`].
    pub fn limit_input(&self, ccy: Ccy) -> LimitInput {
        self.limit(ccy).map_or(LimitInput::DEFAULT, |l| l.input)
    }

    /// The funding adjustment of `ccy` (zero without one).
    pub fn funding_adj(&self, ccy: Ccy) -> Amount {
        self.funding_adj
            .iter()
            .find(|f| f.ccy == ccy)
            .map_or(Amount::ZERO, |f| f.amount)
    }

    /// The level settings of `market`.
    pub fn levels_of(&self, market: Market) -> &[LevelSetting] {
        self.levels.get(&market).map_or(&[], Vec::as_slice)
    }

    /// The level setting of `symbol` in `market`.
    pub fn level(&self, market: Market, symbol: &str) -> Option<&LevelSetting> {
        self.levels_of(market).iter().find(|l| l.symbol == symbol)
    }

    /// Checks the shape: distinct currencies of the limits and of the adjustments, valid limit
    /// inputs, and per market distinct symbols of the market's shape with at least one level
    /// each. The market rules (a lower level not below zero where short positions are not
    /// allowed, a percentage only on a held symbol, lower not above upper) are the engine's.
    pub fn validate(&self) -> Result<(), String> {
        let mut ccys = BTreeSet::new();
        for l in &self.limits {
            if !ccys.insert(l.ccy) {
                return Err(format!("limits repeat currency {}", l.ccy));
            }
            l.input.validate().map_err(|e| format!("limit {}: {e}", l.ccy))?;
        }
        let mut ccys = BTreeSet::new();
        for f in &self.funding_adj {
            if !ccys.insert(f.ccy) {
                return Err(format!("funding_adj repeats currency {}", f.ccy));
            }
        }
        for (market, rows) in &self.levels {
            let mut symbols = BTreeSet::new();
            for r in rows {
                if !symbols.insert(r.symbol.as_str()) {
                    return Err(format!("levels of {market} repeat symbol {}", r.symbol));
                }
                check_level_symbol(*market, &r.symbol)?;
                if r.lower.is_none() && r.upper.is_none() {
                    return Err(format!("level {market}:{} sets neither side", r.symbol));
                }
            }
        }
        Ok(())
    }
}
