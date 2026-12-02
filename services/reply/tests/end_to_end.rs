//! Reply end-to-end integration tests.
//!
//! - Mock order sends `[0x01][FIX]` using a `RedundantChannel<TcpTransport>` client labeled `reply_intake`.
//! - Mock system returns reply_seq ranges for `allocate_range` through `redundant_tcp_server`.
//! - Mock dispatch receives K6b through `redundant_tcp_server` and can delay commit to simulate missing acknowledgments.
//!
//! - Mock position receives the K14 copies through `redundant_tcp_server`; it can also hold every
//!   payload without committing, so the copies back up in reply's outbox.
//!
//! Verify account in the Ver=11 header, consecutive reply_seq values, dead-letter handling
//! without channel stalls for invalid FIX, no K6a commit before dispatch acknowledgment,
//! recovery sends after dispatch returns, and the K14 copy to position: absent when the link is
//! disabled, identical to the dispatch frames when enabled, and never delaying K6a commits when
//! position is absent or stalled.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::account_id::FullAccount;
use kunlun_common::engine::ExecReport;
use kunlun_common::fix_protocol::build_fix_message;
use kunlun_common::fix_protocol::dialect::{encode_exec_report, Header};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_channel_config::load_from_toml_str;
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_OK};
use kunlun_common::ver11_protocol;
use kunlun_common::PayloadKind;
use kunlun_reply::app::{ReplyError, ShutdownReport};
use kunlun_reply::config::ReplyConfig;
use kunlun_reply::dead_letter::{read_file, DEAD_LETTER_FILE};
use kunlun_reply::fix_log::{now_us, utc_date_dir, FIX_LOG_FILE};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

const RANGE_START: u64 = 1_000;

fn free_addr() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", l.local_addr().unwrap().port())
}

/// Reserve a port without listening so connections fail immediately and other processes cannot
/// take it; release before starting the mock downstream service.
fn reserve_addr() -> (String, socket2::Socket) {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    s.bind(&"127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap().into())
        .unwrap();
    let port = s.local_addr().unwrap().as_socket().unwrap().port();
    (format!("127.0.0.1:{port}"), s)
}

async fn wait_until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------- Mock system.

/// Return a range for `allocate_range` and report the allocation count.
fn spawn_fake_system(addr: String, block: u64) -> Arc<AtomicU64> {
    let calls = Arc::new(AtomicU64::new(0));
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
    tokio::spawn(start_redundant_tcp_server(addr, tx, 1, 5, "system  "));
    let c = calls.clone();
    tokio::spawn(async move {
        let mut next = RANGE_START;
        while let Some(inb) = rx.recv().await {
            let p = inb.payload.clone();
            if p.first() == Some(&0x01) {
                let v: serde_json::Value = serde_json::from_slice(&p[1..]).unwrap();
                assert_eq!(v["action"], "allocate_range");
                assert_eq!(v["kind"], "reply_seq");
                assert_eq!(v["service"], "kunlun-reply");
                let (start, end) = (next, next + block - 1);
                next = end + 1;
                c.fetch_add(1, Ordering::SeqCst);
                let resp = serde_json::json!({ "ok": true, "kind": "reply_seq", "start": start, "end": end });
                let _ = inb
                    .committer
                    .commit_with_reply(inb.seq, STATUS_OK, resp.to_string().as_bytes())
                    .await;
            } else {
                let _ = inb.committer.commit(inb.seq).await;
            }
        }
    });
    calls
}

// ---------------------------------------------------------------- Mock dispatch.

struct FakeDispatch {
    received: Arc<Mutex<Vec<Vec<u8>>>>,
    gate: watch::Sender<bool>,
}

impl FakeDispatch {
    /// With `commit_open = false`, receive without committing until [`Self::open_gate`].
    fn spawn(addr: String, commit_open: bool) -> Self {
        let received = Arc::new(Mutex::new(Vec::new()));
        let (gate, mut gate_rx) = watch::channel(commit_open);
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(1024);
        tokio::spawn(start_redundant_tcp_server(addr, tx, 1, 5, "dispatch"));
        // Record receipt immediately; commit later in order after the gate opens.
        let (commit_tx, mut commit_rx) = mpsc::unbounded_channel::<InboundPayload>();
        let r = received.clone();
        tokio::spawn(async move {
            while let Some(inb) = rx.recv().await {
                r.lock().unwrap().push(inb.payload.to_vec());
                if commit_tx.send(inb).is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Some(inb) = commit_rx.recv().await {
                while !*gate_rx.borrow() {
                    if gate_rx.changed().await.is_err() {
                        return;
                    }
                }
                let _ = inb.committer.commit(inb.seq).await;
            }
        });
        Self { received, gate }
    }

    fn open_gate(&self) {
        let _ = self.gate.send(true);
    }

    fn count(&self) -> usize {
        self.received.lock().unwrap().len()
    }

    fn frames(&self) -> Vec<(u64, FullAccount, Vec<u8>)> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .map(|p| {
                assert_eq!(
                    p[0],
                    PayloadKind::Ver11Reply.as_u8(),
                    "first K6b payload byte must be 0x06"
                );
                let (seq, fa, fix) = ver11_protocol::parse_full(&p[1..]).unwrap();
                (seq, fa, fix.to_vec())
            })
            .collect()
    }
}

// ---------------------------------------------------------------- Mock order.

/// Mock order's K6a client with the production slot count.
async fn order_channel(addr: &str, slots: usize) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "reply_intake".into(),
        slot_count: slots,
        ack_model: AckModel::Cumulative,
        client_role: "order   ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.to_string())),
        cfg,
        None,
        None,
    );
    for slot in 0..slots {
        tokio::spawn(run_reconnect_loop(ch.clone(), slot));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !ch.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "order could not connect to reply"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ch
}

fn exec_report(fa: &str, order_id: u64) -> ExecReport {
    ExecReport {
        exec_id: format!("F2026010500000{order_id:05}"),
        order_id,
        full_account: fa.parse::<FullAccount>().unwrap(),
        client_order_id: format!("CL-{order_id}"),
        orig_client_order_id: None,
        market: Market::Fx,
        exchange: None,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        exec_type: ExecType::New,
        ord_status: OrdStatus::New,
        order_qty: 100_000,
        price: Some(Price::new(108_345, 5).unwrap()),
        last_qty: 0,
        last_px: None,
        cum_qty: 0,
        leaves_qty: 100_000,
        avg_px: None,
        text: None,
        ord_rej_reason: None,
        transact_time_us: 1_767_600_000_123_000,
    }
}

fn valid_fix(fa: &str, msg_seq: u64) -> Vec<u8> {
    let h = Header::for_market(Market::Fx, "KUNLUN-ORD", msg_seq, false, 1_767_600_000_123_000);
    encode_exec_report(&exec_report(fa, 100_000 + msg_seq), &h)
}

async fn send_fix(ch: &Arc<RedundantChannel<TcpTransport>>, fix: &[u8]) {
    ch.send(Bytes::from(PayloadKind::FixReport.prepend(fix))).await.unwrap();
}

async fn send_raw(ch: &Arc<RedundantChannel<TcpTransport>>, payload: Vec<u8>) {
    ch.send(Bytes::from(payload)).await.unwrap();
}

// ---------------------------------------------------------------- Mock position.

/// Records every K14 payload; commits them unless `commit` is false, in which case nothing is
/// ever acknowledged and the copies accumulate in reply's outbox.
struct FakePosition {
    received: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl FakePosition {
    fn spawn(addr: String, commit: bool) -> Self {
        let received = Arc::new(Mutex::new(Vec::new()));
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(1024);
        tokio::spawn(start_redundant_tcp_server(addr, tx, 1, 5, "position"));
        let r = received.clone();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Some(inb) = rx.recv().await {
                r.lock().unwrap().push(inb.payload.to_vec());
                if commit {
                    let _ = inb.committer.commit(inb.seq).await;
                } else {
                    held.push(inb);
                }
            }
        });
        Self { received }
    }

    fn count(&self) -> usize {
        self.received.lock().unwrap().len()
    }

    fn payloads(&self) -> Vec<Vec<u8>> {
        self.received.lock().unwrap().clone()
    }
}

// ---------------------------------------------------------------- reply

/// `[position_link]` and its channel override for one test.
struct PositionLinkSetup {
    enabled: bool,
    addr: String,
    send_deadline_ms: u64,
    breaker_failures: u32,
    breaker_cooldown_ms: u64,
    outbox_high_water_bytes: usize,
}

struct ReplyUnderTest {
    stop: Option<oneshot::Sender<()>>,
    join: JoinHandle<Result<ShutdownReport, ReplyError>>,
}

impl ReplyUnderTest {
    fn start(logs: &Path, intake: &str, dispatch: &str, system: &str) -> Self {
        Self::start_with(logs, intake, dispatch, system, None)
    }

    fn start_with(
        logs: &Path,
        intake: &str,
        dispatch: &str,
        system: &str,
        position: Option<PositionLinkSetup>,
    ) -> Self {
        let high_water = position.as_ref().map_or(67_108_864, |p| p.outbox_high_water_bytes);
        let rc = load_from_toml_str(&format!(
            r#"
[redundant_channel.defaults]
reconnect_backoff_initial_us = 20_000
reconnect_backoff_max_us = 200_000

[redundant_channel.overrides.reply_intake]
slot_count = 2
ack_batch_size = 1

[redundant_channel.overrides.reply_dispatch]
slot_count = 1

[redundant_channel.overrides.system]
slot_count = 1

[redundant_channel.overrides.reply_position]
slot_count = 1
outbox_high_water_bytes = {high_water}
"#
        ))
        .unwrap();
        let mut cfg = ReplyConfig::default();
        cfg.reply.logs_dir = logs.to_path_buf();
        cfg.reply.metrics_interval_ms = 0;
        cfg.intake.bind = intake.to_string();
        cfg.intake.allowed_peers = vec!["127.0.0.1".parse().unwrap()];
        cfg.reply_seq.system_addr = system.to_string();
        cfg.reply_seq.retry_backoff_ms = 50;
        cfg.reply_seq.request_timeout_ms = 2_000;
        cfg.dispatch_link.addr = dispatch.to_string();
        cfg.dispatch_link.send_retry_backoff_ms = 20;
        cfg.fix_log.fsync_interval_ms = 10;
        cfg.shutdown.grace_ms = 3_000;
        cfg.redundant_channel = rc;
        if let Some(p) = position {
            cfg.position_link.enabled = p.enabled;
            cfg.position_link.addr = p.addr;
            cfg.position_link.send_deadline_ms = p.send_deadline_ms;
            cfg.position_link.breaker_failures = p.breaker_failures;
            cfg.position_link.breaker_cooldown_ms = p.breaker_cooldown_ms;
        }
        cfg.validate().unwrap();
        let (tx, rx) = oneshot::channel::<()>();
        let join = tokio::spawn(kunlun_reply::app::run(cfg, async move {
            let _ = rx.await;
        }));
        Self { stop: Some(tx), join }
    }

    async fn stop(mut self) -> ShutdownReport {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(10), self.join)
            .await
            .expect("reply shutdown timed out")
            .unwrap()
            .unwrap()
    }
}

fn assert_consecutive_from(frames: &[(u64, FullAccount, Vec<u8>)], start: u64) {
    for (i, (seq, _, _)) in frames.iter().enumerate() {
        assert_eq!(*seq, start + i as u64, "reply_seq must be consecutive from {start}");
    }
}

// ---------------------------------------------------------------- Tests.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forwards_ver11_with_account_header_and_consecutive_reply_seq() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr) = (free_addr(), free_addr(), free_addr());
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    let reply = ReplyUnderTest::start(dir.path(), &intake, &dispatch_addr, &system_addr);
    let order = order_channel(&intake, 2).await;

    let accounts = [
        "A0010000001",
        "B0020000002",
        "A0010000001",
        "C0030000003",
        "B0020000002",
    ];
    let mut sent = Vec::new();
    for (i, fa) in accounts.iter().enumerate() {
        let fix = valid_fix(fa, i as u64 + 1);
        send_fix(&order, &fix).await;
        sent.push((fa.to_string(), fix));
    }

    wait_until("dispatch receives five reports", Duration::from_secs(10), || {
        dispatch.count() == 5
    })
    .await;
    let frames = dispatch.frames();
    assert_consecutive_from(&frames, RANGE_START);
    for ((_, fa, fix), (exp_fa, exp_fix)) in frames.iter().zip(sent.iter()) {
        assert_eq!(
            fa.to_string(),
            *exp_fa,
            "Ver=11 header account must come from Tags 57 and 1"
        );
        assert_eq!(fix, exp_fix, "FIX content must be forwarded unchanged");
    }
    // Reply commits K6a only after dispatch acknowledges.
    wait_until("order receives five acknowledgments", Duration::from_secs(10), || {
        order.last_acked() == 5
    })
    .await;

    let report = reply.stop().await;
    assert!(report.drained);
    assert!(report.fix_log_flushed);
    let log = dir.path().join(utc_date_dir(now_us())).join(FIX_LOG_FILE);
    let text = std::fs::read_to_string(log).unwrap();
    assert_eq!(text.lines().count(), 5);
    assert!(text.lines().all(|l| l.contains("[INFO] FIX 8=FIX.4.4 ")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_reports_go_to_dead_letter_and_channel_keeps_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr) = (free_addr(), free_addr(), free_addr());
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    let reply = ReplyUnderTest::start(dir.path(), &intake, &dispatch_addr, &system_addr);
    let order = order_channel(&intake, 2).await;

    // 1 valid.
    send_fix(&order, &valid_fix("A0010000001", 1)).await;
    // 2 invalid checksum.
    let mut bad = valid_fix("A0010000001", 2);
    let n = bad.len();
    bad[n - 2] = if bad[n - 2] == b'0' { b'1' } else { b'0' };
    send_fix(&order, &bad).await;
    // 3 valid.
    send_fix(&order, &valid_fix("B0020000002", 3)).await;
    // 4 discriminator is not FixReport.
    send_raw(&order, PayloadKind::Ver11Reply.prepend(b"not-a-report")).await;
    // 5 missing Tag 57.
    let no57 = build_fix_message(&[
        (35, "8"),
        (49, "KUNLUN-FX"),
        (56, "KUNLUN-ORD"),
        (34, "5"),
        (52, "20260105-08:00:00.123"),
        (1, "0000001"),
        (37, "100005"),
        (11, "CL-5"),
        (17, "E5"),
        (150, "0"),
        (39, "0"),
    ]);
    send_fix(&order, &no57).await;
    // 6 non-report 35=D.
    let d = build_fix_message(&[
        (35, "D"),
        (49, "X"),
        (56, "Y"),
        (34, "6"),
        (57, "A001"),
        (1, "0000001"),
        (37, "1"),
    ]);
    send_fix(&order, &d).await;
    // 7 valid.
    send_fix(&order, &valid_fix("C0030000003", 7)).await;

    wait_until("dispatch receives three valid reports", Duration::from_secs(10), || {
        dispatch.count() == 3
    })
    .await;
    let frames = dispatch.frames();
    // Invalid reports do not consume reply_seq.
    assert_consecutive_from(&frames, RANGE_START);
    let fas: Vec<String> = frames.iter().map(|f| f.1.to_string()).collect();
    assert_eq!(fas, ["A0010000001", "B0020000002", "C0030000003"]);
    // All seven reports commit without bad data stalling the channel.
    wait_until("order receives seven acknowledgments", Duration::from_secs(10), || {
        order.last_acked() == 7
    })
    .await;

    let report = reply.stop().await;
    assert!(report.drained);
    let dl = dir.path().join(utc_date_dir(now_us())).join(DEAD_LETTER_FILE);
    let recs: Vec<_> = read_file(&dl).unwrap().into_iter().map(|r| r.unwrap()).collect();
    let reasons: Vec<&str> = recs.iter().map(|r| r.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "parse_error",
            "unsupported_payload_kind",
            "missing_57_or_1",
            "unsupported_msgtype"
        ]
    );
    let seqs: Vec<u64> = recs.iter().map(|r| r.intake_seq).collect();
    assert_eq!(seqs, [2, 4, 5, 6]);
    assert_eq!(recs[0].raw, bad);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_k6a_commit_until_dispatch_acks() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr) = (free_addr(), free_addr(), free_addr());
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), false);
    let reply = ReplyUnderTest::start(dir.path(), &intake, &dispatch_addr, &system_addr);
    let order = order_channel(&intake, 2).await;

    for i in 1..=3u64 {
        send_fix(&order, &valid_fix("A0010000001", i)).await;
    }
    wait_until("dispatch receives three reports", Duration::from_secs(10), || {
        dispatch.count() == 3
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        order.last_acked(),
        0,
        "reply must not commit K6a before dispatch acknowledgment"
    );

    dispatch.open_gate();
    wait_until(
        "order receives three acknowledgments after dispatch",
        Duration::from_secs(10),
        || order.last_acked() == 3,
    )
    .await;
    assert_consecutive_from(&dispatch.frames(), RANGE_START);
    assert!(reply.stop().await.drained);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downstream_absent_at_boot_then_recovers_and_resends() {
    let dir = tempfile::tempdir().unwrap();
    let intake = free_addr();
    let (dispatch_addr, dispatch_hold) = reserve_addr();
    let (system_addr, system_hold) = reserve_addr();
    // Reply starts and accepts order connections before system or dispatch is available.
    let reply = ReplyUnderTest::start(dir.path(), &intake, &dispatch_addr, &system_addr);
    let order = order_channel(&intake, 2).await;
    for i in 1..=4u64 {
        send_fix(
            &order,
            &valid_fix(if i % 2 == 0 { "B0020000002" } else { "A0010000001" }, i),
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(order.last_acked(), 0, "must not commit while downstream is unavailable");

    // System recovers first: acquire a range while dispatch remains unavailable.
    drop(system_hold);
    let calls = spawn_fake_system(system_addr.clone(), 1_000_000);
    wait_until("reply acquires a range", Duration::from_secs(10), || {
        calls.load(Ordering::SeqCst) >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(order.last_acked(), 0, "must not commit while dispatch is unavailable");

    // Dispatch recovers: resend and commit in order.
    drop(dispatch_hold);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    wait_until("dispatch receives four resent reports", Duration::from_secs(15), || {
        dispatch.count() >= 4
    })
    .await;
    wait_until("order receives four acknowledgments", Duration::from_secs(10), || {
        order.last_acked() == 4
    })
    .await;
    let frames = dispatch.frames();
    assert_eq!(frames.len(), 4);
    assert_consecutive_from(&frames, RANGE_START);
    let fas: Vec<String> = frames.iter().map(|f| f.1.to_string()).collect();
    assert_eq!(fas, ["A0010000001", "B0020000002", "A0010000001", "B0020000002"]);
    assert!(reply.stop().await.drained);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn listener_bind_failure_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let intake = occupied.local_addr().unwrap().to_string();
    let reply = ReplyUnderTest::start(dir.path(), &intake, &free_addr(), &free_addr());
    let r = tokio::time::timeout(Duration::from_secs(10), reply.join)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(r, Err(ReplyError::Listener(_))));
    drop(occupied);
}

/// Send reports until position has received one copy, so the K14 connection is known to be up;
/// returns the number of reports sent.
async fn warm_up_position(order: &Arc<RedundantChannel<TcpTransport>>, position: &FakePosition) -> u64 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut n = 0u64;
    while position.count() == 0 {
        assert!(tokio::time::Instant::now() < deadline, "position never received a copy");
        n += 1;
        send_fix(order, &valid_fix("A0010000001", n)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    n
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabled_position_link_sends_no_copies() {
    // A position listener exists, but with the link disabled (the default) reply never connects
    // to it and forwards and commits exactly as without one.
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr, position_addr) = (free_addr(), free_addr(), free_addr(), free_addr());
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    let position = FakePosition::spawn(position_addr.clone(), true);
    let setup = PositionLinkSetup {
        enabled: false,
        addr: position_addr,
        send_deadline_ms: 5,
        breaker_failures: 3,
        breaker_cooldown_ms: 1_000,
        outbox_high_water_bytes: 67_108_864,
    };
    let reply = ReplyUnderTest::start_with(dir.path(), &intake, &dispatch_addr, &system_addr, Some(setup));
    let order = order_channel(&intake, 2).await;
    for i in 1..=5u64 {
        send_fix(&order, &valid_fix("A0010000001", i)).await;
    }
    wait_until("dispatch receives five reports", Duration::from_secs(10), || {
        dispatch.count() == 5
    })
    .await;
    wait_until("order receives five acknowledgments", Duration::from_secs(10), || {
        order.last_acked() == 5
    })
    .await;
    assert_consecutive_from(&dispatch.frames(), RANGE_START);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(position.count(), 0, "a disabled link sends nothing");
    assert!(reply.stop().await.drained);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enabled_position_link_copies_every_forwarded_frame() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr, position_addr) = (free_addr(), free_addr(), free_addr(), free_addr());
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    let position = FakePosition::spawn(position_addr.clone(), true);
    let setup = PositionLinkSetup {
        enabled: true,
        addr: position_addr,
        send_deadline_ms: 1_000,
        breaker_failures: 3,
        breaker_cooldown_ms: 1_000,
        outbox_high_water_bytes: 67_108_864,
    };
    let reply = ReplyUnderTest::start_with(dir.path(), &intake, &dispatch_addr, &system_addr, Some(setup));
    let order = order_channel(&intake, 2).await;
    let mut n = warm_up_position(&order, &position).await;
    for _ in 0..5 {
        n += 1;
        send_fix(
            &order,
            &valid_fix(if n % 2 == 0 { "B0020000002" } else { "A0010000001" }, n),
        )
        .await;
    }
    wait_until("dispatch receives every report", Duration::from_secs(10), || {
        dispatch.count() == n as usize
    })
    .await;
    wait_until("order receives every acknowledgment", Duration::from_secs(10), || {
        order.last_acked() == n
    })
    .await;
    wait_until(
        "position receives the last five copies",
        Duration::from_secs(10),
        || position.count() >= 6,
    )
    .await;
    // The copies are byte-for-byte the frames dispatch received, in the same order.
    let dispatched: Vec<Vec<u8>> = dispatch.received.lock().unwrap().clone();
    let copies = position.payloads();
    assert_eq!(&copies[copies.len() - 5..], &dispatched[dispatched.len() - 5..]);
    assert!(
        copies.iter().all(|c| dispatched.contains(c)),
        "every copy is a dispatched frame"
    );
    assert!(reply.stop().await.drained);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_position_never_delays_commits() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr, position_addr) = (free_addr(), free_addr(), free_addr(), free_addr());
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    // A stalled position accepts the connection and every payload but never acknowledges, so
    // the copies fill the small outbox and later sends wait for room until the deadline.
    let stalled = FakePosition::spawn(position_addr.clone(), false);
    let setup = PositionLinkSetup {
        enabled: true,
        addr: position_addr,
        send_deadline_ms: 25,
        breaker_failures: 3,
        breaker_cooldown_ms: 60_000,
        outbox_high_water_bytes: 2_048,
    };
    let reply = ReplyUnderTest::start_with(dir.path(), &intake, &dispatch_addr, &system_addr, Some(setup));
    let order = order_channel(&intake, 2).await;
    let mut n = warm_up_position(&order, &stalled).await;
    wait_until(
        "order receives the warm-up acknowledgments",
        Duration::from_secs(10),
        || order.last_acked() == n,
    )
    .await;
    // 200 more reports: without the breaker each one past the full outbox would wait the 25 ms
    // deadline (5 s in total); with it, three timeouts open the breaker and the rest skip.
    let began = std::time::Instant::now();
    for _ in 0..200 {
        n += 1;
        send_fix(&order, &valid_fix("A0010000001", n)).await;
    }
    wait_until("order receives every acknowledgment", Duration::from_secs(10), || {
        order.last_acked() == n
    })
    .await;
    let elapsed = began.elapsed();
    assert!(
        elapsed < Duration::from_millis(2_500),
        "commits were delayed by the stalled position: {elapsed:?}"
    );
    assert_eq!(dispatch.count() as u64, n, "every report reached dispatch");
    assert!(
        stalled.count() < n as usize,
        "the breaker skipped copies to the stalled position"
    );
    assert!(reply.stop().await.drained);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn absent_position_never_delays_commits() {
    // Nothing listens at the position address: every send is refused at once, and the breaker
    // keeps even those attempts rare.
    let dir = tempfile::tempdir().unwrap();
    let (intake, dispatch_addr, system_addr) = (free_addr(), free_addr(), free_addr());
    let (absent_addr, _hold) = reserve_addr();
    spawn_fake_system(system_addr.clone(), 1_000_000);
    let dispatch = FakeDispatch::spawn(dispatch_addr.clone(), true);
    let setup = PositionLinkSetup {
        enabled: true,
        addr: absent_addr,
        send_deadline_ms: 25,
        breaker_failures: 3,
        breaker_cooldown_ms: 100,
        outbox_high_water_bytes: 67_108_864,
    };
    let reply = ReplyUnderTest::start_with(dir.path(), &intake, &dispatch_addr, &system_addr, Some(setup));
    let order = order_channel(&intake, 2).await;
    let began = std::time::Instant::now();
    for i in 1..=100u64 {
        send_fix(&order, &valid_fix("A0010000001", i)).await;
    }
    wait_until("order receives every acknowledgment", Duration::from_secs(10), || {
        order.last_acked() == 100
    })
    .await;
    assert!(
        began.elapsed() < Duration::from_millis(2_500),
        "commits were delayed by the absent position: {:?}",
        began.elapsed()
    );
    assert_eq!(dispatch.count(), 100);
    assert_consecutive_from(&dispatch.frames(), RANGE_START);
    assert!(reply.stop().await.drained);
}
