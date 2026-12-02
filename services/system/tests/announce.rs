//! System announcements end to end in the test process: kunlun-system with `[announcements]` and
//! the administration interface (no store needed), a dispatch-like subscriber on the system
//! listener built from `SystemClient`, and a manual clock for the windows.
//!
//! - A subscriber gets the whole set at once and with every change; its acknowledgment is the
//!   delivery the creation answers with; without one the set is pushed again three times.
//! - Instant announcements are pushed once and never held in the set.
//! - A window closes at its end; an early end leaves a tombstone until the original end.
//! - A restart has a new `boot` and ends the `until_restart` announcements (tombstones).
//! - Daily windows open and close.
//! - The administration interface refuses what the rules refuse, answers a repeated request id
//!   with the original answer, and `kunlun-system announce` ends by category only the active
//!   ones; its exit codes.
//! - A corrupt journal leaves announcements unavailable, not the service.
//! - Manager-app sessions get `announcement` events and read `announcement.list`.

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::announce::{AnnounceAck, AnnouncePush, AnnounceSubscribe, AnnounceSubscribeAnswer};
use kunlun_common::manager::event::EventBody;
use kunlun_common::manager::model::StoreMode;
use kunlun_common::redundant_channel::ServerPushHandler;
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::system_redundant_client::SystemClient;
use kunlun_system::bootstrap::cli::{admin_request, run_announce, AnnounceAction, EndTarget, SendArgs};
use kunlun_system::bootstrap::{self, StartOptions, SystemHandle};
use kunlun_system::config::SystemConfig;
use kunlun_system::tasks::clock::ManualClock;
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// 2026-11-18 08:00 in Shanghai.
const T0: i64 = 1_794_960_000_000_000;
const MIN: i64 = 60_000_000;
const WAIT: Duration = Duration::from_secs(15);

fn free_addr() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", l.local_addr().unwrap().port())
}

fn cfg(dir: &Path) -> SystemConfig {
    let mut cfg = SystemConfig::default();
    cfg.system.bind = free_addr();
    cfg.system.data_dir = dir.to_path_buf();
    cfg.system.schedule_check_interval_ms = 200;
    cfg.launcher.enabled = false;
    cfg.order_heartbeat.enabled = false;
    cfg.admin_http.enabled = true;
    cfg.admin_http.bind = "127.0.0.1:0".into();
    cfg.announcements.enabled = true;
    cfg.announcements.ack_wait_ms = 300;
    cfg.validate().unwrap();
    cfg
}

async fn start(cfg: SystemConfig, clock: &ManualClock) -> SystemHandle {
    bootstrap::start_with(
        cfg,
        StartOptions {
            announce_clock: Some(clock.clock()),
            ..StartOptions::default()
        },
    )
    .await
    .unwrap()
}

fn admin(sys: &SystemHandle) -> String {
    sys.admin_addr.unwrap().to_string()
}

async fn post(sys: &SystemHandle, path: &str, body: Value) -> (u16, Value) {
    admin_request(&admin(sys), "POST", path, Some(&body)).await.unwrap()
}

async fn get(sys: &SystemHandle, path: &str) -> (u16, Value) {
    admin_request(&admin(sys), "GET", path, None).await.unwrap()
}

fn once(minutes: u32) -> Value {
    json!({ "kind": "once", "minutes": minutes })
}

fn create_body(code: &str, schedule: Value) -> Value {
    json!({ "code": code, "params": {}, "schedule": schedule, "operator": "tester", "wait_ms": 2000 })
}

fn upgrade(minutes: u32) -> Value {
    json!({ "code": "maintenance_upgrade", "params": { "minutes": minutes.to_string() }, "schedule": once(minutes), "operator": "tester", "wait_ms": 2000 })
}

/// A dispatch-like subscriber: every push is decoded (items as JSON), acknowledged with
/// `sessions` while `ack` holds, and handed to the test.
struct FakeDispatch {
    _client: Arc<SystemClient>,
    rx: mpsc::UnboundedReceiver<AnnouncePush<Value>>,
    ack: Arc<AtomicBool>,
    answer: AnnounceSubscribeAnswer,
}

struct Pushes(mpsc::UnboundedSender<Vec<u8>>);

impl ServerPushHandler for Pushes {
    fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
        let _ = self.0.send(payload);
    }
}

impl FakeDispatch {
    async fn start(bind: &str, ack: bool, sessions: u64) -> Self {
        let resolved = load_from_toml_str("[redundant_channel.overrides.system]\nslot_count = 1\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n").unwrap().resolve("system");
        let client = SystemClient::spawn(bind.to_string(), "dispatch".to_string(), resolved);
        assert!(client.wait_for_slot_up(WAIT).await, "the fake dispatch connects");
        let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (tx, rx) = mpsc::unbounded_channel();
        let ack = Arc::new(AtomicBool::new(ack));
        let (c, a) = (client.clone(), ack.clone());
        tokio::spawn(async move {
            while let Some(payload) = raw_rx.recv().await {
                let push = AnnouncePush::<Value>::from_payload(&payload).unwrap();
                if a.load(Ordering::SeqCst) {
                    let reply = match &push {
                        AnnouncePush::Set {
                            boot, set_rev, items, ..
                        } => AnnounceAck::Set {
                            boot: boot.clone(),
                            set_rev: *set_rev,
                            service: "kunlun-dispatch".into(),
                            sessions,
                            new_items: items.len() as u64,
                            ended_items: 0,
                        },
                        AnnouncePush::Flash { boot, flash_seq, .. } => AnnounceAck::Flash {
                            boot: boot.clone(),
                            flash_seq: *flash_seq,
                            service: "kunlun-dispatch".into(),
                            sessions,
                        },
                    };
                    c.send_announce_ack(&reply.to_json().unwrap()).await.unwrap();
                }
                let _ = tx.send(push);
            }
        });
        let reply = client
            .subscribe_announcements(
                &AnnounceSubscribe::new("kunlun-dispatch").to_json().unwrap(),
                Arc::new(Pushes(raw_tx)),
                WAIT,
            )
            .await
            .unwrap();
        let answer = AnnounceSubscribeAnswer::from_reply(&reply).unwrap();
        Self {
            _client: client,
            rx,
            ack,
            answer,
        }
    }

    async fn next(&mut self) -> AnnouncePush<Value> {
        tokio::time::timeout(WAIT, self.rx.recv())
            .await
            .expect("a push")
            .expect("pushes closed")
    }

    /// The next set push: its `set_rev` and items.
    async fn next_set(&mut self) -> (u64, Vec<Value>) {
        loop {
            if let AnnouncePush::Set { set_rev, items, .. } = self.next().await {
                return (set_rev, items);
            }
        }
    }

    /// Set pushes until one passes `want`.
    async fn set_where(&mut self, what: &str, want: impl Fn(&[Value]) -> bool) -> (u64, Vec<Value>) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let push = tokio::time::timeout(left, self.rx.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
                .unwrap();
            if let AnnouncePush::Set { set_rev, items, .. } = push {
                if want(&items) {
                    return (set_rev, items);
                }
            }
        }
    }

    async fn none_within(&mut self, within: Duration) {
        if let Ok(Some(p)) = tokio::time::timeout(within, self.rx.recv()).await {
            panic!("unexpected push {p:?}");
        }
    }
}

fn keys(items: &[Value]) -> Vec<(u64, u64, String)> {
    items
        .iter()
        .map(|i| {
            (
                i["id"].as_u64().unwrap(),
                i["rev"].as_u64().unwrap(),
                i["state"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dispatch_gets_the_set_at_once_and_its_acknowledgment_is_the_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let mut d = FakeDispatch::start(&c.system.bind, true, 37).await;
    assert!(
        d.answer.ok && d.answer.boot.as_deref().is_some_and(|b| b.len() == 16) && d.answer.set_rev == Some(1),
        "{:?}",
        d.answer
    );
    assert_eq!(d.next_set().await, (1, vec![]), "the whole set at once, even empty");
    let (code, v) = post(&sys, "/admin/announcements", upgrade(5)).await;
    assert_eq!(code, 200, "{v}");
    let r = &v["result"];
    assert_eq!(
        (
            r["id"].clone(),
            r["rev"].clone(),
            r["state"].clone(),
            r["severity"].clone(),
            r["audience"].clone()
        ),
        (json!(1), json!(1), json!("active"), json!("warning"), json!("all"))
    );
    assert_eq!(r["texts"]["zh-CN"], "系统维护升级中，预计 5 分钟后恢复。");
    assert_eq!(
        (
            r["window"]["start_us"].as_i64(),
            r["window"]["end_us"].as_i64(),
            r["created_by"].as_str()
        ),
        (Some(T0), Some(T0 + 5 * MIN), Some("host:tester"))
    );
    let dl = &r["delivered"];
    assert_eq!(
        (dl["set_rev"].clone(), dl["boot"].clone()),
        (json!(2), json!(d.answer.boot.clone().unwrap()))
    );
    assert_eq!(
        (
            dl["dispatch"][0]["service"].clone(),
            dl["dispatch"][0]["sessions"].clone()
        ),
        (json!("kunlun-dispatch"), json!(37))
    );
    let (rev, items) = d.next_set().await;
    assert_eq!((rev, keys(&items)), (2, vec![(1, 1, "active".to_string())]));
    assert_eq!(
        (
            items[0]["code"].clone(),
            items[0]["start_ms"].as_i64(),
            items[0]["end_ms"].as_i64(),
            items[0]["flash"].clone()
        ),
        (json!(1001), Some(T0 / 1000), Some((T0 + 5 * MIN) / 1000), json!(false))
    );
    // The status and the metrics show it.
    let (code, ready) = get(&sys, "/ready").await;
    assert_eq!(code, 200);
    let a = &ready["announcements"];
    assert_eq!(
        (
            a["state"].clone(),
            a["active"].clone(),
            a["set_rev"].clone(),
            a["subscribers"][0]["acked_set_rev"].clone()
        ),
        (json!("ok"), json!(1), json!(2), json!(2)),
        "{a}"
    );
    let metrics = admin_request(&admin(&sys), "GET", "/metrics", None).await.unwrap().1;
    let text = metrics.as_str().unwrap();
    assert!(
        text.contains("system_announcements_total{result=\"created\"} 1")
            && text.contains("system_announcements_active 1"),
        "{text}"
    );
    assert!(text.contains("system_announcement_pushes_total{kind=\"set\",result=\"acked\"}"));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unacknowledged_set_is_pushed_again_three_times_and_the_creation_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let mut d = FakeDispatch::start(&c.system.bind, false, 0).await;
    let (code, v) = post(&sys, "/admin/announcements", upgrade(5)).await;
    assert_eq!(code, 200);
    assert_eq!(
        v["result"]["delivered"]["dispatch"],
        json!([]),
        "no acknowledgment within the wait"
    );
    assert_eq!(kunlun_system::bootstrap::cli::send_exit_code(code, &v), 3);
    let mut pushes = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(2_500);
    while let Ok(Some(p)) = tokio::time::timeout_at(deadline, d.rx.recv()).await {
        if let AnnouncePush::Set { set_rev, .. } = p {
            pushes.push(set_rev);
        }
    }
    assert_eq!(
        pushes.iter().filter(|r| **r == 2).count(),
        4,
        "set 2 once and three more times: {pushes:?}"
    );
    // Acknowledged now: no more.
    d.ack.store(true, Ordering::SeqCst);
    let (code, _) = post(&sys, "/admin/announcements", upgrade(6)).await;
    assert_eq!(code, 200);
    assert_eq!(d.next_set().await.0, 3);
    d.none_within(Duration::from_millis(900)).await;
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instant_announcements_are_pushed_once_and_never_held() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let mut d = FakeDispatch::start(&c.system.bind, true, 5).await;
    d.next_set().await;
    let (code, v) = post(&sys, "/admin/announcements", json!({ "code": "maintenance_restart", "params": { "at": "16:00", "minutes": "5" }, "schedule": { "kind": "once" }, "operator": "tester" })).await;
    assert_eq!(code, 200, "{v}");
    let r = &v["result"];
    assert_eq!(
        (
            r["flash"].clone(),
            r["state"].clone(),
            r["delivered"]["flash_seq"].clone(),
            r["delivered"]["dispatch"][0]["sessions"].clone()
        ),
        (json!(true), json!("expired"), json!(1), json!(5)),
        "{r}"
    );
    match d.next().await {
        AnnouncePush::Flash { flash_seq, item, .. } => {
            assert_eq!(
                (
                    flash_seq,
                    item["id"].clone(),
                    item["flash"].clone(),
                    item["end_ms"].clone()
                ),
                (1, json!(1), json!(true), Value::Null)
            );
            assert_eq!(
                item["texts"]["en"],
                "The system will restart at 16:00 and be unavailable for about 5 minutes."
            );
        }
        other => panic!("expected a flash, got {other:?}"),
    }
    d.none_within(Duration::from_millis(600)).await;
    // Scheduled instant one (a second later: one instant creation a second): pushed when its start comes.
    clock.advance(2_000_000);
    let (code, v) = post(&sys, "/admin/announcements", json!({ "code": "custom", "texts": { "en": "in ten minutes" }, "schedule": { "kind": "once", "start_us": T0 + 10 * MIN }, "operator": "tester" })).await;
    assert_eq!(
        (code, v["result"]["state"].clone(), v["result"].get("delivered")),
        (200, json!("scheduled"), None)
    );
    d.none_within(Duration::from_millis(500)).await;
    clock.advance(10 * MIN);
    assert!(matches!(d.next().await, AnnouncePush::Flash { flash_seq: 2, .. }));
    // A second instant one within the second is refused (E6001).
    let (code, _) = post(
        &sys,
        "/admin/announcements",
        create_body("maintenance_done", json!({ "kind": "once" })),
    )
    .await;
    assert_eq!(code, 200);
    let (code, v) = post(
        &sys,
        "/admin/announcements",
        create_body("maintenance_done", json!({ "kind": "once" })),
    )
    .await;
    assert_eq!(
        (code, v["error"]["code"].clone(), v["error"]["reason"].clone()),
        (503, json!(6001), json!("rate_limited"))
    );
    assert!(v["error"]["retry_after_ms"]
        .as_u64()
        .is_some_and(|ms| ms > 0 && ms <= 1000));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn windows_close_and_an_early_end_leaves_a_tombstone_until_the_original_end() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let mut d = FakeDispatch::start(&c.system.bind, true, 2).await;
    d.next_set().await;
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    assert_eq!(post(&sys, "/admin/announcements", upgrade(30)).await.0, 200);
    d.set_where("both", |i| i.len() == 2).await;
    clock.advance(5 * MIN);
    let (_, items) = d.set_where("the first window closed", |i| i.len() == 1).await;
    assert_eq!(keys(&items), [(2, 1, "active".to_string())]);
    // End the second early: a tombstone one rev higher, kept until the original end.
    let (code, v) = post(
        &sys,
        "/admin/announcements/2/end",
        json!({ "reason": "maintenance finished", "operator": "tester" }),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        (
            v["result"]["state"].clone(),
            v["result"]["rev"].clone(),
            v["result"]["end_reason"].clone(),
            v["result"]["ended_by"].clone()
        ),
        (
            json!("ended"),
            json!(2),
            json!("maintenance finished"),
            json!("host:tester")
        )
    );
    assert!(v["result"]["delivered"]["dispatch"]
        .as_array()
        .is_some_and(|a| a.len() == 1));
    let (_, items) = d
        .set_where("the tombstone", |i| i.first().is_some_and(|x| x["state"] == "ended"))
        .await;
    assert_eq!(keys(&items), [(2, 2, "ended".to_string())]);
    assert_eq!(
        items[0]["end_ms"].as_i64(),
        Some((T0 + 30 * MIN) / 1000),
        "the original end"
    );
    // Ending again is refused; an unknown one is not found.
    let (code, v) = post(&sys, "/admin/announcements/2/end", json!({ "operator": "tester" })).await;
    assert_eq!((code, v["error"]["reason"].clone()), (409, json!("already_ended")));
    let (code, v) = post(&sys, "/admin/announcements/99/end", json!({})).await;
    assert_eq!((code, v["error"]["code"].clone()), (404, json!(9002)));
    clock.advance(24 * MIN);
    d.none_within(Duration::from_millis(500)).await;
    clock.advance(MIN);
    assert_eq!(d.set_where("the tombstone gone", <[Value]>::is_empty).await.1.len(), 0);
    // The history keeps both, with every change.
    let (_, list) = get(&sys, "/admin/announcements?all=1").await;
    let states: Vec<(Value, Value)> = list["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["id"].clone(), i["state"].clone()))
        .collect();
    assert_eq!(states, [(json!(1), json!("expired")), (json!(2), json!("ended"))]);
    assert_eq!(
        get(&sys, "/admin/announcements").await.1["result"]["items"],
        json!([]),
        "nothing live"
    );
    let (_, show) = get(&sys, "/admin/announcements/2").await;
    let ops: Vec<Value> = show["result"]["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["op"].clone())
        .collect();
    assert_eq!(ops, [json!("create"), json!("end")]);
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_has_a_new_boot_and_ends_until_restart_announcements() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let mut body = upgrade(5);
    body["until_restart"] = json!(true);
    body["request_id"] = json!("maint-20261118T000000Z-1");
    let (code, v) = post(&sys, "/admin/announcements", body.clone()).await;
    assert_eq!((code, v["result"]["until_restart"].clone()), (200, json!(true)));
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    let first_boot = get(&sys, "/ready").await.1["announcements"]["boot"].clone();
    sys.shutdown().await;

    clock.advance(MIN);
    let mut c2 = c.clone();
    c2.system.bind = free_addr();
    let sys = start(c2.clone(), &clock).await;
    let mut d = FakeDispatch::start(&c2.system.bind, true, 1).await;
    assert_ne!(d.answer.boot.clone().map(Value::String), Some(first_boot), "a new boot");
    assert_eq!(d.answer.set_rev, Some(1), "counted from 1 again");
    let (rev, items) = d.next_set().await;
    assert_eq!(
        (rev, keys(&items)),
        (1, vec![(1, 2, "ended".to_string()), (2, 1, "active".to_string())]),
        "the until_restart one is a tombstone"
    );
    let (_, show) = get(&sys, "/admin/announcements/1").await;
    assert_eq!(
        (
            show["result"]["state"].clone(),
            show["result"]["end_reason"].clone(),
            show["result"]["ended_by"].clone()
        ),
        (json!("ended"), json!("restart"), Value::Null)
    );
    assert_eq!(show["result"]["revisions"][1]["op"], "restart_end");
    // The request id still answers its original result after the restart.
    let (code, again) = post(&sys, "/admin/announcements", body).await;
    assert_eq!(
        (code, again["replayed"].clone(), again["result"]["id"].clone()),
        (200, json!(true), json!(1))
    );
    // The journal has the three kinds of lines.
    let text = std::fs::read_to_string(dir.path().join("announcements.jsonl")).unwrap();
    let kinds: Vec<&str> = text
        .lines()
        .map(|l| {
            if l.contains("\"kind\":\"create\"") {
                "create"
            } else if l.contains("\"kind\":\"restart_end\"") {
                "restart_end"
            } else {
                "other"
            }
        })
        .collect();
    assert_eq!(kinds, ["create", "create", "restart_end"]);
    assert!(text.lines().all(|l| l.contains("\"crc32\":\"")));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daily_windows_open_and_close_every_day() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let mut d = FakeDispatch::start(&c.system.bind, true, 1).await;
    d.next_set().await;
    let (code, v) = post(&sys, "/admin/announcements", json!({ "code": "custom", "texts": { "zh-CN": "距收盘还有 10 分钟。", "en": "10 minutes to the close." }, "schedule": { "kind": "daily", "at": "08:10", "minutes": 5, "days": "weekdays" }, "operator": "tester" })).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        (
            v["result"]["state"].clone(),
            v["result"]["window"]["occ"].clone(),
            v["result"]["schedule"]["to"].clone()
        ),
        (json!("scheduled"), json!("2026-11-18"), json!("2027-11-18"))
    );
    d.none_within(Duration::from_millis(400)).await;
    clock.advance(10 * MIN);
    let (_, items) = d.set_where("today's window", |i| i.len() == 1).await;
    assert_eq!(
        (items[0]["occ"].clone(), items[0]["state"].clone()),
        (json!("2026-11-18"), json!("active"))
    );
    clock.advance(5 * MIN);
    d.set_where("closed", <[Value]>::is_empty).await;
    clock.advance(24 * 60 * MIN - 3 * MIN);
    let (_, items) = d.set_where("tomorrow's window", |i| i.len() == 1).await;
    assert_eq!(items[0]["occ"], "2026-11-19");
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_rules_refuse_and_a_repeated_request_id_answers_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let mut c = cfg(dir.path());
    c.announcements.max_active = 2;
    c.announcements.max_per_hour = 4;
    let sys = start(c, &clock).await;
    let refused = |v: &Value| (v["error"]["code"].clone(), v["error"]["reason"].clone());
    for (body, reason) in [
        (create_body("no_such_code", once(5)), "unknown_code"),
        (create_body("maintenance_upgrade", once(5)), "missing_param"),
        (
            json!({ "code": "maintenance_done", "params": { "minutes": "5" }, "schedule": once(5) }),
            "unknown_param",
        ),
        (
            json!({ "code": "maintenance_upgrade", "params": { "minutes": "soon" }, "schedule": once(5) }),
            "bad_param",
        ),
        (create_body("custom", once(5)), "text_missing"),
        (
            json!({ "code": "custom", "texts": { "zh-CN": "系統維護" }, "schedule": once(5) }),
            "text_outside_gb2312",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "café" }, "schedule": once(5) }),
            "text_not_ascii",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "x".repeat(301) }, "schedule": once(5) }),
            "text_too_long",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "a\nb\nc\nd" }, "schedule": once(5) }),
            "text_too_many_lines",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "a\tb" }, "schedule": once(5) }),
            "text_control_char",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "x" }, "schedule": once(10_081) }),
            "bad_schedule",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "x" }, "schedule": { "kind": "daily", "at": "09:00", "minutes": 1441 } }),
            "bad_schedule",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "x" }, "schedule": { "kind": "daily", "at": "09:00", "minutes": 5, "days": "trading_days" } }),
            "bad_schedule",
        ),
        (
            json!({ "code": "custom", "texts": { "en": "x" }, "severity": "fatal", "schedule": once(5) }),
            "bad_field",
        ),
    ] {
        let (code, v) = post(&sys, "/admin/announcements", body.clone()).await;
        assert_eq!((code, refused(&v)), (409, (json!(4005), json!(reason))), "{body}: {v}");
    }
    // Not JSON, or a body over 64 KiB.
    let (code, v) = admin_request(
        &admin(&sys),
        "POST",
        "/admin/announcements",
        Some(&json!("x".repeat(70_000))),
    )
    .await
    .unwrap();
    assert_eq!((code, v["error"]["code"].clone()), (400, json!(4005)));
    let (code, _) = post(&sys, "/admin/announcements", json!({ "code": "custom" })).await;
    assert_eq!(code, 400, "no schedule");
    // The number code works like the slug; a repeated request id answers the original.
    let mut body = json!({ "code": 1001, "params": { "minutes": "5" }, "schedule": once(5), "request_id": "same-1", "wait_ms": 0 });
    let (code, first) = post(&sys, "/admin/announcements", body.clone()).await;
    assert_eq!(
        (code, first["result"]["slug"].clone()),
        (200, json!("maintenance_upgrade"))
    );
    body["params"]["minutes"] = json!("6");
    let (code, again) = post(&sys, "/admin/announcements", body).await;
    assert_eq!(
        (
            code,
            again["replayed"].clone(),
            again["result"]["id"].clone(),
            again["result"]["params"]["minutes"].clone()
        ),
        (200, json!(true), json!(1), json!("5"))
    );
    // At most two live ones.
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    let (code, v) = post(&sys, "/admin/announcements", upgrade(5)).await;
    assert_eq!((code, refused(&v)), (409, (json!(4005), json!("too_many_active"))));
    assert_eq!(post(&sys, "/admin/announcements/1/end", json!({})).await.0, 200);
    // Four creations an hour (refused attempts do not count): a fifth is refused.
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    assert_eq!(post(&sys, "/admin/announcements/2/end", json!({})).await.0, 200);
    assert_eq!(post(&sys, "/admin/announcements/3/end", json!({})).await.0, 200);
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    let (code, v) = post(&sys, "/admin/announcements", upgrade(5)).await;
    assert_eq!((code, refused(&v)), (503, (json!(6001), json!("rate_limited"))));
    assert!(v["error"]["retry_after_ms"].as_u64().is_some_and(|ms| ms > 0));
    // The catalog.
    let (code, cat) = get(&sys, "/admin/announcements/catalog").await;
    assert_eq!(
        (
            code,
            cat["result"]["items"].as_array().map(Vec::len),
            cat["result"]["timezone"].clone()
        ),
        (200, Some(13), json!("Asia/Shanghai"))
    );
    assert_eq!(
        cat["result"]["items"][0]["params"],
        json!([{ "name": "minutes", "kind": "int" }])
    );
    assert_eq!(get(&sys, "/admin/announcements/x").await.0, 400);
    assert_eq!(get(&sys, "/admin/announcements/77").await.0, 404);
    sys.shutdown().await;
}

fn send(code: &str, params: &[(&str, &str)], minutes: Option<u32>) -> AnnounceAction {
    AnnounceAction::Send(Box::new(SendArgs {
        code: code.into(),
        params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        minutes,
        operator: "tester".into(),
        wait_ms: 1_000,
        ..SendArgs::default()
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_command_line_ends_by_category_only_the_active_ones_and_reports_its_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    let a = admin(&sys);
    // No dispatch: created, nobody acknowledged (3).
    assert_eq!(
        run_announce(&a, &send("maintenance_upgrade", &[("minutes", "5")], Some(5))).await,
        3
    );
    let _d = FakeDispatch::start(&c.system.bind, true, 4).await;
    // A dispatch acknowledges (0); refused (1).
    assert_eq!(
        run_announce(&a, &send("service_degraded", &[("service", "quote")], Some(30))).await,
        0
    );
    assert_eq!(run_announce(&a, &send("maintenance_upgrade", &[], Some(5))).await, 1);
    // A scheduled maintenance notice stays; the active ones of the category end.
    let scheduled = json!({ "code": "maintenance_scheduled", "params": { "start": "16:00", "end": "16:30" }, "schedule": { "kind": "once", "start_local": "15:00", "minutes": 60 }, "operator": "tester" });
    let (code, v) = post(&sys, "/admin/announcements", scheduled).await;
    assert_eq!((code, v["result"]["state"].clone()), (200, json!("scheduled")));
    let end_cat = |cat: &str| AnnounceAction::End {
        target: EndTarget::Category(cat.into()),
        reason: Some("maintenance finished".into()),
        operator: "tester".into(),
        request_id: Some("maint-20261118T093000Z-12345".into()),
    };
    assert_eq!(run_announce(&a, &end_cat("maintenance")).await, 0);
    let (_, list) = get(&sys, "/admin/announcements?all=1").await;
    let states: Vec<(Value, Value)> = list["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["slug"].clone(), i["state"].clone()))
        .collect();
    assert_eq!(
        states,
        [
            (json!("maintenance_upgrade"), json!("ended")),
            (json!("service_degraded"), json!("active")),
            (json!("maintenance_scheduled"), json!("scheduled"))
        ]
    );
    let (_, one) = get(&sys, "/admin/announcements/1").await;
    assert_eq!(
        one["result"]["revisions"][1]["request_id"],
        "maint-20261118T093000Z-12345-1"
    );
    // Nothing left to end is a success too.
    assert_eq!(run_announce(&a, &end_cat("maintenance")).await, 0);
    assert_eq!(
        run_announce(
            &a,
            &AnnounceAction::End {
                target: EndTarget::Code("service_degraded".into()),
                reason: None,
                operator: "tester".into(),
                request_id: None
            }
        )
        .await,
        0
    );
    assert_eq!(get(&sys, "/admin/announcements/2").await.1["result"]["state"], "ended");
    assert_eq!(
        run_announce(
            &a,
            &AnnounceAction::End {
                target: EndTarget::Id(2),
                reason: None,
                operator: "tester".into(),
                request_id: None
            }
        )
        .await,
        1,
        "already ended"
    );
    assert_eq!(run_announce(&a, &AnnounceAction::List { all: true }).await, 0);
    assert_eq!(run_announce(&a, &AnnounceAction::Catalog).await, 0);
    sys.shutdown().await;
    // A kunlun-system without announcements answers 404 (1); none at all is a connection error (2).
    let mut off = cfg(dir.path());
    off.announcements.enabled = false;
    let sys = start(off, &clock).await;
    let a = admin(&sys);
    let (code, v) = get(&sys, "/admin/announcements").await;
    assert_eq!(
        (code, v["error"]["code"].clone(), v["error"]["reason"].clone()),
        (404, json!(4004), json!("not_available"))
    );
    assert_eq!(run_announce(&a, &send("maintenance_done", &[], None)).await, 1);
    assert_eq!(
        run_announce(
            &a,
            &AnnounceAction::End {
                target: EndTarget::Category("maintenance".into()),
                reason: None,
                operator: "x".into(),
                request_id: None
            }
        )
        .await,
        1
    );
    sys.shutdown().await;
    assert_eq!(run_announce(&a, &AnnounceAction::List { all: false }).await, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_corrupt_journal_leaves_announcements_unavailable_not_the_service() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let c = cfg(dir.path());
    let sys = start(c.clone(), &clock).await;
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    assert_eq!(post(&sys, "/admin/announcements", upgrade(6)).await.0, 200);
    sys.shutdown().await;
    let path = dir.path().join("announcements.jsonl");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("\"id\":1", "\"id\":1 ", 1)).unwrap();
    let mut c2 = c;
    c2.system.bind = free_addr();
    let sys = start(c2.clone(), &clock).await;
    let (code, ready) = get(&sys, "/ready").await;
    assert_eq!(
        (code, ready["announcements"]["state"].clone()),
        (200, json!("journal_corrupt"))
    );
    let (code, v) = post(&sys, "/admin/announcements", upgrade(5)).await;
    assert_eq!(
        (code, v["error"]["code"].clone(), v["error"]["reason"].clone()),
        (500, json!(9204), json!("journal"))
    );
    let d = FakeDispatch::start(&c2.system.bind, true, 1).await;
    assert!(
        !d.answer.ok && d.answer.error.as_deref().is_some_and(|e| e.contains("unavailable")),
        "{:?}",
        d.answer
    );
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manager_sessions_get_announcement_events_and_read_the_list() {
    use common::{ok, Client, Data, ADMIN_PW};
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(T0);
    let data_addr = common::free_addr();
    let data = Data::start(dir.path(), &data_addr).await;
    let mut c = common::system_cfg(dir.path(), &data_addr);
    c.announcements.enabled = true;
    c.announcements.ack_wait_ms = 300;
    c.validate().unwrap();
    let sys = start(c, &clock).await;
    common::wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    common::wait_until("the bootstrap", move || store.bootstrapped()).await;
    let addr: SocketAddr = sys.manager_addr.unwrap();
    let mut m = Client::connect(addr).await;
    ok(m.login("admin", ADMIN_PW).await);
    // For managers only: no dispatch delivery, one manager session.
    let mut body = upgrade(5);
    body["audience"] = json!("managers");
    let (code, v) = post(&sys, "/admin/announcements", body).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        (
            v["result"]["delivered"]["managers"].clone(),
            v["result"]["delivered"]["dispatch"].clone()
        ),
        (json!(1), json!([]))
    );
    assert_eq!(
        kunlun_system::bootstrap::cli::send_exit_code(code, &v),
        0,
        "not for clients"
    );
    assert_eq!(
        post(&sys, "/admin/announcements/1/end", json!({ "reason": "done" }))
            .await
            .0,
        200
    );
    // The events arrive with the next answer.
    let page = ok(m.call("announcement.list", None, json!({})).await);
    assert_eq!(
        (
            page["items"][0]["id"].clone(),
            page["items"][0]["state"].clone(),
            page["has_more"].clone()
        ),
        (json!(1), json!("ended"), json!(false))
    );
    let events: Vec<(u64, u32, String)> = m
        .events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Announcement(a) => Some((a.id, a.rev, a.state.as_str().to_string())),
            _ => None,
        })
        .collect();
    assert_eq!(events, [(1, 1, "active".to_string()), (1, 2, "ended".to_string())]);
    // Paged newest first, filtered by state.
    assert_eq!(post(&sys, "/admin/announcements", upgrade(5)).await.0, 200);
    assert_eq!(post(&sys, "/admin/announcements", upgrade(6)).await.0, 200);
    let first = ok(m.call("announcement.list", None, json!({ "limit": 2 })).await);
    let ids: Vec<Value> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].clone())
        .collect();
    assert_eq!(
        (ids, first["next_cursor"].clone(), first["has_more"].clone()),
        (vec![json!(3), json!(2)], json!("2"), json!(true))
    );
    let rest = ok(m
        .call("announcement.list", None, json!({ "limit": 2, "cursor": "2" }))
        .await);
    assert_eq!(rest["items"].as_array().map(Vec::len), Some(1));
    let current = ok(m.call("announcement.list", None, json!({ "state": "current" })).await);
    assert_eq!(current["items"].as_array().map(Vec::len), Some(2));
    sys.shutdown().await;
    data.stop().await;
}
