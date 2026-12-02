//! System integration tests use `SystemClient`, the client used by account and reply, over real TCP connections.
//!
//! - Range-request JSON round trip and no ID reuse after restart.
//! - Control channel: subscribe, Stop heartbeat from order, stop_sending(all) push, client ready,
//!   Alive from order, then resume_sending(all) push.
//! - Closed markets receive a halt state push on subscription.
//! - Listener bind failure returns an error.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::heartbeat_protocol::{build_heartbeat_frame, parse_heartbeat_frame, HeartbeatStatus};
use kunlun_common::market::Market;
use kunlun_common::redundant_channel::ServerPushHandler;
use kunlun_common::redundant_channel_config::{load_from_toml_str, ResolvedRedundantChannelConfig};
use kunlun_common::system_redundant_client::{SystemClient, KIND_PREFIX_STOP_SENDING};
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use kunlun_system::error::SystemError;
use kunlun_system::protocol::ControlPush;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

fn free_addr() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", l.local_addr().unwrap().port())
}

fn client_cfg() -> ResolvedRedundantChannelConfig {
    load_from_toml_str(
        r#"
[redundant_channel.overrides.system]
slot_count = 1
reconnect_backoff_initial_us = 20_000
reconnect_backoff_max_us = 200_000
"#,
    )
    .unwrap()
    .resolve("system")
}

fn base_cfg(data_dir: &std::path::Path, bind: &str) -> SystemConfig {
    let mut cfg = SystemConfig::default();
    cfg.system.bind = bind.to_string();
    cfg.system.data_dir = data_dir.to_path_buf();
    cfg.system.schedule_check_interval_ms = 100;
    cfg.launcher.enabled = false;
    cfg.order_heartbeat.enabled = false;
    cfg.ranges.order_id.block_size = Some(1_000);
    cfg.ranges.reply_seq.block_size = Some(100);
    cfg.shutdown_grace.ready_timeout_ms = 3_000;
    cfg.validate().unwrap();
    cfg
}

async fn connect(addr: &str, role: &str) -> Arc<SystemClient> {
    let c = SystemClient::spawn(addr.to_string(), role.to_string(), client_cfg());
    assert!(
        c.wait_for_slot_up(Duration::from_secs(10)).await,
        "client could not connect to system"
    );
    c
}

async fn allocate(c: &SystemClient, kind: &str, service: &str) -> serde_json::Value {
    let body = serde_json::json!({ "action": "allocate_range", "kind": kind, "service": service }).to_string();
    let resp = c
        .query_with_reply(body.as_bytes(), Duration::from_secs(5))
        .await
        .unwrap();
    serde_json::from_slice(&resp).unwrap()
}

struct Collector(mpsc::UnboundedSender<ControlPush>);

impl ServerPushHandler for Collector {
    fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
        assert_eq!(payload[0], KIND_PREFIX_STOP_SENDING, "first push byte must be 0x04");
        let _ = self.0.send(ControlPush::parse(&payload[1..]).unwrap());
    }
}

async fn subscribe(c: &SystemClient) -> mpsc::UnboundedReceiver<ControlPush> {
    let (tx, rx) = mpsc::unbounded_channel();
    let body = br#"{"action":"subscribe_control","service":"kunlun-account"}"#;
    let resp = c
        .subscribe(body, Arc::new(Collector(tx)), Duration::from_secs(5))
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v, serde_json::json!({ "ok": true }));
    rx
}

async fn next_push(rx: &mut mpsc::UnboundedReceiver<ControlPush>) -> ControlPush {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("timed out waiting for push")
        .expect("push channel closed")
}

async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn allocate_range_round_trip_and_no_reissue_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let sys: SystemHandle = bootstrap::start(base_cfg(dir.path(), &addr)).await.unwrap();
    let reply = connect(&addr, "reply   ").await;
    let account = connect(&addr, "account ").await;

    assert_eq!(
        allocate(&reply, "reply_seq", "kunlun-reply").await,
        serde_json::json!({ "ok": true, "kind": "reply_seq", "start": 1, "end": 100 })
    );
    assert_eq!(
        allocate(&account, "order_id", "kunlun-account").await,
        serde_json::json!({ "ok": true, "kind": "order_id", "start": 1, "end": 1000 })
    );
    let second = allocate(&reply, "reply_seq", "kunlun-reply").await;
    assert_eq!(
        (second["start"].as_u64(), second["end"].as_u64()),
        (Some(101), Some(200))
    );

    // Unsupported requests return ok:false.
    let bad = reply
        .query_with_reply(
            br#"{"action":"allocate_range","kind":"adv","service":"x"}"#,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let bad: serde_json::Value = serde_json::from_slice(&bad).unwrap();
    assert_eq!(bad["ok"], false);
    assert!(bad["error"].is_string());
    sys.shutdown().await;

    // Restart with the same data_dir and recover the distribution log without reusing IDs.
    let addr2 = free_addr();
    let sys = bootstrap::start(base_cfg(dir.path(), &addr2)).await.unwrap();
    let reply = connect(&addr2, "reply   ").await;
    let account = connect(&addr2, "account ").await;
    let r = allocate(&reply, "reply_seq", "kunlun-reply").await;
    assert_eq!((r["start"].as_u64(), r["end"].as_u64()), (Some(201), Some(300)));
    let o = allocate(&account, "order_id", "kunlun-account").await;
    assert_eq!((o["start"].as_u64(), o["end"].as_u64()), (Some(1_001), Some(2_000)));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn order_stop_broadcasts_stop_collects_ready_then_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();

    // Mock order receives Start and responds with the status selected by the test.
    let order = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let order_addr = order.local_addr().unwrap().to_string();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<HeartbeatStatus>();
    let (seen_tx, mut seen_rx) = mpsc::unbounded_channel::<HeartbeatStatus>();
    tokio::spawn(async move {
        let (sock, _) = order.accept().await.unwrap();
        let (mut r, mut w) = sock.into_split();
        tokio::spawn(async move {
            let mut buf = [0u8; 6];
            while r.read_exact(&mut buf).await.is_ok() {
                let _ = seen_tx.send(parse_heartbeat_frame(&buf).unwrap());
            }
        });
        while let Some(st) = cmd_rx.recv().await {
            w.write_all(&build_heartbeat_frame(st)).await.unwrap();
        }
    });

    let mut cfg = base_cfg(dir.path(), &addr);
    cfg.order_heartbeat.enabled = true;
    cfg.order_heartbeat.addr = order_addr;
    cfg.order_heartbeat.interval_ms = 100;
    cfg.order_heartbeat.reconnect_backoff_ms = 100;
    let sys = bootstrap::start(cfg).await.unwrap();

    // The first packet is Start, followed by Alive.
    let first = tokio::time::timeout(Duration::from_secs(10), seen_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first, HeartbeatStatus::Start);
    let second = tokio::time::timeout(Duration::from_secs(10), seen_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second, HeartbeatStatus::Alive);

    let account = connect(&addr, "account ").await;
    let mut pushes = subscribe(&account).await;
    wait_until("subscription complete", || sys.registry.len() == 1).await;
    // Complete state on subscription: both markets are open.
    assert_eq!(
        next_push(&mut pushes).await,
        ControlPush::ResumeSending { market: "all".into() }
    );

    // Stop from order halts all markets.
    cmd_tx.send(HeartbeatStatus::Stop).unwrap();
    let push = next_push(&mut pushes).await;
    assert_eq!(
        push,
        ControlPush::StopSending {
            market: "all".into(),
            reason: "order_stop".into(),
            causes: vec!["order_stop".into()]
        }
    );
    assert!(sys.control.is_stopped(Market::Fx) && sys.control.is_stopped(Market::CnA));

    // Account returns ready after draining.
    account
        .send_ready(br#"{"action":"ready","market":"all"}"#)
        .await
        .unwrap();
    wait_until("all ready acknowledgments received", || {
        sys.control
            .last_outcome()
            .is_some_and(|o| o.pushed == 1 && o.ready == 1 && o.missing.is_empty())
    })
    .await;

    // Alive from order clears the halt.
    cmd_tx.send(HeartbeatStatus::Alive).unwrap();
    let push = next_push(&mut pushes).await;
    assert_eq!(push, ControlPush::ResumeSending { market: "all".into() });
    assert!(sys.control.stopped_markets().is_empty());
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_market_is_pushed_to_new_subscriber() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let mut cfg = base_cfg(dir.path(), &addr);
    // An A-share market with no trading weekdays is always closed; FX remains always open.
    cfg.markets.cna.trading_weekdays = Vec::new();
    cfg.validate().unwrap();
    let sys = bootstrap::start(cfg).await.unwrap();
    assert!(sys.control.is_stopped(Market::CnA));
    assert!(!sys.control.is_stopped(Market::Fx));

    let account = connect(&addr, "account ").await;
    let mut pushes = subscribe(&account).await;
    let push = next_push(&mut pushes).await;
    assert_eq!(
        push,
        ControlPush::StopSending {
            market: "cna".into(),
            reason: "state_sync".into(),
            causes: vec!["schedule".into()]
        }
    );
    // Other markets synchronize as open.
    assert_eq!(
        next_push(&mut pushes).await,
        ControlPush::ResumeSending { market: "fx".into() }
    );

    // Resubscription after reconnect receives the complete state again.
    let mut again = subscribe(&account).await;
    assert_eq!(
        next_push(&mut again).await,
        ControlPush::StopSending {
            market: "cna".into(),
            reason: "state_sync".into(),
            causes: vec!["schedule".into()]
        }
    );
    assert_eq!(
        next_push(&mut again).await,
        ControlPush::ResumeSending { market: "fx".into() }
    );
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bind_failure_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = occupied.local_addr().unwrap().to_string();
    match bootstrap::start(base_cfg(dir.path(), &addr)).await {
        Err(SystemError::Listener(_)) => {}
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("bind should fail"),
    }
    drop(occupied);
}
