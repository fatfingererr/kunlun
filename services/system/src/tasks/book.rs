//! The tasks kunlun-system holds in memory ([`TaskBook`], part of the store's state), their rows,
//! and the revision rows every write appends.
//!
//! | Record | Table | Key |
//! |---|---|---|
//! | [`TaskHead`] | `task` (upsert) | `task_id` |
//! | [`TaskAssignment`] | `task_account` (upsert) | `task_id, full_account` |
//! | [`TaskRevisionRow`] | `task_revision` (append-only) | `task_id, rev` |
//! | [`TaskEvalRow`] | `task_eval` (append-only) | `task_id, full_account, eval_day` |
//!
//! The book is loaded from `task` and `task_account`. The details of each task's newest revision
//! ([`RevisionMeta`]: what it changed, by whom, the goals before a substantive change) are read
//! back from `task_revision` for the tasks still open or closed within `[tasks]
//! keep_closed_days`; another task shows its newest revision with the fields of `task` only.
//!
//! The append-only rows are never written twice: a revision row takes the task's next `rev`
//! (the book's `rev` plus one), and a judgement row is made only for an assignment that is due
//! on its day ([`AssignmentState::is_due`]), so the keys of both tables come from the state the
//! store confirmed.

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::event::{TaskChangeCause, TaskChangedEvent};
use kunlun_common::manager::model::{
    TaskBaseline, TaskEvalRow, TaskRevisionContent, TaskRevisionRow, TASK_REASON_ACCOUNT_CLOSED,
    TASK_REASON_FUND_CLOSED,
};
use kunlun_common::market::Market;
use kunlun_common::system_store::{Row, TableRows};
use kunlun_common::task::{
    remove_task, task_state, AssignmentState, PrevGoals, RevisionOp, TaskContent, TaskEval, TaskField, TaskGoals,
    TaskState, TaskStatus,
};
use serde_json::{json, Value};

use crate::store::{Caller, Change, Notice, State};

/// Table of [`TaskHead`].
pub const T_TASK: &str = "task";
/// Table of [`TaskAssignment`].
pub const T_TASK_ACCOUNT: &str = "task_account";
/// Table of the revision rows.
pub const T_TASK_REVISION: &str = "task_revision";
/// Table of the daily judgements.
pub const T_TASK_EVAL: &str = "task_eval";

/// What a confirmed task write tells the other components: the manager event, and the revision
/// op for the counters (`None` for an evaluation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNotice {
    /// The `task.changed` event.
    pub event: TaskChangedEvent,
    /// The op of the revision written.
    pub op: Option<RevisionOp>,
}

/// The newest revision of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionMeta {
    /// Revision.
    pub rev: u32,
    /// What it did.
    pub op: RevisionOp,
    /// Fields it changed.
    pub changed: Vec<TaskField>,
    /// It was a substantive change.
    pub substantive: bool,
    /// When.
    pub at_us: i64,
    /// Acting user (`None` for kunlun-system).
    pub by: Option<u64>,
    /// Reason given.
    pub reason: Option<String>,
    /// Goals and deadline of the revision before, when this one is substantive.
    pub prev: Option<PrevGoals>,
}

impl RevisionMeta {
    /// The details of a stored revision row (`prev` from the row of the revision before).
    pub fn of_row(row: &TaskRevisionRow, before: Option<&TaskRevisionRow>) -> Self {
        Self {
            rev: row.rev,
            op: row.op,
            changed: row.changed.clone(),
            substantive: row.substantive,
            at_us: row.created_us,
            by: row.actor_user_id,
            reason: row.reason.clone(),
            prev: before.filter(|_| row.substantive).map(|b| PrevGoals {
                rev: b.rev,
                goals: b.content.content.goals.clone(),
                deadline: b.content.content.deadline,
            }),
        }
    }
}

/// The `task` row of a task: its current revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskHead {
    /// Task.
    pub task_id: u64,
    /// Fund (never changes).
    pub fund_code: String,
    /// Current revision.
    pub rev: u32,
    /// Content of the current revision.
    pub content: TaskContent,
    /// State.
    pub state: TaskState,
    /// Creation time.
    pub created_us: i64,
    /// Creator.
    pub created_by: u64,
    /// Time of the newest revision (or of the evaluation that closed the task).
    pub updated_us: i64,
    /// User of the newest revision (`None` for kunlun-system).
    pub updated_by: Option<u64>,
    /// When the task became closed or removed.
    pub closed_us: Option<i64>,
}

fn obj(v: Value) -> Row {
    match v {
        Value::Object(m) => m,
        _ => Row::new(),
    }
}

fn get<'a>(row: &'a Row, table: &str, k: &str) -> Result<&'a Value, String> {
    row.get(k)
        .filter(|v| !v.is_null())
        .ok_or_else(|| format!("{table}.{k} is missing"))
}

fn parsed<T: serde::de::DeserializeOwned>(row: &Row, table: &str, k: &str) -> Result<T, String> {
    serde_json::from_value(get(row, table, k)?.clone()).map_err(|e| format!("{table}.{k}: {e}"))
}

fn opt_parsed<T: serde::de::DeserializeOwned>(row: &Row, table: &str, k: &str) -> Result<Option<T>, String> {
    match row.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| format!("{table}.{k}: {e}")),
    }
}

fn int(row: &Row, table: &str, k: &str) -> Result<i64, String> {
    get(row, table, k)?
        .as_i64()
        .ok_or_else(|| format!("{table}.{k} is not an integer"))
}

fn flag(row: &Row, table: &str, k: &str) -> Result<bool, String> {
    match get(row, table, k)? {
        Value::Bool(b) => Ok(*b),
        Value::Number(n) => Ok(n.as_i64() != Some(0)),
        _ => Err(format!("{table}.{k} is not a boolean")),
    }
}

fn rev_of(v: i64, table: &str, k: &str) -> Result<u32, String> {
    u32::try_from(v).map_err(|_| format!("{table}.{k} {v} is out of range"))
}

impl TaskHead {
    /// The `task` row.
    pub fn to_row(&self) -> Row {
        let c = &self.content;
        obj(json!({
            "task_id": self.task_id,
            "fund_code": self.fund_code,
            "rev": self.rev,
            "market": c.market,
            "symbol": c.symbol,
            "symbol_name": c.symbol_name,
            "ccy": c.ccy,
            "goals": c.goals,
            "deadline": c.deadline,
            "note": c.note,
            "state": self.state,
            "created_us": self.created_us,
            "created_by": self.created_by,
            "updated_us": self.updated_us,
            "updated_by": self.updated_by,
            "closed_us": self.closed_us,
        }))
    }

    /// The record of a `task` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let t = T_TASK;
        let content = TaskContent {
            market: parsed(row, t, "market")?,
            symbol: parsed(row, t, "symbol")?,
            symbol_name: opt_parsed(row, t, "symbol_name")?,
            ccy: parsed(row, t, "ccy")?,
            goals: parsed(row, t, "goals")?,
            deadline: parsed(row, t, "deadline")?,
            note: opt_parsed(row, t, "note")?,
        };
        Ok(Self {
            task_id: u64::try_from(int(row, t, "task_id")?).map_err(|_| format!("{t}.task_id is negative"))?,
            fund_code: parsed(row, t, "fund_code")?,
            rev: rev_of(int(row, t, "rev")?, t, "rev")?,
            content,
            state: parsed(row, t, "state")?,
            created_us: int(row, t, "created_us")?,
            created_by: u64::try_from(int(row, t, "created_by")?).map_err(|_| format!("{t}.created_by is negative"))?,
            updated_us: int(row, t, "updated_us")?,
            updated_by: opt_parsed(row, t, "updated_by")?,
            closed_us: opt_parsed(row, t, "closed_us")?,
        })
    }
}

/// One account of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskAssignment {
    /// Account.
    pub full_account: FullAccount,
    /// Status, revisions, `judged_from`, the day of the newest judgement.
    pub state: AssignmentState,
    /// Position when assigned (or when the symbol changed); `None` when kunlun-position did not
    /// answer.
    pub baseline: Option<TaskBaseline>,
    /// Newest daily judgement.
    pub last_eval: Option<TaskEval>,
    /// When the account was assigned.
    pub assigned_us: i64,
    /// When the assignment became final or was removed.
    pub ended_us: Option<i64>,
}

impl TaskAssignment {
    /// A new assignment by revision `rev` on `today`.
    pub fn new(
        full_account: FullAccount,
        rev: u32,
        today: kunlun_common::task::TaskDay,
        baseline: Option<TaskBaseline>,
        now_us: i64,
    ) -> Self {
        Self {
            full_account,
            state: AssignmentState::new(rev, today),
            baseline,
            last_eval: None,
            assigned_us: now_us,
            ended_us: None,
        }
    }

    /// The `task_account` row of task `task_id`.
    pub fn to_row(&self, task_id: u64) -> Row {
        let s = &self.state;
        obj(json!({
            "task_id": task_id,
            "full_account": self.full_account.to_string(),
            "fund_code": self.full_account.fund_str(),
            "status": s.status,
            "final": s.status.is_final(),
            "removed": s.removed,
            "assigned_rev": s.assigned_rev,
            "status_rev": s.status_rev,
            "removed_rev": s.removed_rev,
            "judged_from": s.judged_from,
            "baseline": self.baseline,
            "last_eval_day": s.last_eval_day,
            "last_eval": self.last_eval,
            "assigned_us": self.assigned_us,
            "ended_us": self.ended_us,
        }))
    }

    /// The task and the record of a `task_account` row.
    pub fn from_row(row: &Row) -> Result<(u64, Self), String> {
        let t = T_TASK_ACCOUNT;
        let task_id = u64::try_from(int(row, t, "task_id")?).map_err(|_| format!("{t}.task_id is negative"))?;
        let full: FullAccount = parsed::<String>(row, t, "full_account")?
            .parse()
            .map_err(|e| format!("{t}.full_account: {e}"))?;
        let state = AssignmentState {
            status: parsed::<TaskStatus>(row, t, "status")?,
            removed: flag(row, t, "removed")?,
            assigned_rev: rev_of(int(row, t, "assigned_rev")?, t, "assigned_rev")?,
            status_rev: rev_of(int(row, t, "status_rev")?, t, "status_rev")?,
            removed_rev: opt_parsed(row, t, "removed_rev")?,
            judged_from: parsed(row, t, "judged_from")?,
            last_eval_day: opt_parsed(row, t, "last_eval_day")?,
        };
        Ok((
            task_id,
            Self {
                full_account: full,
                state,
                baseline: opt_parsed(row, t, "baseline")?,
                last_eval: opt_parsed(row, t, "last_eval")?,
                assigned_us: int(row, t, "assigned_us")?,
                ended_us: opt_parsed(row, t, "ended_us")?,
            },
        ))
    }
}

/// A task with its accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    /// The `task` row.
    pub head: TaskHead,
    /// The newest revision, when known.
    pub last: Option<RevisionMeta>,
    /// Every account ever assigned (removed ones included), by account.
    pub assignments: BTreeMap<FullAccount, TaskAssignment>,
}

impl TaskRecord {
    /// The assignment states, by account.
    pub fn states(&self) -> BTreeMap<FullAccount, AssignmentState> {
        self.assignments.iter().map(|(a, x)| (*a, x.state)).collect()
    }

    /// The accounts still on the task, ascending.
    pub fn accounts(&self) -> Vec<FullAccount> {
        self.assignments
            .values()
            .filter(|a| !a.state.removed)
            .map(|a| a.full_account)
            .collect()
    }

    /// The newest revision, or what the `task` row tells of it.
    pub fn last_revision(&self) -> RevisionMeta {
        self.last.clone().unwrap_or_else(|| RevisionMeta {
            rev: self.head.rev,
            op: match self.head.state {
                TaskState::Removed => RevisionOp::Remove,
                _ if self.head.rev == 1 => RevisionOp::Create,
                _ => RevisionOp::Update,
            },
            changed: Vec::new(),
            substantive: false,
            at_us: self.head.updated_us,
            by: self.head.updated_by,
            reason: None,
            prev: None,
        })
    }

    /// Whether `account` has an assignment that is on the task and `in_progress`.
    pub fn is_open_for(&self, account: &FullAccount) -> bool {
        self.head.state != TaskState::Removed && self.assignments.get(account).is_some_and(|a| a.state.is_open())
    }
}

/// What one task write changes in the book: the `task` row (when `head_changed`), the
/// `task_account` rows of `assignments`, and the newest revision (when `meta` is set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWrite {
    /// The task's row after the write.
    pub head: TaskHead,
    /// Whether the `task` row is written.
    pub head_changed: bool,
    /// The assignments written, whole.
    pub assignments: Vec<TaskAssignment>,
    /// The revision written.
    pub meta: Option<RevisionMeta>,
}

impl TaskWrite {
    /// Adds the upserts of the write.
    pub fn add_rows(&self, upserts: &mut TableRows) {
        if self.head_changed {
            upserts.entry(T_TASK.to_string()).or_default().push(self.head.to_row());
        }
        if !self.assignments.is_empty() {
            upserts
                .entry(T_TASK_ACCOUNT.to_string())
                .or_default()
                .extend(self.assignments.iter().map(|a| a.to_row(self.head.task_id)));
        }
    }
}

/// The tasks of every fund.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskBook {
    tasks: BTreeMap<u64, TaskRecord>,
}

impl TaskBook {
    /// The book of loaded `task` and `task_account` records; an assignment of a task without
    /// its row is an error.
    pub fn from_records(heads: Vec<TaskHead>, assignments: Vec<(u64, TaskAssignment)>) -> Result<Self, String> {
        let mut tasks: BTreeMap<u64, TaskRecord> = heads
            .into_iter()
            .map(|h| {
                (
                    h.task_id,
                    TaskRecord {
                        head: h,
                        last: None,
                        assignments: BTreeMap::new(),
                    },
                )
            })
            .collect();
        for (id, a) in assignments {
            let t = tasks.get_mut(&id).ok_or_else(|| {
                format!(
                    "{T_TASK_ACCOUNT}: account {} of task {id}, which has no {T_TASK} row",
                    a.full_account
                )
            })?;
            t.assignments.insert(a.full_account, a);
        }
        Ok(Self { tasks })
    }

    /// Task by id.
    pub fn get(&self, task_id: u64) -> Option<&TaskRecord> {
        self.tasks.get(&task_id)
    }

    /// Every task, by id.
    pub fn iter(&self) -> impl Iterator<Item = &TaskRecord> {
        self.tasks.values()
    }

    /// Number of tasks.
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether the book holds no task.
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// The id the next task gets.
    pub fn next_task_id(&self) -> u64 {
        self.tasks.keys().next_back().map_or(1, |id| id + 1)
    }

    /// Open tasks of `fund`.
    pub fn open_count(&self, fund: &str) -> usize {
        self.tasks
            .values()
            .filter(|t| t.head.fund_code == fund && t.head.state == TaskState::Open)
            .count()
    }

    /// Another task than `except` where `account` has an unfinished assignment of `market` and
    /// `symbol`.
    pub fn open_elsewhere(&self, account: &FullAccount, market: Market, symbol: &str, except: u64) -> Option<u64> {
        self.tasks
            .values()
            .filter(|t| t.head.task_id != except && t.head.content.market == market && t.head.content.symbol == symbol)
            .find(|t| t.is_open_for(account))
            .map(|t| t.head.task_id)
    }

    /// Sets the newest revision of `task_id`.
    pub fn set_meta(&mut self, task_id: u64, meta: RevisionMeta) {
        if let Some(t) = self.tasks.get_mut(&task_id) {
            t.last = Some(meta);
        }
    }

    /// Applies a confirmed write.
    pub fn apply(&mut self, w: &TaskWrite) {
        let t = self.tasks.entry(w.head.task_id).or_insert_with(|| TaskRecord {
            head: w.head.clone(),
            last: None,
            assignments: BTreeMap::new(),
        });
        t.head = w.head.clone();
        for a in &w.assignments {
            t.assignments.insert(a.full_account, a.clone());
        }
        if let Some(m) = &w.meta {
            t.last = Some(m.clone());
        }
    }
}

/// The `task_revision` row of `r` (without the reader-only fields; `actor_role` `system` when no
/// user acted).
pub fn revision_row(r: &TaskRevisionRow) -> Row {
    let mut row = obj(serde_json::to_value(r).unwrap_or(Value::Null));
    row.remove("actor_username");
    row.remove("pending_replay");
    if r.actor_role.is_none() {
        row.insert("actor_role".into(), json!("system"));
    }
    row
}

/// The `task_eval` row of `r`.
pub fn eval_row(r: &TaskEvalRow) -> Row {
    let mut row = obj(serde_json::to_value(r).unwrap_or(Value::Null));
    row.remove("pending_replay");
    row.insert("final".into(), json!(r.is_final()));
    row
}

/// The revision row of a write of `head` (after it) by `caller`.
#[allow(clippy::too_many_arguments)]
pub fn revision_of(
    head: &TaskHead,
    op: RevisionOp,
    changed: Vec<TaskField>,
    substantive: bool,
    accounts: Vec<FullAccount>,
    added: Vec<FullAccount>,
    removed: Vec<FullAccount>,
    reopened: Vec<FullAccount>,
    reason: Option<String>,
    caller: &Caller,
    request_id: Option<&str>,
    now_us: i64,
) -> TaskRevisionRow {
    TaskRevisionRow {
        task_id: head.task_id,
        rev: head.rev,
        fund_code: head.fund_code.clone(),
        op,
        changed,
        substantive,
        content: TaskRevisionContent {
            content: head.content.clone(),
            state: head.state,
            accounts,
            added,
            removed,
        },
        reopened,
        reason: reason.filter(|r| !r.is_empty()),
        actor_user_id: caller.user_id,
        actor_role: caller.role,
        actor_username: None,
        peer_ip: caller.peer_ip.clone(),
        request_id: request_id.map(str::to_string),
        created_us: now_us,
        pending_replay: false,
    }
}

/// What kunlun-system removes on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal<'a> {
    /// The assignments of a closed account.
    Account(FullAccount),
    /// Every task of a closed fund.
    Fund(&'a str),
}

/// The changes, revision rows and notices of a removal kunlun-system makes in the write set
/// that closes an account or a fund: one `op = system` revision per task touched.
#[derive(Debug, Clone, Default)]
pub struct Removals {
    /// Book changes.
    pub changes: Vec<Change>,
    /// `task_revision` rows.
    pub rows: Vec<Row>,
    /// Notices.
    pub notices: Vec<Notice>,
}

impl Removals {
    /// Adds the rows to `inserts`.
    pub fn add_rows(&self, inserts: &mut TableRows) {
        if !self.rows.is_empty() {
            inserts
                .entry(T_TASK_REVISION.to_string())
                .or_default()
                .extend(self.rows.iter().cloned());
        }
    }
}

/// The removal `what` against `state` at `now_us`.
pub fn removals(state: &State, what: Removal<'_>, now_us: i64) -> Removals {
    let mut out = Removals::default();
    let system = Caller::system();
    for t in state.tasks().iter().filter(|t| t.head.state != TaskState::Removed) {
        let rev = t.head.rev + 1;
        let mut states = t.states();
        let (removed, reason, whole) = match what {
            Removal::Account(full) if t.is_on(&full) => {
                if let Some(s) = states.get_mut(&full) {
                    s.remove(rev);
                }
                (vec![full], TASK_REASON_ACCOUNT_CLOSED, false)
            }
            Removal::Fund(code) if t.head.fund_code == code => match remove_task(t.head.state, rev, &mut states) {
                Ok(r) => (r, TASK_REASON_FUND_CLOSED, true),
                Err(_) => continue,
            },
            _ => continue,
        };
        let mut head = t.head.clone();
        head.rev = rev;
        head.updated_us = now_us;
        head.updated_by = None;
        head.state = if whole {
            TaskState::Removed
        } else {
            task_state(states.values())
        };
        if head.state != TaskState::Open && t.head.state == TaskState::Open {
            head.closed_us = Some(now_us);
        }
        let assignments: Vec<TaskAssignment> = removed
            .iter()
            .filter_map(|a| t.assignments.get(a))
            .map(|a| TaskAssignment {
                state: states[&a.full_account],
                ended_us: Some(now_us),
                ..a.clone()
            })
            .collect();
        let accounts: Vec<FullAccount> = states.iter().filter(|(_, s)| !s.removed).map(|(a, _)| *a).collect();
        let row = revision_of(
            &head,
            RevisionOp::System,
            vec![TaskField::Accounts],
            false,
            accounts,
            Vec::new(),
            removed,
            Vec::new(),
            Some(reason.to_string()),
            &system,
            None,
            now_us,
        );
        out.rows.push(revision_row(&row));
        let meta = RevisionMeta::of_row(&row, None);
        let cause = if whole {
            TaskChangeCause::Removed
        } else {
            TaskChangeCause::Updated
        };
        out.notices.push(Notice::Task(TaskNotice {
            event: TaskChangedEvent {
                task_id: head.task_id,
                fund: head.fund_code.clone(),
                rev,
                cause,
                eval_day: None,
            },
            op: Some(RevisionOp::System),
        }));
        out.changes.push(Change::Task(Box::new(TaskWrite {
            head,
            head_changed: true,
            assignments,
            meta: Some(meta),
        })));
    }
    out
}

impl TaskRecord {
    /// Whether `account` is on the task (assigned and not removed).
    pub fn is_on(&self, account: &FullAccount) -> bool {
        self.assignments.get(account).is_some_and(|a| !a.state.removed)
    }

    /// The goals of the task's current content.
    pub fn goals(&self) -> &TaskGoals {
        &self.head.content.goals
    }
}
