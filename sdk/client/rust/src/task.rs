//! Tasks (任务) as a client sees them: what a manager asked the account to reach in one symbol by
//! a deadline, answered by the account service to query kind 11, and the notification that they
//! changed (kind 7).
//!
//! | What | On the wire | In the SDK |
//! |---|---|---|
//! | The account's tasks | `Query{kind: 11}`, answered with body kind 10 | [`QueryResult::tasks`](crate::QueryResult::tasks): a boxed [`Tasks`] |
//! | Not available | status 4004 and no tasks | [`tasks_not_available`] |
//! | The tasks changed | `Notification{kind: 7}`, `tasks changed generation=1234 ids=12,15` | [`is_task_changed`], [`task_changed`] |
//!
//! A task is read-only for the account: the manager creates and changes it in the manager-app,
//! kunlun-system judges it every day at 08:00 (Asia/Shanghai) on the position at the previous
//! close, and the account service answers from the `trading` view it applied. Every
//! [`TaskEntry`] carries the current revision's goals ([`TaskGoals`]), its deadline, the status of
//! the account's assignment ([`TaskStatus`]; `achieved` and `missed` are final), the goals before
//! a substantive change (`prev`) and the newest daily judgement (`last_eval`, a [`TaskEval`]). How
//! the goals stand now is [`TaskEntry::live_checks`] with the account's live position
//! ([`Holding::live`]).
//!
//! The account service sends notification kind 7 to every session of the account when it applied
//! a `trading` view in which the account's tasks differ (a task added, a new revision, a status, a
//! new judgement, a task gone); a client reads query kind 11 again. The notification is a signal,
//! not something to show. Its `generation` is that of the view; an answer whose
//! [`TasksHeader::generation`] is lower was read before that view ([`tasks_cover_change`]).
//!
//! Status 4004 means the server does not serve tasks (the account service applies no directory
//! views, or has not applied one yet): show that tasks are not available, not that there are none.
//!
//! ```
//! use kunlun_client::{ is_task_changed, task_changed, NotificationKind, Notification };
//!
//! let n = Notification { kind: NotificationKind::TaskChanged as u16, market: None, ts_ms: 1, text: "tasks changed generation=1234 ids=12,15".into() };
//! assert!(is_task_changed(&n));
//! let c = task_changed(&n).unwrap();
//! assert_eq!((c.generation, c.ids), (1234, vec![12, 15]));
//! ```

use kunlun_common::error::RejectCode;
use kunlun_common::wire::client::{Notification, NotificationKind, QueryKind};

pub use kunlun_common::task::{Holding, TaskChanged, TaskEntry, TaskEval, TaskGoals, TaskStatus, Tasks, TasksHeader};

use crate::query::QueryResult;

/// Notification kind of [`TaskChanged`]: the account's tasks changed.
pub const TASK_CHANGED_KIND: u16 = NotificationKind::TaskChanged as u16;

/// Whether `n` says the account's tasks changed (notification kind 7).
pub fn is_task_changed(n: &Notification) -> bool {
    n.kind == TASK_CHANGED_KIND
}

/// The view generation and the tasks a notification kind 7 names; `None` for any other
/// notification and for a kind 7 whose text cannot be read (read the tasks again anyway).
pub fn task_changed(n: &Notification) -> Option<TaskChanged> {
    if is_task_changed(n) {
        TaskChanged::parse(&n.text)
    } else {
        None
    }
}

/// Whether `r` is an answer of query kind 11 saying the server does not serve tasks (status
/// 4004): the account service applies no directory views, or has not applied one yet.
pub fn tasks_not_available(r: &QueryResult) -> bool {
    r.kind == QueryKind::Tasks && r.status == RejectCode::UnsupportedMessage.as_u16()
}

/// Whether `tasks` was read from the view a notification kind 7 announced, or a later one.
pub fn tasks_cover_change(tasks: &Tasks, changed: &TaskChanged) -> bool {
    tasks.header.generation >= changed.generation
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::task::TasksHeader;

    fn answer(status: u16, tasks: Option<Tasks>) -> QueryResult {
        let mut r = QueryResult::empty(1, QueryKind::Tasks);
        r.status = status;
        r.tasks = tasks.map(Box::new);
        r
    }

    #[test]
    fn notification_kind_7_names_the_view_and_the_tasks() {
        let changed = TaskChanged {
            generation: 1234,
            ids: vec![12, 15],
        };
        let n = changed.notification(1);
        assert!(is_task_changed(&n));
        assert_eq!(task_changed(&n), Some(changed));
        // Every task of the account gone: no ids.
        let gone = Notification {
            text: "tasks changed generation=1235 ids=".into(),
            ..n.clone()
        };
        assert_eq!(
            task_changed(&gone),
            Some(TaskChanged {
                generation: 1235,
                ids: vec![]
            })
        );
        // Further words are ignored.
        let more = Notification {
            text: "tasks changed generation=7 ids=3 reason=eval".into(),
            ..n.clone()
        };
        assert_eq!(task_changed(&more).map(|c| (c.generation, c.ids)), Some((7, vec![3])));
        let unreadable = Notification {
            text: "tasks changed".into(),
            ..n.clone()
        };
        assert!(is_task_changed(&unreadable));
        assert_eq!(task_changed(&unreadable), None);
        let risk = Notification {
            kind: NotificationKind::RiskChanged as u16,
            ..n.clone()
        };
        assert!(!is_task_changed(&risk));
        assert_eq!(task_changed(&risk), None, "the kind decides, not the text");
        assert_eq!(TASK_CHANGED_KIND, 7);
    }

    #[test]
    fn status_4004_means_tasks_are_not_available() {
        assert!(tasks_not_available(&answer(4004, None)));
        let empty = Tasks {
            header: TasksHeader {
                generation: 3,
                published_us: 1,
                last_eval_day: None,
            },
            entries: vec![],
        };
        assert!(
            !tasks_not_available(&answer(0, Some(empty.clone()))),
            "no tasks is not 'not available'"
        );
        assert!(!tasks_not_available(&answer(6003, None)));
        let mut risk = answer(4004, None);
        risk.kind = QueryKind::RiskPlan;
        assert!(!tasks_not_available(&risk), "only an answer of kind 11");
        // An answer read before the announced view does not cover the change.
        let changed = TaskChanged {
            generation: 4,
            ids: vec![12],
        };
        assert!(!tasks_cover_change(&empty, &changed));
        let newer = Tasks {
            header: TasksHeader {
                generation: 4,
                ..empty.header
            },
            ..empty
        };
        assert!(tasks_cover_change(&newer, &changed));
    }
}
