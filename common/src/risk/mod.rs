//! The risk control protocol: what kunlun-system, kunlun-account, kunlun-position, the manager-app
//! and the trading clients say to each other about the daily trading limits and inventory levels
//! of an account.
//!
//! | Module | Contents | Link |
//! |---|---|---|
//! | [`settings`] | [`RiskSettings`]: the manager's settings of one account for one risk day, carried in the `risk` field of a `trading` directory entry | K7 (directory push `0x06`) |
//! | [`baseline`] | [`RiskBaselineRequest`] and [`RiskBaselineReply`]: the cash and positions every risk day starts from | K7 (`0x01`, `action` `risk_baseline`) |
//! | [`plan`] | [`RiskPlan`]: the engine's view of one account, the answer of query kind 10 (body kind 8); [`RiskChanged`], the text of notification kind 6 | client frame v1 |
//!
//! The manager operations (`risk.*`), their results and the `risk.changed` event are part of the
//! manager protocol ([`crate::manager`]); the K27 answer of kunlun-position carries the report
//! sequence each account was booked up to ([`crate::position::admin::PositionAdminAnswer`]).
//!
//! # Vocabulary
//!
//! | Term | Key | Meaning |
//! |---|---|---|
//! | risk day ([`RiskDay`]) | — | the Asia/Shanghai date of the first scheduled directory publication of the day; one for every market |
//! | baseline | (account, currency), (account, market, symbol) | the cash per currency and the signed position per symbol the risk day starts from |
//! | limit pool | (account, currency) | the day's trading limit of one currency, shared by every market whose orders use that currency |
//! | limit ([`LimitInput`]) | (account, currency) | a share of the baseline cash in basis points (0–10000) or an amount (0 to the baseline cash); default 100 % |
//! | inventory level ([`LevelBound`]) | (account, market, symbol) | the lowest and the highest position allowed, each relative to the absolute baseline position in signed basis points or an absolute quantity; a level given as 0 sets none on its side; default −50 % / +50 % |
//! | mode ([`RiskMode`]) | market | `off` (orders pass untracked), `shadow` (tracked, never refused) or `enforce` |
//!
//! Percentages are basis points: 10000 is 100 %. Quantities are signed (a short position is
//! negative) in the unit of the market ([`QtyUnit`]): shares for A-shares, base-currency units for
//! FX. Amounts are [`Amount`]s in the currency of their pool, decimal strings in JSON.

pub mod baseline;
pub mod plan;
pub mod settings;

use std::fmt;
use std::str::FromStr;

use chrono::{Datelike, NaiveDate};
use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};

use crate::market::Market;
use crate::position::Amount;

pub use baseline::{
    BaselineAccount, BaselineCash, BaselinePosition, RiskBaseline, RiskBaselineError, RiskBaselineReply,
    RiskBaselineRequest, ACTION_RISK_BASELINE,
};
pub use plan::{RiskChanged, RiskPlan, RiskPlanHeader, RiskPlanItem, RiskPlanMarket, RiskPlanPool, RiskPlanSymbol};
pub use settings::{FundingAdj, LevelRow, LevelSetting, LimitSetting, RiskSettings};

/// 100 % in basis points.
pub const BP_WHOLE: u32 = 10_000;
/// Default limit of a pool: 100 % of its baseline cash.
pub const DEFAULT_LIMIT_BP: u32 = BP_WHOLE;
/// Default lower inventory level: the baseline position minus 50 % of its absolute value.
pub const DEFAULT_LOWER_BP: i32 = -5_000;
/// Default upper inventory level: the baseline position plus 50 % of its absolute value.
pub const DEFAULT_UPPER_BP: i32 = 5_000;

// ========== Risk day ==========

/// A risk day: the Asia/Shanghai date of the first scheduled directory publication of the day,
/// shared by every market.
///
/// The text form (JSON, the system store) is `YYYY-MM-DD`; the client wire carries the day as a
/// `u32` `YYYYMMDD` ([`RiskDay::yyyymmdd`]).
///
/// ```
/// use kunlun_common::risk::RiskDay;
///
/// let day: RiskDay = "2026-11-10".parse().unwrap();
/// assert_eq!(day.yyyymmdd(), 20261110);
/// assert_eq!(day.to_string(), "2026-11-10");
/// assert_eq!(RiskDay::from_yyyymmdd(20261110), Some(day));
/// assert_eq!(RiskDay::from_yyyymmdd(20261131), None);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RiskDay(u32);

impl RiskDay {
    /// The day of a `YYYYMMDD` value; `None` unless it is a calendar date of the years 1000–9999.
    pub fn from_yyyymmdd(v: u32) -> Option<Self> {
        let (y, m, d) = (v / 10_000, (v / 100) % 100, v % 100);
        if !(1000..=9999).contains(&y) {
            return None;
        }
        NaiveDate::from_ymd_opt(i32::try_from(y).ok()?, m, d).map(|_| RiskDay(v))
    }

    /// The day of a date; `None` outside the years 1000–9999.
    pub fn from_date(date: NaiveDate) -> Option<Self> {
        let y = u32::try_from(date.year()).ok()?;
        Self::from_yyyymmdd(y * 10_000 + date.month() * 100 + date.day())
    }

    /// `YYYYMMDD`.
    pub const fn yyyymmdd(self) -> u32 {
        self.0
    }

    /// The date.
    pub fn date(self) -> NaiveDate {
        let (y, m, d) = (self.0 / 10_000, (self.0 / 100) % 100, self.0 % 100);
        // A RiskDay is only built from a valid date.
        NaiveDate::from_ymd_opt(y as i32, m, d).unwrap_or_default()
    }
}

impl fmt::Display for RiskDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}",
            self.0 / 10_000,
            (self.0 / 100) % 100,
            self.0 % 100
        )
    }
}

impl fmt::Debug for RiskDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RiskDay({self})")
    }
}

impl FromStr for RiskDay {
    type Err = String;

    /// Parses `YYYY-MM-DD` (exactly ten characters).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("risk day {s:?} is not a YYYY-MM-DD date");
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return Err(bad());
        }
        let digits = |r: std::ops::Range<usize>| -> Option<u32> {
            let part = &s[r];
            part.bytes()
                .all(|c| c.is_ascii_digit())
                .then(|| part.parse().ok())
                .flatten()
        };
        let (Some(y), Some(m), Some(d)) = (digits(0..4), digits(5..7), digits(8..10)) else {
            return Err(bad());
        };
        RiskDay::from_yyyymmdd(y * 10_000 + m * 100 + d).ok_or_else(bad)
    }
}

impl Serialize for RiskDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RiskDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(de::Error::custom)
    }
}

// ========== Small enums ==========

/// How the account service treats the orders of one market.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum RiskMode {
    /// Orders pass and are not tracked.
    #[default]
    Off = 0,
    /// Orders are checked, recorded and hold the limit, but a refusal only gets logged.
    Shadow = 1,
    /// Orders are checked and refused.
    Enforce = 2,
}

impl RiskMode {
    /// Every mode.
    pub const ALL: [RiskMode; 3] = [RiskMode::Off, RiskMode::Shadow, RiskMode::Enforce];

    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(RiskMode::Off),
            1 => Some(RiskMode::Shadow),
            2 => Some(RiskMode::Enforce),
            _ => None,
        }
    }

    /// Text form: `off`, `shadow`, `enforce`.
    pub const fn as_str(self) -> &'static str {
        match self {
            RiskMode::Off => "off",
            RiskMode::Shadow => "shadow",
            RiskMode::Enforce => "enforce",
        }
    }

    /// Whether the engine tracks the market's orders (`shadow` or `enforce`).
    pub const fn is_tracked(self) -> bool {
        !matches!(self, RiskMode::Off)
    }
}

/// Where a limit or an inventory level comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SettingSource {
    /// The default (no setting for the risk day).
    #[default]
    Default = 0,
    /// Set by a user of the manager-app.
    Manager = 1,
}

impl SettingSource {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(SettingSource::Default),
            1 => Some(SettingSource::Manager),
            _ => None,
        }
    }

    /// Text form: `default`, `manager`.
    pub const fn as_str(self) -> &'static str {
        match self {
            SettingSource::Default => "default",
            SettingSource::Manager => "manager",
        }
    }
}

/// Unit of the quantities of a market's inventory levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum QtyUnit {
    /// Shares (A-shares; shown as lots of 100 shares).
    Shares = 0,
    /// Units of the base currency of a currency pair (FX).
    BaseUnits = 1,
}

impl QtyUnit {
    /// Unit of `market`.
    pub const fn for_market(market: Market) -> Self {
        match market {
            Market::CnA => QtyUnit::Shares,
            Market::Fx => QtyUnit::BaseUnits,
        }
    }

    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(QtyUnit::Shares),
            1 => Some(QtyUnit::BaseUnits),
            _ => None,
        }
    }
}

/// How a limit is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LimitMode {
    /// A share of the baseline cash in basis points.
    Pct = 0,
    /// An amount of the pool's currency.
    Amount = 1,
}

impl LimitMode {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(LimitMode::Pct),
            1 => Some(LimitMode::Amount),
            _ => None,
        }
    }
}

/// How an inventory level is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum BoundMode {
    /// Signed basis points of the absolute baseline position, added to the baseline position.
    Pct = 0,
    /// An absolute signed quantity.
    Qty = 1,
}

impl BoundMode {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(BoundMode::Pct),
            1 => Some(BoundMode::Qty),
            _ => None,
        }
    }
}

// ========== Limit input ==========

/// The limit of one pool as the manager gave it.
///
/// JSON: `{"mode":"pct","pct_bp":5000}` or `{"mode":"amount","amount":"50000"}`; usually
/// flattened into the record that holds it ([`LimitSetting`]). Reading also accepts the form
/// without `mode` (`{"pct_bp":5000}`, `{"amount":"50000"}`); exactly one of `pct_bp` and
/// `amount` must be present, and a `mode` that is present must name it. Writing always includes
/// `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitInput {
    /// A share of the pool's baseline cash, in basis points (0–[`BP_WHOLE`]).
    Pct {
        /// Basis points.
        bp: u32,
    },
    /// An amount of the pool's currency (0 to the baseline cash; a larger one is clamped).
    Amount {
        /// Amount.
        amount: Amount,
    },
}

impl LimitInput {
    /// The default limit: 100 %.
    pub const DEFAULT: LimitInput = LimitInput::Pct { bp: DEFAULT_LIMIT_BP };

    /// How the limit is given.
    pub const fn mode(&self) -> LimitMode {
        match self {
            LimitInput::Pct { .. } => LimitMode::Pct,
            LimitInput::Amount { .. } => LimitMode::Amount,
        }
    }

    /// Checks the shape: basis points of at most [`BP_WHOLE`], an amount not below zero.
    pub fn validate(&self) -> Result<(), String> {
        match *self {
            LimitInput::Pct { bp } if bp > BP_WHOLE => Err(format!("pct_bp must be 0-{BP_WHOLE}, got {bp}")),
            LimitInput::Amount { amount } if amount.is_negative() => {
                Err(format!("amount must not be negative, got {amount}"))
            }
            _ => Ok(()),
        }
    }
}

impl Default for LimitInput {
    fn default() -> Self {
        LimitInput::DEFAULT
    }
}

#[derive(Serialize)]
struct LimitInputOut<'a> {
    mode: LimitMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pct_bp: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amount: Option<&'a Amount>,
}

#[derive(Deserialize)]
struct LimitInputIn {
    #[serde(default)]
    mode: Option<LimitMode>,
    #[serde(default)]
    pct_bp: Option<u32>,
    #[serde(default)]
    amount: Option<Amount>,
}

impl Serialize for LimitInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let out = match self {
            LimitInput::Pct { bp } => LimitInputOut {
                mode: LimitMode::Pct,
                pct_bp: Some(*bp),
                amount: None,
            },
            LimitInput::Amount { amount } => LimitInputOut {
                mode: LimitMode::Amount,
                pct_bp: None,
                amount: Some(amount),
            },
        };
        out.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LimitInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = LimitInputIn::deserialize(deserializer)?;
        let input = match (raw.pct_bp, raw.amount) {
            (Some(bp), None) => LimitInput::Pct { bp },
            (None, Some(amount)) => LimitInput::Amount { amount },
            _ => {
                return Err(de::Error::custom("a limit carries exactly one of pct_bp and amount"));
            }
        };
        match raw.mode {
            Some(m) if m != input.mode() => {
                Err(de::Error::custom(format!("limit mode {m:?} does not match its value")))
            }
            _ => Ok(input),
        }
    }
}

// ========== Level bound ==========

/// One inventory level (the lower or the upper one) as the manager gave it.
///
/// JSON: `{"pct_bp":-2000}` or `{"qty":5000}`, exactly one of the two. A percentage is signed and
/// relative to the absolute baseline position: the lower level is
/// `base + ceil(|base| × bp / 10000)`, the upper one `base + floor(|base| × bp / 10000)`. A
/// quantity is the level itself.
///
/// A level given as 0, a quantity of 0 or 0 %, sets no level on its side ([`LevelBound::NONE`],
/// [`LevelBound::is_unbounded`]): no lower level lets the position go as low as the market allows
/// (zero where short positions are not allowed), no upper level lets it grow without bound. The
/// defaults are never 0, so only a manager's setting can leave a side open.
///
/// ```
/// use kunlun_common::risk::LevelBound;
///
/// assert!(LevelBound::NONE.is_unbounded());
/// assert!(LevelBound::Pct { bp: 0 }.is_unbounded());
/// assert!(!LevelBound::Qty { qty: 100 }.is_unbounded());
/// assert!(!LevelBound::DEFAULT_LOWER.is_unbounded());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LevelBound {
    /// Signed basis points of the absolute baseline position.
    Pct {
        /// Basis points.
        bp: i32,
    },
    /// Absolute signed quantity in the market's unit.
    Qty {
        /// Quantity.
        qty: i64,
    },
}

impl LevelBound {
    /// The default lower level: −50 %.
    pub const DEFAULT_LOWER: LevelBound = LevelBound::Pct { bp: DEFAULT_LOWER_BP };
    /// The default upper level: +50 %.
    pub const DEFAULT_UPPER: LevelBound = LevelBound::Pct { bp: DEFAULT_UPPER_BP };
    /// No level on its side, as the manager-app sends it: a quantity of 0.
    pub const NONE: LevelBound = LevelBound::Qty { qty: 0 };

    /// Whether the level sets none on its side: it is given as 0 (a quantity of 0 or 0 %).
    pub const fn is_unbounded(&self) -> bool {
        self.input() == 0
    }

    /// How the level is given.
    pub const fn mode(&self) -> BoundMode {
        match self {
            LevelBound::Pct { .. } => BoundMode::Pct,
            LevelBound::Qty { .. } => BoundMode::Qty,
        }
    }

    /// The number the manager entered: basis points or the quantity.
    pub const fn input(&self) -> i64 {
        match *self {
            LevelBound::Pct { bp } => bp as i64,
            LevelBound::Qty { qty } => qty,
        }
    }

    /// The level of a mode and its entered number; `None` for basis points outside `i32`.
    pub fn from_input(mode: BoundMode, input: i64) -> Option<Self> {
        match mode {
            BoundMode::Pct => i32::try_from(input).ok().map(|bp| LevelBound::Pct { bp }),
            BoundMode::Qty => Some(LevelBound::Qty { qty: input }),
        }
    }
}

#[derive(Serialize)]
struct LevelBoundOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    pct_bp: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    qty: Option<i64>,
}

#[derive(Deserialize)]
struct LevelBoundIn {
    #[serde(default)]
    pct_bp: Option<i32>,
    #[serde(default)]
    qty: Option<i64>,
}

impl Serialize for LevelBound {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let out = match *self {
            LevelBound::Pct { bp } => LevelBoundOut {
                pct_bp: Some(bp),
                qty: None,
            },
            LevelBound::Qty { qty } => LevelBoundOut {
                pct_bp: None,
                qty: Some(qty),
            },
        };
        out.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LevelBound {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = LevelBoundIn::deserialize(deserializer)?;
        match (raw.pct_bp, raw.qty) {
            (Some(bp), None) => Ok(LevelBound::Pct { bp }),
            (None, Some(qty)) => Ok(LevelBound::Qty { qty }),
            _ => Err(de::Error::custom(
                "an inventory level carries exactly one of pct_bp and qty",
            )),
        }
    }
}

// ========== Symbols ==========

/// The shape a symbol of an inventory level must have in `market`: six ASCII digits for A-shares,
/// six uppercase ASCII letters for FX. Whether the symbol is listed is not checked (an inventory
/// level may name a symbol the account does not hold).
pub fn check_level_symbol(market: Market, symbol: &str) -> Result<(), String> {
    let b = symbol.as_bytes();
    let ok = match market {
        Market::CnA => b.len() == 6 && b.iter().all(u8::is_ascii_digit),
        Market::Fx => b.len() == 6 && b.iter().all(u8::is_ascii_uppercase),
    };
    if !ok {
        let want = match market {
            Market::CnA => "six digits",
            Market::Fx => "six uppercase letters",
        };
        return Err(format!(
            "symbol {symbol:?} is not a {} symbol ({want})",
            market.as_str()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
