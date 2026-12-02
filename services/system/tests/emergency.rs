//! The emergency suspension channel end to end in the test process: a real kunlun-data (its
//! system store on SQLite) that is stopped and started again, kunlun-system with `[directory]`
//! and `[store.emergency]`, and dispatch-, account- and position-like consumers on the system
//! listener.
//!
//! - kunlun-data down: an admin's suspension (manager protocol) and the host's (administration
//!   interface) are journaled, pushed to `auth` and `trading` only, answered `pending_persist`;
//!   normal writes get 6100. kunlun-data back: the journal's write set comes first (rows in
//!   `sys_account`, `directory_publication`, `audit_log`, `directory_ack`), the journal is
//!   archived, normal writes resume; with kunlun-data up the suspension is a normal write with
//!   a security publication.
//! - A restart before the write: degraded, the journal's newest publication answers a new
//!   subscriber; a damaged last line is dropped; kunlun-data back, the journal is written.
//! - A damaged middle line blocks the store (E9204) until `repair --drop`.
//! - Against the fake kunlun-data: a suspension while a write set is in doubt; the journal's
//!   write set answered late is resent with the same uid and found `duplicate`.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::customer::AccountStatus;
use kunlun_common::data_query::system::{
    AuditPage, AuditQuery, PublicationAnswer, PublicationQuery, SystemStatePage, SystemStateQuery,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::{DirectoryView, PublishReason, ViewData};
use kunlun_common::manager::event::{EmergencyState, EventBody};
use kunlun_common::manager::model::StoreMode;
use kunlun_common::position::FundScope;
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use kunlun_system::store::Store;
use serde_json::{json, Value};

fn emergency_cfg(dir: &Path, data_addr: &str) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.directory.enabled = true;
    cfg.directory.publish_times = vec!["00:00".into()];
    cfg.directory.catchup_on_start = false;
    cfg.directory.resend_unacked_ms = 500;
    cfg.store.emergency.enabled = true;
    cfg.validate().unwrap();
    cfg
}

async fn start(cfg: SystemConfig) -> SystemHandle {
    let sys = bootstrap::start(cfg).await.unwrap();
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the bootstrap", move || store.bootstrapped()).await;
    sys
}

async fn admin(sys: &SystemHandle) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    ok(c.login("admin", ADMIN_PW).await);
    c
}

/// Fund B001 with `n` active accounts B0010000001…
async fn accounts(a: &mut Client, n: usize) {
    ok(
        a.call("fund.create", Some("b-1"), json!({"code": "B001", "name": "One"}))
            .await,
    );
    for i in 1..=n {
        ok(a.call("account.create", Some(&format!("c-{i}")), json!({"fund_code": "B001", "name": format!("Client {i}"), "markets": ["fx"], "password": "client-password-1"})).await);
    }
}

fn status_of(push: &kunlun_common::directory::DirectoryPush, account: &str) -> AccountStatus {
    match &push.data {
        ViewData::Auth(v) => v.iter().find(|e| e.full_account.to_string() == account).unwrap().status,
        ViewData::Trading(v) => v.iter().find(|e| e.full_account.to_string() == account).unwrap().status,
        ViewData::Funding(_) => panic!("no accounts in funding"),
    }
}

async fn rows(store: &Store, table: &str) -> Vec<kunlun_common::system_store::Row> {
    let link = store.link();
    let q = DataQuery::SystemState(SystemStateQuery {
        request_id: link.query_id(),
        table: table.into(),
        cursor: None,
        limit: 1000,
        as_of_seq: None,
    });
    let page: SystemStatePage = link.query(&q).await.unwrap();
    page.rows
}

async fn publication(store: &Store, generation: u64) -> PublicationAnswer {
    let link = store.link();
    let q = DataQuery::SystemPublication(PublicationQuery {
        request_id: link.query_id(),
        generation,
        views: vec![DirectoryView::Auth],
    });
    link.query(&q).await.unwrap()
}

async fn emergency_audit(store: &Store) -> Vec<kunlun_common::manager::model::AuditRow> {
    let link = store.link();
    let q = DataQuery::SystemAudit(AuditQuery {
        request_id: link.query_id(),
        funds: FundScope::All,
        actor: None,
        op: Some("account.emergency_suspend".into()),
        from_us: None,
        to_us: None,
        cursor: None,
        limit: 50,
    });
    let page: AuditPage = link.query(&q).await.unwrap();
    page.rows
}

fn journal(dir: &Path) -> std::path::PathBuf {
    dir.join("system").join("emergency.jsonl")
}

fn archives(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join("system"))
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with("emergency-") && n.ends_with(".persisted.jsonl"))
                .collect()
        })
        .unwrap_or_default()
}

/// Heartbeats until the client saw an `account.emergency` event of `account` in `state`.
async fn wait_emergency_event(c: &mut Client, account: &str, state: EmergencyState) {
    for _ in 0..200 {
        let seen = c.events.iter().any(|e| matches!(&e.body, EventBody::AccountEmergency(ev) if ev.full_account.to_string() == account && ev.state == state));
        if seen {
            return;
        }
        c.heartbeat().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no account.emergency {state:?} event of {account}: {:?}", c.events);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_suspension_while_data_is_down_is_pushed_at_once_and_written_once_it_is_back() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let cfg = emergency_cfg(dir.path(), &addr);
    let sys = start(cfg.clone()).await;
    let store = sys.store.clone().unwrap();
    let mut a = admin(&sys).await;
    accounts(&mut a, 3).await;
    let bind = cfg.system.bind.clone();
    let (auth, _ac, at) = view_consumer(dir.path(), &bind, "kunlun-dispatch", DirectoryView::Auth);
    let (trading, _tc, tt) = view_consumer(dir.path(), &bind, "kunlun-account", DirectoryView::Trading);
    let (funding, _fc, ft) = view_consumer(dir.path(), &bind, "kunlun-position", DirectoryView::Funding);
    assert_eq!(
        ok(a.call("directory.publish", Some("p-1"), json!({})).await)["generation"],
        json!(1)
    );
    wait_until("generation 1 everywhere", || {
        auth.generations() == [1] && trading.generations() == [1] && funding.generations() == [1]
    })
    .await;

    // kunlun-data stops: normal writes are refused, the suspension goes out at once.
    data.stop().await;
    wait_mode(&store, StoreMode::DataUnavailable).await;
    let refused = a
        .call(
            "account.update",
            Some("u-1"),
            json!({"full_account": "B0010000003", "version": 1, "name": "x"}),
        )
        .await;
    assert_eq!(code(&refused), 6100);
    let s = ok(a
        .call(
            "account.emergency_suspend",
            Some("e-1"),
            json!({"full_account": "B0010000001", "reason": "compromised password"}),
        )
        .await);
    assert_eq!(
        (s["generation"].clone(), s["pending_persist"].clone()),
        (json!(2), json!(true)),
        "{s}"
    );
    let record_1 = s["record_uid"].as_str().unwrap().to_string();
    wait_until("the emergency publication applied by dispatch and account", || {
        auth.generations() == [1, 2] && trading.generations() == [1, 2]
    })
    .await;
    let p2 = auth.last().unwrap();
    assert_eq!(
        (p2.manifest.reason, p2.manifest.base_generation),
        (PublishReason::Emergency, Some(1))
    );
    assert_eq!(
        (status_of(&p2, "B0010000001"), status_of(&p2, "B0010000002")),
        (AccountStatus::Suspended, AccountStatus::Active)
    );
    assert_eq!(
        status_of(&trading.last().unwrap(), "B0010000001"),
        AccountStatus::Suspended
    );
    wait_emergency_event(&mut a, "B0010000001", EmergencyState::Pending).await;
    let v = ok(a
        .call("account.get", None, json!({"full_account": "B0010000001"}))
        .await);
    assert_eq!(
        (
            v["status"].clone(),
            v["pending_persist"].clone(),
            v["published_generation"].clone()
        ),
        (json!("suspended"), json!(true), json!(2)),
        "{v}"
    );
    let replay = a
        .call(
            "account.emergency_suspend",
            Some("e-1"),
            json!({"full_account": "B0010000001", "reason": "compromised password"}),
        )
        .await;
    assert!(replay.replayed && replay.result.as_ref() == Some(&s));
    let twice = a
        .call(
            "account.emergency_suspend",
            Some("e-2"),
            json!({"full_account": "B0010000001", "reason": "again"}),
        )
        .await;
    assert_eq!(
        (code(&twice), twice.error.as_ref().unwrap().reason.as_deref()),
        (4005, Some("not_active"))
    );

    // The host's command line, through the administration interface.
    let admin_http = sys.admin_addr.unwrap();
    let (status, body) = http_post(
        admin_http,
        "/admin/emergency/suspend",
        &json!({"full_account": "B0010000002", "reason": "lost phone", "operator": "operator1"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["result"]["generation"], json!(3));
    let (_, st) = http_get(admin_http, "/admin/emergency/status").await;
    let st: Value = serde_json::from_str(&st).unwrap();
    assert_eq!(
        (
            st["emergency"]["pending"].as_array().unwrap().len(),
            st["store"]["mode"].clone()
        ),
        (2, json!("data_unavailable")),
        "{st}"
    );
    assert_eq!(st["emergency"]["pending"][1]["actor_username"], json!("host:operator1"));
    let (_, inspected) = http_get(admin_http, "/admin/emergency/inspect").await;
    assert_eq!(
        serde_json::from_str::<Value>(&inspected).unwrap()["verdict"],
        json!("ok")
    );
    assert!(journal(dir.path()).is_file());
    // Position needs nothing: the funding view of an emergency publication is not pushed.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(funding.generations(), [1]);
    let status_view = ok(a.call("store.status", None, json!({})).await);
    assert_eq!(status_view["emergency"]["pending_records"], json!(2), "{status_view}");

    // kunlun-data is back: the journal's write set comes first, then normal writes.
    let data = Data::start(dir.path(), &addr).await;
    wait_mode(&store, StoreMode::Normal).await;
    wait_until("the journal archived", || {
        !journal(dir.path()).exists() && archives(dir.path()).len() == 1
    })
    .await;
    let accounts = rows(&store, "sys_account").await;
    let row = |full: &str| accounts.iter().find(|r| r["full_account"] == full).cloned().unwrap();
    assert_eq!(
        (
            row("B0010000001")["status"].clone(),
            row("B0010000001")["version"].clone()
        ),
        (json!("suspended"), json!(2))
    );
    assert_eq!(row("B0010000002")["status"], json!("suspended"));
    assert_eq!(row("B0010000003")["status"], json!("active"));
    let p = publication(&store, 2).await;
    let row2 = p.publication.unwrap();
    assert_eq!(
        (row2.reason, row2.base_generation, row2.actor_user_id),
        (PublishReason::Emergency, Some(1), Some(1))
    );
    assert_eq!(p.pushes[0], p2, "the stored push is the one that went out");
    let consumers: Vec<String> = p.acks.iter().map(|a| a.consumer.clone()).collect();
    assert!(
        consumers.contains(&"kunlun-dispatch".to_string()) && consumers.contains(&"kunlun-account".to_string()),
        "{consumers:?}"
    );
    assert_eq!(
        publication(&store, 3).await.publication.unwrap().actor_user_id,
        None,
        "the host has no user id"
    );
    let audit = emergency_audit(&store).await;
    assert_eq!(audit.len(), 2, "{audit:?}");
    let first = audit
        .iter()
        .find(|r| r.audit_uid == record_1)
        .expect("audit_uid = record_uid");
    assert_eq!(
        (
            first.actor_user_id,
            first.request_id.as_deref(),
            first.detail.as_ref().unwrap()["emergency"].clone()
        ),
        (Some(1), Some("e-1"), json!(true))
    );
    let host = audit.iter().find(|r| r.audit_uid != record_1).unwrap();
    assert_eq!((host.actor_user_id, host.peer_ip.as_deref()), (None, Some("127.0.0.1")));
    wait_emergency_event(&mut a, "B0010000001", EmergencyState::Persisted).await;
    let v = ok(a
        .call("account.get", None, json!({"full_account": "B0010000001"}))
        .await);
    assert_eq!(
        (v["status"].clone(), v["pending_persist"].clone(), v["version"].clone()),
        (json!("suspended"), json!(false), json!(2))
    );
    ok(a.call(
        "account.update",
        Some("u-2"),
        json!({"full_account": "B0010000003", "version": 1, "name": "Renamed"}),
    )
    .await);
    // With kunlun-data up the suspension is a normal write carrying a security publication.
    let n = ok(a
        .call(
            "account.emergency_suspend",
            Some("e-3"),
            json!({"full_account": "B0010000003", "reason": "x"}),
        )
        .await);
    assert_eq!(
        (n["generation"].clone(), n["pending_persist"].clone()),
        (json!(4), json!(false)),
        "{n}"
    );
    wait_until("the security publication", || {
        auth.generations().last() == Some(&4) && funding.generations().last() == Some(&4)
    })
    .await;
    assert_eq!(auth.last().unwrap().manifest.reason, PublishReason::Security);
    let (_, metrics) = http_get(admin_http, "/metrics").await;
    assert!(
        metrics.contains("system_store_writes_total{result=\"emergency\"} 2"),
        "{metrics}"
    );
    assert!(metrics.contains("system_store_emergency_pending 0"));
    let (code_l, launcher) = http_get(admin_http, "/admin/launcher").await;
    assert_eq!(
        (
            code_l,
            serde_json::from_str::<Value>(&launcher).unwrap()["enabled"].clone()
        ),
        (200, json!(false))
    );

    for t in [at, tt, ft] {
        t.abort();
    }
    drop(a);
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_before_the_write_serves_the_journal_and_writes_it_later() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let cfg = emergency_cfg(dir.path(), &addr);
    let sys = start(cfg.clone()).await;
    let store = sys.store.clone().unwrap();
    let mut a = admin(&sys).await;
    accounts(&mut a, 2).await;
    let (auth, _ac, at) = view_consumer(dir.path(), &cfg.system.bind, "kunlun-dispatch", DirectoryView::Auth);
    ok(a.call("directory.publish", Some("p-1"), json!({})).await);
    wait_until("generation 1", || auth.generations() == [1]).await;
    data.stop().await;
    wait_mode(&store, StoreMode::DataUnavailable).await;
    ok(a.call(
        "account.emergency_suspend",
        Some("e-1"),
        json!({"full_account": "B0010000001", "reason": "x"}),
    )
    .await);
    wait_until("generation 2", || auth.generations() == [1, 2]).await;
    at.abort();
    drop(a);
    sys.shutdown().await;

    // A crash while a next line was written leaves half a line; it is dropped at start.
    let line = std::fs::read_to_string(journal(dir.path())).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(journal(dir.path()))
        .unwrap()
        .write_all(&line.as_bytes()[..line.len() / 2])
        .unwrap();

    // kunlun-system restarts while kunlun-data is still down: degraded, but the journal's
    // publication answers a dispatch that has nothing applied.
    let mut again = cfg.clone();
    again.system.bind = free_addr();
    let sys = bootstrap::start(again.clone()).await.unwrap();
    let store = sys.store.clone().unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.mode().mode, StoreMode::Degraded);
    assert_eq!(
        sys.directory.as_ref().unwrap().current().map(|p| p.generation()),
        Some(2)
    );
    assert_eq!(
        std::fs::read_to_string(journal(dir.path())).unwrap(),
        line,
        "the torn line was cut off"
    );
    let fresh = dir.path().join("fresh");
    let (auth2, _c2, t2) = view_consumer(&fresh, &again.system.bind, "kunlun-dispatch", DirectoryView::Auth);
    wait_until("the journal's publication pushed", || auth2.generations() == [2]).await;
    assert_eq!(
        status_of(&auth2.last().unwrap(), "B0010000001"),
        AccountStatus::Suspended
    );
    let (status, body) = http_post(
        sys.admin_addr.unwrap(),
        "/admin/emergency/suspend",
        &json!({"full_account": "B0010000002", "reason": "y"}),
    )
    .await;
    assert_eq!(
        (status, body["error"]["reason"].clone()),
        (503, json!("degraded")),
        "no suspension without the complete state: {body}"
    );

    // kunlun-data is back: load, the suspension laid over it, written, then normal.
    let data = Data::start(dir.path(), &addr).await;
    wait_mode(&store, StoreMode::Normal).await;
    wait_until("the journal archived", || !journal(dir.path()).exists()).await;
    let accounts = rows(&store, "sys_account").await;
    assert_eq!(
        accounts.iter().find(|r| r["full_account"] == "B0010000001").unwrap()["status"],
        json!("suspended")
    );
    assert_eq!(
        publication(&store, 2).await.publication.unwrap().reason,
        PublishReason::Emergency
    );
    let mut a = admin(&sys).await;
    let v = ok(a
        .call("account.get", None, json!({"full_account": "B0010000001"}))
        .await);
    assert_eq!(
        (v["status"].clone(), v["pending_persist"].clone()),
        (json!("suspended"), json!(false))
    );
    // Generations never go back.
    assert_eq!(
        ok(a.call("directory.publish", Some("p-2"), json!({})).await)["generation"],
        json!(3)
    );
    t2.abort();
    drop(a);
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_damaged_middle_line_blocks_the_store_until_it_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let cfg = emergency_cfg(dir.path(), &addr);
    let sys = start(cfg.clone()).await;
    let store = sys.store.clone().unwrap();
    let mut a = admin(&sys).await;
    accounts(&mut a, 2).await;
    ok(a.call("directory.publish", Some("p-1"), json!({})).await);
    data.stop().await;
    wait_mode(&store, StoreMode::DataUnavailable).await;
    ok(a.call(
        "account.emergency_suspend",
        Some("e-1"),
        json!({"full_account": "B0010000001", "reason": "x"}),
    )
    .await);
    ok(a.call(
        "account.emergency_suspend",
        Some("e-2"),
        json!({"full_account": "B0010000002", "reason": "y"}),
    )
    .await);
    drop(a);
    sys.shutdown().await;
    let text = std::fs::read_to_string(journal(dir.path())).unwrap();
    std::fs::write(journal(dir.path()), text.replacen("\"seq\":1", "\"seq\":1 ", 1)).unwrap();

    let data = Data::start(dir.path(), &addr).await;
    let mut again = cfg.clone();
    again.system.bind = free_addr();
    let sys = bootstrap::start(again).await.unwrap();
    let store = sys.store.clone().unwrap();
    wait_mode(&store, StoreMode::Blocked).await;
    let admin_http = sys.admin_addr.unwrap();
    let (_, st) = http_get(admin_http, "/admin/emergency/status").await;
    let st: Value = serde_json::from_str(&st).unwrap();
    assert!(st["emergency"]["corrupt"].as_str().unwrap().contains("line 1"), "{st}");
    let (_, inspected) = http_get(admin_http, "/admin/emergency/inspect").await;
    let inspected: Value = serde_json::from_str(&inspected).unwrap();
    assert_eq!(
        (
            inspected["verdict"].clone(),
            inspected["lines"][0]["ok"].clone(),
            inspected["lines"][0]["seq"].clone(),
            inspected["lines"][1]["ok"].clone()
        ),
        (json!("corrupt"), json!(false), json!(1), json!(true))
    );
    // The state is loaded for reading: logins work, writes are refused, the channel answers 9204.
    let st = store.clone();
    wait_until("the state loaded while blocked", move || {
        st.read().account(&"B0010000001".parse().unwrap()).is_some()
    })
    .await;
    let mut a = admin(&sys).await;
    let v = ok(a
        .call("account.get", None, json!({"full_account": "B0010000001"}))
        .await);
    assert_eq!(
        v["status"],
        json!("active"),
        "the journal is not laid over the state while it is corrupt"
    );
    let refused = a
        .call(
            "account.update",
            Some("u-1"),
            json!({"full_account": "B0010000001", "version": 1, "name": "x"}),
        )
        .await;
    assert_eq!(code(&refused), 9200);
    let refused = a
        .call(
            "account.emergency_suspend",
            Some("e-3"),
            json!({"full_account": "B0010000002", "reason": "z"}),
        )
        .await;
    assert_eq!(code(&refused), 9204);
    let (status, body) = http_post(
        admin_http,
        "/admin/emergency/suspend",
        &json!({"full_account": "B0010000002", "reason": "z"}),
    )
    .await;
    assert_eq!((status, body["error"]["code"].clone()), (500, json!(9204)), "{body}");
    assert!(store.unblock().await.is_err(), "unblock needs a repaired journal");
    let (status, body) = http_post(admin_http, "/admin/emergency/repair", &json!({"drop": 2})).await;
    assert_eq!(status, 409, "a valid line is never dropped: {body}");
    let (status, body) = http_post(admin_http, "/admin/emergency/repair", &json!({"drop": 1})).await;
    assert_eq!(
        (
            status,
            body["result"]["dropped_line"].clone(),
            body["result"]["corrupt"].clone()
        ),
        (200, json!(1), Value::Null),
        "{body}"
    );
    // Repaired: loaded, the remaining suspension written, normal.
    wait_mode(&store, StoreMode::Normal).await;
    wait_until("the journal archived", || !journal(dir.path()).exists()).await;
    let accounts = rows(&store, "sys_account").await;
    let status_of_row = |full: &str| accounts.iter().find(|r| r["full_account"] == full).unwrap()["status"].clone();
    assert_eq!(
        (status_of_row("B0010000001"), status_of_row("B0010000002")),
        (json!("active"), json!("suspended")),
        "the dropped line is not written"
    );
    assert_eq!(
        publication(&store, 3).await.publication.unwrap().reason,
        PublishReason::Emergency
    );
    drop(a);
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_journal_write_set_is_resent_with_the_same_uid_and_a_write_in_doubt_does_not_stop_a_suspension() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::new(Mutex::new(FakeState::default()))).await;
    let cfg = emergency_cfg(dir.path(), &addr);
    let sys = start(cfg.clone()).await;
    let store = sys.store.clone().unwrap();
    let mut a = admin(&sys).await;
    accounts(&mut a, 2).await;
    let (auth, _ac, at) = view_consumer(dir.path(), &cfg.system.bind, "kunlun-dispatch", DirectoryView::Auth);
    ok(a.call("directory.publish", Some("p-1"), json!({})).await);
    wait_until("generation 1", || auth.generations() == [1]).await;

    // A write committed but answered after the timeout: in doubt.
    fake.with(|s| s.late_ms = Some(2_500));
    let r = a
        .call(
            "account.update",
            Some("u-1"),
            json!({"full_account": "B0010000002", "version": 1, "name": "Renamed"}),
        )
        .await;
    assert_eq!(
        (code(&r), r.error.as_ref().unwrap().reason.as_deref()),
        (6100, Some("in_doubt"))
    );
    assert_eq!(store.mode().mode, StoreMode::InDoubt);
    // Resends keep timing out while the suspension is made.
    let s = ok(a
        .call(
            "account.emergency_suspend",
            Some("e-1"),
            json!({"full_account": "B0010000001", "reason": "x"}),
        )
        .await);
    assert_eq!(
        (s["generation"].clone(), s["pending_persist"].clone()),
        (json!(2), json!(true)),
        "{s}"
    );
    // The write in doubt may resolve now; the journal's write set is committed but answered
    // late once.
    fake.with(|s| {
        s.late_ms = None;
        s.late_once = Some(("account.emergency_suspend".into(), 2_500));
    });
    wait_until("the emergency publication pushed while in doubt", || {
        auth.generations() == [1, 2]
    })
    .await;
    let p2 = auth.last().unwrap();
    let ViewData::Auth(entries) = &p2.data else { panic!() };
    assert_eq!(
        entries
            .iter()
            .find(|e| e.full_account.to_string() == "B0010000002")
            .map(|e| e.status),
        Some(AccountStatus::Active)
    );

    // The write in doubt resolves, the journal's write set goes out, is answered late, resent
    // with the same uid and found duplicate.
    let uid = kunlun_system::store::emergency::write_set_uid(
        s["record_uid"].as_str().unwrap(),
        s["record_uid"].as_str().unwrap(),
    );
    wait_until("the journal archived", || !journal(dir.path()).exists()).await;
    wait_mode(&store, StoreMode::Normal).await;
    let sends = fake.with(|st| st.write_uids.iter().filter(|u| **u == uid).count());
    assert!(sends >= 2, "sent and resent: {sends}");
    let archived = std::fs::read_to_string(dir.path().join("system").join(&archives(dir.path())[0])).unwrap();
    assert!(
        archived
            .lines()
            .last()
            .unwrap()
            .contains(&format!("\"write_set_uid\":\"{uid}\"")),
        "{archived}"
    );
    let (stored, audit) = fake.with(|st| {
        (
            st.publications.get(&2).cloned(),
            st.audit
                .iter()
                .find(|r| r["op"] == "account.emergency_suspend")
                .cloned(),
        )
    });
    assert_eq!(stored.unwrap()["reason"], json!("emergency"));
    assert_eq!(audit.unwrap()["audit_uid"].as_str(), s["record_uid"].as_str());
    let (_, metrics) = http_get(sys.admin_addr.unwrap(), "/metrics").await;
    let duplicates: u64 = metrics
        .lines()
        .find_map(|l| l.strip_prefix("system_store_in_doubt_resolved_total{result=\"duplicate\"} "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap();
    assert!(
        duplicates >= 2,
        "the write in doubt and the journal's write set: {metrics}"
    );
    let v = ok(a
        .call("account.get", None, json!({"full_account": "B0010000002"}))
        .await);
    assert_eq!(
        (v["name"].clone(), v["version"].clone()),
        (json!("Renamed"), json!(2)),
        "the write in doubt was committed"
    );
    at.abort();
    drop(a);
    sys.shutdown().await;
    fake.stop().await;
}

use std::io::Write as _;
