//! The tasks of the `trading` view in one account process: the mock system pushes views with
//! tasks, the mock dispatch reads query kind 11 and receives notification kind 7; a restart
//! answers from the last-applied view.

mod support;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{DirectoryPush, PublicationHeader, PublishReason, TradingEntry, ViewData};
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::position::Ccy;
use kunlun_common::task::{Goal, GoalCmp, TaskChanged, TaskEntry, TaskField, TaskGoals, TaskStatus, Tasks};
use kunlun_common::wire::client::{NotificationKind, QueryBody, QueryKind};
use kunlun_common::wire::link::{DownBody, Target};

use support::*;

fn with_directory(t: String) -> String {
    t + "\n[directory]\nenabled = true\n"
}

/// Task `task_id` at revision `rev`: at least `qty` shares of 600519 by 2026-11-15.
fn task(task_id: u64, rev: u32, qty: i64) -> TaskEntry {
    TaskEntry {
        task_id,
        rev,
        rev_us: 1_762_913_100_000_000 + i64::from(rev),
        changed: if rev > 1 { vec![TaskField::Goals] } else { Vec::new() },
        substantive: rev > 1,
        market: Market::CnA,
        symbol: "600519".into(),
        symbol_name: Some("贵州茅台".into()),
        ccy: Ccy::CNY,
        goals: TaskGoals {
            qty: Some(Goal::new(GoalCmp::Gte, qty)),
            ..TaskGoals::default()
        },
        prev: None,
        deadline: "2026-11-15".parse().unwrap(),
        last_trading_day: Some("2026-11-13".parse().unwrap()),
        note: Some("分三天建仓".into()),
        status: TaskStatus::InProgress,
        status_rev: rev,
        judged_from: "2026-11-12".parse().unwrap(),
        assigned_us: 1_762_826_520_000_000,
        ended_us: None,
        created_by: "mgr_a001".into(),
        last_eval: None,
    }
}

/// Publication `generation` (reason `task`) with account 1 holding `tasks` and account 2 none.
fn view(generation: u64, tasks: Vec<TaskEntry>) -> DirectoryPush {
    let header = PublicationHeader {
        generation,
        published_us: chrono::Utc::now().timestamp_micros(),
        reason: PublishReason::Task,
        base_generation: None,
        ledger_hwm: 0,
        effective_days: BTreeMap::new(),
    };
    let entry = |n, tasks| TradingEntry {
        full_account: fa(n),
        status: AccountStatus::Active,
        markets: vec![Market::Fx, Market::CnA],
        name: None,
        risk: None,
        tasks,
    };
    DirectoryPush::build(header, ViewData::Trading(vec![entry(1, tasks), entry(2, Vec::new())])).unwrap()
}

/// Query kind 11 for `n`: the tasks, or the status of a refused query.
async fn tasks(dispatch: &FakeDispatch, n: u32, request_id: u32) -> Result<Tasks, u16> {
    dispatch.query(7, fa(n), request_id, QueryKind::Tasks).await;
    let mut items = Vec::new();
    loop {
        let d = dispatch
            .expect(|d| matches!(&d.body, DownBody::QueryResponse(r) if r.request_id == request_id))
            .await;
        let DownBody::QueryResponse(r) = d.body else {
            unreachable!()
        };
        if r.status != 0 {
            return Err(r.status);
        }
        if let QueryBody::Tasks(v) = r.body {
            items.extend(v);
        }
        if r.is_last {
            return Ok(Tasks::from_items(items).unwrap());
        }
    }
}

/// The next notification kind 7: its target and content.
async fn task_changed(dispatch: &FakeDispatch) -> (Target, TaskChanged) {
    let d = dispatch
        .expect(|d| matches!(&d.body, DownBody::Notification(n) if n.kind == NotificationKind::TaskChanged as u16))
        .await;
    let DownBody::Notification(n) = &d.body else {
        unreachable!()
    };
    assert_eq!(n.market, None);
    (d.target, TaskChanged::parse(&n.text).unwrap())
}

/// Whether a notification kind 7 arrives within `wait`.
async fn no_task_changed(dispatch: &FakeDispatch, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while let Some(d) = dispatch
        .recv_within(deadline.saturating_duration_since(Instant::now()))
        .await
    {
        if matches!(&d.body, DownBody::Notification(n) if n.kind == NotificationKind::TaskChanged as u16) {
            return false;
        }
    }
    true
}

/// Directory subscriptions in the log so far.
fn directory_subscriptions(acct: &AccountProc) -> usize {
    acct.log().matches("directory.consumer: subscribed svc=").count()
}

/// Wait until the log shows more than `n` directory subscriptions.
async fn wait_directory_subscriptions(acct: &AccountProc, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while directory_subscriptions(acct) <= n {
        assert!(
            Instant::now() < deadline,
            "account did not subscribe to the directory\n{}",
            acct.log()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tasks_follow_the_trading_view_and_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let system = FakeSystem::start(1_000, 1_000).await;
    let order = FakeOrder::start().await;
    let acct = AccountProc::start_with(tmp.path(), system.port, order.port, with_directory).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;

    // No view applied yet: kind 11 is not offered.
    assert_eq!(
        tasks(&dispatch, 1, 1).await.unwrap_err(),
        RejectCode::UnsupportedMessage.as_u16()
    );

    // A view with a task for account 1: its sessions hear of it, and kind 11 reads it.
    let ack = system.push_directory(&view(5, vec![task(12, 1, 20_000)])).await;
    assert_eq!(ack["status"], "applied", "{ack}");
    assert_eq!(
        task_changed(&dispatch).await,
        (
            Target::Account(fa(1)),
            TaskChanged {
                generation: 5,
                ids: vec![12]
            }
        )
    );
    let t = tasks(&dispatch, 1, 2).await.unwrap();
    assert_eq!((t.header.generation, t.header.last_eval_day), (5, None));
    assert_eq!(t.entries, [task(12, 1, 20_000)]);
    let none = tasks(&dispatch, 2, 3).await.unwrap();
    assert_eq!(
        (none.header.generation, none.entries.len()),
        (5, 0),
        "account 2 has no task"
    );

    // A revision of task 12 and a new task 15.
    system
        .push_directory(&view(6, vec![task(12, 2, 25_000), task(15, 1, 1_000)]))
        .await;
    assert_eq!(
        task_changed(&dispatch).await,
        (
            Target::Account(fa(1)),
            TaskChanged {
                generation: 6,
                ids: vec![12, 15]
            }
        )
    );
    // A later view with the same tasks tells no one.
    system
        .push_directory(&view(7, vec![task(12, 2, 25_000), task(15, 1, 1_000)]))
        .await;
    assert!(
        no_task_changed(&dispatch, Duration::from_millis(300)).await,
        "the same tasks again tell no one"
    );
    let dir = acct.dir.clone();
    let subscribed = directory_subscriptions(&acct);
    acct.kill().await;

    // A restart answers from the last-applied view, before kunlun-system pushes anything.
    let acct = AccountProc::start_with(&dir, system.port, order.port, with_directory).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    let t = tasks(&dispatch, 1, 4).await.unwrap();
    assert_eq!(t.header.generation, 7);
    assert_eq!(t.entries, [task(12, 2, 25_000), task(15, 1, 1_000)]);

    // The next view is compared with the restored one: task 15 is gone.
    wait_directory_subscriptions(&acct, subscribed).await;
    system.push_directory(&view(8, vec![task(12, 2, 25_000)])).await;
    assert_eq!(
        task_changed(&dispatch).await,
        (
            Target::Account(fa(1)),
            TaskChanged {
                generation: 8,
                ids: vec![15]
            }
        )
    );
    assert_eq!(tasks(&dispatch, 1, 5).await.unwrap().entries, [task(12, 2, 25_000)]);
    acct.kill().await;

    // Without [directory]: kind 11 is not offered.
    let tmp = tempfile::tempdir().unwrap();
    let acct = AccountProc::start(tmp.path(), system.port, order.port).await;
    let dispatch = FakeDispatch::connect(acct.k4_port).await;
    assert_eq!(
        tasks(&dispatch, 1, 6).await.unwrap_err(),
        RejectCode::UnsupportedMessage.as_u16()
    );
    acct.kill().await;
}
