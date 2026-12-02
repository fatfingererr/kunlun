//! What the tasks look like outside kunlun-system: the manager protocol's [`TaskView`] and
//! [`TaskSummary`], and the [`TaskEntry`] list of every account's `trading` directory entry
//! ([`TaskPublish`]).
//!
//! | Field | From |
//! |---|---|
//! | `created_by`, `updated_by`, `last_revision.by` | usernames of the users' ids (`user {id}` for a user no longer known) |
//! | `updated_us` | the newest revision, or the newest judgement when later |
//! | `last_trading_day` | A-shares only: the deadline, or the last weekday before it that is not a known holiday ([`TaskCalendar`]: kunlun-quote's `upcoming_holidays` when its link answers, weekends only otherwise) |
//! | `counts` | the assignments still on the task |
//! | `rev_us`, `changed`, `substantive`, `prev` of a [`TaskEntry`] | the task's newest revision; `prev` only after a substantive change |
//!
//! A `trading` entry carries the account's assignments that are on a task and `in_progress`,
//! and those that became final within `[tasks] show_closed_days`; `in_progress` ones first, then
//! by deadline and task, at most `[tasks] max_per_account_view`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use chrono::{Datelike, NaiveDate, Weekday};
use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{TaskAssignmentView, TaskRevisionInfo, TaskSummary, TaskView};
use kunlun_common::market::Market;
use kunlun_common::risk::QtyUnit;
use kunlun_common::task::{day_before, days_between, TaskCounts, TaskDay, TaskEntry, TaskState};
use tracing::warn;

use super::book::{TaskAssignment, TaskRecord};
use crate::store::State;

/// Days searched back from a deadline for its last trading day.
const LAST_DAY_SEARCH: usize = 31;

/// The A-share holidays kunlun-system knows (kunlun-quote's `upcoming_holidays`).
#[derive(Debug, Default)]
pub struct TaskCalendar {
    holidays: RwLock<Option<(i64, BTreeSet<NaiveDate>)>>,
}

impl TaskCalendar {
    /// An empty calendar (weekends only).
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Takes the holidays kunlun-quote named at `as_of_us`.
    pub fn set(&self, holidays: impl IntoIterator<Item = NaiveDate>, as_of_us: i64) {
        *self.holidays.write().unwrap_or_else(|p| p.into_inner()) = Some((as_of_us, holidays.into_iter().collect()));
    }

    /// When the holidays were read; `None` before kunlun-quote answered.
    pub fn as_of_us(&self) -> Option<i64> {
        self.holidays
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|(t, _)| *t)
    }

    /// Whether `day` is a trading day of `market` as far as kunlun-system knows: Monday to Friday,
    /// and for A-shares not one of kunlun-quote's upcoming holidays.
    pub fn is_trading_day(&self, market: Market, day: NaiveDate) -> bool {
        let weekend = matches!(day.weekday(), Weekday::Sat | Weekday::Sun);
        if weekend || market != Market::CnA {
            return !weekend;
        }
        let held = self.holidays.read().unwrap_or_else(|p| p.into_inner());
        !held.as_ref().is_some_and(|(_, h)| h.contains(&day))
    }

    /// The last trading day of `market` on or before `deadline`: A-shares only.
    pub fn last_trading_day(&self, market: Market, deadline: TaskDay) -> Option<TaskDay> {
        if market != Market::CnA {
            return None;
        }
        let held = self.holidays.read().unwrap_or_else(|p| p.into_inner());
        let holidays = held.as_ref().map(|(_, h)| h);
        let mut day = deadline;
        for _ in 0..LAST_DAY_SEARCH {
            let d = day.date();
            let weekend = matches!(d.weekday(), Weekday::Sat | Weekday::Sun);
            if !weekend && !holidays.is_some_and(|h| h.contains(&d)) {
                return Some(day);
            }
            day = day_before(day)?;
        }
        None
    }
}

/// The username of user `id`.
pub fn username(state: &State, id: u64) -> String {
    state
        .user(id)
        .map_or_else(|| format!("user {id}"), |u| u.username.clone())
}

/// What the views read besides the task.
pub struct ViewCtx<'a> {
    /// The state.
    pub state: &'a State,
    /// Today (the tasks' clock).
    pub today: TaskDay,
    /// The holidays.
    pub calendar: &'a TaskCalendar,
}

/// The view of one account of a task (without the live figures).
pub fn assignment_view(state: &State, a: &TaskAssignment) -> TaskAssignmentView {
    let s = &a.state;
    TaskAssignmentView {
        full_account: a.full_account,
        account_name: state
            .account(&a.full_account)
            .map(|x| x.name.clone())
            .unwrap_or_default(),
        status: s.status,
        assigned_rev: s.assigned_rev,
        status_rev: s.status_rev,
        judged_from: s.judged_from,
        assigned_us: a.assigned_us,
        ended_us: a.ended_us,
        removed: s.removed,
        removed_rev: s.removed_rev,
        baseline: a.baseline.clone(),
        last_eval: a.last_eval.clone(),
        live: None,
        live_error: None,
    }
}

fn updated_us(t: &TaskRecord) -> i64 {
    t.assignments
        .values()
        .filter_map(|a| a.last_eval.as_ref().map(|e| e.at_us))
        .fold(t.head.updated_us, i64::max)
}

/// The view of task `t` (removed accounts listed when `include_removed`).
pub fn task_view(cx: &ViewCtx<'_>, t: &TaskRecord, include_removed: bool) -> TaskView {
    let h = &t.head;
    let last = t.last_revision();
    let (on, off): (Vec<&TaskAssignment>, Vec<&TaskAssignment>) =
        t.assignments.values().partition(|a| !a.state.removed);
    TaskView {
        task_id: h.task_id,
        rev: h.rev,
        fund: h.fund_code.clone(),
        state: h.state,
        content: h.content.clone(),
        qty_unit: QtyUnit::for_market(h.content.market),
        last_trading_day: cx.calendar.last_trading_day(h.content.market, h.content.deadline),
        created_us: h.created_us,
        created_by: username(cx.state, h.created_by),
        updated_us: updated_us(t),
        updated_by: h.updated_by.map(|id| username(cx.state, id)),
        closed_us: h.closed_us,
        last_revision: TaskRevisionInfo {
            rev: last.rev,
            op: last.op,
            changed: last.changed.clone(),
            at_us: last.at_us,
            by: last.by.map(|id| username(cx.state, id)),
            reason: last.reason.clone(),
        },
        counts: TaskCounts::of(t.assignments.values().map(|a| &a.state)),
        accounts: on.into_iter().map(|a| assignment_view(cx.state, a)).collect(),
        removed_accounts: if include_removed {
            off.into_iter().map(|a| assignment_view(cx.state, a)).collect()
        } else {
            Vec::new()
        },
    }
}

/// The `task.list` row of task `t`.
pub fn task_summary(cx: &ViewCtx<'_>, t: &TaskRecord) -> TaskSummary {
    let h = &t.head;
    TaskSummary {
        task_id: h.task_id,
        fund: h.fund_code.clone(),
        rev: h.rev,
        content: h.content.clone(),
        last_trading_day: cx.calendar.last_trading_day(h.content.market, h.content.deadline),
        days_left: days_between(cx.today, h.content.deadline),
        state: h.state,
        counts: TaskCounts::of(t.assignments.values().map(|a| &a.state)),
        last_eval_day: t
            .assignments
            .values()
            .filter(|a| !a.state.removed)
            .filter_map(|a| a.state.last_eval_day)
            .max(),
        created_by: username(cx.state, h.created_by),
        created_us: h.created_us,
        updated_us: updated_us(t),
    }
}

/// The trading-view entry of account `a` of task `t`.
pub fn task_entry(state: &State, calendar: &TaskCalendar, t: &TaskRecord, a: &TaskAssignment) -> TaskEntry {
    let h = &t.head;
    let c = &h.content;
    let last = t.last_revision();
    TaskEntry {
        task_id: h.task_id,
        rev: h.rev,
        rev_us: last.at_us,
        changed: last.changed.clone(),
        substantive: last.substantive,
        market: c.market,
        symbol: c.symbol.clone(),
        symbol_name: c.symbol_name.clone(),
        ccy: c.ccy,
        goals: c.goals.clone(),
        prev: last.prev.clone().filter(|_| last.substantive),
        deadline: c.deadline,
        last_trading_day: calendar.last_trading_day(c.market, c.deadline),
        note: c.note.clone(),
        status: a.state.status,
        status_rev: a.state.status_rev,
        judged_from: a.state.judged_from,
        assigned_us: a.assigned_us,
        ended_us: a.ended_us,
        created_by: username(state, h.created_by),
        last_eval: a.last_eval.clone(),
    }
}

/// What a publication puts into the `tasks` of the `trading` entries (`[tasks] enabled`).
#[derive(Debug, Clone)]
pub struct TaskPublish {
    /// Final assignments stay this long after they ended (microseconds).
    pub show_closed_us: i64,
    /// Most tasks of one account.
    pub max_per_account: usize,
    /// The holidays.
    pub calendar: Arc<TaskCalendar>,
}

impl TaskPublish {
    /// The settings of `[tasks]` with `calendar`.
    pub fn from_config(cfg: &crate::config::TasksSection, calendar: Arc<TaskCalendar>) -> Self {
        Self {
            show_closed_us: i64::from(cfg.show_closed_days).saturating_mul(86_400_000_000),
            max_per_account: cfg.max_per_account_view,
            calendar,
        }
    }

    /// The `tasks` of every account that has some, at `now_us`.
    pub fn entries(&self, state: &State, now_us: i64) -> BTreeMap<FullAccount, Vec<TaskEntry>> {
        let mut out: BTreeMap<FullAccount, Vec<TaskEntry>> = BTreeMap::new();
        for t in state.tasks().iter().filter(|t| t.head.state != TaskState::Removed) {
            for a in t.assignments.values().filter(|a| !a.state.removed) {
                let shown = !a.state.status.is_final()
                    || a.ended_us
                        .is_none_or(|e| e >= now_us.saturating_sub(self.show_closed_us));
                if shown {
                    out.entry(a.full_account)
                        .or_default()
                        .push(task_entry(state, &self.calendar, t, a));
                }
            }
        }
        for (account, list) in out.iter_mut() {
            list.sort_by(|x, y| {
                (x.status.is_final(), x.deadline, x.task_id).cmp(&(y.status.is_final(), y.deadline, y.task_id))
            });
            if list.len() > self.max_per_account {
                warn!(
                    "system.tasks: view.truncated account={account} tasks={} shown={}",
                    list.len(),
                    self.max_per_account
                );
                list.truncate(self.max_per_account);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> TaskDay {
        s.parse().unwrap()
    }

    #[test]
    fn the_last_trading_day_skips_weekends_and_known_holidays() {
        let c = TaskCalendar::new();
        assert_eq!(
            c.last_trading_day(Market::CnA, d("2026-11-15")),
            Some(d("2026-11-13")),
            "Sunday → Friday"
        );
        assert_eq!(c.last_trading_day(Market::CnA, d("2026-11-13")), Some(d("2026-11-13")));
        assert_eq!(c.last_trading_day(Market::Fx, d("2026-11-15")), None);
        c.set([NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()], 1);
        assert_eq!(c.last_trading_day(Market::CnA, d("2027-01-01")), Some(d("2026-12-31")));
        assert_eq!(c.as_of_us(), Some(1));
    }

    #[test]
    fn trading_days_are_weekdays_without_the_known_a_share_holidays() {
        let c = TaskCalendar::new();
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert!(c.is_trading_day(Market::CnA, day(2026, 11, 27)), "a Friday");
        assert!(
            !c.is_trading_day(Market::CnA, day(2026, 11, 28)) && !c.is_trading_day(Market::Fx, day(2026, 11, 29)),
            "the weekend"
        );
        assert!(c.is_trading_day(Market::CnA, day(2027, 1, 1)), "no holiday known yet");
        c.set([day(2027, 1, 1)], 1);
        assert!(!c.is_trading_day(Market::CnA, day(2027, 1, 1)));
        assert!(
            c.is_trading_day(Market::Fx, day(2027, 1, 1)),
            "the A-share holidays only"
        );
    }
}
