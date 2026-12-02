//! Evaluation of tasks: the figures a goal is measured on, the daily judgement of an assignment,
//! the state machine of an assignment, and the planning of a revision. Pure functions, shared by
//! kunlun-system (which records the judgements), the client SDK and the trading app (which show
//! live differences with the same rules).
//!
//! # Figures
//!
//! | Goal | Daily judgement ([`DayOpen`]) | Live ([`Holding::live`]) |
//! |---|---|---|
//! | quantity `Q` | `q_open` | the quantity now |
//! | market value `V` | `q_open × prev_close` | the quantity now × the latest price |
//! | average cost `K` | `carry_cost ÷ carry_qty`, truncated toward zero to the price scale + 4 | the position's average cost |
//!
//! A flat position has a market value of 0 and no average cost; a position without a price has
//! no market value. A goal without a current value is not met and has no difference.
//!
//! # Judgement
//!
//! An assignment is judged on evaluation day `E` when it is not removed, is `in_progress`, was
//! not judged on `E` yet, and `E > judged_from` ([`AssignmentState::is_due`]). Every goal met:
//! `achieved`; otherwise `missed` once `E` is after the deadline; otherwise it stays
//! `in_progress`. Both `achieved` and `missed` are final under the revision.
//!
//! # Revisions
//!
//! A write that changes nothing makes no revision. A substantive change sets every assignment
//! still on the task back to `in_progress` under the new revision, judged from the day of the
//! change (the final ones are listed as reopened); its deadline must not be before that day.
//! An added account starts `in_progress` under the new revision, and an account removed and
//! added again starts over in the same row. A reopened or added account must not have another
//! assignment of the same market and symbol that is not final; when the market or the symbol
//! changes, every account staying on the task is checked.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    is_substantive, opt_value_serde, EvalBasis, GoalChecks, TaskContent, TaskDay, TaskEval, TaskField, TaskGoals,
    TaskInvalidReason, TaskState, TaskStatus, COST_EXTRA_SCALE,
};
use crate::account_id::FullAccount;
use crate::manager::{ManagerError, ManagerErrorCode};
use crate::market::{Market, MarketParams, Price};
use crate::position::{Amount, MarkKind};

/// Decimal places of an average cost of `symbol`: its price scale plus [`COST_EXTRA_SCALE`].
pub fn cost_scale(market: Market, symbol: &str) -> u8 {
    MarketParams::default_for(market)
        .price_scale_for(symbol)
        .saturating_add(COST_EXTRA_SCALE)
}

/// Market value of `qty` at `price`: 0 when flat (no price needed); `None` for a position
/// without a price or on overflow.
pub fn market_value(qty: i64, price: Option<Price>) -> Option<Amount> {
    if qty == 0 {
        return Some(Amount::ZERO);
    }
    price.and_then(|p| Amount::per_unit(&p).checked_mul_qty(qty))
}

/// The three figures goals are measured on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holding {
    /// Signed quantity.
    pub qty: i64,
    /// Market value; `None` for a position without a price.
    pub value: Option<Amount>,
    /// Average cost; `None` without a position.
    pub avg_cost: Option<Price>,
}

impl Holding {
    /// No position: quantity 0, market value 0, no average cost.
    pub const FLAT: Holding = Holding {
        qty: 0,
        value: Some(Amount::ZERO),
        avg_cost: None,
    };

    /// Live figures: the quantity now, valued at `mark` (the latest price), with the position's
    /// average cost (ignored when flat).
    pub fn live(qty: i64, mark: Option<Price>, avg_cost: Option<Price>) -> Self {
        Self {
            qty,
            value: market_value(qty, mark),
            avg_cost: if qty == 0 { None } else { avg_cost },
        }
    }
}

/// The position at the start of an evaluation day, as kunlun-position's symbol row of the cash
/// trade class gives it: the quantity, the price and the opening lots the day started with.
///
/// JSON: `{"q_open":20000,"prev_close":"1710.00","carry_qty":20000,"carry_cost":"33088270"}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayOpen {
    /// Quantity at the start of the day.
    pub q_open: i64,
    /// Close of the previous day; `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_value_serde")]
    pub prev_close: Option<Price>,
    /// Quantity of the opening lots still open.
    pub carry_qty: i64,
    /// Cost of the opening lots still open, opening fees included.
    pub carry_cost: Amount,
}

impl DayOpen {
    /// The figures of the day's start, the average cost at `cost_scale` decimal places
    /// ([`cost_scale`]).
    pub fn holding(&self, cost_scale: u8) -> Holding {
        let avg_cost = if self.q_open == 0 || self.carry_qty == 0 {
            None
        } else {
            self.carry_cost.per_qty_trunc(self.carry_qty, cost_scale)
        };
        Holding {
            qty: self.q_open,
            value: market_value(self.q_open, self.prev_close),
            avg_cost,
        }
    }

    /// Whether the opening lots are all still open, so the average cost is that of the day's
    /// start (`false` once some were sold before the evaluation ran).
    pub fn cost_exact(&self) -> bool {
        self.carry_qty == self.q_open
    }
}

/// How each goal stands for `now`.
pub fn evaluate_goals(goals: &TaskGoals, now: &Holding) -> GoalChecks {
    GoalChecks {
        qty: goals.qty.map(|g| g.check(Some(&now.qty))),
        value: goals.value.map(|g| g.check(now.value.as_ref())),
        avg_cost: goals.avg_cost.map(|g| g.check(now.avg_cost.as_ref())),
    }
}

// ========== Assignment ==========

/// The state of one assignment (task × account) the judgement and the revisions work on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignmentState {
    /// Status.
    pub status: TaskStatus,
    /// Removed from the task: not judged, not shown, not counted.
    #[serde(default)]
    pub removed: bool,
    /// Revision that assigned the account.
    pub assigned_rev: u32,
    /// Revision the status belongs to.
    pub status_rev: u32,
    /// Revision that removed the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_rev: Option<u32>,
    /// Only evaluation days after this one judge the assignment.
    pub judged_from: TaskDay,
    /// Day of the newest judgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_eval_day: Option<TaskDay>,
}

impl AssignmentState {
    /// An account assigned by revision `rev` on `today`.
    pub const fn new(rev: u32, today: TaskDay) -> Self {
        Self {
            status: TaskStatus::InProgress,
            removed: false,
            assigned_rev: rev,
            status_rev: rev,
            removed_rev: None,
            judged_from: today,
            last_eval_day: None,
        }
    }

    /// Whether the assignment is still on the task and `in_progress`.
    pub fn is_open(&self) -> bool {
        !self.removed && self.status == TaskStatus::InProgress
    }

    /// Whether evaluation day `day` judges the assignment: still on the task, `in_progress`,
    /// not judged on `day` yet, and `day` after `judged_from`.
    pub fn is_due(&self, day: TaskDay) -> bool {
        self.is_open() && self.last_eval_day.is_none_or(|d| d < day) && day > self.judged_from
    }

    /// A substantive change by revision `rev` on `today`: back to `in_progress`, judged from
    /// `today` under `rev`. Returns whether the assignment was final (it is reopened).
    pub fn reopen(&mut self, rev: u32, today: TaskDay) -> bool {
        let was_final = self.status.is_final();
        self.status = TaskStatus::InProgress;
        self.status_rev = rev;
        self.judged_from = today;
        was_final
    }

    /// Removed by revision `rev`.
    pub fn remove(&mut self, rev: u32) {
        self.removed = true;
        self.removed_rev = Some(rev);
    }

    /// Added again by revision `rev` on `today` after a removal: the row starts over.
    pub fn readd(&mut self, rev: u32, today: TaskDay) {
        *self = Self::new(rev, today);
    }

    /// Takes a judgement; `false` (nothing changes) when it is not due or was made under
    /// another revision than the current status revision (the task changed in between).
    pub fn apply(&mut self, j: &Judgement) -> bool {
        if j.rev != self.status_rev || !self.is_due(j.day) {
            return false;
        }
        self.status = j.status_after;
        self.last_eval_day = Some(j.day);
        true
    }
}

/// One daily judgement of an assignment: what [`evaluate`] decided, with the revision, goals and
/// deadline it applied, so the record stands on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judgement {
    /// Evaluation day.
    pub day: TaskDay,
    /// Revision applied (the assignment's status revision).
    pub rev: u32,
    /// Goals of that revision.
    pub goals: TaskGoals,
    /// Deadline of that revision.
    pub deadline: TaskDay,
    /// Status before.
    pub status_before: TaskStatus,
    /// Status after.
    pub status_after: TaskStatus,
    /// Figures measured.
    pub holding: Holding,
    /// How each goal stood.
    pub checks: GoalChecks,
}

impl Judgement {
    /// Whether the judgement is final (`achieved` or `missed`).
    pub fn is_final(&self) -> bool {
        self.status_after.is_final()
    }

    /// The day whose close was judged: the day before the evaluation day.
    pub fn close_day(&self) -> Option<TaskDay> {
        super::day_before(self.day)
    }

    /// The judgement as a [`TaskEval`] (a `day_open` evaluation run at `at_us`).
    pub fn to_eval(
        &self,
        at_us: i64,
        late: bool,
        cost_exact: bool,
        mark: Option<Price>,
        mark_kind: MarkKind,
        mark_ts_us: i64,
    ) -> TaskEval {
        TaskEval {
            day: self.day,
            rev: self.rev,
            at_us,
            basis: EvalBasis::DayOpen,
            status: self.status_after,
            late,
            cost_exact,
            qty: self.holding.qty,
            value: self.holding.value,
            avg_cost: self.holding.avg_cost,
            mark,
            mark_kind,
            mark_ts_us,
            goals: self.checks.clone(),
        }
    }
}

/// Judges an assignment on evaluation day `day` with the goals and the deadline of its status
/// revision and the figures `now`; `None` when the day does not judge it
/// ([`AssignmentState::is_due`]).
pub fn evaluate(
    state: &AssignmentState,
    day: TaskDay,
    goals: &TaskGoals,
    deadline: TaskDay,
    now: &Holding,
) -> Option<Judgement> {
    if !state.is_due(day) {
        return None;
    }
    let checks = evaluate_goals(goals, now);
    let status_after = if checks.all_met() {
        TaskStatus::Achieved
    } else if day > deadline {
        TaskStatus::Missed
    } else {
        TaskStatus::InProgress
    };
    Some(Judgement {
        day,
        rev: state.status_rev,
        goals: goals.clone(),
        deadline,
        status_before: state.status,
        status_after,
        holding: *now,
        checks,
    })
}

/// Progress of a task: its assignments still on it, by status.
///
/// JSON: `{"in_progress":1,"achieved":1,"missed":0}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCounts {
    /// `in_progress`.
    #[serde(default)]
    pub in_progress: u32,
    /// `achieved`.
    #[serde(default)]
    pub achieved: u32,
    /// `missed`.
    #[serde(default)]
    pub missed: u32,
}

impl TaskCounts {
    /// Counts of the assignments of `states` that are not removed.
    pub fn of<'a>(states: impl IntoIterator<Item = &'a AssignmentState>) -> Self {
        let mut c = Self::default();
        for s in states.into_iter().filter(|s| !s.removed) {
            c.add(s.status);
        }
        c
    }

    /// Counts one more assignment of `status`.
    pub fn add(&mut self, status: TaskStatus) {
        match status {
            TaskStatus::InProgress => self.in_progress += 1,
            TaskStatus::Achieved => self.achieved += 1,
            TaskStatus::Missed => self.missed += 1,
        }
    }

    /// Assignments counted.
    pub fn total(&self) -> u32 {
        self.in_progress + self.achieved + self.missed
    }
}

/// State of a task that is not removed: `open` while an assignment is `in_progress`, otherwise
/// `closed` (also when no assignment is left).
pub fn task_state<'a>(states: impl IntoIterator<Item = &'a AssignmentState>) -> TaskState {
    if states.into_iter().any(AssignmentState::is_open) {
        TaskState::Open
    } else {
        TaskState::Closed
    }
}

// ========== Refusals ==========

/// Why a task write is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskRefusal {
    /// The task was removed (E5104 `task_removed`).
    Removed,
    /// The request does not fit the state (E4106 `task_invalid`).
    Invalid {
        /// Reason.
        reason: TaskInvalidReason,
        /// Accounts concerned.
        accounts: Vec<FullAccount>,
        /// Other tasks concerned (`overlap`).
        tasks: Vec<u64>,
        /// Description.
        detail: String,
    },
}

impl TaskRefusal {
    /// An E4106 without accounts.
    pub fn invalid(reason: TaskInvalidReason, detail: impl Into<String>) -> Self {
        TaskRefusal::Invalid {
            reason,
            accounts: Vec::new(),
            tasks: Vec::new(),
            detail: detail.into(),
        }
    }

    /// The manager error code.
    pub fn code(&self) -> ManagerErrorCode {
        match self {
            TaskRefusal::Removed => ManagerErrorCode::TaskRemoved,
            TaskRefusal::Invalid { .. } => ManagerErrorCode::TaskInvalid,
        }
    }

    /// The `reason` of an E4106.
    pub fn reason(&self) -> Option<TaskInvalidReason> {
        match self {
            TaskRefusal::Removed => None,
            TaskRefusal::Invalid { reason, .. } => Some(*reason),
        }
    }

    /// The error JSON: E5104, or E4106 with its `reason`; the accounts and tasks concerned end
    /// the message (`…; accounts A0010000001,A0010000002; tasks 12`).
    pub fn to_error(&self) -> ManagerError {
        match self {
            TaskRefusal::Removed => ManagerError::new(
                ManagerErrorCode::TaskRemoved,
                "the task was removed and takes no further changes",
            ),
            TaskRefusal::Invalid {
                reason,
                accounts,
                tasks,
                detail,
            } => {
                let mut message = detail.clone();
                if !accounts.is_empty() {
                    let list: Vec<String> = accounts.iter().map(ToString::to_string).collect();
                    message.push_str(&format!("; accounts {}", list.join(",")));
                }
                if !tasks.is_empty() {
                    let list: Vec<String> = tasks.iter().map(ToString::to_string).collect();
                    message.push_str(&format!("; tasks {}", list.join(",")));
                }
                ManagerError::new(ManagerErrorCode::TaskInvalid, message).with_reason(reason.as_str())
            }
        }
    }
}

/// Checks a deadline against `today` (E4106 `deadline_past` when it is earlier).
pub fn check_deadline(deadline: TaskDay, today: TaskDay) -> Result<(), TaskRefusal> {
    if deadline < today {
        return Err(TaskRefusal::invalid(
            TaskInvalidReason::DeadlinePast,
            format!("deadline {deadline} is before today {today}"),
        ));
    }
    Ok(())
}

/// Checks that none of `accounts` has another assignment of the task's market and symbol that is
/// not final; `open_elsewhere` names such another task of an account (never the task itself).
pub fn check_overlap<'a>(
    accounts: impl IntoIterator<Item = &'a FullAccount>,
    open_elsewhere: impl Fn(&FullAccount) -> Option<u64>,
) -> Result<(), TaskRefusal> {
    let (mut found, mut tasks) = (Vec::new(), Vec::new());
    for a in accounts {
        if let Some(t) = open_elsewhere(a) {
            found.push(*a);
            if !tasks.contains(&t) {
                tasks.push(t);
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    tasks.sort_unstable();
    Err(TaskRefusal::Invalid {
        reason: TaskInvalidReason::Overlap,
        accounts: found,
        tasks,
        detail: "an account already has an unfinished task of the same symbol".into(),
    })
}

// ========== Revisions ==========

/// Accounts a write adds to and removes from a task.
#[derive(Debug, Clone, Copy, Default)]
pub struct AccountEdits<'a> {
    /// Accounts to add.
    pub add: &'a [FullAccount],
    /// Accounts to remove.
    pub remove: &'a [FullAccount],
}

/// What one revision changes ([`plan_revision`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionPlan {
    /// Fields changed, in [`TaskField::ALL`] order.
    pub changed: Vec<TaskField>,
    /// The change is substantive.
    pub substantive: bool,
    /// Accounts added (new, or removed earlier and added again), ascending.
    pub added: Vec<FullAccount>,
    /// Accounts removed, ascending.
    pub removed: Vec<FullAccount>,
    /// Accounts set back from a final status to `in_progress`, ascending.
    pub reopened: Vec<FullAccount>,
    /// Accounts on the task after the revision, ascending.
    pub accounts: Vec<FullAccount>,
}

impl RevisionPlan {
    /// Applies the plan as revision `rev` on `today` to the assignments of the task.
    pub fn apply(&self, rev: u32, today: TaskDay, states: &mut BTreeMap<FullAccount, AssignmentState>) {
        for a in &self.removed {
            if let Some(s) = states.get_mut(a) {
                s.remove(rev);
            }
        }
        if self.substantive {
            for (a, s) in states.iter_mut() {
                if !s.removed && !self.added.contains(a) {
                    s.reopen(rev, today);
                }
            }
        }
        for a in &self.added {
            match states.get_mut(a) {
                Some(s) => s.readd(rev, today),
                None => {
                    states.insert(*a, AssignmentState::new(rev, today));
                }
            }
        }
    }
}

/// Plans a write of a task in `state` that changes the content from `before` to `after` and
/// edits its accounts, made on `today`; `states` are the task's assignments (removed ones
/// included) and `open_elsewhere` names another task that holds an assignment of an account in
/// `after`'s market and symbol that is not final.
///
/// - `Ok(None)`: nothing changes (no revision). Adding an account already on the task or
///   removing one that is not changes nothing.
/// - [`TaskRefusal::Removed`]: the task was removed.
/// - E4106 `deadline_past`: a substantive change to a deadline before `today`.
/// - E4106 `overlap`: a reopened or added account (every account staying when the market or the
///   symbol changes) has another unfinished assignment of the symbol.
pub fn plan_revision(
    state: TaskState,
    before: &TaskContent,
    after: &TaskContent,
    states: &BTreeMap<FullAccount, AssignmentState>,
    edits: AccountEdits<'_>,
    today: TaskDay,
    open_elsewhere: impl Fn(&FullAccount) -> Option<u64>,
) -> Result<Option<RevisionPlan>, TaskRefusal> {
    if state == TaskState::Removed {
        return Err(TaskRefusal::Removed);
    }
    let on_task = |a: &FullAccount| states.get(a).is_some_and(|s| !s.removed);
    let mut removed: Vec<FullAccount> = edits.remove.iter().copied().filter(|a| on_task(a)).collect();
    removed.sort();
    removed.dedup();
    let mut added: Vec<FullAccount> = edits
        .add
        .iter()
        .copied()
        .filter(|a| !on_task(a) && !removed.contains(a))
        .collect();
    added.sort();
    added.dedup();
    let mut changed = before.changed_fields(after);
    if !added.is_empty() || !removed.is_empty() {
        changed.push(TaskField::Accounts);
    }
    if changed.is_empty() {
        return Ok(None);
    }
    let substantive = is_substantive(&changed);
    if substantive {
        check_deadline(after.deadline, today)?;
    }
    let staying: Vec<FullAccount> = states
        .iter()
        .filter(|(a, s)| !s.removed && !removed.contains(a))
        .map(|(a, _)| *a)
        .collect();
    let reopened: Vec<FullAccount> = if substantive {
        staying
            .iter()
            .copied()
            .filter(|a| states[a].status.is_final())
            .collect()
    } else {
        Vec::new()
    };
    let moved = before.market != after.market || before.symbol != after.symbol;
    let checked = if moved { &staying } else { &reopened };
    check_overlap(added.iter().chain(checked.iter()), open_elsewhere)?;
    let mut accounts: Vec<FullAccount> = staying.iter().chain(added.iter()).copied().collect();
    accounts.sort();
    Ok(Some(RevisionPlan {
        changed,
        substantive,
        added,
        removed,
        reopened,
        accounts,
    }))
}

/// Removes a whole task as revision `rev`: every assignment still on it is removed; returns them,
/// ascending. [`TaskRefusal::Removed`] when the task was removed already.
pub fn remove_task(
    state: TaskState,
    rev: u32,
    states: &mut BTreeMap<FullAccount, AssignmentState>,
) -> Result<Vec<FullAccount>, TaskRefusal> {
    if state == TaskState::Removed {
        return Err(TaskRefusal::Removed);
    }
    let mut out = Vec::new();
    for (a, s) in states.iter_mut().filter(|(_, s)| !s.removed) {
        s.remove(rev);
        out.push(*a);
    }
    Ok(out)
}
