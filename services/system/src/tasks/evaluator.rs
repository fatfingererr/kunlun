//! The daily evaluation of the assignments.
//!
//! ```text
//! every day at [tasks] evaluate_at ([directory] timezone), evaluation day E = the clock's date
//!   1. due assignments: on a task that is not removed, in_progress, not judged on E,
//!      E > judged_from (AssignmentState::is_due)
//!   2. grouped by (fund, market, symbol); one K27 pnl level=symbol query per group, at most
//!      MAX_QUERIES at once, each within [position_query] timeout_ms; the cash-class row of an
//!      account (none = flat) gives its day-open figures (DayOpen)
//!   3. evaluate() with the goals and deadline of the assignment's status revision
//!   4. K28 per group (WRITE_ROWS assignments per write set): task_eval rows, the task_account
//!      rows, the task row of a task whose assignments are now all final (closed), an audit row;
//!      an assignment whose status revision changed since the read is skipped
//!   5. one task.changed (cause evaluated) per fund written, then a `task` publication
//!   6. failed groups (no answer, timeout, write refused) are tried again every retry_ms until
//!      they succeed or the day ends; a group not done by then is given up
//! ```
//!
//! A run made more than [`ON_TIME_US`] after its slot marks its rows `late`. Every judgement is
//! guarded by the state the store confirmed (`last_eval_day`), so a run repeated after a restart
//! or by hand judges only what the day has not judged yet. A day kunlun-system was down for is
//! not judged afterwards: the day-open figures have moved on to the next day.
//!
//! The pure parts ([`due_groups`], [`judge`], [`eval_prepare`], [`Runs`]) take the state, a
//! [`SymbolSource`] and the clock's time as arguments, so tests drive them without kunlun-position
//! or a wall clock.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveTime;
use chrono_tz::Tz;
use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{TaskBaseline, TaskEvalFigures, TaskEvalRow, TaskLive};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::admin::{PnlQuery, PnlRow, PositionFilter};
use kunlun_common::position::{Amount, FundScope, MarkKind, PnlLevel, PositionAdminQuery};
use kunlun_common::system_store::TableRows;
use kunlun_common::task::{
    cost_scale, day_before, evaluate, evaluate_goals, task_state, AssignmentState, DayOpen, EvalBasis, Holding,
    Judgement, TaskDay, TaskGoals, TaskState,
};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use super::book::{eval_row, TaskAssignment, TaskWrite, T_TASK_EVAL};
use super::clock::{day_of, instant_of};
use crate::position_link::{PositionError, PositionLink};
use crate::store::{Audit, Change, PrepareFn, Prepared, State};

/// A run this long after its slot (or later) is `late`.
pub const ON_TIME_US: i64 = 60_000_000;
/// Most K27 queries of one run at once.
pub const MAX_QUERIES: usize = 16;
/// Most assignments judged in one write set.
pub const WRITE_ROWS: usize = 200;
/// Operation name of the evaluation writes (audit rows).
pub const OP_EVALUATE: &str = "task.evaluate";

// ========== K27 ==========

/// The cash-class symbol row of one account, as the evaluation and the live views read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolRow {
    /// Quantity now.
    pub qty: i64,
    /// Quantity at the start of the position service's day.
    pub q_open: i64,
    /// Close of the previous day.
    pub prev_close: Option<Price>,
    /// Quantity of the opening lots still open.
    pub carry_qty: i64,
    /// Cost of the opening lots still open.
    pub carry_cost: Amount,
    /// Average cost now.
    pub avg_cost: Option<Price>,
    /// Price now.
    pub mark: Option<Price>,
    /// Source of the price now.
    pub mark_kind: MarkKind,
    /// Time of the price's source.
    pub mark_ts_us: i64,
    /// Trading day of the row.
    pub trading_day: Option<u32>,
    /// FIFO revision of the row's day.
    pub fifo_rev: Option<u32>,
}

impl SymbolRow {
    /// The figures of the day's start.
    pub fn day_open(&self) -> DayOpen {
        DayOpen {
            q_open: self.q_open,
            prev_close: self.prev_close,
            carry_qty: self.carry_qty,
            carry_cost: self.carry_cost,
        }
    }

    /// The live figures.
    pub fn holding(&self) -> Holding {
        Holding::live(self.qty, self.mark, self.avg_cost)
    }

    /// The row of a K27 symbol row; `None` for a row of another trade class or without an
    /// account.
    pub fn of(r: &PnlRow) -> Option<(FullAccount, Self)> {
        let account = r.full_account?;
        let x = &r.extra;
        if x.get("trade_class").and_then(Value::as_u64).unwrap_or(0) != 0 {
            return None;
        }
        let int = |k: &str| x.get(k).and_then(Value::as_i64).unwrap_or(0);
        let price = |k: &str| x.get(k).and_then(Value::as_str).and_then(|s| s.parse::<Price>().ok());
        let carry_cost = x
            .get("carry_cost")
            .cloned()
            .and_then(|v| serde_json::from_value::<Amount>(v).ok())
            .unwrap_or(Amount::ZERO);
        Some((
            account,
            Self {
                qty: int("qty"),
                q_open: int("q_open"),
                prev_close: price("prev_close"),
                carry_qty: int("carry_qty"),
                carry_cost,
                avg_cost: price("avg_cost"),
                mark: price("mark"),
                mark_kind: x
                    .get("mark_kind")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default(),
                mark_ts_us: int("mark_ts_us"),
                trading_day: r.trading_day,
                fifo_rev: x
                    .get("fifo_rev")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok()),
            },
        ))
    }
}

/// What one K27 read of a (fund, market, symbol) gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolRead {
    /// Engine time of the read.
    pub as_of_us: i64,
    /// The accounts' cash-class rows (an account without a row is flat).
    pub rows: BTreeMap<FullAccount, SymbolRow>,
}

impl SymbolRead {
    /// The row of `account` (flat when it has none).
    pub fn row(&self, account: &FullAccount) -> SymbolRow {
        self.rows.get(account).cloned().unwrap_or_default()
    }

    /// The baseline of `account`.
    pub fn baseline(&self, account: &FullAccount) -> TaskBaseline {
        let r = self.row(account);
        let h = r.holding();
        TaskBaseline {
            at_us: self.as_of_us,
            qty: r.qty,
            value: h.value,
            avg_cost: h.avg_cost,
            mark: r.mark,
        }
    }

    /// The live figures of `account` against `goals`.
    pub fn live(&self, account: &FullAccount, goals: &TaskGoals) -> TaskLive {
        let r = self.row(account);
        let h = r.holding();
        TaskLive {
            as_of_us: self.as_of_us,
            qty: r.qty,
            value: h.value,
            avg_cost: h.avg_cost,
            mark: r.mark,
            mark_kind: r.mark_kind,
            mark_ts_us: r.mark_ts_us,
            goals: evaluate_goals(goals, &h),
        }
    }
}

/// Reads the symbol rows of `fund`'s accounts in `market` / `symbol` from kunlun-position.
pub async fn read_symbol(
    link: &PositionLink,
    fund: &str,
    market: Market,
    symbol: &str,
) -> Result<SymbolRead, PositionError> {
    let q = PositionAdminQuery::Pnl(PnlQuery {
        request_id: link.query_id(),
        level: PnlLevel::Symbol,
        funds: FundScope::Only(vec![fund.to_string()]),
        filter: PositionFilter {
            account: None,
            symbol: Some(symbol.to_string()),
            market: Some(market),
            ccy: None,
            active_only: false,
        },
    });
    let answer = link.ask(&q).await?;
    let rows = answer
        .rows
        .iter()
        .filter(|r| r.market == market && r.extra.get("symbol").and_then(Value::as_str) == Some(symbol))
        .filter_map(SymbolRow::of)
        .collect();
    Ok(SymbolRead {
        as_of_us: answer.as_of_us,
        rows,
    })
}

/// Where the evaluation reads the symbol rows.
pub trait SymbolSource: Send + Sync {
    /// The rows of `fund`'s accounts in `market` / `symbol`.
    fn read<'a>(
        &'a self,
        fund: &'a str,
        market: Market,
        symbol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SymbolRead, String>> + Send + 'a>>;
}

impl SymbolSource for PositionLink {
    fn read<'a>(
        &'a self,
        fund: &'a str,
        market: Market,
        symbol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SymbolRead, String>> + Send + 'a>> {
        Box::pin(async move { read_symbol(self, fund, market, symbol).await.map_err(|e| e.to_string()) })
    }
}

// ========== Due assignments ==========

/// A group of one run: one K27 read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct GroupKey {
    /// Fund.
    pub fund: String,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
}

impl fmt::Display for GroupKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.fund, self.market.as_str(), self.symbol)
    }
}

/// One assignment due on a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    /// Task.
    pub task_id: u64,
    /// Account.
    pub account: FullAccount,
    /// Its state when selected.
    pub state: AssignmentState,
    /// Goals of its status revision (a revision after it changed no goal, deadline, market or
    /// symbol, so they are the task's current ones).
    pub goals: TaskGoals,
    /// Deadline of its status revision.
    pub deadline: TaskDay,
}

/// The assignments due on `day`, by group (only the groups of `only` when given).
pub fn due_groups(state: &State, day: TaskDay, only: Option<&BTreeSet<GroupKey>>) -> BTreeMap<GroupKey, Vec<Due>> {
    let mut out: BTreeMap<GroupKey, Vec<Due>> = BTreeMap::new();
    for t in state.tasks().iter().filter(|t| t.head.state != TaskState::Removed) {
        let c = &t.head.content;
        let key = GroupKey {
            fund: t.head.fund_code.clone(),
            market: c.market,
            symbol: c.symbol.clone(),
        };
        if only.is_some_and(|o| !o.contains(&key)) {
            continue;
        }
        for a in t.assignments.values().filter(|a| a.state.is_due(day)) {
            out.entry(key.clone()).or_default().push(Due {
                task_id: t.head.task_id,
                account: a.full_account,
                state: a.state,
                goals: c.goals.clone(),
                deadline: c.deadline,
            });
        }
    }
    out
}

/// One judgement with what it was made on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judged {
    /// Task.
    pub task_id: u64,
    /// Account.
    pub account: FullAccount,
    /// The judgement.
    pub judgement: Judgement,
    /// The account's row (flat when it had none).
    pub row: SymbolRow,
    /// Engine time of the read.
    pub as_of_us: i64,
}

/// The judgements of a group's assignments on `day` from `read`.
pub fn judge(group: &GroupKey, due: &[Due], read: &SymbolRead, day: TaskDay) -> Vec<Judged> {
    let scale = cost_scale(group.market, &group.symbol);
    due.iter()
        .filter_map(|d| {
            let row = read.row(&d.account);
            let holding = row.day_open().holding(scale);
            evaluate(&d.state, day, &d.goals, d.deadline, &holding).map(|judgement| Judged {
                task_id: d.task_id,
                account: d.account,
                judgement,
                row,
                as_of_us: read.as_of_us,
            })
        })
        .collect()
}

/// What reading the groups gave: the judgements of the groups read, the errors of the others.
#[derive(Debug, Default)]
pub struct GroupReads {
    /// Judgements by group.
    pub judged: BTreeMap<GroupKey, Vec<Judged>>,
    /// Groups not read, with why.
    pub failed: BTreeMap<GroupKey, String>,
}

/// Reads every group from `source` (at most `max` at once, each within `timeout`) and judges it.
pub async fn read_groups(
    source: Arc<dyn SymbolSource>,
    groups: BTreeMap<GroupKey, Vec<Due>>,
    day: TaskDay,
    timeout: Duration,
    max: usize,
) -> GroupReads {
    let limit = Arc::new(Semaphore::new(max.max(1)));
    let mut set = tokio::task::JoinSet::new();
    for (key, due) in groups {
        let (source, limit) = (source.clone(), limit.clone());
        set.spawn(async move {
            let _permit = limit.acquire_owned().await;
            let read = match tokio::time::timeout(timeout, source.read(&key.fund, key.market, &key.symbol)).await {
                Ok(r) => r,
                Err(_) => Err(format!("no answer within {} ms", timeout.as_millis())),
            };
            let out = read.map(|r| judge(&key, &due, &r, day));
            (key, out)
        });
    }
    let mut out = GroupReads::default();
    while let Some(done) = set.join_next().await {
        match done {
            Ok((key, Ok(j))) => {
                out.judged.insert(key, j);
            }
            Ok((key, Err(e))) => {
                out.failed.insert(key, e);
            }
            Err(e) => tracing::error!("system.tasks: eval.group.panicked err=\"{e}\""),
        }
    }
    out
}

// ========== Writing ==========

/// The write of judgements of one fund made on `day` by run `run_id`: one `task_eval` row and the
/// `task_account` row per assignment still due under the same status revision (others are
/// skipped), the `task` row of a task whose assignments became all final, an audit row; nothing
/// when no judgement is left.
pub fn eval_prepare(fund: String, day: TaskDay, run_id: String, late: bool, judged: Vec<Judged>) -> PrepareFn {
    Box::new(move |state, w| {
        let now = w.now_us;
        let mut rows = Vec::new();
        let mut skipped = 0usize;
        let mut touched: BTreeMap<u64, Vec<TaskAssignment>> = BTreeMap::new();
        for j in &judged {
            let Some(t) = state
                .tasks()
                .get(j.task_id)
                .filter(|t| t.head.state != TaskState::Removed)
            else {
                skipped += 1;
                continue;
            };
            let Some(a) = t.assignments.get(&j.account) else {
                skipped += 1;
                continue;
            };
            let mut st = a.state;
            if !st.apply(&j.judgement) {
                skipped += 1;
                continue;
            }
            let jg = &j.judgement;
            let open = j.row.day_open();
            let (mark_kind, mark_ts_us) = match open.prev_close {
                Some(_) => (
                    MarkKind::PrevClose,
                    if matches!(j.row.mark_kind, MarkKind::Close | MarkKind::PrevClose) {
                        j.row.mark_ts_us
                    } else {
                        0
                    },
                ),
                None => (MarkKind::None, 0),
            };
            let eval = jg.to_eval(now, late, open.cost_exact(), open.prev_close, mark_kind, mark_ts_us);
            rows.push(eval_row(&TaskEvalRow {
                task_id: t.head.task_id,
                full_account: j.account,
                eval_day: day,
                fund_code: t.head.fund_code.clone(),
                rev: jg.rev,
                goals: jg.goals.clone(),
                deadline: jg.deadline,
                status_before: jg.status_before,
                status_after: jg.status_after,
                basis: EvalBasis::DayOpen,
                close_day: day_before(day).unwrap_or(day),
                cost_exact: open.cost_exact(),
                late,
                figures: TaskEvalFigures {
                    day_open: open,
                    mark_kind: j.row.mark_kind,
                    mark_ts_us: j.row.mark_ts_us,
                    trading_day: j.row.trading_day,
                    fifo_rev: j.row.fifo_rev,
                    as_of_us: j.as_of_us,
                    qty: jg.holding.qty,
                    value: jg.holding.value,
                    avg_cost: jg.holding.avg_cost,
                    goals: jg.checks.clone(),
                },
                run_id: run_id.clone(),
                created_us: now,
                pending_replay: false,
            }));
            touched.entry(t.head.task_id).or_default().push(TaskAssignment {
                state: st,
                last_eval: Some(eval),
                ended_us: if jg.is_final() { Some(now) } else { a.ended_us },
                ..a.clone()
            });
        }
        if rows.is_empty() {
            return Ok(Prepared::unchanged(json!({ "rows": 0, "skipped": skipped })));
        }
        let mut changes = Vec::with_capacity(touched.len());
        let mut closed = Vec::new();
        for (id, assignments) in touched {
            let Some(t) = state.tasks().get(id) else { continue };
            let mut states = t.states();
            for a in &assignments {
                states.insert(a.full_account, a.state);
            }
            let mut head = t.head.clone();
            let close = head.state == TaskState::Open && task_state(states.values()) == TaskState::Closed;
            if close {
                head.state = TaskState::Closed;
                head.closed_us = Some(now);
                head.updated_us = now;
                closed.push(id);
            }
            changes.push(Change::Task(Box::new(TaskWrite {
                head,
                head_changed: close,
                assignments,
                meta: None,
            })));
        }
        let n = rows.len();
        let summary =
            json!({ "day": day, "run_id": run_id, "rows": n, "skipped": skipped, "late": late, "closed": closed });
        let audit = Audit::new(OP_EVALUATE, format!("task_eval:{day}"))
            .fund(&fund)
            .after(&summary);
        let mut p = Prepared::new(changes, audit, summary);
        let mut inserts = TableRows::new();
        inserts.insert(T_TASK_EVAL.to_string(), rows);
        p.inserts = inserts;
        Ok(p)
    })
}

// ========== Schedule ==========

/// What the schedule asks for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing.
    Idle,
    /// Evaluate `day` (only `groups` when retrying).
    Run {
        /// Evaluation day.
        day: TaskDay,
        /// Its slot.
        slot_us: i64,
        /// The groups to try again; `None` for every due assignment.
        groups: Option<BTreeSet<GroupKey>>,
    },
    /// The day ended with these groups not done.
    GiveUp {
        /// The day.
        day: TaskDay,
        /// Groups given up.
        groups: BTreeSet<GroupKey>,
    },
}

/// The daily schedule of the evaluation: when a day runs, which groups are tried again, when
/// they are given up.
#[derive(Debug, Clone)]
pub struct Runs {
    tz: Tz,
    at: NaiveTime,
    catchup_on_start: bool,
    retry_us: i64,
    started_us: i64,
    /// The newest day run (or skipped).
    day: Option<TaskDay>,
    /// Its groups not done.
    failed: BTreeSet<GroupKey>,
    next_retry_us: Option<i64>,
    attempts: u32,
}

impl Runs {
    /// The schedule of `at` in `tz`, started at `started_us` (the clock's time).
    pub fn new(tz: Tz, at: NaiveTime, catchup_on_start: bool, retry: Duration, started_us: i64) -> Self {
        Self {
            tz,
            at,
            catchup_on_start,
            retry_us: i64::try_from(retry.as_micros()).unwrap_or(i64::MAX),
            started_us,
            day: None,
            failed: BTreeSet::new(),
            next_retry_us: None,
            attempts: 0,
        }
    }

    /// The slot of `day`.
    pub fn slot_of(&self, day: TaskDay) -> Option<i64> {
        instant_of(self.tz, day, self.at)
    }

    /// The first slot after `now_us`.
    pub fn next_slot(&self, now_us: i64) -> Option<i64> {
        let today = day_of(self.tz, now_us)?;
        let slot = self.slot_of(today)?;
        if slot > now_us {
            Some(slot)
        } else {
            kunlun_common::task::day_after(today).and_then(|d| self.slot_of(d))
        }
    }

    /// The day of the newest run, its groups waiting for a retry, and when.
    pub fn pending(&self) -> (Option<TaskDay>, &BTreeSet<GroupKey>, Option<i64>) {
        (self.day, &self.failed, self.next_retry_us)
    }

    /// The step due at `now_us`.
    pub fn next(&mut self, now_us: i64) -> Step {
        let Some(today) = day_of(self.tz, now_us) else {
            return Step::Idle;
        };
        if let Some(d) = self.day.filter(|d| *d < today && !self.failed.is_empty()) {
            self.next_retry_us = None;
            return Step::GiveUp {
                day: d,
                groups: std::mem::take(&mut self.failed),
            };
        }
        let Some(slot) = self.slot_of(today) else {
            return Step::Idle;
        };
        if now_us >= slot && self.day.is_none_or(|d| d < today) {
            if !self.catchup_on_start && slot < self.started_us {
                self.day = Some(today);
                self.failed.clear();
                tracing::info!(
                    "system.tasks: eval.skipped day={today} reason=\"started after the slot without catchup_on_start\""
                );
                return Step::Idle;
            }
            return Step::Run {
                day: today,
                slot_us: slot,
                groups: None,
            };
        }
        if self.day == Some(today) && !self.failed.is_empty() && self.next_retry_us.is_some_and(|t| now_us >= t) {
            return Step::Run {
                day: today,
                slot_us: slot,
                groups: Some(self.failed.clone()),
            };
        }
        Step::Idle
    }

    /// The number of the next run of `day` (1 for its first).
    pub fn attempt(&mut self, day: TaskDay) -> u32 {
        if self.day != Some(day) {
            self.attempts = 0;
        }
        self.attempts += 1;
        self.attempts
    }

    /// Records a run of `day` finished at `now_us` with `failed` groups: they are tried again
    /// after the retry interval. A run of an older day than the newest one changes nothing.
    pub fn record(&mut self, day: TaskDay, failed: BTreeSet<GroupKey>, now_us: i64) {
        if self.day.is_some_and(|d| d > day) {
            return;
        }
        self.next_retry_us = (!failed.is_empty()).then(|| now_us.saturating_add(self.retry_us));
        self.failed = failed;
        self.day = Some(day);
    }
}

#[cfg(test)]
#[path = "evaluator_tests.rs"]
mod tests;
