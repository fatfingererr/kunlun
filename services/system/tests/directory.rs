//! The directory publication end to end in the test process: a real kunlun-data (its system
//! store on SQLite), kunlun-system with `[directory]`, and a consumer on the system listener
//! built from `kunlun_common::directory::consumer` the way dispatch uses it.
//!
//! - `clients.toml` imported into the empty store; the shrink guard; a manual publication
//!   applied and acknowledged; a suspension published at once as a security publication without
//!   a pending rename; the history; the generation continuing after a restart.
//! - No publication while kunlun-data is unavailable, a catch-up publication once it is back.
//! - Persisted before pushed: with a fake kunlun-data that answers a write late, the push comes
//!   only after the answer; a write it refuses is never pushed.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::consumer::{self, ApplyView, ConsumerSettings, ViewConsumer};
use kunlun_common::directory::{DirectoryPush, DirectoryView, PublishReason, TxnResult, ViewData};
use kunlun_common::manager::model::StoreMode;
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Value};

/// Records every push it applies.
#[derive(Default)]
struct Sink(Mutex<Vec<DirectoryPush>>);

impl ApplyView for Sink {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        self.0.lock().unwrap().push(push.clone());
        Ok(Vec::new())
    }
}

impl Sink {
    fn generations(&self) -> Vec<u64> {
        self.0.lock().unwrap().iter().map(|p| p.manifest.generation).collect()
    }

    fn last(&self) -> DirectoryPush {
        self.0.lock().unwrap().last().cloned().unwrap()
    }
}

fn clients_file(dir: &Path) -> String {
    let path = dir.join("clients.toml");
    let text = format!(
        "[[client]]\nfull_account = \"A0010000001\"\nmarkets = [\"fx\", \"cna\"]\nname = \"One\"\npassword_hash = \"{}\"\n\n[[client]]\nfull_account = \"A0010000002\"\nstatus = \"suspended\"\nmarkets = [\"fx\"]\n",
        cheap_hash("client-pw-1")
    );
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

fn directory_cfg(dir: &Path, data_addr: &str, catchup: bool) -> SystemConfig {
    let mut cfg = system_cfg(dir, data_addr);
    cfg.directory.enabled = true;
    cfg.directory.publish_times = vec!["00:00".into()];
    cfg.directory.catchup_on_start = catchup;
    cfg.directory.resend_unacked_ms = 500;
    cfg.bootstrap.import_clients = clients_file(dir);
    cfg.validate().unwrap();
    cfg
}

/// A dispatch-like consumer of the `auth` view on `bind`.
fn auth_consumer(dir: &Path, bind: &str) -> (Arc<Sink>, Arc<ViewConsumer>, tokio::task::JoinHandle<()>) {
    let resolved = load_from_toml_str("[redundant_channel.overrides.system]\nslot_count = 1\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n")
        .unwrap()
        .resolve("system");
    let client = SystemClient::spawn(bind.to_string(), "dispatch".to_string(), resolved);
    let sink = Arc::new(Sink::default());
    let settings = ConsumerSettings {
        service: "kunlun-dispatch".into(),
        view: DirectoryView::Auth,
        last_applied: dir.join("dispatch").join("directory-auth.json"),
        request_timeout: Duration::from_secs(2),
        retry_interval: Duration::from_millis(100),
    };
    let c = ViewConsumer::new(settings, sink.clone());
    let task = consumer::spawn(client, c.clone());
    (sink, c, task)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn publications_are_stored_pushed_applied_and_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let cfg = directory_cfg(dir.path(), &addr, false);
    let sys = start(cfg.clone()).await;
    let mut a = admin(&sys).await;

    // clients.toml was imported: two accounts, nothing published yet.
    let list = ok(a.call("account.list", None, json!({})).await);
    let items = list["items"].as_array().cloned().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items
        .iter()
        .all(|i| i["pending_publish"] == json!(true) && i["published_generation"].is_null()));
    let audit = ok(a.call("audit.list", None, json!({})).await);
    assert!(audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["op"] == "bootstrap.import_clients"));
    let st = ok(a.call("directory.status", None, json!({})).await);
    assert!(st["generation"].is_null() && st["pending_changes"] == json!(2), "{st}");

    // A consumer subscribes; the first manual publication reaches it.
    let (sink, consumer, task) = auth_consumer(dir.path(), &cfg.system.bind);
    let r = ok(a
        .call("directory.publish", Some("p-1"), json!({"reason": "first"}))
        .await);
    assert_eq!(
        (r["generation"].clone(), r["account_count"].clone()),
        (json!(1), json!(2))
    );
    let replay = a
        .call("directory.publish", Some("p-1"), json!({"reason": "first"}))
        .await;
    assert!(
        replay.replayed,
        "a repeated request_id answers the original publication"
    );
    wait_until("generation 1 applied", || sink.generations() == [1]).await;
    let p1 = sink.last();
    assert_eq!(p1.manifest.reason, PublishReason::Manual);
    let ViewData::Auth(entries) = &p1.data else { panic!() };
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].status, AccountStatus::Suspended);
    // Stored before it was pushed: the row is in kunlun-data.
    let link = sys.store.as_ref().unwrap().link().clone();
    let q =
        kunlun_common::data_query::DataQuery::SystemPublication(kunlun_common::data_query::system::PublicationQuery {
            request_id: 1,
            generation: 1,
            views: vec![DirectoryView::Auth],
        });
    let stored: kunlun_common::data_query::system::PublicationAnswer = link.query(&q).await.unwrap();
    assert_eq!(stored.pushes, vec![p1.clone()]);
    // The acknowledgment shows in the status and is written to kunlun-data.
    let mut status = Value::Null;
    for _ in 0..200 {
        status = ok(a.call("directory.status", None, json!({})).await);
        if status["consumers"][0]["acked_generation"] == json!(1) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        (
            status["consumers"][0]["consumer"].clone(),
            status["consumers"][0]["status"].clone(),
            status["consumers"][0]["connected"].clone()
        ),
        (json!("kunlun-dispatch"), json!("applied"), json!(true)),
        "{status}"
    );
    assert_eq!(status["pending_changes"], json!(0));
    let mut acks = 0;
    for _ in 0..100 {
        let a: kunlun_common::data_query::system::PublicationAnswer = link.query(&q).await.unwrap();
        acks = a.acks.len();
        if acks > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(acks >= 1, "the acknowledgment reached directory_ack");
    let one = ok(a
        .call("account.get", None, json!({"full_account": "A0010000001"}))
        .await);
    assert_eq!(
        (one["published_generation"].clone(), one["pending_publish"].clone()),
        (json!(1), json!(false))
    );

    // A rename waits; a suspension goes out at once, without the rename.
    let renamed = ok(a
        .call(
            "account.update",
            Some("u-1"),
            json!({"full_account": "A0010000001", "version": 1, "name": "Renamed"}),
        )
        .await);
    assert_eq!(renamed["pending_publish"], json!(true));
    ok(a.call(
        "account.update",
        Some("u-2"),
        json!({"full_account": "A0010000001", "version": 2, "status": "suspended"}),
    )
    .await);
    wait_until("the security publication applied", || sink.generations() == [1, 2]).await;
    let p2 = sink.last();
    assert_eq!(p2.manifest.reason, PublishReason::Security);
    let ViewData::Auth(entries) = &p2.data else { panic!() };
    assert_eq!(entries[0].status, AccountStatus::Suspended);
    let history = ok(a.call("directory.history", None, json!({})).await);
    let gens: Vec<Value> = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["generation"].clone())
        .collect();
    assert_eq!(gens, vec![json!(2), json!(1)], "{history}");
    assert_eq!(history["items"][0]["reason"], "security");

    // A restart continues the numbering and serves the stored publication.
    task.abort();
    drop(a);
    sys.shutdown().await;
    let mut again = cfg.clone();
    again.system.bind = free_addr();
    let sys = start(again).await;
    assert_eq!(
        sys.directory.as_ref().unwrap().current().map(|p| p.generation()),
        Some(2)
    );
    let mut a = admin(&sys).await;
    let r = ok(a.call("directory.publish", Some("p-2"), json!({})).await);
    assert_eq!(r["generation"], json!(3));
    // The shrink guard: the views did not shrink, so no confirmation was needed; the http view.
    let (code, body) = http_get(sys.admin_addr.unwrap(), "/admin/directory").await;
    assert_eq!(code, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["generation"], json!(3));
    let (_, metrics) = http_get(sys.admin_addr.unwrap(), "/metrics").await;
    assert!(metrics.contains("system_directory_generation 3"), "{metrics}");
    drop(consumer);
    drop(a);
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_publication_without_data_then_a_catch_up() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let cfg = directory_cfg(dir.path(), &addr, true);
    // kunlun-data is not running: degraded, nothing published, the slot waits.
    let sys = bootstrap::start(cfg.clone()).await.unwrap();
    let directory = sys.directory.clone().unwrap();
    wait_until("waiting for data", || directory.status().waiting_for_data).await;
    assert!(directory.current().is_none());
    // kunlun-data starts: the state loads, clients.toml is imported, the slot is caught up.
    let data = Data::start(dir.path(), &addr).await;
    wait_until("the catch-up publication", || directory.current().is_some()).await;
    let p = directory.current().unwrap();
    assert_eq!(
        (p.generation(), p.reason(), p.account_count()),
        (1, PublishReason::CatchUp, 2)
    );
    assert!(!directory.status().waiting_for_data);
    // The slot is done: no second publication.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(directory.current().unwrap().generation(), 1);
    sys.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_empty_store_needs_a_confirmation_and_disabled_directories_refuse() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let mut cfg = directory_cfg(dir.path(), &addr, false);
    cfg.bootstrap.import_clients = String::new();
    let sys = start(cfg).await;
    let mut a = admin(&sys).await;
    assert_eq!(code(&a.call("directory.publish", Some("e-1"), json!({})).await), 4104);
    let r = ok(a
        .call("directory.publish", Some("e-2"), json!({"confirm_shrink": true}))
        .await);
    assert_eq!(
        (r["generation"].clone(), r["account_count"].clone()),
        (json!(1), json!(0))
    );
    drop(a);
    sys.shutdown().await;
    // Without [directory]: the operations are not served.
    let sys = start(system_cfg(dir.path(), &addr)).await;
    let mut a = admin(&sys).await;
    assert_eq!(code(&a.call("directory.status", None, json!({})).await), 4004);
    drop(a);
    sys.shutdown().await;
    data.stop().await;
}

/// Applies like [`Sink`], noting when.
#[derive(Default)]
struct TimedSink(Mutex<Vec<(u64, tokio::time::Instant)>>);

impl ApplyView for TimedSink {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        self.0
            .lock()
            .unwrap()
            .push((push.manifest.generation, tokio::time::Instant::now()));
        Ok(Vec::new())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_publication_is_pushed_only_after_kunlun_data_stored_it() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::new(Mutex::new(FakeState::default()))).await;
    let mut cfg = directory_cfg(dir.path(), &addr, false);
    cfg.bootstrap.import_clients = String::new();
    let sys = start(cfg.clone()).await;
    let mut a = admin(&sys).await;
    let resolved = load_from_toml_str(
        "[redundant_channel.overrides.system]
slot_count = 1
reconnect_backoff_initial_us = 20000
reconnect_backoff_max_us = 200000
",
    )
    .unwrap()
    .resolve("system");
    let client = SystemClient::spawn(cfg.system.bind.clone(), "dispatch".to_string(), resolved);
    let sink = Arc::new(TimedSink::default());
    let settings = ConsumerSettings {
        service: "kunlun-dispatch".into(),
        view: DirectoryView::Auth,
        last_applied: dir.path().join("directory-auth.json"),
        request_timeout: Duration::from_secs(2),
        retry_interval: Duration::from_millis(100),
    };
    let task = consumer::spawn(client, ViewConsumer::new(settings, sink.clone()));
    wait_until("the subscription", || {
        sys.directory.as_ref().unwrap().subscribers().count() == 1
    })
    .await;

    // kunlun-data refuses the write set: nothing is pushed.
    fake.with(|s| s.reject_next = Some(9203));
    assert_eq!(
        code(
            &a.call("directory.publish", Some("f-1"), json!({"confirm_shrink": true}))
                .await
        ),
        9203
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        sink.0.lock().unwrap().is_empty(),
        "a refused publication is never pushed"
    );

    // kunlun-data stores it but answers 800 ms late: the push follows the answer.
    fake.with(|s| s.late_ms = Some(800));
    let asked = tokio::time::Instant::now();
    let r = ok(a
        .call("directory.publish", Some("f-2"), json!({"confirm_shrink": true}))
        .await);
    assert_eq!(r["generation"], json!(1));
    wait_until("the push", || !sink.0.lock().unwrap().is_empty()).await;
    let (generation, at) = sink.0.lock().unwrap()[0];
    assert_eq!(generation, 1);
    assert!(
        at.duration_since(asked) >= Duration::from_millis(750),
        "pushed {:?} after the request",
        at.duration_since(asked)
    );
    fake.with(|s| s.late_ms = None);
    task.abort();
    drop(a);
    sys.shutdown().await;
    fake.stop().await;
}
