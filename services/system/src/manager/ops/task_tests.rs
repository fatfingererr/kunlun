//! The task writes against a state: revisions, refusals, removals, and what the publications
//! carry.

use std::collections::BTreeMap;

use kunlun_common::directory::{PublishReason, TradingEntry};
use kunlun_common::manager::model::{FundStatus, TaskRevisionRow};
use kunlun_common::manager::ManagerError;
use kunlun_common::task::{Goal, GoalCmp, TaskGoals, TaskStatus};
use serde_json::{json, Value};

use super::*;
use crate::directory::publication::{full_views_with, patched_trading, Publication, PublicationMeta};
use crate::tasks::book::{removals, Removal, TaskHead, T_TASK, T_TASK_ACCOUNT};
use crate::tasks::testkit::*;
use crate::tasks::TaskPublish;

/// 2026-11-11 10:00 Asia/Shanghai.
const NOW: i64 = 1_794_362_400_000_000;
const DAY_US: i64 = 86_400_000_000;

fn why(e: &ManagerError) -> (u32, Option<&str>) {
    (e.code, e.reason.as_deref())
}

fn refused(r: Result<Prepared, ManagerError>) -> ManagerError {
    match r {
        Ok(p) => panic!("not refused: {}", p.result),
        Err(e) => e,
    }
}

fn revision(ws: &kunlun_common::system_store::WriteSet) -> TaskRevisionRow {
    let rows = &ws.inserts[T_TASK_REVISION];
    assert_eq!(rows.len(), 1, "one revision row per write");
    let mut v = Value::Object(rows[0].clone());
    if v["actor_role"] == "system" {
        v["actor_role"] = Value::Null;
    }
    serde_json::from_value(v).unwrap()
}

/// Creates a task on 2026-11-11 and returns its id.
fn created(state: &mut State, x: TaskCreate) -> u64 {
    let p = run(state, create_prepare(write_env("2026-11-11"), x), NOW).unwrap();
    apply(state, &p, NOW);
    p.result["task_id"].as_u64().unwrap()
}

fn update(task_id: u64, rev: u32) -> TaskUpdate {
    TaskUpdate {
        task_id,
        rev,
        market: None,
        symbol: None,
        symbol_name: None,
        goals: None,
        deadline: None,
        note: None,
        add_accounts: vec![],
        remove_accounts: vec![],
        reason: None,
    }
}

fn task(state: &State, id: u64) -> &TaskRecord {
    state.tasks().get(id).unwrap()
}

/// Sets the status of `account` on task `id` as a judgement would.
fn judged(state: &mut State, id: u64, account: &str, status: TaskStatus, eval_day: &str) {
    let t = task(state, id).clone();
    let mut a = t.assignments[&acct(account)].clone();
    a.state.status = status;
    a.state.last_eval_day = Some(day(eval_day));
    a.ended_us = status.is_final().then_some(NOW);
    let seq = state.head_seq() + 1;
    state.apply(
        &[Change::Task(Box::new(TaskWrite {
            head: t.head.clone(),
            head_changed: false,
            assignments: vec![a],
            meta: None,
        }))],
        seq,
    );
}

#[test]
fn a_creation_writes_the_task_its_accounts_and_one_full_revision() {
    let mut state = state();
    let p = run(
        &state,
        create_prepare(
            write_env("2026-11-11"),
            new_task("600519", qty_goal(20_000), "2026-11-15", &[A2, A1]),
        ),
        NOW,
    )
    .unwrap();
    assert!(
        matches!(p.notices.as_slice(), [Notice::Task(n)] if n.event.cause == TaskChangeCause::Created && n.event.task_id == 1 && n.op == Some(RevisionOp::Create))
    );
    let ws = apply(&mut state, &p, NOW);
    assert_eq!(
        (
            ws.upserts[T_TASK].len(),
            ws.upserts[T_TASK_ACCOUNT].len(),
            ws.inserts["audit_log"].len()
        ),
        (1, 2, 1)
    );
    let r = revision(&ws);
    assert_eq!(
        (r.task_id, r.rev, r.op, r.changed.len(), r.substantive),
        (1, 1, RevisionOp::Create, 0, false)
    );
    assert_eq!(
        (
            r.content.accounts.clone(),
            r.content.content.symbol.as_str(),
            r.content.state
        ),
        (vec![acct(A1), acct(A2)], "600519", TaskState::Open)
    );
    assert_eq!(
        (r.actor_user_id, r.request_id.as_deref(), r.created_us),
        (Some(2), Some("r-1"), NOW)
    );
    assert_eq!(ws.inserts[T_TASK_REVISION][0]["actor_role"], json!("manager"));
    // The rows read back as the records the state holds.
    let t = task(&state, 1);
    assert_eq!(TaskHead::from_row(&ws.upserts[T_TASK][0]).unwrap(), t.head);
    for row in &ws.upserts[T_TASK_ACCOUNT] {
        let (id, a) = TaskAssignment::from_row(row).unwrap();
        assert_eq!((id, &a), (1, &t.assignments[&a.full_account]));
        assert_eq!(
            (a.state.status, a.state.judged_from, a.state.status_rev),
            (TaskStatus::InProgress, day("2026-11-11"), 1)
        );
        assert_eq!(row["final"], json!(false));
    }
    let v = &p.result;
    assert_eq!(
        (
            v["rev"].clone(),
            v["created_by"].clone(),
            v["last_trading_day"].clone(),
            v["accounts"].as_array().unwrap().len()
        ),
        (json!(1), json!("mgr01"), json!("2026-11-13"), 2)
    );
    assert_eq!(
        (
            v["last_revision"]["op"].clone(),
            v["last_revision"]["by"].clone(),
            v["counts"].clone()
        ),
        (
            json!("create"),
            json!("mgr01"),
            json!({"in_progress": 2, "achieved": 0, "missed": 0})
        )
    );
    assert_eq!(state.tasks().next_task_id(), 2);
}

#[test]
fn every_refusal_of_a_creation_names_its_reason() {
    let mut state = state();
    let try_create = |state: &State, env: WriteEnv, x: TaskCreate| refused(run(state, create_prepare(env, x), NOW));
    let ok = || new_task("600519", qty_goal(20_000), "2026-11-15", &[A1]);
    let e = try_create(
        &state,
        write_env("2026-11-11"),
        TaskCreate {
            deadline: day("2026-11-10"),
            ..ok()
        },
    );
    assert_eq!(why(&e), (4106, Some("deadline_past")));
    let e = try_create(
        &state,
        write_env("2026-11-11"),
        TaskCreate {
            accounts: vec![acct(B1)],
            ..ok()
        },
    );
    assert_eq!(why(&e), (4106, Some("account_not_in_fund")));
    assert!(e.message.ends_with("; accounts B0020000001"), "{}", e.message);
    for a in [A3, "B0010000009"] {
        assert_eq!(
            why(&try_create(
                &state,
                write_env("2026-11-11"),
                TaskCreate {
                    accounts: vec![acct(a)],
                    ..ok()
                }
            )),
            (4106, Some("account_not_active")),
            "{a}"
        );
    }
    assert_eq!(
        why(&try_create(
            &state,
            write_env("2026-11-11"),
            TaskCreate {
                accounts: vec![acct(A4)],
                ..ok()
            }
        )),
        (4106, Some("market_not_allowed")),
        "an account without the market"
    );
    let fx = TaskCreate {
        market: kunlun_common::market::Market::Fx,
        symbol: "EURUSD".into(),
        accounts: vec![acct(A4)],
        ..ok()
    };
    assert_eq!(
        why(&try_create(&state, write_env("2026-11-11"), fx)),
        (4106, Some("market_not_allowed")),
        "a market not open for tasks"
    );
    assert_eq!(
        why(&try_create(
            &state,
            write_env("2026-11-11"),
            TaskCreate {
                goals: qty_goal(150),
                ..ok()
            }
        )),
        (4106, Some("qty_lot"))
    );
    assert_eq!(
        why(&try_create(
            &state,
            write_env("2026-11-11"),
            TaskCreate {
                goals: TaskGoals::default(),
                ..ok()
            }
        )),
        (4106, Some("no_goal"))
    );
    let mut few = write_env("2026-11-11");
    few.limits.max_accounts_per_task = 1;
    assert_eq!(
        why(&try_create(
            &state,
            few,
            TaskCreate {
                accounts: vec![acct(A1), acct(A2)],
                ..ok()
            }
        )),
        (4106, Some("too_many"))
    );
    assert_eq!(created(&mut state, ok()), 1);
    let e = try_create(
        &state,
        write_env("2026-11-11"),
        TaskCreate {
            accounts: vec![acct(A2), acct(A1)],
            ..ok()
        },
    );
    assert_eq!(why(&e), (4106, Some("overlap")));
    assert!(e.message.ends_with("; accounts B0010000001; tasks 1"), "{}", e.message);
    let mut one = write_env("2026-11-11");
    one.limits.max_open_per_fund = 1;
    assert_eq!(
        why(&try_create(
            &state,
            one,
            new_task("000001", qty_goal(100), "2026-11-15", &[A2])
        )),
        (4106, Some("too_many")),
        "open tasks of the fund"
    );
    assert_eq!(
        try_create(
            &state,
            write_env("2026-11-11"),
            TaskCreate {
                fund: "B009".into(),
                ..ok()
            }
        )
        .code,
        9002
    );
    let mut closed = state.fund("B001").unwrap().clone();
    closed.status = FundStatus::Closed;
    let seq = state.head_seq() + 1;
    state.apply(&[Change::Fund(closed)], seq);
    assert_eq!(
        why(&try_create(
            &state,
            write_env("2026-11-11"),
            new_task("000001", qty_goal(100), "2026-11-15", &[A2])
        )),
        (4106, Some("fund_closed"))
    );
}

#[test]
fn updates_make_one_revision_each_and_reopen_on_a_substantive_change() {
    let mut state = state();
    let id = created(
        &mut state,
        new_task("600519", qty_goal(20_000), "2026-11-15", &[A1, A2]),
    );
    let next =
        |state: &State, today: &str, x: TaskUpdate| run(state, update_prepare(write_env(today), x), NOW + DAY_US);
    // The version lock, writes that change nothing.
    assert_eq!(refused(next(&state, "2026-11-12", update(id, 2))).code, 4103);
    let same = TaskUpdate {
        goals: Some(TaskGoals {
            qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
            ..TaskGoals::default()
        }),
        add_accounts: vec![acct(A1)],
        ..update(id, 1)
    };
    let p = next(&state, "2026-11-12", same).unwrap();
    assert!(
        p.is_unchanged(),
        "the same goals and an account already on the task change nothing"
    );
    assert_eq!(p.result["rev"], 1);

    // A note: a revision that keeps every status.
    judged(&mut state, id, A1, TaskStatus::Achieved, "2026-11-12");
    let p = next(
        &state,
        "2026-11-12",
        TaskUpdate {
            note: Some("分三天".into()),
            ..update(id, 1)
        },
    )
    .unwrap();
    let ws = apply(&mut state, &p, NOW + DAY_US);
    let r = revision(&ws);
    assert_eq!(
        (r.rev, r.op, r.changed.clone(), r.substantive, r.reopened.len()),
        (2, RevisionOp::Update, vec![TaskField::Note], false, 0)
    );
    assert!(!ws.upserts.contains_key(T_TASK_ACCOUNT), "no assignment changed");
    let t = task(&state, id);
    assert_eq!(
        (
            t.head.rev,
            t.assignments[&acct(A1)].state.status,
            t.assignments[&acct(A1)].state.status_rev
        ),
        (2, TaskStatus::Achieved, 1)
    );
    // A deadline in the past only matters to a substantive change.
    let late = next(
        &state,
        "2026-11-16",
        TaskUpdate {
            note: Some("备注".into()),
            ..update(id, 2)
        },
    )
    .unwrap();
    assert!(!late.is_unchanged());
    assert_eq!(
        why(&refused(next(
            &state,
            "2026-11-16",
            TaskUpdate {
                goals: Some(qty_goal(30_000)),
                ..update(id, 2)
            }
        ))),
        (4106, Some("deadline_past"))
    );

    // The goals: every account back to in_progress, judged from today, the achieved one reopened.
    let p = next(
        &state,
        "2026-11-12",
        TaskUpdate {
            goals: Some(qty_goal(30_000)),
            reason: Some("提高".into()),
            ..update(id, 2)
        },
    )
    .unwrap();
    let ws = apply(&mut state, &p, NOW + DAY_US);
    let r = revision(&ws);
    assert_eq!(
        (
            r.rev,
            r.changed.clone(),
            r.substantive,
            r.reopened.clone(),
            r.reason.as_deref()
        ),
        (3, vec![TaskField::Goals], true, vec![acct(A1)], Some("提高"))
    );
    assert_eq!(
        r.content.content.goals,
        qty_goal(30_000),
        "the full content after the change"
    );
    let t = task(&state, id);
    let a1 = &t.assignments[&acct(A1)];
    assert_eq!(
        (a1.state.status, a1.state.status_rev, a1.state.judged_from, a1.ended_us),
        (TaskStatus::InProgress, 3, day("2026-11-12"), None)
    );
    assert_eq!(
        a1.state.last_eval_day,
        Some(day("2026-11-12")),
        "the day's judgement stays"
    );
    let prev = t.last.as_ref().unwrap().prev.clone().unwrap();
    assert_eq!((prev.rev, prev.goals), (2, qty_goal(20_000)));

    // Refusals of an update.
    let e = |x: TaskUpdate| why(&refused(next(&state, "2026-11-12", x))).1.map(str::to_string);
    assert_eq!(
        e(TaskUpdate {
            add_accounts: vec![acct(A3)],
            ..update(id, 3)
        })
        .as_deref(),
        Some("account_not_active")
    );
    assert_eq!(
        e(TaskUpdate {
            add_accounts: vec![acct(B1)],
            ..update(id, 3)
        })
        .as_deref(),
        Some("account_not_in_fund")
    );
    assert_eq!(
        e(TaskUpdate {
            market: Some(kunlun_common::market::Market::Fx),
            symbol: Some("EURUSD".into()),
            ..update(id, 3)
        })
        .as_deref(),
        Some("market_not_allowed")
    );
    assert_eq!(
        e(TaskUpdate {
            goals: Some(TaskGoals::default()),
            ..update(id, 3)
        })
        .as_deref(),
        Some("no_goal")
    );
    assert_eq!(
        e(TaskUpdate {
            goals: Some(qty_goal(150)),
            ..update(id, 3)
        })
        .as_deref(),
        Some("qty_lot")
    );
    assert_eq!(
        refused(next(
            &state,
            "2026-11-12",
            TaskUpdate {
                symbol: Some("60051".into()),
                ..update(id, 3)
            }
        ))
        .code,
        4005
    );
    // Moving to a symbol where an account has another unfinished task.
    let other = created(&mut state, new_task("000001", qty_goal(100), "2026-11-15", &[A1]));
    let e = refused(next(
        &state,
        "2026-11-12",
        TaskUpdate {
            symbol: Some("600519".into()),
            ..update(other, 1)
        },
    ));
    assert_eq!(why(&e), (4106, Some("overlap")));
    assert!(
        e.message.ends_with(&format!("; accounts {A1}; tasks {id}")),
        "{}",
        e.message
    );
}

#[test]
fn removed_accounts_leave_and_a_removed_task_takes_no_writes() {
    let mut state = state();
    let id = created(
        &mut state,
        new_task("600519", qty_goal(20_000), "2026-11-15", &[A1, A2]),
    );
    let rm = |accounts: &[&str], rev: u32| TaskRemove {
        task_id: id,
        rev,
        accounts: accounts.iter().map(|a| acct(a)).collect(),
        reason: None,
    };
    let p = run(&state, remove_prepare(write_env("2026-11-11"), rm(&[B1], 1)), NOW).unwrap();
    assert!(p.is_unchanged(), "an account not on the task");
    let p = run(&state, remove_prepare(write_env("2026-11-11"), rm(&[A2], 1)), NOW).unwrap();
    let ws = apply(&mut state, &p, NOW);
    let r = revision(&ws);
    assert_eq!(
        (
            r.op,
            r.changed.clone(),
            r.content.removed.clone(),
            r.content.accounts.clone()
        ),
        (
            RevisionOp::Update,
            vec![TaskField::Accounts],
            vec![acct(A2)],
            vec![acct(A1)]
        )
    );
    let a2 = &task(&state, id).assignments[&acct(A2)];
    assert_eq!(
        (a2.state.removed, a2.state.removed_rev, a2.ended_us),
        (true, Some(2), Some(NOW))
    );
    assert_eq!(p.result["counts"]["in_progress"], 1);
    assert_eq!(
        p.result["accounts"].as_array().unwrap().len(),
        1,
        "removed accounts are not listed"
    );
    // Added again: the same row starts over.
    let p = run(
        &state,
        update_prepare(
            write_env("2026-11-13"),
            TaskUpdate {
                add_accounts: vec![acct(A2)],
                ..update(id, 2)
            },
        ),
        NOW + 2 * DAY_US,
    )
    .unwrap();
    apply(&mut state, &p, NOW + 2 * DAY_US);
    let a2 = &task(&state, id).assignments[&acct(A2)];
    assert_eq!(
        (
            a2.state.removed,
            a2.state.assigned_rev,
            a2.state.status_rev,
            a2.state.judged_from,
            a2.last_eval.is_none(),
            a2.ended_us
        ),
        (false, 3, 3, day("2026-11-13"), true, None)
    );
    // The whole task.
    let p = run(
        &state,
        remove_prepare(write_env("2026-11-13"), rm(&[], 3)),
        NOW + 2 * DAY_US,
    )
    .unwrap();
    assert!(
        matches!(p.notices.as_slice(), [Notice::Task(n)] if n.event.cause == TaskChangeCause::Removed && n.op == Some(RevisionOp::Remove))
    );
    let ws = apply(&mut state, &p, NOW + 2 * DAY_US);
    let r = revision(&ws);
    assert_eq!(
        (r.op, r.content.state, r.content.accounts.len(), r.content.removed.len()),
        (RevisionOp::Remove, TaskState::Removed, 0, 2)
    );
    let t = task(&state, id);
    assert_eq!(
        (t.head.state, t.head.rev, t.head.closed_us),
        (TaskState::Removed, 4, Some(NOW + 2 * DAY_US))
    );
    assert!(t.assignments.values().all(|a| a.state.removed));
    assert_eq!(
        why(&refused(run(
            &state,
            update_prepare(
                write_env("2026-11-13"),
                TaskUpdate {
                    note: Some("x".into()),
                    ..update(id, 4)
                }
            ),
            NOW
        ))),
        (5104, None)
    );
    assert_eq!(
        refused(run(&state, remove_prepare(write_env("2026-11-13"), rm(&[], 4)), NOW)).code,
        5104
    );
    assert_eq!(
        refused(run(&state, remove_prepare(write_env("2026-11-13"), rm(&[], 3)), NOW)).code,
        5104,
        "removed before stale"
    );
    // A removed task frees its accounts for the symbol.
    assert!(run(
        &state,
        create_prepare(
            write_env("2026-11-13"),
            new_task("600519", qty_goal(100), "2026-11-15", &[A1])
        ),
        NOW
    )
    .is_ok());
}

#[test]
fn closing_an_account_or_a_fund_removes_its_assignments_as_system_revisions() {
    let mut state = state();
    let t1 = created(
        &mut state,
        new_task("600519", qty_goal(20_000), "2026-11-15", &[A1, A2]),
    );
    let t2 = created(&mut state, new_task("000001", qty_goal(100), "2026-11-15", &[A1]));
    let r = removals(&state, Removal::Account(acct(A2)), NOW);
    assert_eq!((r.changes.len(), r.rows.len()), (1, 1));
    assert_eq!(
        (
            r.rows[0]["op"].clone(),
            r.rows[0]["reason"].clone(),
            r.rows[0]["actor_role"].clone(),
            r.rows[0]["task_id"].clone()
        ),
        (json!("system"), json!("account_closed"), json!("system"), json!(t1))
    );
    kunlun_system_schema::table(T_TASK_REVISION)
        .unwrap()
        .check_row(kunlun_system_schema::RowOp::Insert, &r.rows[0])
        .unwrap();
    assert!(
        matches!(r.notices.as_slice(), [Notice::Task(n)] if n.event.cause == TaskChangeCause::Updated && n.op == Some(RevisionOp::System) && n.event.rev == 2)
    );
    let seq = state.head_seq() + 1;
    state.apply(&r.changes, seq);
    let t = task(&state, t1);
    assert_eq!(
        (
            t.head.rev,
            t.head.state,
            t.head.updated_by,
            t.assignments[&acct(A2)].state.removed
        ),
        (2, TaskState::Open, None, true)
    );
    assert_eq!(
        t.last.as_ref().map(|m| (m.op, m.reason.clone())),
        Some((RevisionOp::System, Some("account_closed".into())))
    );
    let r = removals(&state, Removal::Fund("B001"), NOW);
    assert_eq!(
        r.rows.iter().map(|x| x["reason"].clone()).collect::<Vec<_>>(),
        [json!("fund_closed"), json!("fund_closed")]
    );
    assert!(r
        .notices
        .iter()
        .all(|n| matches!(n, Notice::Task(n) if n.event.cause == TaskChangeCause::Removed)));
    let seq = state.head_seq() + 1;
    state.apply(&r.changes, seq);
    assert!([t1, t2]
        .iter()
        .all(|id| task(&state, *id).head.state == TaskState::Removed));
    assert!(
        removals(&state, Removal::Fund("B001"), NOW).rows.is_empty(),
        "a removed task is not removed again"
    );
}

fn meta(generation: u64, reason: PublishReason, base: Option<u64>) -> PublicationMeta {
    PublicationMeta {
        generation,
        published_us: NOW,
        reason,
        base_generation: base,
        actor_user_id: None,
        ledger_hwm: 0,
        effective_days: BTreeMap::new(),
    }
}

fn entry<'a>(p: &'a Publication, a: &str) -> &'a TradingEntry {
    p.trading_entry(&acct(a)).unwrap()
}

#[test]
fn publications_carry_the_tasks_only_while_enabled() {
    let mut state = state();
    let id = created(
        &mut state,
        new_task("600519", qty_goal(20_000), "2026-11-15", &[A1, A2]),
    );
    let publish = TaskPublish {
        show_closed_us: 7 * DAY_US,
        max_per_account: 50,
        calendar: calendar(),
    };
    let (auth, trading) = full_views_with(&state, None, Some(&publish), NOW);
    let full = Publication::build(meta(5, PublishReason::Scheduled, None), auth, trading, vec![]).unwrap();
    let tasks = &entry(&full, A1).tasks;
    assert_eq!(
        (
            tasks.len(),
            tasks[0].task_id,
            tasks[0].rev,
            tasks[0].created_by.as_str(),
            tasks[0].last_trading_day
        ),
        (1, id, 1, "mgr01", Some(day("2026-11-13")))
    );
    assert!(entry(&full, B1).tasks.is_empty());
    let a1 = state.account(&acct(A1)).unwrap();
    assert!(full.carries(a1, None), "the tasks are not the account's own state");
    // Disabled: no tasks at all, and the digest of a view without tasks.
    let (auth, trading) = full_views_with(&state, None, None, NOW);
    let bare = Publication::build(
        meta(5, PublishReason::Scheduled, None),
        auth.clone(),
        trading.clone(),
        vec![],
    )
    .unwrap();
    assert!(bare.trading_entries().all(|e| e.tasks.is_empty()));
    let (_, plain) = crate::directory::publication::full_views(&state, None);
    assert_eq!(
        bare.digests().trading,
        Publication::build(meta(5, PublishReason::Scheduled, None), auth, plain, vec![])
            .unwrap()
            .digests()
            .trading
    );
    assert!(
        patched_trading(&full, &state, Some(&publish), NOW).is_none(),
        "nothing changed"
    );

    // A substantive change: a task publication replaces A1's and A2's tasks only.
    let p = run(
        &state,
        update_prepare(
            write_env("2026-11-11"),
            TaskUpdate {
                goals: Some(qty_goal(30_000)),
                ..update(id, 1)
            },
        ),
        NOW,
    )
    .unwrap();
    apply(&mut state, &p, NOW);
    let (trading, changed) = patched_trading(&full, &state, Some(&publish), NOW).unwrap();
    assert_eq!(changed, vec![acct(A1), acct(A2)]);
    let task_pub = Publication::build(
        meta(6, PublishReason::Task, Some(full.source_generation())),
        full.auth_entries().cloned().collect(),
        trading,
        vec![],
    )
    .unwrap();
    assert_eq!(
        task_pub.pushed_views(),
        &[kunlun_common::directory::DirectoryView::Trading]
    );
    assert_eq!(
        task_pub.carried_from(kunlun_common::directory::DirectoryView::Auth),
        Some(5)
    );
    assert_eq!(task_pub.source_generation(), 5);
    let e = &entry(&task_pub, A1).tasks[0];
    assert_eq!(
        (
            e.rev,
            e.substantive,
            e.changed.clone(),
            e.prev.as_ref().map(|p| (p.rev, p.goals.clone()))
        ),
        (2, true, vec![TaskField::Goals], Some((1, qty_goal(20_000))))
    );
    assert_eq!(task_pub.digests().auth, full.digests().auth);
    // Turned off: the tasks go away.
    let (_, changed) = patched_trading(&task_pub, &state, None, NOW).unwrap();
    assert_eq!(changed.len(), 2);

    // A final assignment stays show_closed_days after it ended.
    judged(&mut state, id, A1, TaskStatus::Achieved, "2026-11-12");
    let shown = publish.entries(&state, NOW + 7 * DAY_US);
    assert_eq!(shown[&acct(A1)][0].status, TaskStatus::Achieved);
    let later = publish.entries(&state, NOW + 7 * DAY_US + 1);
    assert!(!later.contains_key(&acct(A1)) && later.contains_key(&acct(A2)));
    let few = TaskPublish {
        max_per_account: 1,
        ..publish.clone()
    };
    let other = created(&mut state, new_task("000001", qty_goal(100), "2026-11-14", &[A1]));
    let listed = few.entries(&state, NOW);
    assert_eq!(
        listed[&acct(A1)].iter().map(|e| e.task_id).collect::<Vec<_>>(),
        [other],
        "open ones first, at most the limit"
    );
}
