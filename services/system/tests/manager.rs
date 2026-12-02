//! kunlun-system's manager listener with a real kunlun-data (its system store on SQLite) in the
//! test process, over real TCP:
//!
//! - the fund wizard, account numbering, idempotent replays, the authorization matrix (admin,
//!   assigned manager, unassigned fund), password change required, audit scope, assignments,
//!   operations not served, the administration interface;
//! - logins: lockout per username and client address, the backoff of an address, password
//!   reset, resume tokens, revocation of a disabled user's session, relay headers from allowed
//!   and other peers;
//! - degraded until kunlun-data answers, the state and the answers after a restart, writes
//!   refused with E6100 while kunlun-data is down and `store.mode` events.

mod common;

use std::net::IpAddr;

use common::*;
use kunlun_common::manager::event::EventBody;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::wire::manager::{ManagerDownstream, ManagerRequest, ManagerUpstream};
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Value};

async fn start_system(cfg: SystemConfig) -> SystemHandle {
    let sys = bootstrap::start(cfg).await.unwrap();
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the first admin", move || store.read().has_admin()).await;
    sys
}

async fn admin(sys: &SystemHandle) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    let r = ok(c.login("admin", ADMIN_PW).await);
    assert_eq!(r["session"]["user"]["role"], "admin");
    c
}

fn items(v: &Value) -> Vec<Value> {
    v["items"].as_array().cloned().unwrap_or_default()
}

fn field<'a>(v: &'a [Value], k: &str) -> Vec<&'a Value> {
    v.iter().map(|x| &x[k]).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn funds_accounts_and_the_authorization_matrix() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let sys = start_system(system_cfg(dir.path(), &addr)).await;
    let mut a = admin(&sys).await;

    // The wizard: a fund and its first manager in one write.
    let w = ok(a
        .call(
            "fund.create",
            Some("w-1"),
            json!({"code": "B001", "name": "Fund One",
            "first_manager": {"kind": "new", "username": "mgr01", "password": "manager-pass-1"}}),
        )
        .await);
    assert_eq!(
        (w["fund"]["code"].clone(), w["manager"]["username"].clone()),
        (json!("B001"), json!("mgr01"))
    );
    assert_eq!(w["manager"]["funds"], json!(["B001"]));
    assert_eq!(w["fund"]["managers"][0]["username"], "mgr01");
    assert!(w.get("temp_password").is_none());
    let mgr01 = w["manager"]["id"].as_u64().unwrap();
    assert_eq!(
        code(
            &a.call("fund.create", Some("w-2"), json!({"code": "B001", "name": "Again"}))
                .await
        ),
        4101
    );
    assert_eq!(
        code(
            &a.call("fund.create", Some("w-3"), json!({"code": "b01", "name": "Bad"}))
                .await
        ),
        4100
    );
    let w2 = ok(a
        .call(
            "fund.create",
            Some("w-4"),
            json!({"code": "B002", "name": "Fund Two", "first_manager": {"kind": "new", "username": "mgr02"}}),
        )
        .await);
    assert_eq!(
        w2["temp_password"].as_str().unwrap().len(),
        16,
        "a one-time password for a manager created without one"
    );
    let funded = ok(a
        .call(
            "fund.create",
            Some("w-5"),
            json!({"code": "B003", "name": "Funded",
        "initial_bank": [{"asset_kind": "cash", "ccy": "CNY", "amount_minor": 100}]}),
        )
        .await);
    assert_eq!(
        (
            funded["funding"][0]["state"]["state"].clone(),
            funded["funding"][0]["txn"]["request_id"].clone()
        ),
        (json!("effective"), json!("w-5#1"))
    );
    assert_eq!(
        code(
            &a.call(
                "user.create",
                Some("u-1"),
                json!({"username": "MGR01", "role": "manager"})
            )
            .await
        ),
        4102,
        "usernames ignore case"
    );

    // Account numbers: fund + next seven digits; a repeated request is replayed.
    let a1 = ok(a
        .call(
            "account.create",
            Some("a-1"),
            json!({"fund_code": "B001", "name": "Client one", "markets": ["cna"], "password": "client-pass-1"}),
        )
        .await);
    assert_eq!(
        (a1["account"]["full_account"].clone(), a1["account"]["seq"].clone()),
        (json!("B0010000001"), json!(1))
    );
    assert!(a1.get("temp_password").is_none());
    let a2 = a
        .call(
            "account.create",
            Some("a-2"),
            json!({"fund_code": "B001", "name": "Client two"}),
        )
        .await;
    assert!(!a2.replayed);
    let a2 = ok(a2);
    assert_eq!(a2["account"]["full_account"], "B0010000002");
    let replay = a
        .call(
            "account.create",
            Some("a-2"),
            json!({"fund_code": "B001", "name": "Client two"}),
        )
        .await;
    assert!(replay.replayed);
    assert_eq!(ok(replay), a2, "the original answer, one-time password included");
    assert_eq!(
        items(&ok(a.call("account.list", None, json!({"fund": "B001"})).await)).len(),
        2
    );
    assert_eq!(
        ok(a.call(
            "account.create",
            Some("a-3"),
            json!({"fund_code": "B002", "name": "Other"})
        )
        .await)["account"]["full_account"],
        "B0020000001"
    );

    // A manager must change the password first, then reaches its fund only.
    let mut m = Client::connect(sys.manager_addr.unwrap()).await;
    let login = ok(m.login("mgr01", "manager-pass-1").await);
    assert_eq!(login["session"]["user"]["must_change_password"], true);
    assert_eq!(code(&m.call("account.list", None, json!({})).await), 2302);
    assert_eq!(
        code(
            &m.call(
                "session.change_password",
                Some("c-0"),
                json!({"old_password": "manager-pass-1", "new_password": "short"})
            )
            .await
        ),
        2301
    );
    assert_eq!(
        code(
            &m.call(
                "session.change_password",
                Some("c-1"),
                json!({"old_password": "wrong-password", "new_password": "manager-pass-2"})
            )
            .await
        ),
        2200
    );
    ok(m.call(
        "session.change_password",
        Some("c-2"),
        json!({"old_password": "manager-pass-1", "new_password": "manager-pass-2"}),
    )
    .await);
    assert_eq!(
        ok(m.call("session.info", None, json!({})).await)["user"]["must_change_password"],
        false
    );
    let mine = items(&ok(m.call("account.list", None, json!({})).await));
    assert_eq!(field(&mine, "full_account"), vec!["B0010000001", "B0010000002"]);
    assert_eq!(
        field(&items(&ok(m.call("fund.list", None, json!({})).await)), "code"),
        vec!["B001"]
    );
    for (op, rid, params) in [
        ("account.get", None, json!({"full_account": "B0020000001"})),
        ("account.create", Some("m-1"), json!({"fund_code": "B002", "name": "x"})),
        ("account.list", None, json!({"fund": "B002"})),
        ("fund.get", None, json!({"code": "B002"})),
        ("fund.create", Some("m-2"), json!({"code": "B009", "name": "x"})),
        (
            "fund.update",
            Some("m-3"),
            json!({"code": "B002", "version": 1, "name": "x"}),
        ),
        (
            "fund.update",
            Some("m-3b"),
            json!({"code": "B001", "version": 1, "status": "closed"}),
        ),
        ("user.list", None, json!({})),
        (
            "user.create",
            Some("m-4"),
            json!({"username": "mgr09", "role": "manager"}),
        ),
        ("store.status", None, json!({})),
        (
            "account.emergency_suspend",
            Some("m-5"),
            json!({"full_account": "B0010000001", "reason": "x"}),
        ),
        ("audit.list", None, json!({"fund": "B002"})),
    ] {
        assert_eq!(code(&m.call(op, rid, params).await), 2300, "{op}");
    }
    assert_eq!(
        code(&m.call("bank.get", None, json!({"fund_code": "B002"})).await),
        2300
    );
    assert_eq!(
        ok(m.call("bank.get", None, json!({"fund_code": "B001"})).await)["fund_code"],
        "B001"
    );
    let pnl = m.call("pnl.fund", None, json!({"fund": "B001"})).await;
    assert_eq!(
        (code(&pnl), pnl.error.unwrap().reason),
        (4004, Some("not_available".into()))
    );

    // Writes of the manager in its fund.
    assert_eq!(
        ok(m.call(
            "account.create",
            Some("m-6"),
            json!({"fund_code": "B001", "name": "Client three"})
        )
        .await)["account"]["full_account"],
        "B0010000003"
    );
    let up = ok(m
        .call(
            "account.update",
            Some("m-7"),
            json!({"full_account": "B0010000001", "version": 1, "status": "suspended"}),
        )
        .await);
    assert_eq!(
        (up["status"].clone(), up["version"].clone()),
        (json!("suspended"), json!(2))
    );
    assert_eq!(
        code(
            &m.call(
                "account.update",
                Some("m-8"),
                json!({"full_account": "B0010000001", "version": 1, "name": "x"})
            )
            .await
        ),
        4103
    );
    let reset = ok(m
        .call(
            "account.reset_password",
            Some("m-9"),
            json!({"full_account": "B0010000001"}),
        )
        .await);
    assert_eq!(
        (reset["version"].clone(), reset["temp_password"].as_str().map(str::len)),
        (json!(3), Some(16))
    );
    let closed = ok(m
        .call(
            "account.close",
            Some("m-10"),
            json!({"full_account": "B0010000002", "version": 1, "reason": "left"}),
        )
        .await);
    assert_eq!(closed["status"], "closed");
    let after = m
        .call(
            "account.update",
            Some("m-11"),
            json!({"full_account": "B0010000002", "version": 2, "name": "x"}),
        )
        .await;
    assert_eq!(
        (code(&after), after.error.unwrap().reason),
        (4005, Some("account_closed".into()))
    );

    // The manager renames its fund (any script, at most 12 Chinese characters wide).
    let v = ok(m.call("fund.get", None, json!({"code": "B001"})).await)["version"]
        .as_u64()
        .unwrap();
    let renamed = ok(m
        .call(
            "fund.update",
            Some("m-12"),
            json!({"code": "B001", "version": v, "name": "崑崙價值成長壹號基金十二"}),
        )
        .await);
    assert_eq!(
        (renamed["name"].clone(), renamed["version"].as_u64()),
        (json!("崑崙價值成長壹號基金十二"), Some(v + 1))
    );
    assert_eq!(
        code(
            &m.call(
                "fund.update",
                Some("m-13"),
                json!({"code": "B001", "version": v + 1, "name": "昆仑价值成长一号基金十二三"})
            )
            .await
        ),
        4005
    );
    assert_eq!(
        ok(a.call("fund.get", None, json!({"code": "B001"})).await)["name"],
        "崑崙價值成長壹號基金十二"
    );

    // Audit rows: the manager sees its fund, the admin everything.
    let seen = items(&ok(m.call("audit.list", None, json!({})).await));
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|r| r["fund_code"] == "B001"), "{seen:?}");
    let all = items(&ok(a.call("audit.list", None, json!({"limit": 200})).await));
    assert!(all
        .iter()
        .any(|r| r["op"] == "bootstrap.admin" && r["fund_code"].is_null()));
    assert!(all.iter().any(|r| r["fund_code"] == "B002"));
    assert!(
        all.windows(2)
            .all(|w| w[0]["audit_seq"].as_u64() > w[1]["audit_seq"].as_u64()),
        "newest first"
    );
    let create = all
        .iter()
        .find(|r| r["op"] == "account.create" && r["request_id"] == "a-2")
        .unwrap();
    assert!(
        create["detail"]["reply"]["temp_password"].is_null(),
        "no one-time password in the audit trail"
    );
    let page = ok(a.call("audit.list", None, json!({"limit": 2})).await);
    assert_eq!((items(&page).len(), page["has_more"].clone()), (2, json!(true)));
    let next = ok(a
        .call("audit.list", None, json!({"limit": 2, "cursor": page["next_cursor"]}))
        .await);
    assert!(items(&next)[0]["audit_seq"].as_u64() < items(&page)[1]["audit_seq"].as_u64());

    // Assignments take effect at the next request.
    let g = ok(a
        .call(
            "user.assign_fund",
            Some("g-1"),
            json!({"user_id": mgr01, "fund_code": "B002"}),
        )
        .await);
    assert_eq!(g["funds"], json!(["B001", "B002"]));
    ok(m.call("account.get", None, json!({"full_account": "B0020000001"}))
        .await);
    ok(a.call(
        "user.unassign_fund",
        Some("g-2"),
        json!({"user_id": mgr01, "fund_code": "B002"}),
    )
    .await);
    assert_eq!(
        code(
            &m.call("account.get", None, json!({"full_account": "B0020000001"}))
                .await
        ),
        2300
    );
    assert_eq!(
        code(
            &a.call(
                "user.assign_fund",
                Some("g-3"),
                json!({"user_id": 1, "fund_code": "B002"})
            )
            .await
        ),
        4005,
        "admins are not assigned"
    );
    assert!(m.heartbeat().await);

    // The store and the administration interface.
    let st = ok(a.call("store.status", None, json!({})).await);
    assert_eq!(st["mode"], "normal");
    assert!(st["head_seq"].as_u64().unwrap() > 10);
    let admin_addr = sys.admin_addr.unwrap();
    let (c, body) = http_get(admin_addr, "/ready").await;
    let ready: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (c, ready["store"]["mode"].clone(), ready["manager"]["sessions"].clone()),
        (200, json!("normal"), json!(2))
    );
    let (c, body) = http_get(admin_addr, "/admin/store").await;
    assert_eq!(
        (c, serde_json::from_str::<Value>(&body).unwrap()["head_seq"].clone()),
        (200, st["head_seq"].clone())
    );
    let (_, text) = http_get(admin_addr, "/metrics").await;
    assert!(text.contains("system_store_mode{mode=\"normal\"} 1"), "{text}");
    assert!(text.contains("system_manager_logins_total{result=\"ok\"} 2"), "{text}");
    assert_eq!(http_get(admin_addr, "/health").await.0, 200);

    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn logins_lock_resume_and_end_with_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let mut cfg = system_cfg(dir.path(), &addr);
    cfg.manager.allowed_peers = vec!["192.0.2.1".parse().unwrap()];
    let sys = start_system(cfg).await;
    let mgr = sys.manager_addr.unwrap();
    let mut a = admin(&sys).await;
    let u = ok(a
        .call(
            "user.create",
            Some("u-1"),
            json!({"username": "mgr01", "role": "manager", "password": "manager-pass-1"}),
        )
        .await);
    let id = u["user"]["id"].as_u64().unwrap();

    // Five failures lock the username, even for the right password.
    for i in 0..5 {
        let r = Client::connect(mgr).await.login("mgr01", "wrong-password").await;
        assert_eq!(
            (code(&r), r.error.unwrap().reason),
            (2200, Some("invalid_credentials".into())),
            "attempt {i}"
        );
    }
    let locked = Client::connect(mgr).await.login("mgr01", "manager-pass-1").await;
    let e = locked.error.unwrap();
    assert_eq!((e.code, e.reason.as_deref()), (2200, Some("locked")));
    assert!(e.retry_after_ms.unwrap() > 50_000);
    assert!(ok(a.call("user.get", None, json!({"user_id": id})).await)["locked_until_us"].is_i64());
    assert_eq!(
        code(&Client::connect(mgr).await.login("nobody", "whatever-password").await),
        2200
    );

    // A reset ends the lock; the user must change the password.
    ok(a.call(
        "user.reset_password",
        Some("u-2"),
        json!({"user_id": id, "password": "fresh-pass-12"}),
    )
    .await);
    let mut m = Client::connect(mgr).await;
    let r = ok(m.login("mgr01", "fresh-pass-12").await);
    assert_eq!(r["session"]["user"]["must_change_password"], true);
    let token = r["resume_token"].as_str().unwrap().to_string();
    drop(m);

    // The resume token logs in once more without the password.
    let mut m = Client::connect(mgr).await;
    let resumed = ok(m.resume(&token).await);
    assert_eq!(resumed["session"]["user"]["id"], json!(id));
    assert_ne!(resumed["resume_token"].as_str().unwrap(), token);
    assert_eq!(
        code(&Client::connect(mgr).await.resume(&token).await),
        2200,
        "a token is used once"
    );

    // Disabling the user closes its session.
    let version = ok(a.call("user.get", None, json!({"user_id": id})).await)["version"].clone();
    ok(a.call(
        "user.update",
        Some("u-3"),
        json!({"user_id": id, "version": version, "status": "disabled"}),
    )
    .await);
    m.until_closed().await;
    assert!(
        m.events
            .iter()
            .any(|e| matches!(&e.body, EventBody::SessionRevoked(r) if r.reason == "user_disabled")),
        "{:?}",
        m.events
    );
    assert_eq!(
        code(&Client::connect(mgr).await.login("mgr01", "fresh-pass-12").await),
        2201
    );
    assert_eq!(
        code(
            &a.call(
                "user.update",
                Some("u-4"),
                json!({"user_id": 1, "version": 1, "status": "disabled"})
            )
            .await
        ),
        4005,
        "the last admin stays"
    );

    // A relay header from a peer outside allowed_peers is refused; direct loopback works.
    let mut relayed = Client::connect_relayed(mgr, "198.51.100.7".parse::<IpAddr>().unwrap()).await;
    relayed
        .send(&ManagerUpstream::Heartbeat(kunlun_common::wire::client::Heartbeat {
            ts_ms: 1,
        }))
        .await;
    assert!(relayed.recv().await.is_none());
    // The first frame must be a login.
    let mut raw = Client::connect(mgr).await;
    raw.send(&ManagerUpstream::Request(ManagerRequest::new(
        1,
        br#"{"op":"session.info"}"#.to_vec(),
    )))
    .await;
    match raw.recv().await {
        Some(ManagerDownstream::LoginResponse(r)) => assert_eq!(r.status, 2205),
        other => panic!("{other:?}"),
    }
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_holds_for_the_failing_address_only_and_an_address_backs_off() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let mut cfg = system_cfg(dir.path(), &addr);
    cfg.manager.allowed_peers = vec!["127.0.0.1".parse().unwrap()];
    cfg.manager.source_backoff_after = 8;
    cfg.manager.source_backoff_ms = 30_000;
    let sys = start_system(cfg).await;
    let mgr = sys.manager_addr.unwrap();
    let mut a = admin(&sys).await;
    let u = ok(a
        .call(
            "user.create",
            Some("u-1"),
            json!({"username": "mgr01", "role": "manager", "password": "manager-pass-1"}),
        )
        .await);
    let mgr01 = u["user"]["id"].as_u64().unwrap();
    ok(a.call(
        "user.create",
        Some("u-2"),
        json!({"username": "mgr02", "role": "manager", "password": "manager-pass-2"}),
    )
    .await);
    let attacker: IpAddr = "198.51.100.7".parse().unwrap();
    let owner: IpAddr = "203.0.113.25".parse().unwrap();

    // Five wrong passwords relayed from one address lock mgr01 for that address only.
    for i in 0..5 {
        let r = Client::connect_relayed(mgr, attacker)
            .await
            .login("mgr01", "wrong-password")
            .await;
        assert_eq!(
            (code(&r), r.error.unwrap().reason),
            (2200, Some("invalid_credentials".into())),
            "attempt {i}"
        );
    }
    let e = Client::connect_relayed(mgr, attacker)
        .await
        .login("mgr01", "manager-pass-1")
        .await
        .error
        .unwrap();
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (2200, Some("locked")),
        "the right password is not even checked"
    );
    let mut m = Client::connect_relayed(mgr, owner).await;
    let r = ok(m.login("mgr01", "manager-pass-1").await);
    assert_eq!(
        r["session"]["user"]["username"], "mgr01",
        "the owner logs in from another address"
    );
    drop(m);
    ok(Client::connect(mgr).await.login("mgr01", "manager-pass-1").await);

    // Three more failures from the address, on other usernames, and it must wait before trying any.
    for name in ["mgr02", "admin", "nobody"] {
        assert_eq!(
            code(
                &Client::connect_relayed(mgr, attacker)
                    .await
                    .login(name, "wrong-password")
                    .await
            ),
            2200
        );
    }
    let e = Client::connect_relayed(mgr, attacker)
        .await
        .login("mgr02", "manager-pass-2")
        .await
        .error
        .unwrap();
    assert_eq!((e.code, e.reason.as_deref()), (2200, Some("locked")));
    assert!(
        e.retry_after_ms.unwrap() > 20_000 && e.retry_after_ms.unwrap() <= 30_000,
        "{e:?}"
    );
    ok(Client::connect_relayed(mgr, owner)
        .await
        .login("mgr02", "manager-pass-2")
        .await);

    // An admin sees the lock; resetting the password lifts it.
    let user = ok(a.call("user.get", None, json!({"user_id": mgr01})).await);
    assert!(user["locked_until_us"].is_i64(), "{user}");
    ok(a.call(
        "user.reset_password",
        Some("u-3"),
        json!({"user_id": mgr01, "password": "fresh-pass-12"}),
    )
    .await);
    let user = ok(a.call("user.get", None, json!({"user_id": mgr01})).await);
    assert!(user["locked_until_us"].is_null(), "{user}");
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn degraded_until_loaded_state_and_answers_after_restart_and_data_outage() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let cfg = system_cfg(dir.path(), &addr);
    let sys = bootstrap::start(cfg.clone()).await.unwrap();
    let mgr = sys.manager_addr.unwrap();

    // Nothing to load from: logins wait.
    let r = Client::connect(mgr).await.login("admin", ADMIN_PW).await;
    let e = r.error.unwrap();
    assert_eq!(
        (e.code, e.reason.as_deref(), e.retriable),
        (6100, Some("degraded"), true)
    );

    let data = Data::start(dir.path(), &addr).await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the first admin", move || store.read().has_admin()).await;
    let mut a = admin(&sys).await;
    ok(
        a.call("fund.create", Some("w-1"), json!({"code": "B001", "name": "Fund One"}))
            .await,
    );
    let first = ok(a
        .call(
            "account.create",
            Some("a-1"),
            json!({"fund_code": "B001", "name": "Client one"}),
        )
        .await);
    assert!(first["temp_password"].is_string());
    drop(a);
    sys.shutdown().await;

    // A new process loads the state and the answers of the window.
    let mut cfg2 = cfg.clone();
    cfg2.system.bind = free_addr();
    let sys = start_system(cfg2).await;
    let mgr = sys.manager_addr.unwrap();
    let mut a = Client::connect_relayed(mgr, "198.51.100.7".parse::<IpAddr>().unwrap()).await;
    ok(a.login("admin", ADMIN_PW).await);
    assert_eq!(items(&ok(a.call("account.list", None, json!({})).await)).len(), 1);
    let replay = a
        .call(
            "account.create",
            Some("a-1"),
            json!({"fund_code": "B001", "name": "Client one"}),
        )
        .await;
    assert!(replay.replayed);
    let replay = ok(replay);
    assert_eq!(replay["account"], first["account"]);
    assert!(
        replay.get("temp_password").is_none(),
        "one-time passwords are not kept across restarts"
    );
    assert_eq!(
        ok(a.call(
            "account.create",
            Some("a-2"),
            json!({"fund_code": "B001", "name": "Client two"})
        )
        .await)["account"]["full_account"],
        "B0010000002"
    );
    let audit = items(&ok(a.call("audit.list", None, json!({"limit": 1})).await));
    assert_eq!(
        audit[0]["peer_ip"], "198.51.100.7",
        "the relay header carries the manager-app's address"
    );

    // kunlun-data stops: writes are refused with E6100, the session hears about it, logins
    // still work from memory.
    data.stop().await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::DataUnavailable).await;
    let refused = a
        .call(
            "account.create",
            Some("a-3"),
            json!({"fund_code": "B001", "name": "Client three"}),
        )
        .await;
    let e = refused.error.unwrap();
    assert_eq!(
        (e.code, e.reason.as_deref(), e.request_id.as_deref()),
        (6100, Some("data_unavailable"), Some("a-3"))
    );
    assert!(a.heartbeat().await);
    assert!(
        a.events
            .iter()
            .any(|e| matches!(&e.body, EventBody::StoreMode(m) if m.mode == StoreMode::DataUnavailable)),
        "{:?}",
        a.events
    );
    ok(Client::connect(mgr).await.login("admin", ADMIN_PW).await);
    assert_eq!(code(&a.call("audit.list", None, json!({})).await), 6100);

    // Back: the retry goes through.
    let data = Data::start(dir.path(), &addr).await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    assert_eq!(
        ok(a.call(
            "account.create",
            Some("a-3"),
            json!({"fund_code": "B001", "name": "Client three"})
        )
        .await)["account"]["full_account"],
        "B0010000003"
    );
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_answer_spans_several_frames() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let sys = start_system(system_cfg(dir.path(), &addr)).await;
    let mut a = admin(&sys).await;
    ok(
        a.call("fund.create", Some("w-1"), json!({"code": "B001", "name": "Fund One"}))
            .await,
    );
    let name = "N".repeat(60);
    for i in 0..180 {
        ok(a.call(
            "account.create",
            Some(&format!("a-{i}")),
            json!({"fund_code": "B001", "name": name, "markets": ["cna", "fx"], "password": "client-pass-1"}),
        )
        .await);
    }
    let page = ok(a.call("account.list", None, json!({"limit": 200})).await);
    assert!(a.last_frames >= 2, "{} frames", a.last_frames);
    let list = items(&page);
    assert_eq!(
        (list.len(), list[179]["full_account"].clone(), page["has_more"].clone()),
        (180, json!("B0010000180"), json!(false))
    );
    sys.shutdown().await;
    data.stop().await;
}
