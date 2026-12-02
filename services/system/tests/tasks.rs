//! Tasks end to end in the test process: a real kunlun-data (its system store on SQLite),
//! kunlun-system with `[directory]`, `[position_query]` and `[tasks]`, a fake kunlun-position
//! answering K27 from a book the test changes, a consumer of the `trading` view, and a manual
//! clock driving the daily evaluation.
//!
//! - Writes: fund scope (E2300), idempotent repeats, the version lock (E4103), revisions with the
//!   full content, the baseline read from kunlun-position, a removed task (E5104).
//! - `task.changed` to the sessions of the fund only; `task` publications of the `trading` view.
//! - The 08:00 evaluation: `task_eval` rows, a failed group retried, nothing repeated after a
//!   restart, `/admin/tasks`, the metrics.
//! - `task.get` with live figures, and `live_error` while kunlun-position does not answer.
//! - Closing an account removes it from its tasks (`op = system`).

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::directory::{DirectoryPush, DirectoryView, PublishReason, ViewData};
use kunlun_common::manager::event::{EventBody, TaskChangeCause};
use kunlun_common::manager::model::StoreMode;
use kunlun_common::market::Market;
use kunlun_common::position::admin::{AdminResult, PnlFigures, PnlRow};
use kunlun_common::position::{Ccy, PnlLevel, PositionAdminAnswer, PositionAdminQuery};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::task::TaskEntry;
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_system::bootstrap::{self, StartOptions, SystemHandle};
use kunlun_system::config::SystemConfig;
use kunlun_system::tasks::clock::{instant_of, ManualClock};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

const A1: &str = "B0010000001";
const A2: &str = "B0010000002";
const B1: &str = "B0020000001";

/// UTC microseconds of `day` `h:m` in Shanghai.
fn sh(day: &str, h: u32, m: u32) -> i64 {
    instant_of(
        chrono_tz::Asia::Shanghai,
        day.parse().unwrap(),
        chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap(),
    )
    .unwrap()
}

// ---------------------------------------------------------------- fake kunlun-position (K27)

/// Symbol rows by (account, symbol).
type Book = Arc<Mutex<BTreeMap<(String, String), Value>>>;

fn answer(book: &Book, q: &PositionAdminQuery) -> PositionAdminAnswer {
    let mut out = PositionAdminAnswer::empty(q.request_id(), AdminResult::Ok, "");
    out.as_of_us = 1_794_400_000_000_000;
    if let PositionAdminQuery::Pnl(p) = q {
        if p.level == PnlLevel::Symbol {
            for ((account, symbol), extra) in book.lock().unwrap().iter() {
                if p.filter.symbol.as_deref().is_some_and(|s| s != symbol) || !p.funds.allows(&account[..4]) {
                    continue;
                }
                let mut extra = extra.clone();
                extra["symbol"] = json!(symbol);
                extra["trade_class"] = json!(0);
                out.rows.push(PnlRow {
                    level: PnlLevel::Symbol,
                    node_key: format!("S|{account}|{symbol}|0"),
                    fund: Some(account[..4].to_string()),
                    full_account: Some(account.parse().unwrap()),
                    market: Market::CnA,
                    ccy: Ccy::CNY,
                    trading_day: Some(20261112),
                    accounts: None,
                    funds: None,
                    lc: None,
                    lc_qty: None,
                    round_since_day: None,
                    ended_lc: None,
                    ended_qty: None,
                    dd_since_day: None,
                    dd_base: None,
                    dd_peak: None,
                    mdd: None,
                    mdd_capital: None,
                    ended_mdd: None,
                    ended_round_pnl: None,
                    cash: None,
                    intraday_sum: None,
                    session: None,
                    transfer_pnl: None,
                    figures: PnlFigures::default(),
                    extra: match extra {
                        Value::Object(m) => m,
                        _ => Map::new(),
                    },
                });
            }
        }
    }
    out
}

struct FakePosition {
    server: RedundantTcpServer,
    worker: tokio::task::JoinHandle<()>,
}

impl FakePosition {
    async fn start(addr: &str, book: Book) -> Self {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(addr, tx, 1, 1, "position").await.unwrap();
        let worker = tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let q = PositionAdminQuery::decode(&p.payload).expect("a K27 query");
                let out = answer(&book, &q);
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &out.encode().unwrap())
                    .await;
            }
        });
        Self { server, worker }
    }

    async fn stop(self) {
        self.server.shutdown().await;
        self.worker.abort();
    }
}

fn position_row(q_open: i64, qty: i64, prev_close: &str, carry_cost: &str) -> Value {
    json!({ "q_open": q_open, "qty": qty, "prev_close": prev_close, "carry_qty": q_open, "carry_cost": carry_cost,
            "avg_cost": null, "mark": "1720.00", "mark_kind": "quote", "mark_ts_us": 3, "fifo_rev": 0 })
}

// ---------------------------------------------------------------- the system

fn clients_file(dir: &Path) -> String {
    let path = dir.join("clients.toml");
    let hash = cheap_hash("client-pw-1");
    let text = format!(
        "[[client]]\nfull_account = \"{A1}\"\nmarkets = [\"cna\"]\nname = \"One\"\npassword_hash = \"{hash}\"\n\n\
         [[client]]\nfull_account = \"{A2}\"\nmarkets = [\"cna\"]\nname = \"Two\"\npassword_hash = \"{hash}\"\n\n\
         [[client]]\nfull_account = \"{B1}\"\nmarkets = [\"cna\"]\nname = \"Three\"\npassword_hash = \"{hash}\"\n"
    );
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

fn tasks_cfg(dir: &Path, data_addr: &str, position_addr: &str) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.directory.enabled = true;
    cfg.directory.publish_times = vec!["00:00".into()];
    cfg.directory.catchup_on_start = true;
    cfg.directory.resend_unacked_ms = 500;
    cfg.bootstrap.import_clients = clients_file(dir);
    cfg.position_query.enabled = true;
    cfg.position_query.addr = position_addr.to_string();
    cfg.position_query.timeout_ms = 1_000;
    cfg.tasks.enabled = true;
    cfg.tasks.publish_merge_ms = 200;
    cfg.tasks.retry_ms = 1_000;
    cfg.redundant_channel = load_from_toml_str(
        "[redundant_channel.overrides.system_store]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n\n\
         [redundant_channel.overrides.position_admin]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 100000\n"
    ).unwrap();
    cfg.validate().unwrap();
    cfg
}

async fn start(cfg: SystemConfig, clock: &ManualClock) -> SystemHandle {
    let sys = bootstrap::start_with(
        cfg,
        StartOptions {
            task_clock: Some((clock.clock(), "manual".into())),
            ..StartOptions::default()
        },
    )
    .await
    .unwrap();
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the bootstrap", move || store.bootstrapped()).await;
    let store = sys.store.clone().unwrap();
    wait_until("the day's publication", move || {
        store.read().directory().last().is_some()
    })
    .await;
    sys
}

async fn login(sys: &SystemHandle, user: &str, pw: &str) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    ok(c.login(user, pw).await);
    c
}

async fn manager(sys: &SystemHandle, admin: &mut Client, user: &str, fund: &str) -> Client {
    ok(admin
        .call(
            "user.create",
            Some(&format!("u-{user}")),
            json!({"username": user, "role": "manager", "password": "manager-pass-1", "funds": [fund]}),
        )
        .await);
    let mut c = login(sys, user, "manager-pass-1").await;
    ok(c.call(
        "session.change_password",
        Some(&format!("cp-{user}")),
        json!({"old_password": "manager-pass-1", "new_password": "manager-pass-2"}),
    )
    .await);
    c
}

fn tasks_of(push: &DirectoryPush, account: &str) -> Vec<TaskEntry> {
    let ViewData::Trading(entries) = &push.data else {
        panic!("not trading")
    };
    entries
        .iter()
        .find(|e| e.full_account.to_string() == account)
        .map(|e| e.tasks.clone())
        .unwrap_or_default()
}

/// Waits until `sink` applied a push where `f` holds for `account`'s tasks.
async fn wait_tasks(sink: &ViewSink, account: &str, what: &str, f: impl Fn(&[TaskEntry]) -> bool) -> DirectoryPush {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if let Some(p) = sink.last().filter(|p| f(&tasks_of(p, account))) {
            return p;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no push with {what}: {:?}",
            sink.generations()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn get(c: &mut Client, id: u64) -> Value {
    ok(c.call("task.get", None, json!({"task_id": id})).await)
}

/// Waits until task `id`'s account `account` has a judgement of `day`.
async fn wait_judged(c: &mut Client, id: u64, account: &str, day: &str) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let v = get(c, id).await;
        let a = v["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["full_account"] == json!(account))
            .cloned()
            .unwrap();
        if a["last_eval"]["day"] == json!(day) {
            return a;
        }
        assert!(tokio::time::Instant::now() < deadline, "no judgement of {day}: {a}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn admin_tasks(sys: &SystemHandle) -> Value {
    let (code, body) = http_get(sys.admin_addr.unwrap(), "/admin/tasks").await;
    assert_eq!(code, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn metrics(sys: &SystemHandle) -> String {
    http_get(sys.admin_addr.unwrap(), "/metrics").await.1
}

fn task_events(c: &Client) -> Vec<(u64, TaskChangeCause)> {
    c.events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::TaskChanged(t) => Some((t.task_id, t.cause)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tasks_are_written_published_and_evaluated_every_day() {
    let dir = tempfile::tempdir().unwrap();
    let (data_addr, position_addr) = (free_addr(), free_addr());
    let data = Data::start(dir.path(), &data_addr).await;
    let book: Book = Arc::new(Mutex::new(BTreeMap::new()));
    book.lock().unwrap().insert(
        (A1.into(), "600519".into()),
        position_row(5_000, 5_000, "1700.00", "7500000"),
    );
    let position = FakePosition::start(&position_addr, book.clone()).await;
    let clock = ManualClock::new(sh("2026-11-11", 10, 0));
    let cfg = tasks_cfg(dir.path(), &data_addr, &position_addr);
    let sys = start(cfg.clone(), &clock).await;
    let (trading, _tc, _tt) = view_consumer(dir.path(), &cfg.system.bind, "kunlun-account", DirectoryView::Trading);
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let mut m1 = manager(&sys, &mut admin, "mgr01", "B001").await;
    let mut m2 = manager(&sys, &mut admin, "mgr02", "B002").await;

    // Creation: the fund's manager only, idempotent, the baseline read.
    let params = json!({"fund": "B001", "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "goals": {"qty": {"cmp": "gte", "value": 20000}},
                        "deadline": "2026-11-15", "accounts": [A1, A2], "note": "分三天建仓"});
    assert_eq!(code(&m2.call("task.create", Some("c-x"), params.clone()).await), 2300);
    let v = ok(m1.call("task.create", Some("c-1"), params.clone()).await);
    let id = v["task_id"].as_u64().unwrap();
    assert_eq!(
        (
            v["rev"].clone(),
            v["state"].clone(),
            v["last_trading_day"].clone(),
            v["created_by"].clone()
        ),
        (json!(1), json!("open"), json!("2026-11-13"), json!("mgr01"))
    );
    let a1 = v["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["full_account"] == json!(A1))
        .unwrap();
    assert_eq!(
        (
            a1["baseline"]["qty"].clone(),
            a1["judged_from"].clone(),
            a1["account_name"].clone()
        ),
        (json!(5000), json!("2026-11-11"), json!("One"))
    );
    let again = m1.call("task.create", Some("c-1"), params.clone()).await;
    assert!(again.replayed, "{again:?}");
    assert_eq!(again.result.unwrap()["task_id"], json!(id));
    assert_eq!(
        code(&m1.call("task.create", Some("c-2"), params.clone()).await),
        4106,
        "the accounts already have a task of the symbol"
    );
    assert_eq!(code(&m2.call("task.get", None, json!({"task_id": id})).await), 2300);
    assert_eq!(code(&m2.call("task.history", None, json!({"task_id": id})).await), 2300);
    assert_eq!(ok(m2.call("task.list", None, json!({})).await)["items"], json!([]));
    assert_eq!(code(&m1.call("task.list", None, json!({"fund": "B002"})).await), 2300);
    let listed = ok(admin.call("task.list", None, json!({"status": "in_progress"})).await);
    assert_eq!(
        (
            listed["items"][0]["task_id"].clone(),
            listed["items"][0]["days_left"].clone()
        ),
        (json!(id), json!(4))
    );

    // Published to the account service, and told to the fund's sessions only.
    let push = wait_tasks(&trading, A1, "task 1", |t| t.iter().any(|e| e.task_id == id)).await;
    assert_eq!(push.manifest.reason, PublishReason::Task);
    assert!(tasks_of(&push, B1).is_empty());
    m1.heartbeat().await;
    m2.heartbeat().await;
    assert!(
        task_events(&m1).contains(&(id, TaskChangeCause::Created)),
        "{:?}",
        m1.events
    );
    assert!(task_events(&m2).is_empty());

    // Live figures; a substantive change under the version lock.
    let live = ok(m1.call("task.get", None, json!({"task_id": id, "live": true})).await);
    let l1 = live["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["full_account"] == json!(A1))
        .unwrap();
    assert_eq!(
        (l1["live"]["qty"].clone(), l1["live"]["goals"]["qty"]["diff"].clone()),
        (json!(5000), json!(15000))
    );
    assert_eq!(
        code(
            &m1.call(
                "task.update",
                Some("u-0"),
                json!({"task_id": id, "rev": 2, "note": "x"})
            )
            .await
        ),
        4103
    );
    let v = ok(m1
        .call(
            "task.update",
            Some("u-1"),
            json!({"task_id": id, "rev": 1, "goals": {"qty": {"cmp": "gte", "value": 20000}}}),
        )
        .await);
    assert_eq!(v["rev"], 1, "nothing changed, nothing written");

    // The 08:00 evaluation of the next day.
    book.lock().unwrap().insert(
        (A1.into(), "600519".into()),
        position_row(12_000, 12_000, "1700.00", "19564890"),
    );
    clock.set(sh("2026-11-12", 8, 0) + 1_000_000);
    let a1 = wait_judged(&mut m1, id, A1, "2026-11-12").await;
    assert_eq!(
        (
            a1["status"].clone(),
            a1["last_eval"]["qty"].clone(),
            a1["last_eval"]["late"].clone(),
            a1["last_eval"]["goals"]["qty"]["diff"].clone()
        ),
        (json!("in_progress"), json!(12000), json!(false), json!(8000))
    );
    let evals = ok(m1
        .call("task.history", None, json!({"task_id": id, "kind": "evals"}))
        .await);
    let rows = evals["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r["eval_day"] == json!("2026-11-12")
        && r["close_day"] == json!("2026-11-11")
        && r["rev"] == json!(1)
        && r["run_id"] == json!("2026-11-12#1")));
    let report = admin_tasks(&sys).await;
    assert_eq!(
        (
            report["today"].clone(),
            report["last_run"]["written"].clone(),
            report["clock"].clone()
        ),
        (json!("2026-11-12"), json!(2), json!("manual"))
    );
    let push = wait_tasks(&trading, A1, "the judgement", |t| {
        t.iter()
            .any(|e| e.last_eval.as_ref().is_some_and(|x| x.day.to_string() == "2026-11-12"))
    })
    .await;
    assert_eq!(push.manifest.reason, PublishReason::Task);
    m1.heartbeat().await;
    assert!(task_events(&m1).contains(&(0, TaskChangeCause::Evaluated)));
    let text = metrics(&sys).await;
    // Two runs: the catch-up of the 11th at the start (nothing due) and the 12th.
    for line in [
        "system_task_eval_runs_total{result=\"ok\"} 2",
        "system_task_revisions_total{op=\"create\"} 1",
        "system_tasks_open 1",
        "system_task_assignments{status=\"in_progress\"} 2",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }

    // A restart: nothing judged twice, the newest revision read back.
    drop((admin, m1, m2));
    sys.shutdown().await;
    let mut cfg = cfg.clone();
    cfg.system.bind = free_addr();
    let sys = start(cfg.clone(), &clock).await;
    let (trading, _tc, _tt) = view_consumer(
        &dir.path().join("again"),
        &cfg.system.bind,
        "kunlun-account",
        DirectoryView::Trading,
    );
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let mut m1 = login(&sys, "mgr01", "manager-pass-2").await;
    let (code_, report) = http_post(sys.admin_addr.unwrap(), "/admin/tasks/evaluate", &json!({})).await;
    assert_eq!(
        (
            code_,
            report["written"].clone(),
            report["day"].clone(),
            report["manual"].clone()
        ),
        (200, json!(0), json!("2026-11-12"), json!(true))
    );
    assert_eq!(
        http_post(
            sys.admin_addr.unwrap(),
            "/admin/tasks/evaluate?day=2026-11-20",
            &json!({})
        )
        .await
        .0,
        400,
        "a day after today"
    );
    let v = get(&mut m1, id).await;
    assert_eq!(
        (
            v["last_revision"]["op"].clone(),
            v["last_revision"]["by"].clone(),
            v["rev"].clone()
        ),
        (json!("create"), json!("mgr01"), json!(1))
    );

    // A substantive change: reopened from today's close, one revision with the full content.
    let v = ok(m1
        .call(
            "task.update",
            Some("u-2"),
            json!({"task_id": id, "rev": 1, "goals": {"qty": {"cmp": "gte", "value": 30000}}, "reason": "提高"}),
        )
        .await);
    assert_eq!(
        (v["rev"].clone(), v["last_revision"]["changed"].clone()),
        (json!(2), json!(["goals"]))
    );
    assert!(v["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["status_rev"] == json!(2) && a["judged_from"] == json!("2026-11-12")));
    let push = wait_tasks(&trading, A1, "revision 2", |t| t.iter().any(|e| e.rev == 2)).await;
    let e = &tasks_of(&push, A1)[0];
    assert_eq!((e.substantive, e.prev.as_ref().map(|p| p.rev)), (true, Some(1)));

    // Closing an account removes it from the task as kunlun-system.
    let version = ok(admin.call("account.get", None, json!({"full_account": A2})).await)["version"]
        .as_u64()
        .unwrap();
    ok(admin
        .call(
            "account.close",
            Some("close-a2"),
            json!({"full_account": A2, "version": version, "reason": "离职"}),
        )
        .await);
    let v = get(&mut m1, id).await;
    assert_eq!(
        (
            v["rev"].clone(),
            v["accounts"].as_array().unwrap().len(),
            v["last_revision"]["op"].clone(),
            v["last_revision"]["by"].clone()
        ),
        (json!(3), 1, json!("system"), Value::Null)
    );
    let revs = ok(m1.call("task.history", None, json!({"task_id": id})).await);
    let items = revs["items"].as_array().unwrap();
    assert_eq!(
        items.iter().map(|r| r["rev"].clone()).collect::<Vec<_>>(),
        [json!(3), json!(2), json!(1)],
        "newest revision first"
    );
    assert_eq!(
        (
            items[0]["op"].clone(),
            items[0]["reason"].clone(),
            items[0]["actor_role"].clone(),
            items[0]["content"]["removed"].clone()
        ),
        (json!("system"), json!("account_closed"), Value::Null, json!([A2]))
    );
    assert_eq!(
        (
            items[1]["actor_username"].clone(),
            items[1]["reopened"].clone(),
            items[1]["content"]["goals"]["qty"]["value"].clone()
        ),
        (json!("mgr01"), json!([]), json!(30000))
    );
    assert_eq!(items[2]["content"]["accounts"], json!([A1, A2]));

    // kunlun-position silent at 08:00: the group fails, is tried again, and is written then.
    position.stop().await;
    let live = ok(m1.call("task.get", None, json!({"task_id": id, "live": true})).await);
    assert_eq!(
        (
            live["accounts"][0]["live"].clone(),
            live["accounts"][0]["live_error"].clone()
        ),
        (Value::Null, json!("position_unavailable"))
    );
    clock.set(sh("2026-11-13", 8, 0) + 1_000_000);
    let sys_ref = &sys;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let r = admin_tasks(sys_ref).await;
        if r["current"]["day"] == json!("2026-11-13") && r["current"]["failed_groups"] == json!(["B001/cna/600519"]) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no failed run: {r}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(metrics(&sys)
        .await
        .contains("system_task_eval_runs_total{result=\"failed\"} 1"));
    book.lock().unwrap().insert(
        (A1.into(), "600519".into()),
        position_row(30_000, 30_000, "1710.00", "50000000"),
    );
    let position = FakePosition::start(&position_addr, book.clone()).await;
    // Each step passes the retry interval (and the minute after the slot: the rows are late).
    let deadline = tokio::time::Instant::now() + WAIT;
    while admin_tasks(&sys).await["current"]["failed_groups"] != json!([]) {
        assert!(tokio::time::Instant::now() < deadline, "the group was not retried");
        clock.advance(61_000_000);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let a1 = wait_judged(&mut m1, id, A1, "2026-11-13").await;
    assert_eq!(
        (
            a1["status"].clone(),
            a1["last_eval"]["rev"].clone(),
            a1["last_eval"]["late"].clone()
        ),
        (json!("achieved"), json!(2), json!(true))
    );
    let v = get(&mut m1, id).await;
    assert_eq!(
        (v["state"].clone(), v["counts"]["achieved"].clone()),
        (json!("closed"), json!(1)),
        "every account final: closed"
    );

    // The whole task removed: no further writes.
    let v = ok(m1
        .call(
            "task.remove",
            Some("r-1"),
            json!({"task_id": id, "rev": 3, "reason": "策略调整"}),
        )
        .await);
    assert_eq!((v["state"].clone(), v["rev"].clone()), (json!("removed"), json!(4)));
    assert_eq!(
        code(
            &m1.call(
                "task.update",
                Some("u-3"),
                json!({"task_id": id, "rev": 4, "note": "x"})
            )
            .await
        ),
        5104
    );
    assert_eq!(
        ok(m1.call("task.list", None, json!({})).await)["items"],
        json!([]),
        "removed tasks are left out"
    );
    assert_eq!(
        ok(m1.call("task.list", None, json!({"include_removed": true})).await)["items"][0]["state"],
        json!("removed")
    );
    wait_tasks(&trading, A1, "no task", |t| t.is_empty()).await;

    drop((admin, m1));
    sys.shutdown().await;
    position.stop().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tasks_disabled_answer_not_available_and_publish_no_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let data_addr = free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let mut cfg = tasks_cfg(dir.path(), &data_addr, &free_addr());
    cfg.tasks.enabled = false;
    let clock = ManualClock::new(sh("2026-11-11", 10, 0));
    let sys = start(cfg.clone(), &clock).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    let e = admin.call("task.list", None, json!({})).await;
    assert_eq!(
        (code(&e), e.error.as_ref().unwrap().reason.as_deref()),
        (4004, Some("not_available"))
    );
    assert_eq!(http_get(sys.admin_addr.unwrap(), "/admin/tasks").await.0, 404);
    let p = sys.directory.as_ref().unwrap().current().unwrap();
    assert!(p.trading_entries().all(|e| e.tasks.is_empty()));
    drop(admin);
    sys.shutdown().await;
    data.stop().await;
}
