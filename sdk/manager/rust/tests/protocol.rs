//! The manager client against a scripted kunlun-system manager listener (`testkit::FakeSystem`)
//! over real TCP: login, events, multi-frame answers, the retry queue (schedule, limit, in-doubt,
//! stop, time limit, resubmit, restore), heartbeats, reconnects with the resume token, and the
//! password relogin after a refused token.

#![recursion_limit = "256"]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::manager::event::TransferStateEvent;
use kunlun_common::manager::model::{LedgerEventKind, TransferKind, TransferState};
use kunlun_common::manager::ops::{AccountCreate, AccountList, AccountPage, NoParams, Op};
use kunlun_common::manager::{Call, EventBody, InDoubtRef, ManagerError, ManagerErrorCode, StoreUnavailableReason};
use kunlun_manager_client::testkit::{FakeAnswer, FakeSystem};
use kunlun_manager_client::{
    ConnState, DisconnectReason, Endpoint, EntryState, Error, Events, ManagerClient, ManagerEvent, QueueSnapshot,
    ReconnectPolicy, RetryPolicy,
};
use serde_json::{json, Value};

const PW: &str = "admin-password-1";
const WAIT: Duration = Duration::from_secs(10);

/// A fast schedule: 20 ms doubling to 80 ms, no jitter.
fn fast() -> RetryPolicy {
    RetryPolicy {
        initial_ms: 20,
        cap_ms: 80,
        max_ms: 60_000,
        queue: 20,
        jitter: 0.0,
    }
}

fn quick_reconnect() -> ReconnectPolicy {
    ReconnectPolicy {
        initial_delay: Duration::from_millis(30),
        max_delay: Duration::from_millis(200),
        ..ReconnectPolicy::default()
    }
}

async fn connect(fake: &FakeSystem, retry: RetryPolicy) -> (ManagerClient, Events) {
    ManagerClient::builder(
        Endpoint::Direct {
            addr: fake.addr.to_string(),
        },
        "admin",
        PW,
    )
    .retry(retry)
    .reconnect(quick_reconnect())
    .request_timeout(Duration::from_millis(500))
    .connect()
    .await
    .expect("login")
}

fn create(name: &str) -> Op {
    Op::AccountCreate(AccountCreate {
        fund_code: "B001".into(),
        name: name.into(),
        markets: vec![],
        password: None,
    })
}

/// The next event matching `want`, skipping others.
async fn next_event(events: &mut Events, what: &str, want: impl Fn(&ManagerEvent) -> bool) -> ManagerEvent {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let ev = tokio::time::timeout_at(deadline, events.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        let ev = ev.unwrap_or_else(|| panic!("the event stream ended before {what}"));
        if want(&ev) {
            return ev;
        }
    }
}

async fn wait_until(what: &str, f: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn queue_states(events: &[ManagerEvent]) -> Vec<(EntryState, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            ManagerEvent::Queue { change } => Some((change.entry.state, change.removed)),
            _ => None,
        })
        .collect()
}

fn drain(events: &mut Events) -> Vec<ManagerEvent> {
    std::iter::from_fn(|| events.try_recv()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_events_and_long_answers() {
    let fake = FakeSystem::start(PW).await;
    let long_name = "账户名称".repeat(60);
    let items: Vec<Value> = (1..=400)
        .map(|i| json!({"full_account": format!("B001{i:07}"), "name": long_name}))
        .collect();
    let page = json!({"items": items, "next_cursor": null, "has_more": false});
    let answer = page.clone();
    fake.on_call(move |c| match c.op.as_str() {
        "account.list" => FakeAnswer::ok(answer.clone()),
        _ => FakeAnswer::ok(json!({})),
    });
    // A wrong password is refused at once.
    let refused = ManagerClient::builder(
        Endpoint::Direct {
            addr: fake.addr.to_string(),
        },
        "admin",
        "wrong-password",
    )
    .connect()
    .await
    .unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code(), refused.is_retriable()),
        ("login_rejected", Some(2200), false)
    );

    let (client, mut events) = connect(&fake, fast()).await;
    match next_event(&mut events, "the login", |e| matches!(e, ManagerEvent::LoggedIn { .. })).await {
        ManagerEvent::LoggedIn { session, resumed } => {
            assert_eq!((session.user.username.as_str(), resumed), ("admin", false))
        }
        _ => unreachable!(),
    }
    next_event(
        &mut events,
        "store.mode",
        |e| matches!(e, ManagerEvent::Server { event } if matches!(event.body, EventBody::StoreMode(_))),
    )
    .await;
    assert!(matches!(client.state(), ConnState::Online { .. }));
    wait_until("the store mode", || client.store_mode().is_some()).await;

    // An answer of several 0xB0 frames, assembled and decoded.
    let text_len = serde_json::to_vec(&json!({"result": page})).unwrap().len();
    assert!(text_len > 3 * 65_528, "{text_len} bytes take several frames");
    let got: Value = client.call(Op::AccountList(AccountList::default())).await.unwrap();
    let items = got["items"].as_array().unwrap();
    assert_eq!(
        (items.len(), items[399]["name"].as_str()),
        (400, Some(long_name.as_str()))
    );
    // A typed call whose result does not fit its type is a decode error, not a server error.
    let typed = client
        .call::<AccountPage>(Op::AccountList(AccountList::default()))
        .await
        .unwrap_err();
    assert_eq!(typed.kind(), "decode");
    // Reads carry no request_id and are not queued.
    let call = fake.log().calls.last().cloned().unwrap();
    assert_eq!((call.op.as_str(), call.request_id.clone()), ("account.list", None));

    // A pushed event reaches the stream as it is.
    let ev = TransferStateEvent {
        txn_uid: "01JDTXN".into(),
        kind: TransferKind::Allocate,
        fund_code: "B001".into(),
        full_account: None,
        state: TransferState::Pending,
        event_kind: LedgerEventKind::Accepted,
        generation: None,
        applied_amount_minor: None,
        applied_qty: None,
        cut_amount_minor: None,
        cut_qty: None,
        reason_code: None,
        request_id: Some("r-x".into()),
    };
    fake.push_event(EventBody::TransferState(ev));
    match next_event(
        &mut events,
        "transfer.state",
        |e| matches!(e, ManagerEvent::Server { event } if event.body.name() == "transfer.state"),
    )
    .await
    {
        ManagerEvent::Server { event } => assert_eq!(event.seq, 2, "events are numbered per session"),
        _ => unreachable!(),
    }
    // Events serialize for the window.
    let v = serde_json::to_value(ManagerEvent::Disconnected {
        reason: DisconnectReason::Revoked("user_disabled".into()),
    })
    .unwrap();
    assert_eq!(
        v,
        json!({"kind": "disconnected", "reason": {"kind": "revoked", "detail": "user_disabled"}})
    );
    client.close().await;
    assert_eq!(client.state(), ConnState::Closed);
    next_event(&mut events, "the close", |e| {
        matches!(e, ManagerEvent::Closed { error: None })
    })
    .await;
}

/// A `risk.get` result: one CNY pool and one A-share level.
fn risk_view(version: u64) -> Value {
    json!({
        "full_account": "B0010000001", "fund_code": "B001", "version": version, "day": "2026-11-10", "synced_us": 1_794_268_800_000_000i64,
        "pools": [{"ccy": "CNY", "base_cash": "1000000", "adjustments": {"margin": "0", "funding_adj": "-200000"},
                   "limit_input": {"mode": "pct", "pct_bp": 5000}, "limit": "400000", "clamped": false, "used_est": "120000.50",
                   "source": "manager", "set_us": 1_794_270_000_000_000i64, "set_by": {"id": 2, "username": "mgr01"}, "markets": ["cna"]}],
        "markets": [{"market": "cna", "mode": "shadow", "market_off": false, "qty_unit": "shares",
                     "levels": [{"symbol": "600519", "base_qty": 2000, "qty_now": 2300, "lower_input": {"pct_bp": -5000}, "lower": 1000,
                                 "upper_input": {"qty": 3000}, "upper": 3000, "source": "manager", "set_us": 1, "set_by": null}]},
                    {"market": "fx", "market_off": true, "qty_unit": "base_units", "levels": []}]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn risk_and_calendar_operations_are_typed() {
    use kunlun_common::manager::ops::{
        AccountKey, Paging, RiskHistory, RiskList, RiskReset, RiskSetLevels, RiskSetLimit,
    };
    use kunlun_common::market::Market;
    use kunlun_common::position::{Amount, Ccy};
    use kunlun_common::risk::{LevelBound, LevelRow, LimitInput, QtyUnit, RiskMode, SettingSource};

    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "risk.list" => FakeAnswer::ok(json!({"items": [{"full_account": "B0010000001", "fund_code": "B001", "name": "Client one", "version": 7,
            "day": "2026-11-10", "pools": [], "markets": [{"market": "cna", "levels": 3, "adjusted": 1}]}], "next_cursor": null, "has_more": false})),
        "risk.get" => FakeAnswer::ok(risk_view(7)),
        "risk.set_limit" | "risk.set_levels" | "risk.reset" => FakeAnswer::ok(risk_view(8)),
        "risk.history" => FakeAnswer::ok(json!({"items": [{"event_id": 41, "day": "2026-11-10", "full_account": "B0010000001", "fund_code": "B001",
            "version": 8, "op": "risk.set_limit", "target_kind": "limit", "ccy": "CNY", "target_key": "limit:CNY",
            "before": null, "after": {"mode": "pct", "pct_bp": 5000, "limit": "400000", "source": "manager"},
            "actor_role": "manager", "actor_username": "mgr01", "request_id": "r-41", "created_us": 5}], "next_cursor": "41", "has_more": true})),
        "calendar.status" => FakeAnswer::ok(json!({"market": "cna", "as_of_us": 9, "enabled": true, "calendar_version": 3, "upcoming_holidays": ["2027-01-01"]})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let (client, _events) = connect(&fake, fast()).await;
    let account = "B0010000001".parse().unwrap();

    let page = client
        .risk_list(RiskList {
            fund: Some("B001".into()),
            market: Some(Market::CnA),
            ..RiskList::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            page.items.len(),
            page.items[0].version,
            page.items[0].markets[0].adjusted
        ),
        (1, 7, 1)
    );
    let view = client.risk_get(AccountKey { full_account: account }).await.unwrap();
    assert_eq!(
        (view.version, view.day.map(|d| d.to_string())),
        (7, Some("2026-11-10".to_string()))
    );
    let pool = &view.pools[0];
    assert_eq!(
        (pool.ccy, pool.limit_input, pool.limit, pool.used_est),
        (
            Ccy::CNY,
            LimitInput::Pct { bp: 5000 },
            "400000".parse().ok(),
            "120000.5".parse().ok()
        )
    );
    assert_eq!(
        (pool.source, pool.adjustments.funding_adj),
        (SettingSource::Manager, "-200000".parse::<Amount>().unwrap())
    );
    let cna = &view.markets[0];
    assert_eq!(
        (cna.mode, cna.qty_unit, cna.levels[0].upper_input, cna.levels[0].lower),
        (
            Some(RiskMode::Shadow),
            QtyUnit::Shares,
            LevelBound::Qty { qty: 3000 },
            Some(1000)
        )
    );
    assert!(view.markets[1].market_off);
    let reads: Vec<(String, Option<String>)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        reads,
        [("risk.list".to_string(), None), ("risk.get".to_string(), None)],
        "reads carry no request_id"
    );
    assert_eq!(fake.log().calls[0].params, json!({"fund": "B001", "market": "cna"}));

    // Writes carry a request_id and the version they are based on.
    let set = RiskSetLimit {
        full_account: account,
        version: 7,
        ccy: Ccy::CNY,
        input: LimitInput::Amount {
            amount: Amount::from_units(500_000),
        },
        reason: "cut".into(),
    };
    assert_eq!(client.risk_set_limit(set).await.unwrap().version, 8);
    let rows = vec![LevelRow {
        symbol: "600519".into(),
        lower: Some(LevelBound::Pct { bp: -2000 }),
        upper: Some(LevelBound::Qty { qty: 4000 }),
    }];
    client
        .risk_set_levels(RiskSetLevels {
            full_account: account,
            version: 8,
            market: Market::CnA,
            rows,
            reason: String::new(),
        })
        .await
        .unwrap();
    let reset = RiskReset {
        full_account: account,
        version: 9,
        limits: vec![Ccy::CNY],
        market: None,
        symbols: vec![],
        all: false,
        reason: String::new(),
    };
    client.risk_reset(reset).await.unwrap();
    let writes: Vec<_> = fake.log().calls.iter().skip(2).cloned().collect();
    assert_eq!(
        writes.iter().map(|c| c.op.as_str()).collect::<Vec<_>>(),
        ["risk.set_limit", "risk.set_levels", "risk.reset"]
    );
    assert!(
        writes
            .iter()
            .all(|c| c.request_id.as_ref().is_some_and(|id| id.len() == 32)),
        "{writes:?}"
    );
    assert_eq!(
        writes[0].params,
        json!({"full_account": "B0010000001", "version": 7, "ccy": "CNY", "mode": "amount", "amount": "500000", "reason": "cut"})
    );
    assert_eq!(
        writes[1].params,
        json!({"full_account": "B0010000001", "version": 8, "market": "cna", "rows": [{"symbol": "600519", "lower": {"pct_bp": -2000}, "upper": {"qty": 4000}}], "reason": ""})
    );
    assert_eq!(
        writes[2].params,
        json!({"full_account": "B0010000001", "version": 9, "limits": ["CNY"], "reason": ""})
    );

    let events = client
        .risk_history(RiskHistory {
            full_account: Some(account),
            paging: Paging {
                cursor: None,
                limit: Some(20),
            },
            ..RiskHistory::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            events.items[0].event_id,
            events.items[0].actor_username.as_deref(),
            events.has_more
        ),
        (41, Some("mgr01"), true)
    );
    let calendar = client.calendar_status().await.unwrap();
    assert_eq!(
        (
            calendar.market.as_str(),
            calendar.calendar_version,
            calendar.upcoming_holidays.len()
        ),
        ("cna", 3, 1)
    );
    let last: Vec<_> = fake
        .log()
        .calls
        .iter()
        .rev()
        .take(2)
        .map(|c| (c.op.clone(), c.params.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(last[0], ("calendar.status".to_string(), json!({}), None));
    assert_eq!(
        last[1],
        (
            "risk.history".to_string(),
            json!({"full_account": "B0010000001", "limit": 20}),
            None
        )
    );
    // A server error stays typed.
    fake.on_call(|_| FakeAnswer::err(ManagerError::new(ManagerErrorCode::StaleVersion, "version 7 is not 8")));
    let err = client
        .risk_set_limit(RiskSetLimit {
            full_account: account,
            version: 7,
            ccy: Ccy::CNY,
            input: LimitInput::DEFAULT,
            reason: String::new(),
        })
        .await
        .unwrap_err();
    assert_eq!((err.kind(), err.code()), ("server", Some(4103)));
}

/// A daily judgement of an assignment.
fn task_eval() -> Value {
    json!({"day": "2026-11-12", "rev": 2, "at_us": 1_762_905_604_000_000i64, "basis": "day_open", "status": "in_progress", "late": false,
           "cost_exact": true, "qty": 12000, "value": "20400000", "avg_cost": "1630.407500", "mark": "1700.00", "mark_kind": "close",
           "mark_ts_us": 1_762_844_400_000_000i64, "goals": {"qty": {"diff": 8000, "met": false}, "avg_cost": {"diff": "19.592500", "met": true}}})
}

/// A `task.get` result of revision `rev`: one account in progress, judged once, with its position now.
fn task_view(rev: u32) -> Value {
    json!({
        "task_id": 12, "rev": rev, "fund": "B001", "state": "open",
        "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
        "goals": {"qty": {"cmp": "gte", "value": 20000}, "avg_cost": {"cmp": "lte", "value": "1650.00"}},
        "deadline": "2026-11-15", "note": "分三天建仓，避开午盘", "qty_unit": "shares", "last_trading_day": "2026-11-13",
        "created_us": 1, "created_by": "mgr01", "updated_us": 2, "updated_by": "mgr01", "closed_us": null,
        "last_revision": {"rev": rev, "op": "update", "changed": ["goals", "deadline"], "at_us": 2, "by": "mgr01", "reason": "延期"},
        "counts": {"in_progress": 1, "achieved": 0, "missed": 0},
        "accounts": [{"full_account": "B0010000001", "account_name": "张三", "status": "in_progress", "assigned_rev": 1, "status_rev": rev,
                      "judged_from": "2026-11-12", "assigned_us": 1, "ended_us": null,
                      "baseline": {"at_us": 1, "qty": 0, "value": "0", "avg_cost": null, "mark": null}, "last_eval": task_eval(),
                      "live": {"as_of_us": 3, "qty": 15000, "value": "25650000", "avg_cost": "1640.1000", "mark": "1710.00", "mark_kind": "quote",
                               "mark_ts_us": 3, "goals": {"qty": {"diff": 5000, "met": false}, "avg_cost": {"diff": "9.9000", "met": true}}}}]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_operations_are_typed() {
    use kunlun_common::manager::ops::{
        Paging, TaskCreate, TaskGet, TaskHistory, TaskHistoryKind, TaskList, TaskRemove, TaskUpdate,
    };
    use kunlun_common::market::{Market, Price};
    use kunlun_common::task::{Goal, GoalCmp, RevisionOp, TaskGoals, TaskState, TaskStatus};
    use kunlun_manager_client::TaskHistoryPage;

    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "task.list" => FakeAnswer::ok(json!({"items": [{"task_id": 12, "fund": "B001", "rev": 3, "market": "cna", "symbol": "600519", "ccy": "CNY",
            "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "last_trading_day": "2026-11-13", "days_left": 3,
            "state": "open", "counts": {"in_progress": 1, "achieved": 1, "missed": 0}, "last_eval_day": "2026-11-12",
            "created_by": "mgr01", "created_us": 1, "updated_us": 2}], "next_cursor": "12", "has_more": true})),
        "task.get" => FakeAnswer::ok(task_view(3)),
        "task.create" => FakeAnswer::ok(task_view(1)),
        "task.update" | "task.remove" => FakeAnswer::ok(task_view(4)),
        "task.history" if c.params["kind"] == "evals" => FakeAnswer::ok(json!({"items": [{"task_id": 12, "full_account": "B0010000001",
            "eval_day": "2026-11-12", "fund_code": "B001", "rev": 2, "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15",
            "status_before": "in_progress", "status_after": "in_progress", "basis": "day_open", "close_day": "2026-11-11", "cost_exact": true,
            "late": false, "figures": {"q_open": 12000, "prev_close": "1700.00", "carry_qty": 12000, "carry_cost": "19564890", "mark_kind": "close",
            "mark_ts_us": 1, "trading_day": 20261112, "fifo_rev": 0, "as_of_us": 1, "qty": 12000, "value": "20400000", "avg_cost": "1630.407500",
            "goals": {"qty": {"diff": 8000, "met": false}}}, "run_id": "2026-11-12T08:00:00+08:00#1", "created_us": 5}],
            "next_cursor": "20261112.12.B0010000001", "has_more": true})),
        "task.history" => FakeAnswer::ok(json!({"items": [{"task_id": 12, "rev": 2, "fund_code": "B001", "op": "update", "changed": ["goals", "accounts"],
            "substantive": true, "content": {"market": "cna", "symbol": "600519", "ccy": "CNY", "goals": {"qty": {"cmp": "gte", "value": 25000}},
            "deadline": "2026-11-20", "state": "open", "accounts": ["B0010000001", "B0010000003"], "added": ["B0010000003"]},
            "reopened": ["B0010000001"], "reason": "提高目标", "actor_user_id": 2, "actor_role": "manager", "actor_username": "mgr01",
            "request_id": "r-2", "created_us": 4}], "next_cursor": null, "has_more": false})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let (client, _events) = connect(&fake, fast()).await;
    let account = "B0010000001".parse().unwrap();

    let page = client
        .task_list(TaskList {
            fund: Some("B001".into()),
            state: Some(TaskState::Open),
            ..TaskList::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            page.items.len(),
            page.items[0].days_left,
            page.items[0].counts.achieved,
            page.has_more
        ),
        (1, 3, 1, true)
    );
    let view = client
        .task_get(TaskGet {
            task_id: 12,
            live: true,
            include_removed: false,
        })
        .await
        .unwrap();
    assert_eq!(
        (
            view.rev,
            view.state,
            view.content.symbol.as_str(),
            view.last_revision.op
        ),
        (3, TaskState::Open, "600519", RevisionOp::Update)
    );
    assert_eq!(
        view.content.goals.avg_cost.map(|g| (g.cmp, g.value.to_string())),
        Some((GoalCmp::Lte, "1650.00".to_string())),
        "a price keeps its scale"
    );
    let a = &view.accounts[0];
    assert_eq!(
        (
            a.status,
            a.last_eval.as_ref().map(|e| e.qty),
            a.live.as_ref().map(|l| l.qty)
        ),
        (TaskStatus::InProgress, Some(12_000), Some(15_000))
    );
    assert_eq!(
        a.live.as_ref().and_then(|l| l.goals.qty).and_then(|q| q.diff),
        Some(5_000)
    );
    let reads: Vec<(String, Option<String>)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        reads,
        [("task.list".to_string(), None), ("task.get".to_string(), None)],
        "reads carry no request_id"
    );
    assert_eq!(fake.log().calls[0].params, json!({"fund": "B001", "state": "open"}));
    assert_eq!(fake.log().calls[1].params, json!({"task_id": 12, "live": true}));

    // Writes carry a request_id; changes name the revision they are based on.
    let goals = TaskGoals {
        qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
        avg_cost: Some(Goal::new(GoalCmp::Lte, Price::new(165_000, 2).unwrap())),
        ..TaskGoals::default()
    };
    let create = TaskCreate {
        fund: "B001".into(),
        market: Market::CnA,
        symbol: "600519".into(),
        symbol_name: Some("贵州茅台".into()),
        goals,
        deadline: "2026-11-15".parse().unwrap(),
        note: None,
        accounts: vec![account],
        reason: None,
    };
    assert_eq!(client.task_create(create).await.unwrap().rev, 1);
    let update = TaskUpdate {
        task_id: 12,
        rev: 3,
        market: None,
        symbol: None,
        symbol_name: None,
        goals: None,
        deadline: Some("2026-11-20".parse().unwrap()),
        note: Some(String::new()),
        add_accounts: vec!["B0010000003".parse().unwrap()],
        remove_accounts: vec![],
        reason: Some("延期".into()),
    };
    assert_eq!(client.task_update(update).await.unwrap().rev, 4);
    client
        .task_remove(TaskRemove {
            task_id: 12,
            rev: 4,
            accounts: vec![],
            reason: None,
        })
        .await
        .unwrap();
    let writes: Vec<_> = fake.log().calls.iter().skip(2).cloned().collect();
    assert_eq!(
        writes.iter().map(|c| c.op.as_str()).collect::<Vec<_>>(),
        ["task.create", "task.update", "task.remove"]
    );
    assert!(
        writes
            .iter()
            .all(|c| c.request_id.as_ref().is_some_and(|id| id.len() == 32)),
        "{writes:?}"
    );
    assert_eq!(
        writes[0].params,
        json!({"fund": "B001", "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台",
               "goals": {"qty": {"cmp": "gte", "value": 20000}, "avg_cost": {"cmp": "lte", "value": "1650.00"}},
               "deadline": "2026-11-15", "accounts": ["B0010000001"]})
    );
    assert_eq!(
        writes[1].params,
        json!({"task_id": 12, "rev": 3, "deadline": "2026-11-20", "note": "", "add_accounts": ["B0010000003"], "reason": "延期"})
    );
    assert_eq!(writes[2].params, json!({"task_id": 12, "rev": 4}));

    // History: revisions or judgements, as the kind asks.
    let paging = Paging {
        cursor: None,
        limit: Some(20),
    };
    let TaskHistoryPage::Revisions(revs) = client
        .task_history(TaskHistory {
            task_id: Some(12),
            paging: paging.clone(),
            ..TaskHistory::default()
        })
        .await
        .unwrap()
    else {
        panic!("revisions");
    };
    assert_eq!(
        (
            revs.items[0].rev,
            revs.items[0].content.added.len(),
            revs.items[0].reopened.len(),
            revs.has_more
        ),
        (2, 1, 1, false)
    );
    let evals = client
        .task_evals(TaskHistory {
            account: Some(account),
            kind: TaskHistoryKind::Revisions,
            ..TaskHistory::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            evals.items[0].eval_day.to_string(),
            evals.items[0].figures.day_open.q_open,
            evals.next_cursor.as_deref()
        ),
        ("2026-11-12".to_string(), 12_000, Some("20261112.12.B0010000001"))
    );
    let page = client
        .task_history(TaskHistory {
            kind: TaskHistoryKind::Evals,
            ..TaskHistory::default()
        })
        .await
        .unwrap();
    assert!(matches!(page, TaskHistoryPage::Evals(p) if p.items.len() == 1));
    let revs = client
        .task_revisions(TaskHistory {
            kind: TaskHistoryKind::Evals,
            ..TaskHistory::default()
        })
        .await
        .unwrap();
    assert_eq!(revs.items[0].actor_username.as_deref(), Some("mgr01"));
    let history: Vec<_> = fake
        .log()
        .calls
        .iter()
        .rev()
        .take(4)
        .map(|c| (c.params.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        history[3],
        (json!({"task_id": 12, "kind": "revisions", "limit": 20}), None)
    );
    assert_eq!(
        history[2].0,
        json!({"account": "B0010000001", "kind": "evals"}),
        "task_evals asks for judgements"
    );
    assert_eq!(
        history[0].0,
        json!({"kind": "revisions"}),
        "task_revisions asks for revisions"
    );

    // Refusals stay typed, with their reason.
    fake.on_call(|c| match c.op.as_str() {
        "task.create" => FakeAnswer::err(
            ManagerError::new(ManagerErrorCode::TaskInvalid, "account B0010000002 has task 9 open")
                .with_reason("overlap"),
        ),
        _ => FakeAnswer::err(ManagerError::new(ManagerErrorCode::TaskRemoved, "task 12 was removed")),
    });
    let goals = TaskGoals {
        qty: Some(Goal::new(GoalCmp::Gte, 100)),
        ..TaskGoals::default()
    };
    let create = TaskCreate {
        fund: "B001".into(),
        market: Market::CnA,
        symbol: "600519".into(),
        symbol_name: None,
        goals,
        deadline: "2026-11-15".parse().unwrap(),
        note: None,
        accounts: vec!["B0010000002".parse().unwrap()],
        reason: None,
    };
    let err = client.task_create(create).await.unwrap_err();
    assert_eq!(
        (
            err.kind(),
            err.code(),
            err.manager_error().and_then(|m| m.reason.as_deref())
        ),
        ("server", Some(4106), Some("overlap"))
    );
    let err = client
        .task_remove(TaskRemove {
            task_id: 12,
            rev: 5,
            accounts: vec![],
            reason: None,
        })
        .await
        .unwrap_err();
    assert_eq!((err.code(), err.is_retriable()), (Some(5104), false));
}

/// A `ledger_txn` row of an allocation or a recall of 1,000 shares of 600519 with `basis_px`.
fn share_txn(kind: &str, basis: Value) -> Value {
    json!({"txn_uid": "01JD00000000000000000000T5", "txn_seq": 5, "kind": kind, "zeroing": false, "fund_code": "B001",
           "from_holder": "B:B001", "to_holder": "A:B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519",
           "req_amount_minor": null, "req_qty": 1000, "cost_px": null, "cost_fee": null, "cost_tax": null, "partial_policy": null,
           "actor_user_id": 2, "actor_username": "mgr01", "actor_role": "manager", "request_id": "r-5", "reason": "", "peer_ip": null,
           "session_id": 7, "client_version": null, "reverses_txn_uid": null, "write_set_uid": "01JD00000000000000000000W3",
           "created_us": 1, "basis_px": basis})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transfers_of_shares_carry_their_cost_basis() {
    use kunlun_common::manager::model::{Asset, PartialPolicy};
    use kunlun_common::manager::ops::{TransferAllocate, TransferRecall, TxnKey};

    let state = |s: &str| json!({"txn_uid": "01JD00000000000000000000T5", "state": s, "applied_qty": null, "last_event_seq": 9, "updated_us": 1});
    let fake = FakeSystem::start(PW).await;
    fake.on_call(move |c| match c.op.as_str() {
        "transfer.allocate" => FakeAnswer::ok(json!({"transfer": {"txn": share_txn("allocate", c.params["cost_basis"].clone()), "state": state("pending")}})),
        "transfer.recall" => FakeAnswer::ok(json!({"transfer": {"txn": share_txn("recall", c.params["cost_basis"].clone()), "state": state("pending")}})),
        "ledger.get" => FakeAnswer::ok(json!({"txn": share_txn("allocate", json!("1499.9975")), "state": state("effective"),
            "events": [{"event_uid": "01JD00000000000000000000E9", "event_seq": 9, "txn_uid": "01JD00000000000000000000T5",
                        "state_from": "pending", "state_to": "effective", "event_kind": "applied", "generation": 7, "applied_qty": 1000,
                        "source": "position", "consumer_ref": "kunlun-position:7", "write_set_uid": "01JD00000000000000000000W4", "ts_us": 2,
                        "transfer_pnl": "-1250", "txn_kind": "allocate", "fund_code": "B001", "from_holder": "B:B001",
                        "to_holder": "A:B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "req_qty": 1000}],
            "postings": [], "lots": []})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let (client, _events) = connect(&fake, fast()).await;
    let account = "B0010000001".parse().unwrap();

    let allocate = TransferAllocate {
        full_account: account,
        asset: Asset::stock("600519"),
        amount_minor: None,
        qty: Some(1_000),
        cost_basis: Some("1499.9975".into()),
        reason: String::new(),
    };
    let done = client.transfer_allocate(allocate).await.unwrap();
    assert_eq!(done.transfer.txn.basis_px.as_deref(), Some("1499.9975"));
    let recall = TransferRecall {
        full_account: account,
        asset: Asset::stock("600519"),
        amount_minor: None,
        qty: None,
        zeroing: true,
        partial_policy: PartialPolicy::Allow,
        cost_basis: Some("14".into()),
        reason: "back".into(),
    };
    assert_eq!(
        client
            .transfer_recall(recall)
            .await
            .unwrap()
            .transfer
            .txn
            .basis_px
            .as_deref(),
        Some("14")
    );
    let writes: Vec<_> = fake.log().calls.clone();
    assert!(writes.iter().all(|c| c.request_id.is_some()), "{writes:?}");
    assert_eq!(
        writes[0].params,
        json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1000, "cost_basis": "1499.9975", "reason": ""})
    );
    assert_eq!(
        writes[1].params,
        json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "zeroing": true, "partial_policy": "allow",
               "cost_basis": "14", "reason": "back"})
    );

    // The ledger detail: the cost basis of the transaction and the transfer PnL of its applied event.
    let detail = client
        .ledger_get(TxnKey {
            txn_uid: "01JD00000000000000000000T5".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        (detail.txn.basis_px.as_deref(), detail.events[0].transfer_pnl.as_deref()),
        (Some("1499.9975"), Some("-1250"))
    );

    // Shares without a cost basis are refused (E4005), never retried.
    let bare = TransferAllocate {
        full_account: account,
        asset: Asset::stock("600519"),
        amount_minor: None,
        qty: Some(1_000),
        cost_basis: None,
        reason: String::new(),
    };
    let err = client.transfer_allocate(bare).await.unwrap_err();
    assert_eq!((err.code(), err.is_retriable()), (Some(4005), false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instrument_operations_are_typed() {
    use kunlun_common::data_query::instrument::InstrumentsResult;
    use kunlun_common::instrument::{DayStatus, Flags, InstrumentPhase};
    use kunlun_common::manager::ops::{InstrumentDays, InstrumentList};

    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "instrument.days" => FakeAnswer::ok(json!({"latest_day": 20261113, "latest_status": "pending",
            "days": [{"trading_day": 20261113, "status": "pending", "rev": 0, "phase": null, "rows": 0, "updated_us": 1},
                     {"trading_day": 20261112, "status": "ready", "rev": 2, "phase": "confirmed", "rows": 5310,
                      "board_counts": {"sse_main": 1700}, "digest": "sha256:00", "source": "eastmoney", "mismatch": 3,
                      "attempts": 2, "published_us": 5, "updated_us": 5}]})),
        "instrument.list" if c.params.get("rev").is_some() => FakeAnswer::ok(json!({"result": "changed", "trading_day": 20261112, "rev": 3,
            "phase": "manual", "total": 5309, "px_scale": 2, "published_us": 6, "latest_day": 20261113, "latest_status": "pending",
            "items": [], "next_cursor": null, "has_more": false})),
        "instrument.list" => FakeAnswer::ok(json!({"result": "ok", "trading_day": 20261112, "rev": 2, "phase": "confirmed", "total": 5310,
            "px_scale": 2, "published_us": 5, "latest_day": 20261113, "latest_status": "pending",
            "items": [{"symbol": "000002", "exchange": 2, "board": 3, "name": "万  科Ａ", "status": 1, "flags": 0, "prev_close": "7.12",
                       "limit_up": "7.83", "limit_down": "6.41", "limit_source": 2, "limit_pct": 10, "min_qty": 100, "qty_step": 100,
                       "list_date": 19910129, "total_shares": 11_930_709_471i64, "float_shares": 9_724_196_533i64, "industry": "房地产开发"},
                      {"symbol": "603061", "exchange": 1, "board": 1, "name": "C金海通", "status": 1, "flags": 264, "prev_close": "45.00",
                       "limit_up": null, "limit_down": null, "limit_source": 1, "limit_pct": null, "min_qty": 100, "qty_step": 100}],
            "next_cursor": "603061", "has_more": true})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "operation x is not served: no instrument master").with_reason("not_available")),
    });
    let (client, _events) = connect(&fake, fast()).await;

    let days = client.instrument_days(InstrumentDays::default()).await.unwrap();
    assert_eq!(
        (days.latest_day, days.latest_status, days.days.len()),
        (20261113, Some(DayStatus::Pending), 2)
    );
    assert_eq!(
        (days.days[1].phase, days.days[1].rows, days.days[1].mismatch),
        (Some(InstrumentPhase::Confirmed), 5310, 3)
    );
    let page = client
        .instrument_list(InstrumentList {
            limit: Some(2),
            ..InstrumentList::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            page.result,
            page.rev,
            page.items.len(),
            page.next_cursor.as_deref(),
            page.has_more
        ),
        (InstrumentsResult::Ok, 2, 2, Some("603061"), true)
    );
    assert_eq!(
        (
            page.items[0].name.as_str(),
            page.items[0].prev_close.as_deref(),
            page.items[0].limit_up.as_deref()
        ),
        ("万  科Ａ", Some("7.12"), Some("7.83"))
    );
    assert!(page.items[1].flags.contains(Flags::NO_LIMIT) && page.items[1].limit_up.is_none());
    let next = InstrumentList {
        trading_day: Some(page.trading_day),
        rev: Some(page.rev),
        cursor: page.next_cursor.clone(),
        limit: Some(2),
        ..InstrumentList::default()
    };
    let changed = client.instrument_list(next).await.unwrap();
    assert_eq!(
        (changed.result, changed.rev, changed.items.len()),
        (InstrumentsResult::Changed, 3, 0)
    );
    let calls: Vec<(String, Value, Option<String>)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.params.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("instrument.days".to_string(), json!({}), None),
            ("instrument.list".to_string(), json!({"limit": 2}), None),
            (
                "instrument.list".to_string(),
                json!({"trading_day": 20261112, "rev": 2, "cursor": "603061", "limit": 2}),
                None
            ),
        ]
    );

    // Without a readable master: E4004 `not_available`, not retriable.
    fake.on_call(|_| {
        FakeAnswer::err(
            ManagerError::from_code(4004, "operation instrument.days is not served: no instrument master")
                .with_reason("not_available"),
        )
    });
    let err = client.instrument_days(InstrumentDays::default()).await.unwrap_err();
    assert_eq!(
        (
            err.code(),
            err.is_retriable(),
            err.manager_error().and_then(|m| m.reason.as_deref())
        ),
        (Some(4004), false, Some("not_available"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_quote_fetch_status_is_typed() {
    use kunlun_common::manager::ops::QuoteFetchParams;
    use kunlun_common::market::Market;

    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "quote.fetch_status" => FakeAnswer::ok(json!({"market": "cna", "as_of_us": 9, "trading_day": 20261102, "state": "open",
            "settings": {"cycle_s": 300, "min_interval_ms": 1000, "reserve_pct": 10, "overflow": "stretch"},
            "capacity": {"budget_ms": 270000, "symbols": 270, "active": 1, "effective_cycle_s": 300, "first_queue": 0, "history_pending": 0},
            "round": null, "next_round": {"kind": "regular", "at": "10:10:30", "at_us": 5},
            "rounds": [{"trading_day": 20261102, "kind": "regular", "at": "10:05:30", "need_ms": 1000, "ok": 1, "end": "done"}],
            "sources": [{"name": "eastmoney", "role": "primary", "serving": true, "breaker": {"state": "closed"},
                         "today": {"ok": 1, "latency_ms": {"p50": 80, "p95": 80, "max": 80, "buckets": [[100, 1], [null, 0]]}}}],
            "symbols": [{"symbol": "600519", "exchange": "sse", "active": true, "tier": 1, "subscribers": ["order-cna"], "recent": []}]})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "operation x is not served by this kunlun-system").with_reason("not_available")),
    });
    let (client, _events) = connect(&fake, fast()).await;

    let s = client.quote_fetch_status(QuoteFetchParams::default()).await.unwrap();
    assert_eq!(
        (
            s.market.as_str(),
            s.capacity.budget_ms,
            s.rounds[0].need_ms,
            s.round.is_none()
        ),
        ("cna", 270_000, 1_000, true)
    );
    assert_eq!(
        (
            s.sources[0].today.latency_ms.buckets[1],
            s.symbols[0].tier,
            s.symbols[0].subscribers.clone()
        ),
        ((None, 0), Some(1), vec!["order-cna".to_string()])
    );
    client
        .quote_fetch_status(QuoteFetchParams {
            market: Some(Market::CnA),
        })
        .await
        .unwrap();
    let calls: Vec<(String, Value, Option<String>)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.params.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("quote.fetch_status".to_string(), json!({}), None),
            ("quote.fetch_status".to_string(), json!({"market": "cna"}), None)
        ]
    );

    // A kunlun-quote without the query: E4004 `not_available`, not retriable.
    fake.on_call(|_| {
        FakeAnswer::err(
            ManagerError::from_code(4004, "kunlun-quote does not serve this query").with_reason("not_available"),
        )
    });
    let err = client
        .quote_fetch_status(QuoteFetchParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        (
            err.code(),
            err.is_retriable(),
            err.manager_error().and_then(|m| m.reason.as_deref())
        ),
        (Some(4004), false, Some("not_available"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fund_board_and_days_are_typed() {
    use kunlun_common::data_query::position::Derived;
    use kunlun_common::manager::ops::{PnlFundBoard, PnlFundDays, SessionSource};
    use kunlun_common::market::Market;
    use kunlun_common::position::{Amount, Ccy, PnlLevel};

    let a = |s: &str| s.parse::<Amount>().unwrap();
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "pnl.fund_board" => FakeAnswer::ok(json!({"as_of_us": 1795588145000000i64, "trading_days": {"cna": 20261125, "fx": 20261124}, "session": {"cna": true},
            "fund": [{"level": "fund", "node_key": "F|A001", "fund": "A001", "market": "cna", "ccy": "CNY", "trading_day": 20261125, "accounts": 2,
                      "carry": "24000", "trading": "5900", "day_pnl": "29900", "day_net": "29900", "realized": "19500", "unrealized": "123000",
                      "market_value": "5978000", "cash": {"transfers": "7900000", "flows": "-5835500", "cash": "2064500"},
                      "intraday_sum": {"realized": "1400", "unrealized": "4500", "partial": false}, "session": true,
                      "transfer_pnl": {"day": "0", "cum": "0"}}],
            "cash": [{"ccy": "CNY", "accounts": 2, "transfers": "7900000", "flows": "-5835500", "cash": "2064500"}],
            "symbols": [{"level": "symbol", "node_key": "S|A0010000001|600519|0", "fund": "A001", "full_account": "A0010000001", "market": "cna", "ccy": "CNY",
                         "symbol": "600519", "q_open": 2000, "qty": 2800, "mark": "1708", "prev_close": "1700",
                         "intraday": {"round_qty": 200, "round_buy_amt": "341000", "round_sell_amt": "342400", "open_qty": 800, "open_cost": "1364000"},
                         "carry": "16000", "trading": "3800", "day_net": "19800", "unrealized": "82400", "market_value": "4782400"}]})),
        "pnl.fund_days" => FakeAnswer::ok(json!({"fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000i64, "from_day": 20261105, "to_day": 20261124,
            "days": [{"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": 2,
                      "figures": {"unrealized": "112600", "market_value": "4782400"}, "intraday": null,
                      "cash": {"transfers": "5900000", "flows": null, "cash": null}, "drawdown": null, "transfer_pnl": {"day": "0", "cum": "0"},
                      "derived": ["market_value", "transfers", "cash_mismatch"]},
                     {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 1, "version": 9, "accounts": 2,
                      "figures": {"unrealized": "112600", "market_value": "4782400"}, "intraday": {"realized": "0", "unrealized": "0", "partial": false},
                      "cash": {"transfers": "5900000", "flows": "-4700000", "cash": "1200000"},
                      "drawdown": {"since_day": 20261105, "base": "0", "peak": "150000", "mdd": "37400", "capital": "5900000"},
                      "transfer_pnl": {"day": "0", "cum": "0"}, "derived": []}],
            "check": {"flows_match": false, "transfers_match": true, "checked_us": 1, "accounts": []}})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "operation x is not served by this kunlun-system").with_reason("not_available")),
    });
    let (client, _events) = connect(&fake, fast()).await;

    let b = client
        .pnl_fund_board(PnlFundBoard {
            fund: "A001".into(),
            market: Market::CnA,
            ccy: Some(Ccy::CNY),
            all_symbols: false,
        })
        .await
        .unwrap();
    assert_eq!(
        (
            b.session.get("cna").copied(),
            b.fund.len(),
            b.cash[0].accounts,
            b.cash[0].cash
        ),
        (Some(true), 1, 2, a("2064500"))
    );
    let f = &b.fund[0];
    assert_eq!(
        (
            f.level,
            f.cash.map(|c| c.flows),
            f.intraday_sum.map(|i| i.unrealized),
            f.session
        ),
        (PnlLevel::Fund, Some(a("-5835500")), Some(a("4500")), Some(true))
    );
    assert_eq!(
        (
            b.symbols[0].extra["intraday"]["open_qty"].clone(),
            b.symbols[0].figures.market_value
        ),
        (json!(800), a("4782400")),
        "the symbol rows come as kunlun-position sent them"
    );
    let d = client
        .pnl_fund_days(PnlFundDays {
            fund: "A001".into(),
            market: Market::CnA,
            ccy: None,
            from_day: Some(20261105),
            to_day: None,
        })
        .await
        .unwrap();
    assert_eq!(
        (
            d.ccy,
            d.days.len(),
            d.days[0].session_source,
            d.days[0].cash.and_then(|c| c.flows)
        ),
        (Ccy::CNY, 2, SessionSource::Weekday, None)
    );
    assert_eq!(
        d.days[0].derived,
        [Derived::MarketValue, Derived::Transfers, Derived::CashMismatch]
    );
    assert_eq!(
        (
            d.days[1].revision,
            d.days[1].drawdown.and_then(|w| w.mdd),
            d.check.as_ref().map(|c| c.flows_match)
        ),
        (1, Some(a("37400")), Some(Some(false)))
    );
    let calls: Vec<(String, Value, Option<String>)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.params.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            (
                "pnl.fund_board".to_string(),
                json!({"fund": "A001", "market": "cna", "ccy": "CNY"}),
                None
            ),
            (
                "pnl.fund_days".to_string(),
                json!({"fund": "A001", "market": "cna", "from_day": 20261105}),
                None
            ),
        ]
    );

    // An older kunlun-system without the operations: E4004 without `not_available`.
    fake.on_call(|_| FakeAnswer::err(ManagerError::from_code(4004, "unknown operation pnl.fund_board")));
    let err = client
        .pnl_fund_board(PnlFundBoard {
            fund: "A001".into(),
            market: Market::CnA,
            ccy: None,
            all_symbols: true,
        })
        .await
        .unwrap_err();
    assert_eq!(
        (
            err.code(),
            err.is_retriable(),
            err.manager_error().and_then(|m| m.reason.clone())
        ),
        (Some(4004), false, None)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_days_of_one_account_are_typed() {
    use kunlun_common::data_query::position::Derived;
    use kunlun_common::manager::ops::{PnlAccountDays, SessionSource};
    use kunlun_common::market::Market;
    use kunlun_common::position::{Amount, Ccy};

    let a = |s: &str| s.parse::<Amount>().unwrap();
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "pnl.account_days" => FakeAnswer::ok(json!({"fund": "A001", "full_account": "A0010000004", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000i64,
            "from_day": 20261120, "to_day": 20261124,
            "days": [{"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": null,
                      "figures": {"unrealized": "12600", "market_value": "1195600"}, "intraday": {"realized": "0", "unrealized": "2100", "partial": true},
                      "cash": {"transfers": "2000000", "flows": "514500", "cash": "2514500"}, "drawdown": null,
                      "derived": ["market_value", "intraday", "flows", "transfers"]},
                     {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 0, "version": 9, "accounts": null,
                      "figures": {"unrealized": "12600", "market_value": "1195600"}, "intraday": {"realized": "0", "unrealized": "0", "partial": false},
                      "cash": {"transfers": "2000000", "flows": "514500", "cash": "2514500"},
                      "drawdown": {"since_day": 20261105, "base": "0", "peak": "30000", "mdd": "17400", "capital": "2000000"}, "derived": []}],
            "check": {"flows_match": true, "transfers_match": true, "checked_us": 1, "accounts": [
                {"full_account": "A0010000004", "flows": "514500", "position_flows": "514500", "transfers": "2000000", "position_transfers": "2000000"}]}})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "unknown operation").with_reason("not_available")),
    });
    let (client, _events) = connect(&fake, fast()).await;

    let account = "A0010000004".parse().unwrap();
    let d = client
        .pnl_account_days(PnlAccountDays {
            full_account: account,
            market: Market::CnA,
            ccy: None,
            from_day: Some(20261120),
            to_day: Some(20261124),
        })
        .await
        .unwrap();
    assert_eq!(
        (d.fund.as_str(), d.full_account, d.ccy, d.days.len()),
        ("A001", Some(account), Ccy::CNY, 2)
    );
    let sat = &d.days[0];
    assert_eq!(
        (
            sat.session,
            sat.session_source,
            sat.accounts,
            sat.transfer_pnl,
            sat.figures.market_value
        ),
        (false, SessionSource::Weekday, None, None, a("1195600"))
    );
    assert_eq!(
        (
            sat.intraday.map(|i| i.partial),
            sat.cash.and_then(|c| c.cash),
            sat.derived.len()
        ),
        (Some(true), Some(a("2514500")), 4)
    );
    assert_eq!(sat.derived[3], Derived::Transfers);
    assert_eq!(
        (
            d.days[1].drawdown.and_then(|w| w.mdd),
            d.check.as_ref().map(|c| c.accounts.len())
        ),
        (Some(a("17400")), Some(1))
    );
    let calls: Vec<(String, Value, Option<String>)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.params.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [(
            "pnl.account_days".to_string(),
            json!({"full_account": "A0010000004", "market": "cna", "from_day": 20261120, "to_day": 20261124}),
            None
        )]
    );

    // An older kunlun-system without the operation: E4004 without `not_available`.
    fake.on_call(|_| FakeAnswer::err(ManagerError::from_code(4004, "unknown operation pnl.account_days")));
    let err = client
        .pnl_account_days(PnlAccountDays {
            full_account: account,
            market: Market::CnA,
            ccy: None,
            from_day: None,
            to_day: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        (
            err.code(),
            err.is_retriable(),
            err.manager_error().and_then(|m| m.reason.clone())
        ),
        (Some(4004), false, None)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn announcements_are_listed_typed_and_their_events_forwarded() {
    use kunlun_common::announce::{Audience, Category, ItemState, Severity, State, Texts};
    use kunlun_common::manager::event::{AnnouncementEvent, EventBody};
    use kunlun_common::manager::ops::{AnnouncementList, AnnouncementListState, Paging};

    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "announcement.list" => FakeAnswer::ok(json!({"items": [{"id": 17, "rev": 2, "state": "ended", "flash": false, "code": 1001, "slug": "maintenance_upgrade",
            "category": "maintenance", "severity": "warning", "audience": "all", "params": {"minutes": "5"}, "texts": {"en": "back soon"},
            "schedule": {"kind": "once", "start_us": 1, "end_us": 2}, "window": {"start_us": 1, "end_us": 2, "occ": null}, "until_restart": true,
            "created_us": 1, "created_by": "host:ops", "ended_us": 2, "end_reason": "restart", "ended_by": null}], "next_cursor": null, "has_more": false})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "x").with_reason("not_available")),
    });
    let (client, mut events) = connect(&fake, fast()).await;
    let page = client
        .announcement_list(AnnouncementList {
            state: Some(AnnouncementListState::All),
            paging: Paging {
                cursor: None,
                limit: Some(20),
            },
            ..AnnouncementList::default()
        })
        .await
        .unwrap();
    let a = &page.items[0];
    assert_eq!(
        (a.id, a.rev, a.state, a.end_reason.as_deref(), a.until_restart),
        (17, 2, State::Ended, Some("restart"), true)
    );
    let calls: Vec<(String, Value)> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.params.clone()))
        .collect();
    assert_eq!(
        calls,
        [("announcement.list".to_string(), json!({"state": "all", "limit": 20}))]
    );
    // The event comes through as it is.
    let ev = AnnouncementEvent {
        id: 18,
        rev: 1,
        occ: None,
        state: ItemState::Active,
        flash: false,
        code: 1004,
        slug: "maintenance_done".into(),
        cat: Category::Maintenance,
        sev: Severity::Info,
        audience: Audience::All,
        start_ms: Some(1),
        end_ms: Some(600_001),
        texts: Texts::new(
            "系统维护已完成，服务已恢复。",
            "Maintenance is complete; services are back.",
        ),
    };
    fake.push_event(EventBody::Announcement(ev.clone()));
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Some(ManagerEvent::Server { event }) => {
                    if let EventBody::Announcement(a) = event.body {
                        return a;
                    }
                }
                Some(_) => {}
                None => panic!("events closed"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got, ev);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_are_retried_with_the_same_request_id_until_done() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.seen {
        1 => FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 0),
        2 => FakeAnswer::store_unavailable(StoreUnavailableReason::DataStarting, 0),
        _ => FakeAnswer::ok(json!({"account": {"full_account": "B0010000001"}, "temp_password": "one-time-pass-01"})),
    });
    let (client, mut events) = connect(&fake, fast()).await;
    let mut queue = client.subscribe_queue();
    let answer = client
        .request(Call::write("r-retry-1", create("Client one")))
        .await
        .unwrap();
    assert_eq!(
        (answer.attempts, answer.replayed, answer.request_id.as_deref()),
        (3, false, Some("r-retry-1"))
    );
    let calls = fake.calls_with("r-retry-1");
    assert_eq!(calls.len(), 3);
    assert!(
        calls
            .iter()
            .all(|c| c.params == calls[0].params && c.op == "account.create"),
        "the same parameters every time"
    );
    assert!(queue.has_changed().unwrap());
    assert!(queue.borrow_and_update().entries.is_empty(), "the queue is empty again");
    let seen = drain(&mut events);
    let states = queue_states(&seen);
    assert_eq!(states.first(), Some(&(EntryState::Retrying, false)));
    assert_eq!(states.last(), Some(&(EntryState::Done, true)));
    let done = seen
        .iter()
        .find_map(|e| match e {
            ManagerEvent::Queue { change } if change.removed => Some(change.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        done.result.unwrap()["temp_password"],
        "one-time-pass-01",
        "the result of a done write reaches the window"
    );
    assert_eq!(done.entry.reason.as_deref(), Some("data_starting"));
    // Typed calls get a fresh request_id each.
    fake.on_call(|_| FakeAnswer::ok(json!({"account": {}})));
    let _: Value = client.call(create("Two")).await.unwrap();
    let _: Value = client.call(create("Three")).await.unwrap();
    let ids: Vec<Option<String>> = fake
        .log()
        .calls
        .iter()
        .rev()
        .take(2)
        .map(|c| c.request_id.clone())
        .collect();
    assert!(ids[0].is_some() && ids[0] != ids[1], "{ids:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn codes_not_retried_fail_at_once_and_reads_are_sent_once() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "account.create" => FakeAnswer::err(ManagerError::new(
            ManagerErrorCode::AccountSeqExhausted,
            "no number left",
        )),
        _ => FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 1_000),
    });
    let (client, _events) = connect(&fake, fast()).await;
    let err = client.request(Call::write("r-final", create("x"))).await.unwrap_err();
    assert_eq!(
        (err.kind(), err.code(), err.request_id()),
        ("server", Some(6101), Some("r-final"))
    );
    assert_eq!(fake.calls_with("r-final").len(), 1);
    // A read answered E6100 is reported once; the caller decides.
    let err = client
        .call::<Value>(Op::AuditList(Default::default()))
        .await
        .unwrap_err();
    assert_eq!((err.code(), err.is_retriable()), (Some(6100), true));
    assert_eq!(fake.log().calls.iter().filter(|c| c.op == "audit.list").count(), 1);
    assert!(client.queue_snapshot().entries.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_queue_refuses_new_writes_and_stop_ends_a_retrying_one() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|_| FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 0));
    let (client, _events) = connect(&fake, RetryPolicy { queue: 1, ..fast() }).await;
    let c = client.clone();
    let first = tokio::spawn(async move { c.request(Call::write("r-a", create("a"))).await });
    wait_until("the first write queued", || client.queue_snapshot().entries.len() == 1).await;
    let err = client.request(Call::write("r-b", create("b"))).await.unwrap_err();
    assert!(matches!(err, Error::QueueFull { limit: 1 }), "{err:?}");
    assert!(err.to_string().starts_with("system paused, try later"));
    assert!(fake.calls_with("r-b").is_empty(), "a refused write is never sent");
    wait_until("a few retries", || fake.calls_with("r-a").len() >= 3).await;
    let e = client.queue_snapshot().entries[0].clone();
    assert_eq!(
        (e.request_id.as_str(), e.state, e.stoppable, e.reason.as_deref()),
        ("r-a", EntryState::Retrying, true, Some("data_unavailable"))
    );
    // Stopping may meet an attempt under way; either way the write ends as stopped.
    client.stop_retry("r-a").unwrap();
    let end = tokio::time::timeout(WAIT, first).await.unwrap().unwrap();
    assert!(matches!(end, Err(Error::Stopped { .. })), "{end:?}");
    assert!(client.queue_snapshot().entries.is_empty());
    assert!(matches!(client.stop_retry("r-a"), Err(Error::UnknownEntry { .. })));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_in_doubt_cannot_be_stopped_and_settles_with_the_original_result() {
    let fake = FakeSystem::start(PW).await;
    let release = Arc::new(AtomicUsize::new(0));
    let r = release.clone();
    fake.on_call(move |c| {
        if r.load(Ordering::SeqCst) == 0 {
            let e = ManagerError::store_unavailable(StoreUnavailableReason::InDoubt, 0, 1).with_in_doubt(InDoubtRef {
                txn_uid: Some("01JDTXN".into()),
                write_set_uid: "01JDWS".into(),
            });
            FakeAnswer::err(e)
        } else {
            assert!(c.seen > 1);
            FakeAnswer::replayed(json!({"transfer": {"txn_uid": "01JDTXN"}}))
        }
    });
    let (client, _events) = connect(&fake, fast()).await;
    let c = client.clone();
    let write = tokio::spawn(async move { c.request(Call::write("r-doubt", create("a"))).await });
    wait_until("the write in doubt", || {
        client
            .queue_snapshot()
            .entries
            .first()
            .is_some_and(|e| e.state == EntryState::InDoubt)
    })
    .await;
    let e = client.queue_snapshot().entries[0].clone();
    assert_eq!(
        (e.stoppable, e.in_doubt.unwrap().txn_uid.as_deref()),
        (false, Some("01JDTXN"))
    );
    assert!(matches!(client.stop_retry("r-doubt"), Err(Error::NotStoppable { .. })));
    release.store(1, Ordering::SeqCst);
    let answer = tokio::time::timeout(WAIT, write).await.unwrap().unwrap().unwrap();
    assert!(answer.replayed);
    assert_eq!(answer.result["transfer"]["txn_uid"], "01JDTXN");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_time_limit_then_resubmit_with_a_new_id_or_discard() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| {
        if c.params["name"] == "fixed" && c.request_id.as_deref() != Some("r-limit") {
            FakeAnswer::ok(json!({"account": {}}))
        } else {
            FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 0)
        }
    });
    let (client, mut events) = connect(&fake, RetryPolicy { max_ms: 400, ..fast() }).await;
    let err = client
        .request(Call::write("r-limit", create("fixed")))
        .await
        .unwrap_err();
    match &err {
        Error::RetryTimedOut { request_id, last_error } => assert_eq!(
            (request_id.as_str(), last_error.as_ref().map(|e| e.code)),
            ("r-limit", Some(6100))
        ),
        other => panic!("{other:?}"),
    }
    let e = client.queue_snapshot().entries[0].clone();
    assert_eq!(
        (e.state, e.stoppable, e.resumable, e.next_at_ms),
        (EntryState::TimedOut, false, true, None)
    );
    assert!(e.attempt >= 3, "{}", e.attempt);
    // Resubmitted with a new id it goes through; the old entry leaves the queue.
    let answer = client.resubmit("r-limit").await.unwrap();
    let new_id = answer.request_id.clone().unwrap();
    assert_ne!(new_id, "r-limit");
    assert_eq!(fake.calls_with(&new_id).len(), 1);
    assert!(client.queue_snapshot().entries.is_empty());
    // Another one times out and is discarded.
    let _ = client
        .request(Call::write("r-gone", create("other")))
        .await
        .unwrap_err();
    client.discard("r-gone").unwrap();
    assert!(client.queue_snapshot().entries.is_empty());
    assert!(matches!(client.discard("r-gone"), Err(Error::UnknownEntry { .. })));
    let states = queue_states(&drain(&mut events));
    assert!(
        states.contains(&(EntryState::TimedOut, false)) && states.contains(&(EntryState::TimedOut, true)),
        "{states:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retries_continue_after_a_reconnect_with_the_resume_token() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match (c.op.as_str(), c.conn) {
        // The first answer on the first connection is lost with the connection.
        ("account.create", 1) => FakeAnswer::Close,
        _ => FakeAnswer::replayed(json!({"account": {"full_account": "B0010000001"}})),
    });
    let (client, mut events) = ManagerClient::builder(
        Endpoint::Direct {
            addr: fake.addr.to_string(),
        },
        "admin",
        PW,
    )
    .retry(fast())
    .reconnect(quick_reconnect())
    .heartbeat_interval(Duration::from_millis(100))
    .connect()
    .await
    .unwrap();
    wait_until("heartbeats", || fake.log().heartbeats >= 2).await;
    let answer = client.request(Call::write("r-lost", create("a"))).await.unwrap();
    assert!(answer.replayed);
    let calls = fake.calls_with("r-lost");
    assert_eq!(
        calls.iter().map(|c| c.conn).collect::<Vec<_>>(),
        [1, 2],
        "resent on the new session only"
    );
    assert_eq!(
        fake.log().logins,
        ["password:admin", "resume"],
        "the reconnect used the resume token"
    );
    let seen = drain(&mut events);
    assert!(seen.iter().any(|e| matches!(
        e,
        ManagerEvent::Disconnected {
            reason: DisconnectReason::ServerClosed
        }
    )));
    assert!(seen
        .iter()
        .any(|e| matches!(e, ManagerEvent::LoggedIn { resumed: true, .. })));
    assert_eq!(
        queue_states(&seen).first(),
        Some(&(EntryState::InDoubt, false)),
        "a lost answer may be committed"
    );
    // A write submitted while reconnecting waits for the session instead of failing.
    fake.on_call(|_| FakeAnswer::ok(json!({"ok": true})));
    fake.refuse_logins(Some(
        ManagerError::from_code(6003, "system unavailable").with_retry_after_ms(100),
    ));
    fake.kick();
    wait_until("reconnecting", || client.state() == ConnState::Reconnecting).await;
    let c = client.clone();
    let pending = tokio::spawn(async move { c.request(Call::write("r-offline", create("b"))).await });
    wait_until("queued without a session", || {
        client
            .queue_snapshot()
            .entries
            .iter()
            .any(|e| e.reason.as_deref() == Some("disconnected"))
    })
    .await;
    assert_eq!(client.queue_snapshot().entries[0].attempt, 0);
    fake.refuse_logins(None);
    let answer = tokio::time::timeout(WAIT, pending).await.unwrap().unwrap().unwrap();
    assert_eq!((answer.attempts, fake.calls_with("r-offline").len()), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_token_waits_for_a_password_and_the_queue_continues() {
    let fake = FakeSystem::start(PW).await;
    let open = Arc::new(AtomicUsize::new(0));
    let o = open.clone();
    fake.on_call(move |_| {
        if o.load(Ordering::SeqCst) == 0 {
            FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 0)
        } else {
            FakeAnswer::ok(json!({}))
        }
    });
    let (client, mut events) = connect(&fake, fast()).await;
    let c = client.clone();
    let write = tokio::spawn(async move { c.request(Call::write("r-relogin", create("a"))).await });
    wait_until("queued", || !client.queue_snapshot().entries.is_empty()).await;
    assert!(matches!(
        client.relogin("admin", PW).await,
        Err(Error::NotWaitingForLogin)
    ));
    // kunlun-system restarted: the token is gone.
    fake.forget_tokens();
    fake.kick();
    match next_event(&mut events, "login required", |e| {
        matches!(e, ManagerEvent::LoginRequired { .. })
    })
    .await
    {
        ManagerEvent::LoginRequired { error } => assert_eq!(error.code(), Some(2200)),
        _ => unreachable!(),
    }
    assert_eq!(client.state(), ConnState::LoginRequired);
    let wrong = client.relogin("admin", "not-the-password").await.unwrap_err();
    assert_eq!(wrong.code(), Some(2200));
    next_event(&mut events, "login required again", |e| {
        matches!(e, ManagerEvent::LoginRequired { .. })
    })
    .await;
    open.store(1, Ordering::SeqCst);
    let session = client.relogin("admin", PW).await.unwrap();
    assert_eq!(session.user.username, "admin");
    tokio::time::timeout(WAIT, write).await.unwrap().unwrap().unwrap();
    let logins = fake.log().logins.clone();
    assert_eq!(logins, ["password:admin", "resume", "password:admin", "password:admin"]);
    // A session revoked for a logout ends the client.
    fake.revoke("logged_out");
    match next_event(&mut events, "closed", |e| matches!(e, ManagerEvent::Closed { .. })).await {
        ManagerEvent::Closed { error } => assert!(error.is_none()),
        _ => unreachable!(),
    }
    assert!(matches!(
        client.request(Call::read(Op::SessionInfo(NoParams {}))).await,
        Err(Error::Closed)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kept_queue_resumes_in_a_new_client() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| {
        if c.conn == 1 {
            FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 0)
        } else {
            FakeAnswer::replayed(json!({"n": c.seen}))
        }
    });
    let (first, _events) = connect(&fake, fast()).await;
    let f = first.clone();
    let _pending = tokio::spawn(async move { f.request(Call::write("r-kept", create("kept"))).await });
    let f = first.clone();
    let _secret = tokio::spawn(async move {
        let op = Op::UserResetPassword(kunlun_common::manager::ops::UserResetPassword {
            user_id: 9,
            password: Some(kunlun_common::manager::Secret::new("a-secret-password")),
        });
        f.request(Call::write("r-secret", op)).await
    });
    wait_until("two queued", || first.queue_snapshot().entries.len() == 2).await;
    let text = first.queue_snapshot().to_json();
    assert!(!text.contains("a-secret-password") && !text.contains(PW), "{text}");
    first.close().await;
    assert_eq!(first.queue_snapshot().entries.len(), 2, "closing keeps the entries");

    // The app starts again and restores what it kept; one entry is from long ago.
    let mut kept = QueueSnapshot::from_json(&text).unwrap();
    let mut old = kept.entries.iter().find(|e| e.request_id == "r-kept").cloned().unwrap();
    old.request_id = "r-old".into();
    old.created_at_ms -= 3_600_000;
    kept.entries.push(old);
    let (second, mut events) = connect(&fake, fast()).await;
    second.restore_queue(&kept);
    match next_event(
        &mut events,
        "the kept write done",
        |e| matches!(e, ManagerEvent::Queue { change } if change.removed),
    )
    .await
    {
        ManagerEvent::Queue { change } => {
            assert_eq!(
                (change.entry.request_id.as_str(), change.entry.state, change.replayed),
                ("r-kept", EntryState::Done, true)
            );
        }
        _ => unreachable!(),
    }
    assert!(
        fake.calls_with("r-kept").iter().any(|c| c.conn > 1),
        "resent with the same request_id"
    );
    let snap = second.queue_snapshot();
    let states: Vec<(String, EntryState, bool)> = snap
        .entries
        .iter()
        .map(|e| (e.request_id.clone(), e.state, e.resumable))
        .collect();
    assert_eq!(
        states,
        [
            ("r-old".to_string(), EntryState::TimedOut, true),
            ("r-secret".to_string(), EntryState::TimedOut, false)
        ]
    );
    assert!(
        fake.calls_with("r-old").is_empty() && fake.calls_with("r-secret").iter().all(|c| c.conn == 1),
        "only shown"
    );
    assert!(matches!(
        second.resubmit("r-secret").await,
        Err(Error::NotResumable { .. })
    ));
    second.discard("r-secret").unwrap();
}
