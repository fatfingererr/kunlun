//! End-to-end scenario of the funds' tasks (任务): a manager gives two accounts of one fund a task
//! in one A-share symbol through the gateway (`task.*`), kunlun-system publishes it with the
//! `trading` view, account answers query kind 11 with each account's tasks and tells the
//! account's sessions about every change with notification kind 7, and kunlun-system judges every
//! assignment each day at 08:00 from kunlun-position's day-open figures (`task_eval`).
//!
//! The tasks' time comes from a clock file ([`ClusterOptions::tasks_clock`]): the test moves the
//! evaluation from day to day while kunlun-position keeps the system clock, so its trading day
//! does not roll during the test. The day-open figures of the symbol (`q_open`, `carry_qty`,
//! `carry_cost`) are the shares moved to an account from the fund's bank, which open the day's
//! position (`share_transfers_all_day`), and `prev_close` comes from kunlun-position's quotes
//! file. A fill changes the account's live figures (`task.get` with `live`) but none of the
//! day-open figures, which take it in only after kunlun-position's next day roll.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use kunlun_client::{task_changed, tasks_cover_change, Describe, Lang, TASK_CHANGED_KIND};
use kunlun_common::directory::{AckStatus, DirectoryView};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::manager::event::{EventBody, TaskChangeCause, TaskChangedEvent};
use kunlun_common::manager::model::{Asset, CostLot, DirectoryStatus, Role, Secret, TaskAssignmentView, TaskView};
use kunlun_common::manager::ops::{
    AccountCreate, DirectoryPublish, FirstManager, FundCreate, FundItem, TaskCreate, TaskGet, TaskHistory, TaskList,
    TaskRemove, TaskUpdate, TransferAllocate,
};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{Amount, Ccy, MarkKind};
use kunlun_common::task::{
    EvalBasis, Goal, GoalCmp, RevisionOp, TaskChanged, TaskDay, TaskEntry, TaskField, TaskGoals, TaskState, TaskStatus,
    Tasks,
};
use kunlun_common::wire::client::Downstream;
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, TestClient};
use kunlun_manager_client::{Events as ManagerEvents, ManagerClient, ManagerEvent};

const T: Duration = Duration::from_secs(30);

/// The fund the test creates, and its two accounts trading A-shares.
const FUND: &str = "B001";
const A1: &str = "B0010000001";
const A2: &str = "B0010000002";
const CLIENT_PASSWORD: &str = "e2e-client-password-1";
/// The fund's first manager.
const MANAGER: &str = "mgr01";
const MANAGER_PASSWORDS: [&str; 2] = ["e2e-manager-password-1", "e2e-manager-password-2"];

const SYMBOL: &str = "600519";
const SYMBOL_NAME: &str = "贵州茅台";

/// Tasks clock at the start: Monday 2026-11-16, 10:00 in Shanghai.
const MONDAY: &str = "2026-11-16T10:00:00+08:00";
/// Just after the 08:00 evaluation slot of Tuesday, Wednesday and Thursday.
const TUESDAY_EIGHT: &str = "2026-11-17T08:00:01+08:00";
const TUESDAY_TEN: &str = "2026-11-17T10:00:00+08:00";
const WEDNESDAY_EIGHT: &str = "2026-11-18T08:00:01+08:00";
const THURSDAY_EIGHT: &str = "2026-11-19T08:00:01+08:00";
/// The task's deadline (Wednesday, included).
const DEADLINE: &str = "2026-11-18";

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

fn px(s: &str) -> Price {
    s.parse().expect("price")
}

fn a(s: &str) -> Amount {
    s.parse().expect("amount")
}

fn day(s: &str) -> TaskDay {
    s.parse().expect("day")
}

fn same_px(p: Option<Price>, want: &str) -> bool {
    p.is_some_and(|p| p.eq_value(&px(want)))
}

fn code_of<T: std::fmt::Debug>(r: &Result<T, kunlun_manager_client::Error>) -> Option<u32> {
    r.as_ref().err().and_then(|e| e.manager_error()).map(|m| m.code)
}

/// The E4106 `reason` of a refused write.
fn reason_of<T: std::fmt::Debug>(r: &Result<T, kunlun_manager_client::Error>) -> Option<String> {
    r.as_ref()
        .err()
        .and_then(|e| e.manager_error())
        .and_then(|m| m.reason.clone())
}

/// Quantity at least `qty`, market value at least `value` (CNY), average cost at most `avg_cost`.
fn goals(qty: i64, value: Option<&str>, avg_cost: &str) -> TaskGoals {
    TaskGoals {
        qty: Some(Goal::new(GoalCmp::Gte, qty)),
        value: value.map(|v| Goal::new(GoalCmp::Gte, a(v))),
        avg_cost: Some(Goal::new(GoalCmp::Lte, px(avg_cost))),
    }
}

/// The task of [`FUND`] in [`SYMBOL`] for `accounts`.
fn create(goals: TaskGoals, deadline: &str, accounts: &[&str]) -> TaskCreate {
    TaskCreate {
        fund: FUND.into(),
        market: Market::CnA,
        symbol: SYMBOL.into(),
        symbol_name: Some(SYMBOL_NAME.into()),
        goals,
        deadline: day(deadline),
        note: Some("两天内建仓".into()),
        accounts: accounts.iter().map(|x| x.parse().expect("account")).collect(),
        reason: None,
    }
}

/// An update of task `task_id` at `rev` that changes nothing yet.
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
        add_accounts: Vec::new(),
        remove_accounts: Vec::new(),
        reason: None,
    }
}

fn get(task_id: u64) -> TaskGet {
    TaskGet {
        task_id,
        live: false,
        include_removed: false,
    }
}

fn history(task_id: u64) -> TaskHistory {
    TaskHistory {
        task_id: Some(task_id),
        ..TaskHistory::default()
    }
}

fn assignment<'a>(v: &'a TaskView, account: &str) -> Result<&'a TaskAssignmentView> {
    v.accounts
        .iter()
        .find(|x| x.full_account.to_string() == account)
        .with_context(|| format!("{account} is not on task {}: {v:?}", v.task_id))
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec()
        .is_some_and(|er| er.exec_type == et && er.client_order_id == cl)
}

/// The directory status once every consumer applied `generation`.
async fn applied_everywhere(client: &ManagerClient, generation: u64) -> Result<DirectoryStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let st = client.directory_status().await?;
        let done = [DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding]
            .iter()
            .all(|v| {
                st.consumers.iter().any(|c| {
                    c.view == *v && c.acked_generation >= Some(generation) && c.status == Some(AckStatus::Applied)
                })
            });
        if done {
            return Ok(st);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "generation {generation} was not applied everywhere: {st:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// kunlun-position's cash-class row of `account` in [`SYMBOL`] once `pred` holds for it.
async fn position_row(
    cluster: &Cluster,
    account: &str,
    what: &str,
    pred: impl Fn(&serde_json::Value) -> bool,
) -> Result<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster
            .position_pnl("symbol", &format!("account={account}&symbol={SYMBOL}"))
            .await?;
        if let Some(r) = rows.iter().find(|r| r["trade_class"] == 0 && pred(r)) {
            return Ok(r.clone());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "kunlun-position never showed {what} for {account}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Fund [`FUND`] (its bank holding CNY 10,000,000.00 and 10,000 shares of [`SYMBOL`] at a cost of
/// 1600.00) with the manager [`MANAGER`] and the accounts [`A1`] and [`A2`]; one publication moves
/// 2,000 shares to [`A1`] (its opening position) and CNY 2,000,000.00 to [`A2`], and kunlun-position
/// books them. The quotes file gives the symbol a previous close of 1700.00.
async fn fund_accounts(cluster: &Cluster, admin: &ManagerClient) -> Result<()> {
    admin
        .fund_create(FundCreate {
            code: FUND.into(),
            name: "Task fund".into(),
            first_manager: Some(FirstManager::New {
                username: MANAGER.into(),
                display_name: String::new(),
                password: Some(Secret::new(MANAGER_PASSWORDS[0])),
            }),
            initial_bank: vec![
                FundItem {
                    asset: Asset::cash(Ccy::CNY),
                    amount_minor: Some(1_000_000_000),
                    qty: None,
                    cost: None,
                },
                FundItem {
                    asset: Asset::stock(SYMBOL),
                    amount_minor: None,
                    qty: Some(10_000),
                    cost: Some(CostLot {
                        px: "1600.00".into(),
                        fee: "0".into(),
                        tax: "0".into(),
                        origin_day: None,
                    }),
                },
            ],
        })
        .await?;
    for (account, name) in [(A1, "Task client one"), (A2, "Task client two")] {
        let created = admin
            .account_create(AccountCreate {
                fund_code: FUND.into(),
                name: name.into(),
                markets: vec![Market::CnA],
                password: Some(Secret::new(CLIENT_PASSWORD)),
            })
            .await?;
        ensure!(created.account.full_account.to_string() == account, "{created:?}");
    }
    // The shares move at the cost basis of the bank's batch.
    admin
        .transfer_allocate(TransferAllocate {
            full_account: A1.parse()?,
            asset: Asset::stock(SYMBOL),
            amount_minor: None,
            qty: Some(2_000),
            cost_basis: Some("1600.00".into()),
            reason: "e2e".into(),
        })
        .await?;
    admin
        .transfer_allocate(TransferAllocate {
            full_account: A2.parse()?,
            asset: Asset::cash(Ccy::CNY),
            amount_minor: Some(200_000_000),
            qty: None,
            cost_basis: None,
            reason: "e2e".into(),
        })
        .await?;
    let published = admin
        .directory_publish(DirectoryPublish {
            confirm_shrink: false,
            reason: "e2e task funding".into(),
        })
        .await?;
    applied_everywhere(admin, published.generation).await?;
    cluster.write_position_quotes(&format!(
        "[[quote]]\nmarket = \"cna\"\nsymbol = \"{SYMBOL}\"\nlast = \"1710.00\"\nprev_close = \"1700.00\"\n"
    ))?;
    position_row(cluster, A1, "2,000 opening shares and the previous close", |r| {
        r["q_open"] == 2_000 && r["qty"] == 2_000 && r["prev_close"] == "1700.00"
    })
    .await?;
    Ok(())
}

/// Query kind 11 once.
async fn tasks_once(c: &TestClient) -> Result<Tasks> {
    let r = c.sdk().context("an SDK client")?.tasks().await?;
    ensure!(r.status == 0, "query kind 11 answered status {}", r.status);
    r.tasks.map(|t| *t).context("an answer without tasks")
}

/// Query kind 11 until the answer satisfies `pred`.
async fn tasks_when(c: &TestClient, what: &str, pred: impl Fn(&Tasks) -> bool) -> Result<Tasks> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let t = tasks_once(c).await;
        if let Ok(tasks) = &t {
            if pred(tasks) {
                return Ok(tasks.clone());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("query kind 11 never showed {what}: {t:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn entry(t: &Tasks, id: u64) -> Result<&TaskEntry> {
    t.entry(id)
        .with_context(|| format!("task {id} is not in the answer: {t:?}"))
}

/// Notification kind 7 of a view newer than `after` that names task `id`.
async fn task_note(c: &TestClient, after: u64, id: u64) -> Result<TaskChanged> {
    c.wait_for(
        &format!("notification 7 of task {id} after generation {after}"),
        T,
        |c| {
            c.messages().into_iter().find_map(|m| match m {
                Downstream::Notification(n) if n.kind == TASK_CHANGED_KIND => {
                    task_changed(&n).filter(|x| x.generation > after && x.ids.contains(&id))
                }
                _ => None,
            })
        },
    )
    .await
}

/// The next `task.changed` event of the manager's session that satisfies `pred`.
async fn task_event(
    events: &mut ManagerEvents,
    what: &str,
    pred: impl Fn(&TaskChangedEvent) -> bool,
) -> Result<TaskChangedEvent> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Some(ManagerEvent::Server { event })) => {
                if let EventBody::TaskChanged(t) = &event.body {
                    if pred(t) {
                        return Ok(t.clone());
                    }
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => bail!("the manager's events ended before {what}"),
            Err(_) => bail!("no task.changed event {what}"),
        }
    }
}

/// `task.get` once every account of `accounts` has a judgement of `on`.
async fn judged(mgr: &ManagerClient, id: u64, on: &str, accounts: &[&str]) -> Result<TaskView> {
    let on = day(on);
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let v = mgr.task_get(get(id)).await?;
        if accounts
            .iter()
            .all(|x| assignment(&v, x).is_ok_and(|s| s.last_eval.as_ref().is_some_and(|e| e.day == on)))
        {
            return Ok(v);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "no judgement of {on} for {accounts:?}: {v:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// [`A2`] buys `qty` of [`SYMBOL`] at `price`; order fills it at that price.
async fn buy_filled(c: &mut TestClient, qty: u64, price: &str) -> Result<()> {
    let client_ref = c.new_limit(SYMBOL, Some(Market::CnA), Side::Buy, qty, px(price));
    let s = c
        .wait_status(client_ref, T, |s| {
            matches!(s.ord_status, OrdStatus::New | OrdStatus::Rejected)
        })
        .await?;
    ensure!(s.ord_status == OrdStatus::New, "the buy was not forwarded: {s:?}");
    let cl = s.client_order_id.clone();
    c.wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
        is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
    })
    .await?;
    Ok(())
}

/// Two accounts, one task, four days of the tasks clock.
///
/// | Tasks clock | Step | [`A1`] (2,000 opening shares) | [`A2`] (cash only) |
/// |---|---|---|---|
/// | Mon 10:00 | the manager creates task r1: qty ≥ 1,000, avg cost ≤ 1650.00, deadline Wed | in progress, judged from Mon | in progress; buys 1,000 (live 1,000, day-open 0) |
/// | Tue 08:00 | evaluation of Tue (Monday's close) | achieved | in progress: the fill is not a day-open figure |
/// | Tue 10:00 | r2: qty ≥ 2,000, value ≥ 3,000,000.00 (substantive); r3: the note | reopened, judged from Tue | in progress, status r2 |
/// | Wed 08:00 | evaluation of Wed under r2 | achieved (value 2,000 × 1700.00) | in progress |
/// | Thu 08:00 | the day after the deadline | (final) | missed; the task is closed |
/// | Thu | the manager removes the task | gone from kind 11 | gone from kind 11 |
///
/// Refusals on the way: E4106 `deadline_past`, `qty_lot` and `overlap`, E4103 on an old
/// revision, E5104 after the removal; `POST /admin/tasks/evaluate` judges nothing twice and
/// refuses a future day.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_is_judged_each_morning_reopened_by_a_change_closed_after_its_deadline_and_removed() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        share_transfers_all_day: true,
        position_quotes: true,
        tasks_clock: Some(MONDAY.into()),
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let (admin, _admin_events) = cluster.manager_client().await?;
        fund_accounts(&cluster, &admin).await?;
        let (mgr, mut events) = cluster.manager_client_as(MANAGER, MANAGER_PASSWORDS[0]).await?;
        mgr.change_password(MANAGER_PASSWORDS[0], MANAGER_PASSWORDS[1]).await?;
        let web1 = cluster.internet_client_as(A1, CLIENT_PASSWORD).await.context("A1 logs in")?;
        let mut web2 = cluster.internet_client_as(A2, CLIENT_PASSWORD).await.context("A2 logs in")?;

        // Before any task: kind 11 answers with the header of the applied view and no task.
        let none = tasks_once(&web2).await?;
        ensure!(none.entries.is_empty() && none.header.generation >= 1 && none.header.last_eval_day.is_none(), "{none:?}");
        let (status, admin_view) = cluster.system_get("/admin/tasks").await?;
        ensure!(status == 200 && admin_view["today"] == "2026-11-16" &&admin_view["clock"].as_str().is_some_and(|c| c.starts_with("file:")), "{admin_view}");

        // Monday 10:00: refusals first, then the task of both accounts.
        let past = mgr.task_create(create(goals(1_000, None, "1650.00"), "2026-11-15", &[A1, A2])).await;
        ensure!(code_of(&past) == Some(4106) && reason_of(&past).as_deref() == Some("deadline_past"), "a deadline before today: {past:?}");
        let odd = mgr.task_create(create(goals(150, None, "1650.00"), DEADLINE, &[A1, A2])).await;
        ensure!(code_of(&odd) == Some(4106) && reason_of(&odd).as_deref() == Some("qty_lot"), "150 shares are not whole lots: {odd:?}");
        let v = mgr.task_create(create(goals(1_000, None, "1650.00"), DEADLINE, &[A1, A2])).await?;
        let id = v.task_id;
        ensure!((v.rev, v.state, v.fund.as_str(), v.created_by.as_str()) == (1, TaskState::Open, FUND, MANAGER), "{v:?}");
        ensure!(v.last_trading_day == Some(day(DEADLINE)) && v.content.symbol_name.as_deref() == Some(SYMBOL_NAME) && v.content.ccy == Ccy::CNY, "{v:?}");
        ensure!((v.counts.in_progress, v.counts.achieved, v.counts.missed) == (2, 0, 0) && v.last_revision.op == RevisionOp::Create, "{v:?}");
        for x in [A1, A2] {
            let s = assignment(&v, x)?;
            ensure!(s.status == TaskStatus::InProgress && (s.assigned_rev, s.status_rev) == (1, 1) && s.judged_from == day("2026-11-16") && s.last_eval.is_none(), "{s:?}");
        }
        ensure!(assignment(&v, A1)?.baseline.as_ref().is_some_and(|b| b.qty == 2_000), "the baseline from kunlun-position: {v:?}");
        let overlap = mgr.task_create(create(goals(500, None, "1650.00"), DEADLINE, &[A1])).await;
        ensure!(code_of(&overlap) == Some(4106) && reason_of(&overlap).as_deref() == Some("overlap"), "A1 already has a task in the symbol: {overlap:?}");
        let created = task_event(&mut events, "of the creation", |e| e.task_id == id).await?;
        ensure!((created.cause, created.rev, created.fund.as_str()) == (TaskChangeCause::Created, 1, FUND), "{created:?}");

        // Both sessions hear of it and read it with kind 11.
        let n1 = task_note(&web1, 0, id).await?;
        let n2 = task_note(&web2, 0, id).await?;
        ensure!(n2.ids == [id], "{n2:?}");
        let t = tasks_when(&web2, "the new task", |t| t.entry(id).is_some()).await?;
        ensure!(tasks_cover_change(&t, &n2), "the answer reads the notified view: {:?} {n2:?}", t.header);
        let e = entry(&t, id)?;
        ensure!((e.rev, e.status, e.status_rev, e.judged_from, e.deadline) == (1, TaskStatus::InProgress, 1, day("2026-11-16"), day(DEADLINE)), "{e:?}");
        ensure!(e.symbol == SYMBOL && e.symbol_name.as_deref() == Some(SYMBOL_NAME) && e.created_by == MANAGER && e.goals == goals(1_000, None, "1650.00"), "{e:?}");
        ensure!(e.last_eval.is_none() && e.prev.is_none() && e.last_trading_day == Some(day(DEADLINE)) && t.entries.len() == 1, "{t:?}");

        // A2 buys 1,000: the live figures show them, the day-open figures do not.
        buy_filled(&mut web2, 1_000, "1700.00").await?;
        position_row(&cluster, A2, "the fill", |r| r["qty"] == 1_000 && r["q_open"] == 0).await?;
        let live = mgr.task_get(TaskGet { task_id: id, live: true, include_removed: false }).await?;
        let l2 = assignment(&live, A2)?.live.as_ref().with_context(|| format!("live figures of {A2}: {live:?}"))?;
        ensure!(l2.qty == 1_000 && l2.goals.qty.as_ref().is_some_and(|c| c.met), "{l2:?}");
        let l1 = assignment(&live, A1)?.live.as_ref().context("live figures of A1")?;
        ensure!(l1.qty == 2_000 && l1.goals.all_met(), "{l1:?}");

        // Tuesday 08:00: Monday's close judged from the day-open figures.
        cluster.set_tasks_clock(TUESDAY_EIGHT)?;
        let v = judged(&mgr, id, "2026-11-17", &[A1, A2]).await?;
        let s1 = assignment(&v, A1)?;
        let e1 = s1.last_eval.as_ref().context("A1 judged")?;
        ensure!(s1.status == TaskStatus::Achieved && s1.ended_us.is_some(), "{s1:?}");
        ensure!((e1.rev, e1.status, e1.qty, e1.late, e1.cost_exact, e1.basis) == (1, TaskStatus::Achieved, 2_000, false, true, EvalBasis::DayOpen), "{e1:?}");
        ensure!(same_px(e1.avg_cost, "1600") && e1.value == Some(a("3400000")) && same_px(e1.mark, "1700.00") && e1.mark_kind == MarkKind::PrevClose, "{e1:?}");
        let s2 = assignment(&v, A2)?;
        let e2 = s2.last_eval.as_ref().context("A2 judged")?;
        ensure!(s2.status == TaskStatus::InProgress && s2.ended_us.is_none(), "{s2:?}");
        ensure!(e2.qty == 0 && e2.avg_cost.is_none() && e2.goals.qty.as_ref().is_some_and(|c| !c.met && c.diff == Some(1_000)), "the fill is not a day-open figure: {e2:?}");
        ensure!((v.state, v.counts.in_progress, v.counts.achieved) == (TaskState::Open, 1, 1), "{v:?}");
        let evals = mgr.task_evals(history(id)).await?;
        ensure!(evals.items.len() == 2, "{evals:?}");
        for r in &evals.items {
            ensure!(r.eval_day == day("2026-11-17") && r.close_day == day("2026-11-16") && r.rev == 1 && r.deadline == day(DEADLINE), "{r:?}");
            ensure!(r.run_id == "2026-11-17#1" && !r.late && r.basis == EvalBasis::DayOpen && r.status_before == TaskStatus::InProgress, "{r:?}");
        }
        let r1 = evals.items.iter().find(|r| r.full_account.to_string() == A1).context("A1's row")?;
        let f = &r1.figures;
        ensure!(r1.status_after == TaskStatus::Achieved && r1.cost_exact, "{r1:?}");
        ensure!((f.day_open.q_open, f.day_open.carry_qty, f.day_open.carry_cost, f.qty) == (2_000, 2_000, a("3200000"), 2_000) && same_px(f.day_open.prev_close, "1700.00"), "{f:?}");
        let r2 = evals.items.iter().find(|r| r.full_account.to_string() == A2).context("A2's row")?;
        ensure!(r2.status_after == TaskStatus::InProgress && r2.figures.day_open.q_open == 0 && r2.figures.qty == 0, "{r2:?}");
        let evaluated = task_event(&mut events, "of the evaluation", |e| e.cause == TaskChangeCause::Evaluated).await?;
        ensure!((evaluated.task_id, evaluated.rev, evaluated.eval_day) == (0, 0, Some(day("2026-11-17"))), "{evaluated:?}");
        let (_, admin_view) = cluster.system_get("/admin/tasks").await?;
        let run = &admin_view["last_run"];
        ensure!(run["day"] == "2026-11-17" && run["written"] == 2 && run["late"] == false && run["manual"] == false, "{admin_view}");
        let (status, again) = cluster.system_post("/admin/tasks/evaluate").await?;
        ensure!(status == 200 && again["day"] == "2026-11-17" && again["written"] == 0 && again["manual"] == true, "a repeat judges nothing: {status} {again}");
        let (status, future) = cluster.system_post("/admin/tasks/evaluate?day=2026-11-20").await?;
        ensure!(status == 400, "a day after today: {status} {future}");
        let n1 = task_note(&web1, n1.generation, id).await?;
        let t = tasks_when(&web1, "A1's judgement", |t| t.entry(id).is_some_and(|e| e.status == TaskStatus::Achieved)).await?;
        ensure!(t.header.last_eval_day == Some(day("2026-11-17")) && entry(&t, id)?.ended_us.is_some(), "{t:?}");
        let n2 = task_note(&web2, n2.generation, id).await?;
        let t = tasks_when(&web2, "A2's judgement", |t| t.entry(id).is_some_and(|e| e.last_eval.as_ref().is_some_and(|x| x.day == day("2026-11-17")))).await?;
        let e = entry(&t, id)?;
        ensure!(e.status == TaskStatus::InProgress && e.last_eval.as_ref().is_some_and(|x| x.qty == 0 && !x.met()), "{e:?}");

        // Tuesday 10:00: a substantive change reopens A1 and starts both from today's close.
        cluster.set_tasks_clock(TUESDAY_TEN)?;
        let raised = goals(2_000, Some("3000000"), "1650.00");
        let v = mgr.task_update(TaskUpdate { goals: Some(raised.clone()), reason: Some("提高目标".into()), ..update(id, 1) }).await?;
        ensure!(v.rev == 2 && v.last_revision.op == RevisionOp::Update && v.last_revision.changed == [TaskField::Goals], "{v:?}");
        ensure!(v.last_revision.by.as_deref() == Some(MANAGER) && v.last_revision.reason.as_deref() == Some("提高目标"), "{:?}", v.last_revision);
        for x in [A1, A2] {
            let s = assignment(&v, x)?;
            ensure!(s.status == TaskStatus::InProgress && s.status_rev == 2 && s.judged_from == day("2026-11-17") && s.ended_us.is_none(), "{s:?}");
        }
        ensure!((v.state, v.counts.in_progress, v.content.goals.clone()) == (TaskState::Open, 2, raised.clone()), "{v:?}");
        let stale = mgr.task_update(TaskUpdate { note: Some("x".into()), ..update(id, 1) }).await;
        ensure!(code_of(&stale) == Some(4103), "a write on an old revision: {stale:?}");
        let updated = task_event(&mut events, "of the change", |e| e.task_id == id && e.rev == 2).await?;
        ensure!(updated.cause == TaskChangeCause::Updated, "{updated:?}");
        let n1 = task_note(&web1, n1.generation, id).await?;
        let t = tasks_when(&web1, "revision 2", |t| t.entry(id).is_some_and(|e| e.rev == 2)).await?;
        let e = entry(&t, id)?;
        ensure!((e.status, e.status_rev, e.substantive, e.changed.clone()) == (TaskStatus::InProgress, 2, true, vec![TaskField::Goals]), "A1 reopened: {e:?}");
        ensure!(e.prev.as_ref().is_some_and(|p| p.rev == 1 && p.goals == goals(1_000, None, "1650.00") && p.deadline == day(DEADLINE)) && e.goals == raised, "{e:?}");
        ensure!(e.last_eval.as_ref().is_some_and(|x| x.rev == 1 && x.day == day("2026-11-17")), "the judgement of revision 1 stays: {e:?}");

        // A note only: revision 3, every status and status revision as they were.
        let v = mgr.task_update(TaskUpdate { note: Some("周三收盘前完成".into()), ..update(id, 2) }).await?;
        ensure!(v.rev == 3 && v.last_revision.changed == [TaskField::Note] && v.accounts.iter().all(|s| s.status_rev == 2 && s.status == TaskStatus::InProgress), "{v:?}");
        let n2 = task_note(&web2, n2.generation, id).await?;
        let t = tasks_when(&web2, "revision 3", |t| t.entry(id).is_some_and(|e| e.rev == 3)).await?;
        let e = entry(&t, id)?;
        ensure!(!e.substantive && e.status_rev == 2 && e.note.as_deref() == Some("周三收盘前完成") && e.prev.is_none(), "{e:?}");
        let revs = mgr.task_revisions(history(id)).await?;
        let rows: Vec<u32> = revs.items.iter().map(|r| r.rev).collect();
        ensure!(rows == [3, 2, 1], "newest revision first: {rows:?}");
        let r2 = &revs.items[1];
        ensure!((r2.op, r2.substantive, r2.changed.clone(), r2.reopened.clone()) == (RevisionOp::Update, true, vec![TaskField::Goals], vec![A1.parse()?]), "{r2:?}");
        ensure!(r2.actor_username.as_deref() == Some(MANAGER) && r2.actor_role == Some(Role::Manager) && r2.request_id.is_some(), "{r2:?}");
        let c = &r2.content;
        ensure!(c.content.goals == raised && c.content.deadline == day(DEADLINE) && c.content.symbol == SYMBOL && c.content.symbol_name.as_deref() == Some(SYMBOL_NAME), "the full content: {c:?}");
        ensure!(c.content.note.as_deref() == Some("两天内建仓") && c.state == TaskState::Open && c.accounts == [A1.parse()?, A2.parse()?], "{c:?}");
        let r3 = &revs.items[0];
        ensure!((r3.substantive, r3.changed.clone(), r3.reopened.is_empty()) == (false, vec![TaskField::Note], true) && r3.content.content.goals == raised, "{r3:?}");
        ensure!(revs.items[2].op == RevisionOp::Create && revs.items[2].content.content.goals == goals(1_000, None, "1650.00"), "{:?}", revs.items[2]);

        // Wednesday 08:00: judged under revision 2; A1's value is 2,000 × 1700.00.
        cluster.set_tasks_clock(WEDNESDAY_EIGHT)?;
        let v = judged(&mgr, id, "2026-11-18", &[A1, A2]).await?;
        let s1 = assignment(&v, A1)?;
        let e1 = s1.last_eval.as_ref().context("A1 judged")?;
        ensure!(s1.status == TaskStatus::Achieved && e1.rev == 2 && e1.value == Some(a("3400000")) && e1.goals.all_met(), "{s1:?}");
        let s2 = assignment(&v, A2)?;
        ensure!(s2.status == TaskStatus::InProgress && s2.last_eval.as_ref().is_some_and(|x| x.rev == 2 && x.status == TaskStatus::InProgress), "{s2:?}");
        let n2 = task_note(&web2, n2.generation, id).await?;

        // Thursday 08:00: the day after the deadline is final; every account final closes the task.
        cluster.set_tasks_clock(THURSDAY_EIGHT)?;
        let v = judged(&mgr, id, "2026-11-19", &[A2]).await?;
        let s2 = assignment(&v, A2)?;
        ensure!(s2.status == TaskStatus::Missed && s2.ended_us.is_some() && s2.last_eval.as_ref().is_some_and(|x| x.rev == 2 && x.qty == 0), "{s2:?}");
        ensure!(assignment(&v, A1)?.last_eval.as_ref().is_some_and(|x| x.day == day("2026-11-18")), "a final assignment is not judged again: {v:?}");
        ensure!((v.state, v.counts.in_progress, v.counts.achieved, v.counts.missed) == (TaskState::Closed, 0, 1, 1) && v.closed_us.is_some(), "{v:?}");
        let evals = mgr.task_evals(history(id)).await?;
        let days: Vec<(String, String, TaskStatus)> = evals.items.iter().map(|r| (r.eval_day.to_string(), r.full_account.to_string(), r.status_after)).collect();
        ensure!(
            days == [
                ("2026-11-19".to_string(), A2.to_string(), TaskStatus::Missed),
                ("2026-11-18".to_string(), A2.to_string(), TaskStatus::InProgress),
                ("2026-11-18".to_string(), A1.to_string(), TaskStatus::Achieved),
                ("2026-11-17".to_string(), A2.to_string(), TaskStatus::InProgress),
                ("2026-11-17".to_string(), A1.to_string(), TaskStatus::Achieved)
            ],
            "one row per assignment and day, by (day, task, account) newest first: {days:?}"
        );
        ensure!(evals.items[0].rev == 2 && evals.items[0].is_final() && evals.items[0].close_day == day("2026-11-18"), "{:?}", evals.items[0]);
        let closed = mgr.task_list(TaskList { state: Some(TaskState::Closed), ..TaskList::default() }).await?;
        ensure!(closed.items.iter().any(|x| x.task_id == id && x.last_eval_day == Some(day("2026-11-19"))), "{closed:?}");
        let n2 = task_note(&web2, n2.generation, id).await?;
        let t = tasks_when(&web2, "A2's final status", |t| t.entry(id).is_some_and(|e| e.is_final())).await?;
        let e = entry(&t, id)?;
        ensure!(e.status == TaskStatus::Missed && e.status.describe(Lang::ZhCn) == "未达成" && e.ended_us.is_some(), "{e:?}");
        let t = tasks_once(&web1).await?;
        let e = entry(&t, id)?;
        ensure!(e.status == TaskStatus::Achieved && e.status.describe(Lang::ZhCn) == "达成", "{e:?}");

        // The manager removes the task: it leaves kind 11, its history stays.
        let v = mgr.task_remove(TaskRemove { task_id: id, rev: 3, accounts: Vec::new(), reason: Some("任务结束".into()) }).await?;
        ensure!((v.state, v.rev, v.last_revision.op) == (TaskState::Removed, 4, RevisionOp::Remove) && v.accounts.is_empty(), "{v:?}");
        let gone = mgr.task_update(TaskUpdate { note: Some("x".into()), ..update(id, 4) }).await;
        ensure!(code_of(&gone) == Some(5104), "a removed task takes no writes: {gone:?}");
        let removed = task_event(&mut events, "of the removal", |e| e.task_id == id && e.rev == 4).await?;
        ensure!(removed.cause == TaskChangeCause::Removed, "{removed:?}");
        task_note(&web1, n1.generation, id).await?;
        task_note(&web2, n2.generation, id).await?;
        tasks_when(&web1, "no task", |t| t.entries.is_empty()).await?;
        tasks_when(&web2, "no task", |t| t.entries.is_empty()).await?;
        let listed = mgr.task_list(TaskList::default()).await?;
        ensure!(listed.items.iter().all(|x| x.task_id != id), "removed tasks are left out: {listed:?}");
        let listed = mgr.task_list(TaskList { include_removed: true, ..TaskList::default() }).await?;
        ensure!(listed.items.iter().any(|x| x.task_id == id && x.state == TaskState::Removed), "{listed:?}");
        let v = mgr.task_get(TaskGet { task_id: id, live: false, include_removed: true }).await?;
        ensure!(v.accounts.is_empty() && v.removed_accounts.len() == 2 && v.removed_accounts.iter().all(|s| s.removed && s.removed_rev == Some(4)), "{v:?}");
        let revs = mgr.task_revisions(history(id)).await?;
        let r4 = revs.items.first().context("the removal's revision")?;
        ensure!(revs.items.len() == 4 && r4.rev == 4 && r4.op == RevisionOp::Remove && r4.changed == [TaskField::Accounts], "{revs:?}");
        ensure!(r4.content.state == TaskState::Removed && r4.content.accounts.is_empty() && r4.reason.as_deref() == Some("任务结束"), "{r4:?}");
        ensure!(mgr.task_evals(history(id)).await?.items.len() == 5, "the judgements stay");

        // kunlun-data: the rows of the task, its assignments, revisions and judgements.
        let task = cluster.system_rows(&format!("SELECT state, rev, created_by FROM task WHERE task_id = {id}")).await?;
        ensure!(task.len() == 1 && task[0]["state"] == "removed" && task[0]["rev"] == 4, "{task:?}");
        let rows = cluster.system_rows(&format!("SELECT full_account, status, removed, removed_rev, status_rev FROM task_account WHERE task_id = {id} ORDER BY full_account")).await?;
        let want = [(A1, "achieved"), (A2, "missed")];
        ensure!(
            rows.len() == 2 && rows.iter().zip(want).all(|(r, (x, s))| r["full_account"] == x && r["status"] == s && r["removed"] == 1 && r["removed_rev"] == 4 && r["status_rev"] == 2),
            "{rows:?}"
        );
        let counts = cluster
            .system_rows(&format!("SELECT (SELECT COUNT(*) FROM task_revision WHERE task_id = {id}) AS revisions, (SELECT COUNT(*) FROM task_eval WHERE task_id = {id}) AS evals")).await?;
        ensure!(counts[0]["revisions"] == 4 && counts[0]["evals"] == 5, "{counts:?}");
        let ops = cluster.system_rows(&format!("SELECT op FROM audit_log WHERE target = 'task:{id}' AND result = 'ok' ORDER BY audit_seq")).await?;
        let ops: Vec<&str> = ops.iter().filter_map(|r| r["op"].as_str()).collect();
        ensure!(ops == ["task.create", "task.update", "task.update", "task.remove"], "{ops:?}");
        let pubs = cluster.system_rows("SELECT COUNT(*) AS n FROM directory_publication WHERE reason = 'task'").await?;
        ensure!(pubs[0]["n"].as_i64().unwrap_or(0) >= 5, "task publications: {pubs:?}");
        drop((web1, web2));
        mgr.close().await;
        admin.close().await;
        Ok(())
    }.await;
    finish(cluster, result);
}
