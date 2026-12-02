//! Tasks (任务): what a manager asks the accounts of one fund to reach in one symbol by a
//! deadline, and what kunlun-system, kunlun-account, the manager-app and the trading clients say
//! to each other about them.
//!
//! | Module | Contents | Link |
//! |---|---|---|
//! | this module | Goals ([`Goal`], [`TaskGoals`]), the content of a revision ([`TaskContent`]) and the substantive-change rule ([`TaskContent::is_substantive_change`]), states, [`TaskEval`] (one daily judgement) and [`TaskEntry`] (one assignment in the `tasks` field of a `trading` directory entry) | K7 (directory push `0x06`) |
//! | [`eval`] | The figures a goal is measured on ([`Holding`], [`DayOpen`]), [`evaluate_goals`], [`evaluate`], the assignment state machine ([`AssignmentState`]) and the planning of a revision ([`plan_revision`]) | — |
//! | [`wire`] | [`Tasks`]: the answer of query kind 11 (body kind 10); [`TaskChanged`], the text of notification kind 7 | client frame v1 |
//!
//! The manager operations (`task.*`), their results, the history rows and the `task.changed`
//! event are part of the manager protocol ([`crate::manager`]); the system store reads of the
//! history are `system_task_revisions` and `system_task_evals` ([`crate::data_query::system`]).
//!
//! # Vocabulary
//!
//! | Term | Meaning |
//! |---|---|
//! | task | one fund, one symbol, one to three goals, a deadline (an Asia/Shanghai date, inclusive) and an optional note |
//! | revision (`rev`) | the number of the task's content: 1 at creation, one more with every write that changes something; the current one is the version lock of the writes |
//! | assignment | task × account; every account has to reach the same goals on its own |
//! | goal ([`Goal`]) | a quantity, a market value or an average cost with a direction: `gte` (at least) or `lte` (at most) |
//! | difference | `goal − current`, signed: a `gte` goal is met when it is ≤ 0, an `lte` goal when it is ≥ 0 |
//! | evaluation day (`E`) | the Asia/Shanghai date of a daily evaluation; it judges the position at the close of `E − 1` |
//! | judged from (`judged_from`) | the day a revision starts to count: the day of the creation or of the substantive change; only `E > judged_from` is judged |
//! | status ([`TaskStatus`]) | `in_progress`, `achieved` (every goal met; final) or `missed` (not every goal met after the deadline; final) |
//! | substantive change | a change of the goals, the deadline, the market or the symbol; it sets every assignment back to `in_progress` under the new revision |
//!
//! Quantities are signed (a short position is negative) in the unit of the market: shares for
//! A-shares, where a quantity goal is a whole number of lots of 100 shares, and base-currency
//! units for FX. Market values are [`Amount`]s in the currency of the market, decimal strings in
//! JSON. Average costs and prices are [`Price`]s, decimal strings in JSON that keep their scale
//! (`"1650.00"`, `"1630.407500"`).

pub mod eval;
pub mod wire;

use std::cmp::Ordering;
use std::fmt;

use chrono::Days;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::account_id::FullAccount;
use crate::manager::check;
use crate::market::{Market, MarketParams, Price};
use crate::position::{ccy_minor_dp, Amount, Ccy, MarkKind};
use crate::risk::{check_level_symbol, RiskDay};

pub use eval::{
    check_deadline, check_overlap, cost_scale, evaluate, evaluate_goals, market_value, plan_revision, remove_task,
    task_state, AccountEdits, AssignmentState, DayOpen, Holding, Judgement, RevisionPlan, TaskCounts, TaskRefusal,
};
pub use wire::{TaskChanged, Tasks, TasksHeader, TasksItem};

/// A day of the task module: an Asia/Shanghai date, `YYYY-MM-DD` in JSON and `u32` `YYYYMMDD`
/// on the client wire (the same type as a risk day).
pub type TaskDay = RiskDay;

/// Longest symbol name of a task, in characters.
pub const MAX_SYMBOL_NAME_CHARS: usize = 32;
/// Longest note of a task, in characters.
pub const MAX_NOTE_CHARS: usize = 200;
/// Most accounts of one task write.
pub const MAX_TASK_ACCOUNTS: usize = 64;
/// Shares of one A-share lot: an A-share quantity goal is a multiple of it.
pub const CNA_LOT_SHARES: i64 = 100;
/// Decimal places an average cost carries beyond the symbol's price scale.
pub const COST_EXTRA_SCALE: u8 = 4;

/// The day after `day`; `None` past the year 9999.
pub fn day_after(day: TaskDay) -> Option<TaskDay> {
    day.date().checked_add_days(Days::new(1)).and_then(TaskDay::from_date)
}

/// The day before `day`; `None` before the year 1000.
pub fn day_before(day: TaskDay) -> Option<TaskDay> {
    day.date().checked_sub_days(Days::new(1)).and_then(TaskDay::from_date)
}

/// Calendar days from `from` to `to` (negative when `to` is earlier).
pub fn days_between(from: TaskDay, to: TaskDay) -> i64 {
    (to.date() - from.date()).num_days()
}

// ========== Goals ==========

/// Direction of a goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum GoalCmp {
    /// At least the goal (`≥`).
    Gte = 1,
    /// At most the goal (`≤`).
    Lte = 2,
}

impl GoalCmp {
    /// Wire value (0 stands for "no goal" on the wire).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(GoalCmp::Gte),
            2 => Some(GoalCmp::Lte),
            _ => None,
        }
    }

    /// Text form: `gte`, `lte`.
    pub const fn as_str(self) -> &'static str {
        match self {
            GoalCmp::Gte => "gte",
            GoalCmp::Lte => "lte",
        }
    }

    /// Mathematical sign: `≥`, `≤`.
    pub const fn symbol(self) -> &'static str {
        match self {
            GoalCmp::Gte => "≥",
            GoalCmp::Lte => "≤",
        }
    }

    /// Whether a current value that compares to the goal as `current_vs_goal` meets it.
    pub const fn holds(self, current_vs_goal: Ordering) -> bool {
        match self {
            GoalCmp::Gte => !matches!(current_vs_goal, Ordering::Less),
            GoalCmp::Lte => !matches!(current_vs_goal, Ordering::Greater),
        }
    }
}

/// The three kinds of goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalKind {
    /// Signed quantity of the cash trade class.
    Qty,
    /// Market value: quantity × price, in the market's currency.
    Value,
    /// Average cost of the FIFO lots, opening fees included.
    AvgCost,
}

impl GoalKind {
    /// Every kind, in wire bit order.
    pub const ALL: [GoalKind; 3] = [GoalKind::Qty, GoalKind::Value, GoalKind::AvgCost];

    /// Bit of the kind in a goal mask: 1 qty, 2 value, 4 avg_cost.
    pub const fn bit(self) -> u8 {
        match self {
            GoalKind::Qty => 1,
            GoalKind::Value => 2,
            GoalKind::AvgCost => 4,
        }
    }

    /// Text form: `qty`, `value`, `avg_cost`.
    pub const fn as_str(self) -> &'static str {
        match self {
            GoalKind::Qty => "qty",
            GoalKind::Value => "value",
            GoalKind::AvgCost => "avg_cost",
        }
    }

    /// Direction a new goal of the kind starts with: `gte` for quantity and value, `lte` for the
    /// average cost.
    pub const fn default_cmp(self) -> GoalCmp {
        match self {
            GoalKind::Qty | GoalKind::Value => GoalCmp::Gte,
            GoalKind::AvgCost => GoalCmp::Lte,
        }
    }
}

/// A value a goal is set in: a quantity (`i64`), a market value ([`Amount`]) or an average cost
/// ([`Price`]).
pub trait GoalValue: Copy + PartialEq + fmt::Debug {
    /// What the value travels as in JSON: an integer for a quantity, a decimal string otherwise.
    type Repr: Serialize + DeserializeOwned;

    /// JSON form.
    fn to_repr(&self) -> Self::Repr;

    /// The value of a JSON form.
    fn from_repr(repr: Self::Repr) -> Result<Self, String>;

    /// Numeric order.
    fn compare(&self, other: &Self) -> Ordering;

    /// `self − other`, exact; `None` on overflow.
    fn minus(&self, other: &Self) -> Option<Self>;
}

impl GoalValue for i64 {
    type Repr = i64;

    fn to_repr(&self) -> i64 {
        *self
    }

    fn from_repr(repr: i64) -> Result<Self, String> {
        Ok(repr)
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn minus(&self, other: &Self) -> Option<Self> {
        self.checked_sub(*other)
    }
}

impl GoalValue for Amount {
    type Repr = Amount;

    fn to_repr(&self) -> Amount {
        *self
    }

    fn from_repr(repr: Amount) -> Result<Self, String> {
        Ok(repr)
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }

    fn minus(&self, other: &Self) -> Option<Self> {
        self.checked_sub(*other)
    }
}

impl GoalValue for Price {
    type Repr = String;

    fn to_repr(&self) -> String {
        self.to_string()
    }

    fn from_repr(repr: String) -> Result<Self, String> {
        repr.parse()
            .map_err(|e| format!("{repr:?} is not a decimal price: {e}"))
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.cmp_value(other)
    }

    fn minus(&self, other: &Self) -> Option<Self> {
        let scale = self.scale.max(other.scale);
        let (a, b) = (self.rescale(scale)?, other.rescale(scale)?);
        Price::new(a.mantissa.checked_sub(b.mantissa)?, scale)
    }
}

/// Serde of a [`GoalValue`] field in its JSON form.
pub mod value_serde {
    use serde::de::{self, Deserializer};
    use serde::ser::Serializer;
    use serde::{Deserialize, Serialize};

    use super::GoalValue;

    /// Write the value's JSON form.
    pub fn serialize<V: GoalValue, S: Serializer>(v: &V, serializer: S) -> Result<S::Ok, S::Error> {
        v.to_repr().serialize(serializer)
    }

    /// Read the value's JSON form.
    pub fn deserialize<'de, V: GoalValue, D: Deserializer<'de>>(deserializer: D) -> Result<V, D::Error> {
        V::from_repr(V::Repr::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// Serde of an optional [`GoalValue`] field: the JSON form or `null`.
pub mod opt_value_serde {
    use serde::de::{self, Deserializer};
    use serde::ser::Serializer;
    use serde::{Deserialize, Serialize};

    use super::GoalValue;

    /// Write the value's JSON form or `null`.
    pub fn serialize<V: GoalValue, S: Serializer>(v: &Option<V>, serializer: S) -> Result<S::Ok, S::Error> {
        v.as_ref().map(V::to_repr).serialize(serializer)
    }

    /// Read the value's JSON form or `null`.
    pub fn deserialize<'de, V: GoalValue, D: Deserializer<'de>>(deserializer: D) -> Result<Option<V>, D::Error> {
        Option::<V::Repr>::deserialize(deserializer)?
            .map(V::from_repr)
            .transpose()
            .map_err(de::Error::custom)
    }
}

/// One goal: a direction and a value.
///
/// JSON: `{"cmp":"gte","value":20000}` (quantity), `{"cmp":"gte","value":"30000000.00"}` (market
/// value), `{"cmp":"lte","value":"1650.00"}` (average cost).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound = "V: GoalValue")]
pub struct Goal<V> {
    /// Direction.
    pub cmp: GoalCmp,
    /// Goal value.
    #[serde(with = "value_serde")]
    pub value: V,
}

impl<V: GoalValue> Goal<V> {
    /// A goal of `cmp` and `value`.
    pub const fn new(cmp: GoalCmp, value: V) -> Self {
        Self { cmp, value }
    }

    /// Whether `current` meets the goal.
    pub fn is_met_by(&self, current: &V) -> bool {
        self.cmp.holds(current.compare(&self.value))
    }

    /// `goal − current`, exact; `None` on overflow.
    pub fn diff(&self, current: &V) -> Option<V> {
        self.value.minus(current)
    }

    /// Difference and outcome for a current value; no current value (no average cost without a
    /// position, no market value without a price) has no difference and does not meet the goal.
    pub fn check(&self, current: Option<&V>) -> GoalCheck<V> {
        match current {
            Some(c) => GoalCheck {
                diff: self.diff(c),
                met: self.is_met_by(c),
            },
            None => GoalCheck { diff: None, met: false },
        }
    }

    /// Same direction and numerically the same value (`1650.0` is the same as `1650.00`).
    pub fn same_as(&self, other: &Goal<V>) -> bool {
        self.cmp == other.cmp && self.value.compare(&other.value) == Ordering::Equal
    }
}

/// How one goal stands: the difference `goal − current` and whether it is met.
///
/// JSON: `{"diff":8000,"met":false}`; `diff` is `null` without a current value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound = "V: GoalValue")]
pub struct GoalCheck<V> {
    /// `goal − current`; `None` without a current value.
    #[serde(default, with = "opt_value_serde")]
    pub diff: Option<V>,
    /// Whether the goal is met.
    pub met: bool,
}

/// The goals of a task: one to three of quantity, market value and average cost.
///
/// ```json
/// { "qty":      { "cmp": "gte", "value": 20000 },
///   "value":    { "cmp": "gte", "value": "30000000.00" },
///   "avg_cost": { "cmp": "lte", "value": "1650.00" } }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskGoals {
    /// Quantity goal (shares for A-shares, base-currency units for FX).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<Goal<i64>>,
    /// Market value goal, in the market's currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Goal<Amount>>,
    /// Average cost goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost: Option<Goal<Price>>,
}

impl TaskGoals {
    /// Whether no goal is set.
    pub fn is_empty(&self) -> bool {
        self.qty.is_none() && self.value.is_none() && self.avg_cost.is_none()
    }

    /// Whether a goal of `kind` is set.
    pub fn has(&self, kind: GoalKind) -> bool {
        match kind {
            GoalKind::Qty => self.qty.is_some(),
            GoalKind::Value => self.value.is_some(),
            GoalKind::AvgCost => self.avg_cost.is_some(),
        }
    }

    /// The kinds set, in [`GoalKind::ALL`] order.
    pub fn kinds(&self) -> Vec<GoalKind> {
        GoalKind::ALL.into_iter().filter(|k| self.has(*k)).collect()
    }

    /// Goal mask: [`GoalKind::bit`] of every kind set.
    pub fn mask(&self) -> u8 {
        self.kinds().into_iter().fold(0, |m, k| m | k.bit())
    }

    /// Whether both have the same kinds with the same directions and numerically the same values.
    pub fn same_as(&self, other: &TaskGoals) -> bool {
        fn same<V: GoalValue>(a: &Option<Goal<V>>, b: &Option<Goal<V>>) -> bool {
            match (a, b) {
                (Some(x), Some(y)) => x.same_as(y),
                (None, None) => true,
                _ => false,
            }
        }
        same(&self.qty, &other.qty) && same(&self.value, &other.value) && same(&self.avg_cost, &other.avg_cost)
    }

    /// Checks the shape (E4005): at least one goal; a market value in whole minor units of the
    /// market's currency, not below 0 in a market without short positions (A-shares); an average
    /// cost above 0 with at most the symbol's price decimal places.
    pub fn check_shape(&self, market: Market, symbol: &str) -> Result<(), String> {
        if self.is_empty() {
            return Err("goals must hold at least one of qty, value and avg_cost".into());
        }
        if let Some(g) = &self.value {
            if market == Market::CnA && g.value.is_negative() {
                return Err(format!("value goal {} must not be negative", g.value));
            }
            if let Some(ccy) = Ccy::for_symbol(market, symbol) {
                let dp = ccy_minor_dp(ccy);
                if !g.value.is_multiple_of_unit(dp) {
                    return Err(format!(
                        "value goal {} has more than {dp} decimal places of {ccy}",
                        g.value
                    ));
                }
            }
        }
        if let Some(g) = &self.avg_cost {
            if !g.value.is_positive() {
                return Err(format!("avg_cost goal {} must be above 0", g.value));
            }
            let scale = MarketParams::default_for(market).price_scale_for(symbol);
            if g.value.normalized().scale > scale {
                return Err(format!(
                    "avg_cost goal {} has more than {scale} decimal places",
                    g.value
                ));
            }
        }
        Ok(())
    }

    /// Checks the lot rule of the quantity goal (4106 `qty_lot`): an A-share quantity goal is not
    /// below 0 and a whole number of lots of [`CNA_LOT_SHARES`].
    pub fn check_lot(&self, market: Market) -> Result<(), String> {
        match (&self.qty, market) {
            (Some(g), Market::CnA) if g.value < 0 || g.value % CNA_LOT_SHARES != 0 => Err(format!(
                "A-share quantity goal {} is not a whole number of lots of {CNA_LOT_SHARES} shares",
                g.value
            )),
            _ => Ok(()),
        }
    }
}

/// How each goal of a [`TaskGoals`] stands.
///
/// JSON: `{"qty":{"diff":8000,"met":false},"avg_cost":{"diff":"19.592500","met":true}}`; a goal
/// that is not set is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalChecks {
    /// Quantity goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<GoalCheck<i64>>,
    /// Market value goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<GoalCheck<Amount>>,
    /// Average cost goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost: Option<GoalCheck<Price>>,
}

impl GoalChecks {
    /// Whether at least one goal is checked and every checked goal is met.
    pub fn all_met(&self) -> bool {
        let flags = [
            self.qty.map(|c| c.met),
            self.value.map(|c| c.met),
            self.avg_cost.map(|c| c.met),
        ];
        flags.iter().any(Option::is_some) && flags.iter().flatten().all(|m| *m)
    }

    /// Mask of the goals checked ([`GoalKind::bit`]).
    pub fn mask(&self) -> u8 {
        let mut m = 0;
        if self.qty.is_some() {
            m |= GoalKind::Qty.bit();
        }
        if self.value.is_some() {
            m |= GoalKind::Value.bit();
        }
        if self.avg_cost.is_some() {
            m |= GoalKind::AvgCost.bit();
        }
        m
    }

    /// Mask of the goals met.
    pub fn met_mask(&self) -> u8 {
        let mut m = 0;
        if self.qty.is_some_and(|c| c.met) {
            m |= GoalKind::Qty.bit();
        }
        if self.value.is_some_and(|c| c.met) {
            m |= GoalKind::Value.bit();
        }
        if self.avg_cost.is_some_and(|c| c.met) {
            m |= GoalKind::AvgCost.bit();
        }
        m
    }

    /// Number of goals checked and not met.
    pub fn unmet(&self) -> usize {
        [
            self.qty.map(|c| c.met),
            self.value.map(|c| c.met),
            self.avg_cost.map(|c| c.met),
        ]
        .iter()
        .flatten()
        .filter(|m| !**m)
        .count()
    }
}

// ========== Content and revisions ==========

/// A field of a task's content, as a revision lists what it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskField {
    /// Market.
    Market,
    /// Symbol.
    Symbol,
    /// Symbol name.
    SymbolName,
    /// Goals (values, directions, kinds).
    Goals,
    /// Deadline.
    Deadline,
    /// Note.
    Note,
    /// Accounts added or removed.
    Accounts,
}

impl TaskField {
    /// Every field, in wire bit order.
    pub const ALL: [TaskField; 7] = [
        TaskField::Market,
        TaskField::Symbol,
        TaskField::SymbolName,
        TaskField::Goals,
        TaskField::Deadline,
        TaskField::Note,
        TaskField::Accounts,
    ];

    /// Bit of the field in a change mask: bit 0 market, 1 symbol, 2 symbol name, 3 goals,
    /// 4 deadline, 5 note, 6 accounts.
    pub const fn bit(self) -> u8 {
        match self {
            TaskField::Market => 1,
            TaskField::Symbol => 1 << 1,
            TaskField::SymbolName => 1 << 2,
            TaskField::Goals => 1 << 3,
            TaskField::Deadline => 1 << 4,
            TaskField::Note => 1 << 5,
            TaskField::Accounts => 1 << 6,
        }
    }

    /// Text form, as in JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskField::Market => "market",
            TaskField::Symbol => "symbol",
            TaskField::SymbolName => "symbol_name",
            TaskField::Goals => "goals",
            TaskField::Deadline => "deadline",
            TaskField::Note => "note",
            TaskField::Accounts => "accounts",
        }
    }

    /// Whether a change of the field is substantive: the goals, the deadline, the market and the
    /// symbol decide the judgement.
    pub const fn is_substantive(self) -> bool {
        matches!(
            self,
            TaskField::Market | TaskField::Symbol | TaskField::Goals | TaskField::Deadline
        )
    }

    /// Change mask of `fields`.
    pub fn mask(fields: &[TaskField]) -> u8 {
        fields.iter().fold(0, |m, f| m | f.bit())
    }

    /// The fields of a change mask, in [`TaskField::ALL`] order; unknown bits are ignored.
    pub fn from_mask(mask: u8) -> Vec<TaskField> {
        TaskField::ALL.into_iter().filter(|f| mask & f.bit() != 0).collect()
    }
}

/// Whether a change of `fields` is substantive ([`TaskField::is_substantive`]).
pub fn is_substantive(fields: &[TaskField]) -> bool {
    fields.iter().any(|f| f.is_substantive())
}

/// What a task asks for: the content every revision stores in full. The fund and the accounts
/// are kept beside it.
///
/// ```json
/// { "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
///   "goals": { "qty": { "cmp": "gte", "value": 20000 } },
///   "deadline": "2026-11-15", "note": "分三天建仓，避开午盘" }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskContent {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Name of the symbol as the manager typed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    /// Currency of the market values (A-shares CNY, FX the quote currency).
    pub ccy: Ccy,
    /// Goals.
    pub goals: TaskGoals,
    /// Last day of the task (Asia/Shanghai, inclusive).
    pub deadline: TaskDay,
    /// Note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl TaskContent {
    /// Checks the shape (E4005): the symbol of the market, the currency of the symbol, the
    /// lengths of the name and the note, and the goals ([`TaskGoals::check_shape`]).
    pub fn validate(&self) -> Result<(), String> {
        check_level_symbol(self.market, &self.symbol)?;
        if Ccy::for_symbol(self.market, &self.symbol) != Some(self.ccy) {
            return Err(format!(
                "currency {} is not the currency of {} {}",
                self.ccy,
                self.market.as_str(),
                self.symbol
            ));
        }
        check_symbol_name(self.symbol_name.as_deref())?;
        check_note(self.note.as_deref())?;
        self.goals.check_shape(self.market, &self.symbol)
    }

    /// The fields that differ in `after`, in [`TaskField::ALL`] order ([`TaskField::Accounts`]
    /// is never among them: the accounts are not part of the content). Goals compare by value.
    pub fn changed_fields(&self, after: &TaskContent) -> Vec<TaskField> {
        let mut out = Vec::new();
        if self.market != after.market {
            out.push(TaskField::Market);
        }
        if self.symbol != after.symbol {
            out.push(TaskField::Symbol);
        }
        if self.symbol_name != after.symbol_name {
            out.push(TaskField::SymbolName);
        }
        if !self.goals.same_as(&after.goals) {
            out.push(TaskField::Goals);
        }
        if self.deadline != after.deadline {
            out.push(TaskField::Deadline);
        }
        if self.note != after.note {
            out.push(TaskField::Note);
        }
        out
    }

    /// Whether changing to `after` is substantive: the goals, the deadline, the market or the
    /// symbol differ.
    pub fn is_substantive_change(&self, after: &TaskContent) -> bool {
        is_substantive(&self.changed_fields(after))
    }
}

/// A symbol name: absent, or 1–[`MAX_SYMBOL_NAME_CHARS`] characters without control characters.
pub fn check_symbol_name(name: Option<&str>) -> Result<(), String> {
    name.map_or(Ok(()), |n| {
        check::check_text("symbol_name", n, MAX_SYMBOL_NAME_CHARS, false)
    })
}

/// A note: absent, or 1–[`MAX_NOTE_CHARS`] characters without control characters.
pub fn check_note(note: Option<&str>) -> Result<(), String> {
    note.map_or(Ok(()), |n| check::check_text("note", n, MAX_NOTE_CHARS, false))
}

// ========== States ==========

/// State of a task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// At least one assignment is `in_progress`.
    #[default]
    Open,
    /// Every assignment still on the task is final.
    Closed,
    /// The manager removed the whole task; it takes no further writes (E5104).
    Removed,
}

impl TaskState {
    /// Every state.
    pub const ALL: [TaskState; 3] = [TaskState::Open, TaskState::Closed, TaskState::Removed];

    /// Text form: `open`, `closed`, `removed`.
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskState::Open => "open",
            TaskState::Closed => "closed",
            TaskState::Removed => "removed",
        }
    }
}

/// Status of an assignment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TaskStatus {
    /// Being worked on (进行中).
    #[default]
    InProgress = 0,
    /// Every goal met at an evaluation (达成); final.
    Achieved = 1,
    /// Not every goal met at the first evaluation after the deadline (未达成); final.
    Missed = 2,
}

impl TaskStatus {
    /// Every status.
    pub const ALL: [TaskStatus; 3] = [TaskStatus::InProgress, TaskStatus::Achieved, TaskStatus::Missed];

    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(TaskStatus::InProgress),
            1 => Some(TaskStatus::Achieved),
            2 => Some(TaskStatus::Missed),
            _ => None,
        }
    }

    /// Text form: `in_progress`, `achieved`, `missed`.
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskStatus::InProgress => "in_progress",
            TaskStatus::Achieved => "achieved",
            TaskStatus::Missed => "missed",
        }
    }

    /// Whether the status no longer changes under the current revision.
    pub const fn is_final(self) -> bool {
        !matches!(self, TaskStatus::InProgress)
    }
}

/// What a revision did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionOp {
    /// `task.create` (revision 1).
    Create,
    /// `task.update`, or `task.remove` of some accounts.
    Update,
    /// `task.remove` of the whole task.
    Remove,
    /// kunlun-system removed accounts (an account closed, the fund closed).
    System,
}

impl RevisionOp {
    /// Every op.
    pub const ALL: [RevisionOp; 4] = [
        RevisionOp::Create,
        RevisionOp::Update,
        RevisionOp::Remove,
        RevisionOp::System,
    ];

    /// Text form: `create`, `update`, `remove`, `system`.
    pub const fn as_str(self) -> &'static str {
        match self {
            RevisionOp::Create => "create",
            RevisionOp::Update => "update",
            RevisionOp::Remove => "remove",
            RevisionOp::System => "system",
        }
    }
}

/// What a daily evaluation measures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum EvalBasis {
    /// The position at the start of the evaluation day: the opening quantity, the previous close
    /// and the opening lots ([`DayOpen`]).
    #[default]
    DayOpen = 1,
}

impl EvalBasis {
    /// Wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a wire value.
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(EvalBasis::DayOpen),
            _ => None,
        }
    }

    /// Text form: `day_open`.
    pub const fn as_str(self) -> &'static str {
        match self {
            EvalBasis::DayOpen => "day_open",
        }
    }
}

/// The `reason` of an E4106 `task_invalid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskInvalidReason {
    /// The deadline (of a new task, or after a substantive change) is before today.
    DeadlinePast,
    /// An account does not belong to the task's fund.
    AccountNotInFund,
    /// An account does not exist or is not active.
    AccountNotActive,
    /// The market is not open for tasks, or an account may not trade it.
    MarketNotAllowed,
    /// An A-share quantity goal is not a whole number of lots.
    QtyLot,
    /// An account already has another assignment of the same market and symbol that is not final.
    Overlap,
    /// The fund has as many open tasks as allowed.
    TooMany,
    /// The task would have no goal.
    NoGoal,
    /// The fund is closed.
    FundClosed,
}

impl TaskInvalidReason {
    /// Every reason.
    pub const ALL: [TaskInvalidReason; 9] = [
        TaskInvalidReason::DeadlinePast,
        TaskInvalidReason::AccountNotInFund,
        TaskInvalidReason::AccountNotActive,
        TaskInvalidReason::MarketNotAllowed,
        TaskInvalidReason::QtyLot,
        TaskInvalidReason::Overlap,
        TaskInvalidReason::TooMany,
        TaskInvalidReason::NoGoal,
        TaskInvalidReason::FundClosed,
    ];

    /// Text form, as in the error's `reason`.
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskInvalidReason::DeadlinePast => "deadline_past",
            TaskInvalidReason::AccountNotInFund => "account_not_in_fund",
            TaskInvalidReason::AccountNotActive => "account_not_active",
            TaskInvalidReason::MarketNotAllowed => "market_not_allowed",
            TaskInvalidReason::QtyLot => "qty_lot",
            TaskInvalidReason::Overlap => "overlap",
            TaskInvalidReason::TooMany => "too_many",
            TaskInvalidReason::NoGoal => "no_goal",
            TaskInvalidReason::FundClosed => "fund_closed",
        }
    }

    /// The reason of a text form; `None` for one this version does not know.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

// ========== Daily judgement ==========

/// One daily judgement of an assignment, as the trading view and the manager views carry it.
///
/// ```json
/// { "day": "2026-11-12", "rev": 2, "at_us": 1762905604000000, "basis": "day_open",
///   "status": "in_progress", "late": false, "cost_exact": true,
///   "qty": 12000, "value": "20400000", "avg_cost": "1630.407500",
///   "mark": "1700.00", "mark_kind": "close", "mark_ts_us": 1762844400000000,
///   "goals": { "qty": { "diff": 8000, "met": false }, "avg_cost": { "diff": "19.592500", "met": true } } }
/// ```
///
/// The figures are those at the close of `day − 1` ([`TaskEval::close_day`]); the goals checked
/// are those of revision `rev`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEval {
    /// Evaluation day.
    pub day: TaskDay,
    /// Revision whose goals and deadline were applied.
    pub rev: u32,
    /// When the evaluation ran (UTC unix microseconds).
    pub at_us: i64,
    /// What was measured.
    #[serde(default)]
    pub basis: EvalBasis,
    /// Status after the evaluation.
    pub status: TaskStatus,
    /// The evaluation did not run within a minute of its scheduled time.
    #[serde(default)]
    pub late: bool,
    /// The average cost is that of every opening lot (`false`: some were sold before a late
    /// evaluation, and the cost is that of the opening lots left).
    pub cost_exact: bool,
    /// Quantity.
    pub qty: i64,
    /// Market value; absent for a position without a price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Amount>,
    /// Average cost; absent without a position.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_value_serde")]
    pub avg_cost: Option<Price>,
    /// Price of the market value (the previous close).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_value_serde")]
    pub mark: Option<Price>,
    /// Source of the price.
    #[serde(default)]
    pub mark_kind: MarkKind,
    /// Time of the price's source (UTC unix microseconds; 0 without a price).
    #[serde(default)]
    pub mark_ts_us: i64,
    /// How each goal of revision `rev` stood.
    #[serde(default)]
    pub goals: GoalChecks,
}

impl TaskEval {
    /// The day whose close the figures are: the day before the evaluation day.
    pub fn close_day(&self) -> Option<TaskDay> {
        day_before(self.day)
    }

    /// Whether every goal was met.
    pub fn met(&self) -> bool {
        self.goals.all_met()
    }
}

// ========== Trading view ==========

/// The goals and deadline of the revision before a substantive change, for a client to show
/// what changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrevGoals {
    /// That revision.
    pub rev: u32,
    /// Its goals.
    pub goals: TaskGoals,
    /// Its deadline.
    pub deadline: TaskDay,
}

/// One assignment of an account in the `tasks` field of its `trading` directory entry
/// ([`crate::directory::TradingEntry::tasks`]), and one task of the answer of query kind 11.
///
/// ```json
/// { "task_id": 12, "rev": 3, "rev_us": 1762913100000000, "changed": ["goals", "deadline"], "substantive": true,
///   "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
///   "goals": { "qty": { "cmp": "gte", "value": 20000 }, "avg_cost": { "cmp": "lte", "value": "1650.00" } },
///   "prev": { "rev": 2, "goals": { "qty": { "cmp": "gte", "value": 15000 } }, "deadline": "2026-11-13" },
///   "deadline": "2026-11-15", "last_trading_day": "2026-11-13", "note": "分三天建仓，避开午盘",
///   "status": "in_progress", "status_rev": 3, "judged_from": "2026-11-12",
///   "assigned_us": 1762826520000000, "created_by": "mgr_a001",
///   "last_eval": { … } }
/// ```
///
/// - Carried: every assignment of the account that is not removed and is `in_progress`, and the
///   ones that became final within the configured number of days.
/// - `changed`, `substantive` and `rev_us` describe the task's latest revision; `prev` is present
///   only when that revision was substantive.
/// - Absent optional fields are left out and an account without tasks has no `tasks` field, so
///   the digest of a view without tasks is the digest it had before tasks existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEntry {
    /// Task.
    pub task_id: u64,
    /// Current revision of the task.
    pub rev: u32,
    /// Time of the current revision.
    pub rev_us: i64,
    /// Fields the current revision changed (empty for revision 1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<TaskField>,
    /// The current revision is a substantive change.
    #[serde(default)]
    pub substantive: bool,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Symbol name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    /// Currency of the market values.
    pub ccy: Ccy,
    /// Goals of the current revision.
    pub goals: TaskGoals,
    /// Goals and deadline before the current revision, when it is substantive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<PrevGoals>,
    /// Deadline (inclusive).
    pub deadline: TaskDay,
    /// Last trading day on or before the deadline, when kunlun-system knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_trading_day: Option<TaskDay>,
    /// Note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Status of the account's assignment.
    pub status: TaskStatus,
    /// Revision the status belongs to.
    pub status_rev: u32,
    /// The status revision counts from the close of this day.
    pub judged_from: TaskDay,
    /// When the account was assigned.
    pub assigned_us: i64,
    /// When the assignment became final.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_us: Option<i64>,
    /// Username of the manager who created the task.
    pub created_by: String,
    /// Newest daily judgement of the assignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_eval: Option<TaskEval>,
}

impl TaskEntry {
    /// Whether the status no longer changes under the current revision.
    pub fn is_final(&self) -> bool {
        self.status.is_final()
    }

    /// What decides whether a client hears of a change: task, revision, status and the day of
    /// the newest judgement.
    pub fn fingerprint(&self) -> (u64, u32, TaskStatus, Option<TaskDay>) {
        (
            self.task_id,
            self.rev,
            self.status,
            self.last_eval.as_ref().map(|e| e.day),
        )
    }

    /// How each goal of the current revision stands for `now` (the client's live figures).
    pub fn live_checks(&self, now: &Holding) -> GoalChecks {
        evaluate_goals(&self.goals, now)
    }

    /// Checks the shape of the entry: the content's rules ([`TaskContent::validate`]), the
    /// creator's name, and that `prev` is the earlier revision.
    pub fn validate(&self) -> Result<(), String> {
        self.content().validate()?;
        check::check_text("created_by", &self.created_by, check::MAX_USERNAME_CHARS, false)?;
        if self.rev == 0 || self.status_rev == 0 || self.status_rev > self.rev {
            return Err(format!(
                "task {}: revision {} and status revision {} do not fit",
                self.task_id, self.rev, self.status_rev
            ));
        }
        if let Some(p) = &self.prev {
            if p.rev >= self.rev {
                return Err(format!(
                    "task {}: previous revision {} is not before {}",
                    self.task_id, p.rev, self.rev
                ));
            }
        }
        Ok(())
    }

    /// The content of the current revision.
    pub fn content(&self) -> TaskContent {
        TaskContent {
            market: self.market,
            symbol: self.symbol.clone(),
            symbol_name: self.symbol_name.clone(),
            ccy: self.ccy,
            goals: self.goals.clone(),
            deadline: self.deadline,
            note: self.note.clone(),
        }
    }
}

/// The tasks whose [`TaskEntry::fingerprint`] differs between two lists of one account (added,
/// changed or gone), ascending.
pub fn changed_task_ids(before: &[TaskEntry], after: &[TaskEntry]) -> Vec<u64> {
    use std::collections::{BTreeMap, BTreeSet};
    let prints = |list: &[TaskEntry]| {
        list.iter()
            .map(|e| (e.task_id, e.fingerprint()))
            .collect::<BTreeMap<_, _>>()
    };
    let (a, b) = (prints(before), prints(after));
    let ids: BTreeSet<u64> = a.keys().chain(b.keys()).copied().collect();
    ids.into_iter().filter(|id| a.get(id) != b.get(id)).collect()
}

/// The accounts of `list` that are not distinct, in order of their second appearance.
pub fn repeated_accounts(list: &[FullAccount]) -> Vec<FullAccount> {
    list.iter()
        .enumerate()
        .filter(|(i, a)| list[..*i].contains(a))
        .map(|(_, a)| *a)
        .collect()
}

/// Serde of a [`Price`] field as a decimal string (`"1650.00"`), keeping its scale.
pub mod price_text {
    pub use super::value_serde::{deserialize, serialize};
}

/// Serde of an optional [`Price`] field as a decimal string or `null`.
pub mod opt_price_text {
    pub use super::opt_value_serde::{deserialize, serialize};
}

#[cfg(test)]
mod tests;
