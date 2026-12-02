//! `task.list`, `task.get`, `task.create`, `task.update`, `task.remove`, `task.history`: the tasks
//! of the funds ([`crate::tasks`]).
//!
//! Every operation is for an admin (every fund) or a manager of the task's fund (E2300
//! otherwise), and needs `[tasks] enabled` (E4004 `not_available` otherwise). Every write that
//! changes something stores, as one write set, the `task` row, the `task_account` rows of the
//! accounts it changed, one `task_revision` row with the full content after it, and its audit
//! row, and tells the fund's sessions (`task.changed`) and the directory (a `task` publication
//! within `[tasks] publish_merge_ms`). A write that changes nothing writes nothing and keeps the
//! revision.
//!
//! | Check | Error |
//! |---|---|
//! | a task that does not exist, a fund that does not exist | E9002 |
//! | a write of a removed task | E5104 `task_removed` |
//! | a `rev` other than the task's current one | E4103 |
//! | the content after an update breaks a shape rule (symbol of the market, lengths, goals) | E4005 |
//! | the fund is closed | E4106 `fund_closed` |
//! | the market is not in `[tasks] markets`, or an account may not trade it | E4106 `market_not_allowed` |
//! | an A-share quantity goal that is not a whole number of lots | E4106 `qty_lot` |
//! | no goal left | E4106 `no_goal` |
//! | an account of another fund | E4106 `account_not_in_fund` |
//! | an added account that does not exist or is not active | E4106 `account_not_active` |
//! | a deadline before today (creation, substantive change) | E4106 `deadline_past` |
//! | more accounts than `[tasks] max_accounts_per_task`, or more open tasks of the fund than `[tasks] max_open_per_fund` | E4106 `too_many` |
//! | an added or reopened account (every account staying, when the market or the symbol changes) with another unfinished task of the symbol | E4106 `overlap` |
//!
//! An E4106 naming accounts or tasks ends its message with `; accounts …; tasks …`.
//!
//! Revisions ([`kunlun_common::task::plan_revision`]): a change of the goals, the deadline, the
//! market or the symbol is substantive and sets every account still on the task back to
//! `in_progress` under the new revision, judged from today (the final ones are listed as
//! `reopened`); a change of the name or the note keeps every status; an added account starts
//! `in_progress` (an account removed and added again starts over in the same row); a removed
//! account is no longer judged, shown or counted. `task.remove` with accounts is such a removal;
//! without, it removes the whole task (`op = remove`), which takes no further writes.
//!
//! Every account added (and every account when the market or the symbol changes) gets its
//! position at that moment from kunlun-position as its `baseline`, `null` when it does not
//! answer. `task.get` with `live` reads every account's position now; when kunlun-position does
//! not answer the view carries `live: null` and `live_error: "position_unavailable"`.
//!
//! `task.list` lists open tasks and the closed ones within `[tasks] keep_closed_days` (removed
//! ones only with `include_removed` or `state: removed`), by deadline then task; `status` keeps
//! the tasks with an account in that status, `account` those the account is on. `task.history`
//! reads `task_revision` (newest first) or `task_eval` (newest day first) rows from kunlun-data
//! (K12); for the judgements `from_us` and `to_us` select the evaluation days.

use std::collections::BTreeMap;
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::data_query::system::{
    SystemQueryResult, TaskEvalCursor, TaskEvalsPage, TaskEvalsQuery, TaskRevisionCursor, TaskRevisionsPage,
    TaskRevisionsQuery,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::event::{TaskChangeCause, TaskChangedEvent};
use kunlun_common::manager::model::{FundStatus, TaskBaseline, TaskView};
use kunlun_common::manager::ops::{
    Page, TaskCreate, TaskGet, TaskHistory, TaskHistoryKind, TaskList, TaskRemove, TaskUpdate,
};
use kunlun_common::manager::ManagerError;
use kunlun_common::market::Market;
use kunlun_common::position::FundScope;
use kunlun_common::task::{
    check_deadline, check_overlap, plan_revision, remove_task, task_state, AccountEdits, PrevGoals, RevisionOp,
    RevisionPlan, TaskContent, TaskDay, TaskField, TaskInvalidReason, TaskRefusal, TaskState,
};
use tracing::warn;

use super::{check_version, invalid, not_available, not_found, page, read, write, Principal};
use crate::manager::ManagerContext;
use crate::store::{Audit, Caller, Change, Done, LinkError, Notice, PrepareFn, Prepared, State, WriteCtx};
use crate::tasks::book::{
    revision_of, revision_row, RevisionMeta, TaskAssignment, TaskHead, TaskRecord, T_TASK_REVISION,
};
use crate::tasks::evaluator::{read_symbol, SymbolRead};
use crate::tasks::view::{task_summary, task_view, ViewCtx};
use crate::tasks::{TaskCalendar, TaskNotice, TaskWrite, Tasks};

/// The `[tasks]` limits a write is checked against.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Markets tasks may be created in.
    pub markets: Vec<Market>,
    /// Most open tasks of one fund.
    pub max_open_per_fund: usize,
    /// Most accounts of one task.
    pub max_accounts_per_task: usize,
}

/// What a task write needs besides the state.
#[derive(Debug, Clone)]
pub struct WriteEnv {
    /// Who.
    pub caller: Caller,
    /// Idempotency key.
    pub request_id: Option<String>,
    /// Today (the tasks' clock).
    pub today: TaskDay,
    /// Limits.
    pub limits: Limits,
    /// The holidays (for the view answered).
    pub calendar: Arc<TaskCalendar>,
    /// The positions read for the baselines; `None` when kunlun-position did not answer.
    pub baselines: Option<SymbolRead>,
}

impl WriteEnv {
    fn baseline(&self, a: &FullAccount) -> Option<TaskBaseline> {
        self.baselines.as_ref().map(|r| r.baseline(a))
    }

    fn view(&self, state: &State, t: &TaskRecord) -> TaskView {
        task_view(
            &ViewCtx {
                state,
                today: self.today,
                calendar: &self.calendar,
            },
            t,
            false,
        )
    }
}

fn refused(reason: TaskInvalidReason, accounts: Vec<FullAccount>, detail: impl Into<String>) -> ManagerError {
    TaskRefusal::Invalid {
        reason,
        accounts,
        tasks: Vec::new(),
        detail: detail.into(),
    }
    .to_error()
}

/// Checks accounts joining a task of `fund` in `market`.
fn check_accounts(state: &State, fund: &str, market: Market, accounts: &[FullAccount]) -> Result<(), ManagerError> {
    let outside: Vec<FullAccount> = accounts.iter().copied().filter(|a| a.fund_str() != fund).collect();
    if !outside.is_empty() {
        return Err(refused(
            TaskInvalidReason::AccountNotInFund,
            outside,
            format!("the accounts are not of fund {fund}"),
        ));
    }
    let inactive: Vec<FullAccount> = accounts
        .iter()
        .copied()
        .filter(|a| {
            state
                .account(a)
                .is_none_or(|x| state.effective_account(x).status != AccountStatus::Active)
        })
        .collect();
    if !inactive.is_empty() {
        return Err(refused(
            TaskInvalidReason::AccountNotActive,
            inactive,
            "the accounts do not exist or are not active",
        ));
    }
    let barred: Vec<FullAccount> = accounts
        .iter()
        .copied()
        .filter(|a| state.account(a).is_some_and(|x| !x.markets.contains(&market)))
        .collect();
    if !barred.is_empty() {
        return Err(refused(
            TaskInvalidReason::MarketNotAllowed,
            barred,
            format!("the accounts may not trade {}", market.as_str()),
        ));
    }
    Ok(())
}

/// Checks a content's rules (after an update the market or symbol may come from the task).
fn check_content(c: &TaskContent, limits: &Limits, market_changed: bool) -> Result<(), ManagerError> {
    if c.goals.is_empty() {
        return Err(refused(
            TaskInvalidReason::NoGoal,
            Vec::new(),
            "the task would have no goal",
        ));
    }
    c.validate().map_err(|e| invalid("task", e))?;
    c.goals
        .check_lot(c.market)
        .map_err(|e| refused(TaskInvalidReason::QtyLot, Vec::new(), e))?;
    if market_changed && !limits.markets.contains(&c.market) {
        return Err(refused(
            TaskInvalidReason::MarketNotAllowed,
            Vec::new(),
            format!("market {} is not open for tasks", c.market.as_str()),
        ));
    }
    Ok(())
}

fn notice(head: &TaskHead, cause: TaskChangeCause, op: RevisionOp) -> Notice {
    Notice::Task(TaskNotice {
        event: TaskChangedEvent {
            task_id: head.task_id,
            fund: head.fund_code.clone(),
            rev: head.rev,
            cause,
            eval_day: None,
        },
        op: Some(op),
    })
}

/// The write of a revision: the changed rows, the revision row, the audit row and the notice.
#[allow(clippy::too_many_arguments)]
fn revision_prepared(
    state: &State,
    env: &WriteEnv,
    op_name: &str,
    before: &TaskRecord,
    head: TaskHead,
    assignments: Vec<TaskAssignment>,
    row: kunlun_common::manager::model::TaskRevisionRow,
    meta: RevisionMeta,
    cause: TaskChangeCause,
) -> Prepared {
    let mut after = TaskRecord {
        head: head.clone(),
        last: Some(meta.clone()),
        assignments: before.assignments.clone(),
    };
    for a in &assignments {
        after.assignments.insert(a.full_account, a.clone());
    }
    let view = env.view(state, &after);
    let mut audit = Audit::new(op_name, format!("task:{}", head.task_id))
        .fund(&head.fund_code)
        .after(&view)
        .detail("rev", head.rev);
    if before.head.rev > 0 {
        audit = audit.before(env.view(state, before));
    }
    let notice = notice(&head, cause, row.op);
    let mut p = Prepared::new(
        vec![Change::Task(Box::new(TaskWrite {
            head,
            head_changed: true,
            assignments,
            meta: Some(meta),
        }))],
        audit,
        view,
    );
    p.inserts.insert(T_TASK_REVISION.to_string(), vec![revision_row(&row)]);
    p.notifying(notice)
}

/// The write of `task.create`.
pub fn create_prepare(env: WriteEnv, x: TaskCreate) -> PrepareFn {
    Box::new(move |state, w| {
        let fund = state
            .fund(&x.fund)
            .ok_or_else(|| not_found(format!("fund {}", x.fund)))?;
        if fund.status != FundStatus::Active {
            return Err(refused(
                TaskInvalidReason::FundClosed,
                Vec::new(),
                format!("fund {} is closed", fund.code),
            ));
        }
        if !env.limits.markets.contains(&x.market) {
            return Err(refused(
                TaskInvalidReason::MarketNotAllowed,
                Vec::new(),
                format!("market {} is not open for tasks", x.market.as_str()),
            ));
        }
        let content = x.content().ok_or_else(|| {
            invalid(
                "symbol",
                format!("{} is not a symbol of {}", x.symbol, x.market.as_str()),
            )
        })?;
        check_content(&content, &env.limits, false)?;
        if x.accounts.len() > env.limits.max_accounts_per_task {
            return Err(refused(
                TaskInvalidReason::TooMany,
                Vec::new(),
                format!("a task has at most {} accounts", env.limits.max_accounts_per_task),
            ));
        }
        check_accounts(state, &x.fund, x.market, &x.accounts)?;
        check_deadline(content.deadline, env.today).map_err(|r| r.to_error())?;
        let book = state.tasks();
        if book.open_count(&x.fund) >= env.limits.max_open_per_fund {
            return Err(refused(
                TaskInvalidReason::TooMany,
                Vec::new(),
                format!(
                    "fund {} has {} open tasks already",
                    x.fund, env.limits.max_open_per_fund
                ),
            ));
        }
        check_overlap(&x.accounts, |a| {
            book.open_elsewhere(a, content.market, &content.symbol, 0)
        })
        .map_err(|r| r.to_error())?;
        let now = w.now_us;
        let head = TaskHead {
            task_id: book.next_task_id(),
            fund_code: x.fund.clone(),
            rev: 1,
            content,
            state: TaskState::Open,
            created_us: now,
            created_by: env.caller.user_id.unwrap_or(0),
            updated_us: now,
            updated_by: env.caller.user_id,
            closed_us: None,
        };
        let mut accounts = x.accounts.clone();
        accounts.sort();
        let assignments: Vec<TaskAssignment> = accounts
            .iter()
            .map(|a| TaskAssignment::new(*a, 1, env.today, env.baseline(a), now))
            .collect();
        let row = revision_of(
            &head,
            RevisionOp::Create,
            Vec::new(),
            false,
            accounts,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            x.reason.clone(),
            &env.caller,
            env.request_id.as_deref(),
            now,
        );
        let meta = RevisionMeta::of_row(&row, None);
        let empty = TaskRecord {
            head: TaskHead { rev: 0, ..head.clone() },
            last: None,
            assignments: BTreeMap::new(),
        };
        Ok(revision_prepared(
            state,
            &env,
            "task.create",
            &empty,
            head,
            assignments,
            row,
            meta,
            TaskChangeCause::Created,
        ))
    })
}

/// A planned revision of `t` (content `after`) as its write.
#[allow(clippy::too_many_arguments)]
fn plan_prepared(
    state: &State,
    w: &WriteCtx,
    env: &WriteEnv,
    op_name: &str,
    t: &TaskRecord,
    after: TaskContent,
    plan: RevisionPlan,
    reason: Option<String>,
) -> Result<Prepared, ManagerError> {
    let before = &t.head.content;
    check_accounts(state, &t.head.fund_code, after.market, &plan.added)?;
    if after.market != before.market {
        let barred: Vec<FullAccount> = plan
            .accounts
            .iter()
            .copied()
            .filter(|a| state.account(a).is_some_and(|x| !x.markets.contains(&after.market)))
            .collect();
        if !barred.is_empty() {
            return Err(refused(
                TaskInvalidReason::MarketNotAllowed,
                barred,
                format!("the accounts may not trade {}", after.market.as_str()),
            ));
        }
    }
    if plan.accounts.len() > env.limits.max_accounts_per_task {
        return Err(refused(
            TaskInvalidReason::TooMany,
            Vec::new(),
            format!("a task has at most {} accounts", env.limits.max_accounts_per_task),
        ));
    }
    let now = w.now_us;
    let rev = t.head.rev + 1;
    let mut states = t.states();
    plan.apply(rev, env.today, &mut states);
    let next_state = task_state(states.values());
    if t.head.state != TaskState::Open
        && next_state == TaskState::Open
        && state.tasks().open_count(&t.head.fund_code) >= env.limits.max_open_per_fund
    {
        return Err(refused(
            TaskInvalidReason::TooMany,
            Vec::new(),
            format!(
                "fund {} has {} open tasks already",
                t.head.fund_code, env.limits.max_open_per_fund
            ),
        ));
    }
    let moved = before.market != after.market || before.symbol != after.symbol;
    let mut assignments = Vec::new();
    for (acc, st) in &states {
        let old = t.assignments.get(acc);
        let new = match old {
            None => TaskAssignment::new(*acc, rev, env.today, env.baseline(acc), now),
            Some(o) if plan.added.contains(acc) => TaskAssignment {
                state: *st,
                baseline: env.baseline(acc),
                last_eval: None,
                assigned_us: now,
                ended_us: None,
                ..o.clone()
            },
            Some(o) => {
                let mut n = o.clone();
                n.state = *st;
                if plan.removed.contains(acc) {
                    n.ended_us = Some(now);
                } else if plan.substantive && !st.removed {
                    n.ended_us = None;
                    if moved {
                        n.baseline = env.baseline(acc);
                    }
                }
                n
            }
        };
        if old != Some(&new) {
            assignments.push(new);
        }
    }
    let mut head = t.head.clone();
    head.rev = rev;
    head.content = after;
    head.state = next_state;
    head.closed_us = match (t.head.state, next_state) {
        (TaskState::Open, TaskState::Closed) => Some(now),
        (_, TaskState::Open) => None,
        _ => t.head.closed_us,
    };
    head.updated_us = now;
    head.updated_by = env.caller.user_id;
    let row = revision_of(
        &head,
        RevisionOp::Update,
        plan.changed.clone(),
        plan.substantive,
        plan.accounts.clone(),
        plan.added.clone(),
        plan.removed.clone(),
        plan.reopened.clone(),
        reason,
        &env.caller,
        env.request_id.as_deref(),
        now,
    );
    let mut meta = RevisionMeta::of_row(&row, None);
    if plan.substantive {
        meta.prev = Some(PrevGoals {
            rev: t.head.rev,
            goals: before.goals.clone(),
            deadline: before.deadline,
        });
    }
    Ok(revision_prepared(
        state,
        env,
        op_name,
        t,
        head,
        assignments,
        row,
        meta,
        TaskChangeCause::Updated,
    ))
}

fn writable(state: &State, task_id: u64, rev: u32) -> Result<&TaskRecord, ManagerError> {
    let t = state
        .tasks()
        .get(task_id)
        .ok_or_else(|| not_found(format!("task {task_id}")))?;
    if t.head.state == TaskState::Removed {
        return Err(TaskRefusal::Removed.to_error());
    }
    check_version(&format!("task {task_id}"), u64::from(t.head.rev), u64::from(rev))?;
    Ok(t)
}

/// The write of `task.update`.
pub fn update_prepare(env: WriteEnv, x: TaskUpdate) -> PrepareFn {
    Box::new(move |state, w| {
        let t = writable(state, x.task_id, x.rev)?;
        let before = &t.head.content;
        let after = x
            .apply_to(before)
            .ok_or_else(|| invalid("symbol", "the symbol is not one of the market"))?;
        check_content(&after, &env.limits, after.market != before.market)?;
        let book = state.tasks();
        let edits = AccountEdits {
            add: &x.add_accounts,
            remove: &x.remove_accounts,
        };
        let plan = plan_revision(t.head.state, before, &after, &t.states(), edits, env.today, |a| {
            book.open_elsewhere(a, after.market, &after.symbol, t.head.task_id)
        })
        .map_err(|r| r.to_error())?;
        match plan {
            None => Ok(Prepared::unchanged(env.view(state, t))),
            Some(plan) => plan_prepared(state, w, &env, "task.update", t, after, plan, x.reason.clone()),
        }
    })
}

/// The write of `task.remove`.
pub fn remove_prepare(env: WriteEnv, x: TaskRemove) -> PrepareFn {
    Box::new(move |state, w| {
        let t = writable(state, x.task_id, x.rev)?;
        if !x.accounts.is_empty() {
            let c = t.head.content.clone();
            let edits = AccountEdits {
                add: &[],
                remove: &x.accounts,
            };
            let plan = plan_revision(t.head.state, &c, &c, &t.states(), edits, env.today, |_| None)
                .map_err(|r| r.to_error())?;
            return match plan {
                None => Ok(Prepared::unchanged(env.view(state, t))),
                Some(plan) => plan_prepared(state, w, &env, "task.remove", t, c, plan, x.reason.clone()),
            };
        }
        let now = w.now_us;
        let rev = t.head.rev + 1;
        let mut states = t.states();
        let removed = remove_task(t.head.state, rev, &mut states).map_err(|r| r.to_error())?;
        let assignments: Vec<TaskAssignment> = removed
            .iter()
            .filter_map(|a| t.assignments.get(a))
            .map(|a| TaskAssignment {
                state: states[&a.full_account],
                ended_us: Some(now),
                ..a.clone()
            })
            .collect();
        let mut head = t.head.clone();
        head.rev = rev;
        head.state = TaskState::Removed;
        head.closed_us = Some(now);
        head.updated_us = now;
        head.updated_by = env.caller.user_id;
        let row = revision_of(
            &head,
            RevisionOp::Remove,
            vec![TaskField::Accounts],
            false,
            Vec::new(),
            Vec::new(),
            removed,
            Vec::new(),
            x.reason.clone(),
            &env.caller,
            env.request_id.as_deref(),
            now,
        );
        let meta = RevisionMeta::of_row(&row, None);
        Ok(revision_prepared(
            state,
            &env,
            "task.remove",
            t,
            head,
            assignments,
            row,
            meta,
            TaskChangeCause::Removed,
        ))
    })
}

// ---------------------------------------------------------------- handlers

fn service<'a>(ctx: &'a ManagerContext, op: &str) -> Result<&'a Arc<Tasks>, ManagerError> {
    ctx.tasks.as_ref().ok_or_else(|| not_available(op))
}

fn limits(tasks: &Tasks) -> Limits {
    let o = tasks.options();
    Limits {
        markets: o.markets.clone(),
        max_open_per_fund: o.max_open_per_fund,
        max_accounts_per_task: o.max_accounts_per_task,
    }
}

/// The positions of `fund`'s accounts in `market` / `symbol`; `None` when kunlun-position is not
/// read or does not answer.
async fn positions(tasks: &Tasks, fund: &str, market: Market, symbol: &str) -> Option<SymbolRead> {
    let link = tasks.position()?;
    match read_symbol(link, fund, market, symbol).await {
        Ok(r) => Some(r),
        Err(e) => {
            warn!("system.manager: task.position_unread fund={fund} symbol={symbol} err=\"{e}\"");
            None
        }
    }
}

fn env(tasks: &Tasks, p: &Principal, rid: &Option<String>, baselines: Option<SymbolRead>) -> WriteEnv {
    WriteEnv {
        caller: p.caller(),
        request_id: rid.clone(),
        today: tasks.today(),
        limits: limits(tasks),
        calendar: tasks.calendar().clone(),
        baselines,
    }
}

/// `task.list`.
pub fn list(ctx: &ManagerContext, p: &Principal, x: &TaskList) -> Result<Done, ManagerError> {
    let tasks = service(ctx, "task.list")?;
    if let Some(f) = &x.fund {
        p.require_fund(f)?;
    }
    if let Some(a) = &x.account {
        p.require_fund(a.fund_str())?;
    }
    let keep_from = crate::store::actor::now_us()
        .saturating_sub(i64::from(tasks.options().keep_closed_days).saturating_mul(86_400_000_000));
    let search = x.search.as_deref().map(str::to_lowercase);
    let state = ctx.store.read();
    let cx = ViewCtx {
        state: &state,
        today: tasks.today(),
        calendar: tasks.calendar(),
    };
    let mut rows: Vec<(String, kunlun_common::manager::model::TaskSummary)> = state
        .tasks()
        .iter()
        .filter(|t| p.allows(&t.head.fund_code))
        .filter(|t| x.fund.as_deref().is_none_or(|f| t.head.fund_code == f))
        .filter(|t| match x.state {
            Some(s) => t.head.state == s,
            None => x.include_removed || t.head.state != TaskState::Removed,
        })
        .filter(|t| t.head.state == TaskState::Open || t.head.closed_us.is_none_or(|c| c >= keep_from))
        .filter(|t| {
            x.status
                .is_none_or(|s| t.assignments.values().any(|a| !a.state.removed && a.state.status == s))
        })
        .filter(|t| {
            x.account.is_none_or(|acc| {
                t.assignments
                    .get(&acc)
                    .is_some_and(|a| !a.state.removed || t.head.state == TaskState::Removed)
            })
        })
        .filter(|t| x.market.is_none_or(|m| t.head.content.market == m))
        .filter(|t| x.symbol.as_deref().is_none_or(|s| t.head.content.symbol == s))
        .filter(|t| {
            x.deadline_from.is_none_or(|d| t.head.content.deadline >= d)
                && x.deadline_to.is_none_or(|d| t.head.content.deadline <= d)
        })
        .filter(|t| {
            search.as_deref().is_none_or(|s| {
                let c = &t.head.content;
                c.symbol.contains(s)
                    || c.symbol_name.as_deref().is_some_and(|n| n.to_lowercase().contains(s))
                    || t.accounts().iter().any(|a| a.to_string().to_lowercase().contains(s))
            })
        })
        .map(|t| {
            (
                format!("{:08}.{:020}", t.head.content.deadline.yyyymmdd(), t.head.task_id),
                task_summary(&cx, t),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    read(page(rows.into_iter(), &x.paging))
}

/// `task.get`.
pub async fn get(ctx: &ManagerContext, p: &Principal, x: &TaskGet) -> Result<Done, ManagerError> {
    let tasks = service(ctx, "task.get")?;
    let (fund, market, symbol) = {
        let state = ctx.store.read();
        let t = state
            .tasks()
            .get(x.task_id)
            .ok_or_else(|| not_found(format!("task {}", x.task_id)))?;
        (
            t.head.fund_code.clone(),
            t.head.content.market,
            t.head.content.symbol.clone(),
        )
    };
    p.require_fund(&fund)?;
    let live = if x.live {
        Some(positions(tasks, &fund, market, &symbol).await)
    } else {
        None
    };
    let state = ctx.store.read();
    let t = state
        .tasks()
        .get(x.task_id)
        .ok_or_else(|| not_found(format!("task {}", x.task_id)))?;
    let mut view = task_view(
        &ViewCtx {
            state: &state,
            today: tasks.today(),
            calendar: tasks.calendar(),
        },
        t,
        x.include_removed,
    );
    if let Some(read) = live {
        let goals = t.head.content.goals.clone();
        for a in &mut view.accounts {
            match &read {
                Some(r) if t.head.content.market == market && t.head.content.symbol == symbol => {
                    a.live = Some(r.live(&a.full_account, &goals))
                }
                _ => a.live_error = Some("position_unavailable".into()),
            }
        }
    }
    read(view)
}

/// `task.create`.
pub async fn create(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: TaskCreate,
) -> Result<Done, ManagerError> {
    const OP: &str = "task.create";
    p.require_fund(&x.fund)?;
    let tasks = service(ctx, OP)?;
    let baselines = positions(tasks, &x.fund, x.market, &x.symbol).await;
    let env = env(tasks, p, &rid, baselines);
    write(ctx, p, rid, OP, create_prepare(env, x)).await
}

/// The fund, market and symbol of task `id` (E9002 when it does not exist).
fn task_place(ctx: &ManagerContext, id: u64) -> Result<(String, Market, String), ManagerError> {
    let state = ctx.store.read();
    let t = state.tasks().get(id).ok_or_else(|| not_found(format!("task {id}")))?;
    Ok((
        t.head.fund_code.clone(),
        t.head.content.market,
        t.head.content.symbol.clone(),
    ))
}

/// `task.update`.
pub async fn update(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: TaskUpdate,
) -> Result<Done, ManagerError> {
    const OP: &str = "task.update";
    let tasks = service(ctx, OP)?;
    let (fund, market, symbol) = task_place(ctx, x.task_id)?;
    p.require_fund(&fund)?;
    let (m, s) = (
        x.market.unwrap_or(market),
        x.symbol.clone().unwrap_or_else(|| symbol.clone()),
    );
    let moved = m != market || s != symbol;
    let baselines = if moved || !x.add_accounts.is_empty() {
        positions(tasks, &fund, m, &s).await
    } else {
        None
    };
    let env = env(tasks, p, &rid, baselines);
    write(ctx, p, rid, OP, update_prepare(env, x)).await
}

/// `task.remove`.
pub async fn remove(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: TaskRemove,
) -> Result<Done, ManagerError> {
    const OP: &str = "task.remove";
    let tasks = service(ctx, OP)?;
    let (fund, _, _) = task_place(ctx, x.task_id)?;
    p.require_fund(&fund)?;
    let env = env(tasks, p, &rid, None);
    write(ctx, p, rid, OP, remove_prepare(env, x)).await
}

/// `task.history`: K12 `system_task_revisions` or `system_task_evals` within the user's funds.
pub async fn history(ctx: &ManagerContext, p: &Principal, x: &TaskHistory) -> Result<Done, ManagerError> {
    let tasks = service(ctx, "task.history")?;
    let funds = match &x.fund {
        Some(f) => {
            p.require_fund(f)?;
            FundScope::Only(vec![f.clone()])
        }
        None => p.scope(),
    };
    if let Some(a) = &x.account {
        p.require_fund(a.fund_str())?;
    }
    if let Some(id) = x.task_id {
        let fund = ctx.store.read().tasks().get(id).map(|t| t.head.fund_code.clone());
        if let Some(f) = fund {
            p.require_fund(&f)?;
        }
    }
    let link = ctx.store.link();
    let limit = x.paging.effective_limit();
    let unavailable = |e: LinkError| {
        warn!("system.manager: task.history.unavailable err=\"{e}\"");
        ctx.store.unavailable_error()
    };
    let check = |result: SystemQueryResult, detail: &str| match result {
        SystemQueryResult::Ok | SystemQueryResult::NotFound => Ok(()),
        SystemQueryResult::Invalid => Err(invalid("query", detail.to_string())),
        SystemQueryResult::Unavailable => Err(ctx.store.unavailable_error()),
    };
    match x.kind {
        TaskHistoryKind::Revisions => {
            let cursor = match x.paging.cursor.as_deref() {
                Some(c) => Some(c.parse::<TaskRevisionCursor>().map_err(|e| invalid("cursor", e))?),
                None => None,
            };
            let q = TaskRevisionsQuery {
                request_id: link.query_id(),
                funds,
                task_id: x.task_id,
                account: x.account,
                from_us: x.from_us,
                to_us: x.to_us,
                cursor,
                limit,
            };
            let page: TaskRevisionsPage = link
                .query(&DataQuery::SystemTaskRevisions(q))
                .await
                .map_err(unavailable)?;
            check(page.result, &page.detail)?;
            let mut items = page.rows;
            {
                let state = ctx.store.read();
                for r in &mut items {
                    r.actor_username = r
                        .actor_user_id
                        .and_then(|id| state.user(id))
                        .map(|u| u.username.clone());
                }
            }
            read(Page {
                items,
                next_cursor: page.next_cursor.map(|c| c.to_string()),
                has_more: page.has_more,
            })
        }
        TaskHistoryKind::Evals => {
            let cursor = match x.paging.cursor.as_deref() {
                Some(c) => Some(c.parse::<TaskEvalCursor>().map_err(|e| invalid("cursor", e))?),
                None => None,
            };
            let tz = tasks.options().tz;
            let day = |us: Option<i64>| us.and_then(|u| crate::tasks::clock::day_of(tz, u));
            let q = TaskEvalsQuery {
                request_id: link.query_id(),
                funds,
                task_id: x.task_id,
                account: x.account,
                day_from: day(x.from_us),
                day_to: day(x.to_us),
                cursor,
                limit,
            };
            let page: TaskEvalsPage = link.query(&DataQuery::SystemTaskEvals(q)).await.map_err(unavailable)?;
            check(page.result, &page.detail)?;
            read(Page {
                items: page.rows,
                next_cursor: page.next_cursor.map(|c| c.to_string()),
                has_more: page.has_more,
            })
        }
    }
}

#[cfg(test)]
#[path = "task_tests.rs"]
mod tests;
