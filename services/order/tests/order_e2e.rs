//! Order end-to-end tests use common's `RedundantChannel<TcpTransport>` as account (K5, RESEND)
//! and `redundant_tcp_server` as reply (K6a, cumulative acknowledgment).
//!
//! Verify FX and A-share routing to the correct engines, dialect-compliant reports with 57/1,
//! cancels and replaces, envelope Reject for unknown markets, Alive on Ver=6 heartbeat, sources
//! outside `[order] allowed_peers` closed unread, and 43=Y resends of unacknowledged reports after
//! restart without reusing 34.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use kunlun_common::engine::{ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::fix_protocol::dialect::{
    decode_report, first_field, validate_report, DecodedReport, ValidatedReport,
};
use kunlun_common::fix_protocol::tags;
use kunlun_common::heartbeat_protocol::{build_heartbeat_frame, parse_heartbeat_frame, HeartbeatStatus};
use kunlun_common::market::Price;
use kunlun_common::payload_kind::PayloadKind;
use kunlun_common::redundant_channel::{
    run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig, RejectNotifier,
};
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace, OrderRequest};
use kunlun_common::wire::ReplaceChange;
use kunlun_order::app::OrderApp;
use kunlun_order::config::OrderConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(15);

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Mock reply: pass received raw FIX into the channel; with `commit = false`, withhold acknowledgment.
fn start_reply(commit: bool) -> (String, mpsc::UnboundedReceiver<Vec<u8>>) {
    let addr = format!("127.0.0.1:{}", free_port());
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(1024);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 5, "reply   "));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(inbound) = rx.recv().await {
            let (kind, fix) = PayloadKind::split(&inbound.payload).expect("K6a payload has a discriminator");
            assert_eq!(kind, PayloadKind::FixReport);
            let _ = out_tx.send(fix.to_vec());
            if commit {
                inbound.committer.commit(inbound.seq).await.unwrap();
            }
        }
    });
    (addr, out_rx)
}

fn config(data_dir: &std::path::Path, reply_addr: &str, extra: &str) -> OrderConfig {
    let text = format!(
        r#"
[order]
bind = "127.0.0.1:0"
data_dir = '{}'
[shutdown]
drain_ms = 150
[report]
reply_addr = "{reply_addr}"
shutdown_flush_ms = 1500
[journal]
group_commit_ms = 5
fsync = true
[redundant_channel.defaults]
reconnect_backoff_initial_us = 20000
reconnect_backoff_max_us = 200000
[redundant_channel.overrides.reply_intake]
ack_model = "cumulative"
slot_count = 2
[redundant_channel.overrides.order_forward]
ack_model = "resend"
ack_batch_size = 1
ack_batch_interval_ms = 5
{extra}
"#,
        data_dir.display()
    );
    OrderConfig::from_toml_str(&text).unwrap()
}

type RejectLog = mpsc::UnboundedReceiver<(u64, Option<Bytes>, String)>;

struct CaptureRejects(mpsc::UnboundedSender<(u64, Option<Bytes>, String)>);

#[async_trait]
impl RejectNotifier for CaptureRejects {
    async fn on_reject(&self, seq: u64, payload: Option<Bytes>, reason: String) {
        let _ = self.0.send((seq, payload, reason));
    }
    async fn on_dropped(&self, seq: u64, payload: Bytes, reason: &str) {
        let _ = self.0.send((seq, Some(payload), format!("dropped:{reason}")));
    }
}

/// Mock account as a K5 RESEND client.
async fn account(order_addr: std::net::SocketAddr) -> (Arc<RedundantChannel<TcpTransport>>, RejectLog) {
    let cfg = RedundantConfig {
        channel_label: "order_forward".into(),
        slot_count: 1,
        ack_model: AckModel::Resend { retention_ms: 30_000 },
        client_role: "account".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(order_addr.to_string())),
        cfg,
        None,
        Some(Arc::new(CaptureRejects(tx))),
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ch.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "account did not connect to order"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (ch, rx)
}

async fn send(ch: &RedundantChannel<TcpTransport>, req: OrderRequest) {
    ch.send(Bytes::from(req.encode().unwrap())).await.unwrap();
}

fn new_order(id: u64, symbol: &str, side: Side, price: Price, qty: u64) -> OrderRequest {
    OrderRequest::New(OrderNew {
        order_id: id,
        full_account: "B0010000042".parse().unwrap(),
        client_order_id: format!("CL-{id}"),
        market: None,
        symbol: symbol.into(),
        side,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price,
        qty,
    })
}

fn px(m: i64, s: u8) -> Price {
    Price::new(m, s).unwrap()
}

async fn next_fix(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<u8> {
    tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("timed out waiting for report")
        .expect("reply closed")
}

async fn next_report(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> (Vec<u8>, ValidatedReport, DecodedReport) {
    let fix = next_fix(rx).await;
    validate_report(&fix).expect("report must pass reply intake validation");
    let (v, d) = decode_report(&fix).expect("report must decode");
    assert_eq!(
        first_field(&fix, tags::TARGET_SUB_ID).as_deref(),
        Some("B001"),
        "57 = fund"
    );
    assert_eq!(
        first_field(&fix, tags::ACCOUNT).as_deref(),
        Some("0000042"),
        "1 = account"
    );
    (fix, v, d)
}

fn exec(d: &DecodedReport) -> &kunlun_common::engine::ExecReport {
    match d {
        DecodedReport::Exec(er) => er,
        other => panic!("expected 35=8, received {other:?}"),
    }
}

async fn expect_quiet(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>, ms: u64) {
    if let Ok(Some(fix)) = tokio::time::timeout(Duration::from_millis(ms), rx.recv()).await {
        panic!("unexpected report: {}", String::from_utf8_lossy(&fix));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fx_and_cna_route_to_their_engines_with_dialect_reports() {
    let dir = tempfile::tempdir().unwrap();
    let (reply_addr, mut reports) = start_reply(true);
    let app = OrderApp::start(config(dir.path(), &reply_addr, "")).await.unwrap();
    let (acct, _rejects) = account(app.intake_addr()).await;

    send(&acct, new_order(1001, "EURUSD", Side::Buy, px(108345, 5), 100_000)).await;
    send(&acct, new_order(1002, "600519", Side::Buy, px(168800, 2), 100)).await;

    let mut fx = Vec::new();
    let mut cna = Vec::new();
    for _ in 0..4 {
        let (fix, v, d) = next_report(&mut reports).await;
        match v.sender_comp_id.as_str() {
            "KUNLUN-FX" => fx.push((fix, v, d)),
            "KUNLUN-CNA" => cna.push((fix, v, d)),
            other => panic!("unexpected 49={other}"),
        }
    }
    assert_eq!(fx.len(), 2);
    assert_eq!(cna.len(), 2);
    for (i, (fix, v, d)) in fx.iter().enumerate() {
        let er = exec(d);
        assert_eq!(v.target_comp_id, "KUNLUN-ORD");
        assert_eq!(v.msg_seq_num, (i as u64) + 1, "34 increases by (49,56)");
        assert_eq!(v.order_id, "1001");
        assert_eq!(v.cl_ord_id, "CL-1001");
        assert_eq!(first_field(fix, tags::SECURITY_EXCHANGE), None, "FX omits 207");
        assert!(v.exec_id.as_deref().unwrap().starts_with('F'));
        assert!(!v.poss_dup);
        assert_eq!(er.market, kunlun_common::market::Market::Fx);
    }
    assert_eq!(exec(&fx[0].2).exec_type, ExecType::New);
    assert_eq!(
        (exec(&fx[1].2).exec_type, exec(&fx[1].2).ord_status),
        (ExecType::Trade, OrdStatus::Filled)
    );
    assert_eq!(first_field(&fx[1].0, tags::LAST_PX).as_deref(), Some("1.08345"));
    for (i, (fix, v, _)) in cna.iter().enumerate() {
        assert_eq!(v.msg_seq_num, (i as u64) + 1);
        assert_eq!(v.order_id, "1002");
        assert_eq!(first_field(fix, tags::SECURITY_EXCHANGE).as_deref(), Some("XSHG"));
        assert!(v.exec_id.as_deref().unwrap().starts_with('A'));
    }

    // Resending the same order_id is idempotent and produces no extra report.
    send(&acct, new_order(1001, "EURUSD", Side::Buy, px(108345, 5), 100_000)).await;
    expect_quiet(&mut reports, 300).await;
    assert_eq!(app.order_index().len(), 2);
    assert_eq!(app.order_index().open_count(), 0);

    // A-share buy quantity not in 100-share board lots fails precheck; after acceptance, return 150=8 and 103=99.
    send(&acct, new_order(1003, "000001", Side::Buy, px(1050, 2), 150)).await;
    let (fix, v, d) = next_report(&mut reports).await;
    assert_eq!(
        (exec(&d).exec_type, exec(&d).ord_status),
        (ExecType::Rejected, OrdStatus::Rejected)
    );
    assert_eq!(v.msg_seq_num, 3);
    assert_eq!(first_field(&fix, tags::ORD_REJ_REASON).as_deref(), Some("99"));
    assert_eq!(first_field(&fix, tags::SECURITY_EXCHANGE).as_deref(), Some("XSHE"));
    assert!(first_field(&fix, tags::TEXT).unwrap().starts_with("K5004"));

    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_replace_and_cna_replace_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (reply_addr, mut reports) = start_reply(true);
    let extra = r#"
[engine.fx.reference_prices]
EURUSD = "1.10000"
[engine.cna.chaos]
enabled = true
reject_weight = 0
new_only_weight = 1
new_and_filled_weight = 0
"#;
    let app = OrderApp::start(config(dir.path(), &reply_addr, extra)).await.unwrap();
    let (acct, mut rejects) = account(app.intake_addr()).await;

    // FX price not reached: acknowledgment only.
    send(&acct, new_order(2001, "EURUSD", Side::Buy, px(100000, 5), 1000)).await;
    let (_, _, d) = next_report(&mut reports).await;
    assert_eq!(exec(&d).exec_type, ExecType::New);
    expect_quiet(&mut reports, 150).await;

    // Replace quantity.
    send(
        &acct,
        OrderRequest::Replace(OrderReplace {
            order_id: 2002,
            orig_order_id: 2001,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "RP-2002".into(),
            orig_client_order_id: "CL-2001".into(),
            change: ReplaceChange::Qty(2000),
        }),
    )
    .await;
    let (fix, v, d) = next_report(&mut reports).await;
    let er = exec(&d);
    assert_eq!(
        (er.exec_type, er.ord_status, er.order_qty, er.leaves_qty),
        (ExecType::Replaced, OrdStatus::New, 2000, 2000)
    );
    assert_eq!(v.order_id, "2001", "37 retains the original order ID");
    assert_eq!(v.cl_ord_id, "RP-2002");
    assert_eq!(first_field(&fix, tags::ORIG_CL_ORD_ID).as_deref(), Some("CL-2001"));

    // Cancel order.
    send(
        &acct,
        OrderRequest::Cancel(OrderCancel {
            order_id: 2003,
            orig_order_id: 2001,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "CX-2003".into(),
            orig_client_order_id: "RP-2002".into(),
        }),
    )
    .await;
    let (_, _, d) = next_report(&mut reports).await;
    let er = exec(&d);
    assert_eq!(
        (er.exec_type, er.ord_status, er.leaves_qty),
        (ExecType::Canceled, OrdStatus::Canceled, 0)
    );
    assert_eq!(app.order_index().get(2001).unwrap().ord_status, OrdStatus::Canceled);

    // Canceling a terminal order returns 35=9 directly from order as too late.
    send(
        &acct,
        OrderRequest::Cancel(OrderCancel {
            order_id: 2004,
            orig_order_id: 2001,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "CX-2004".into(),
            orig_client_order_id: "RP-2002".into(),
        }),
    )
    .await;
    let (fix, _, d) = next_report(&mut reports).await;
    assert!(matches!(d, DecodedReport::CancelReject(_)));
    assert_eq!(first_field(&fix, tags::CXL_REJECT_REASON).as_deref(), Some("0"));

    // A-share replace returns 35=9, 434=2, and 102=99.
    send(&acct, new_order(2101, "600519", Side::Buy, px(168800, 2), 100)).await;
    let (_, _, d) = next_report(&mut reports).await;
    assert_eq!(exec(&d).exec_type, ExecType::New);
    send(
        &acct,
        OrderRequest::Replace(OrderReplace {
            order_id: 2102,
            orig_order_id: 2101,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "RP-2102".into(),
            orig_client_order_id: "CL-2101".into(),
            change: ReplaceChange::Price(px(168900, 2)),
        }),
    )
    .await;
    let (fix, v, d) = next_report(&mut reports).await;
    let DecodedReport::CancelReject(cr) = d else {
        panic!("expected 35=9");
    };
    assert_eq!(v.sender_comp_id, "KUNLUN-CNA");
    assert_eq!(cr.order_id, 2101);
    assert_eq!(first_field(&fix, tags::CXL_REJ_RESPONSE_TO).as_deref(), Some("2"));
    assert_eq!(first_field(&fix, tags::CXL_REJECT_REASON).as_deref(), Some("99"));
    assert_eq!(
        first_field(&fix, tags::TEXT).as_deref(),
        Some("K5008 replace_not_supported")
    );

    // Missing original order: envelope Reject.
    send(
        &acct,
        OrderRequest::Cancel(OrderCancel {
            order_id: 2201,
            orig_order_id: 999_999,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "CX-2201".into(),
            orig_client_order_id: "CL-X".into(),
        }),
    )
    .await;
    let (_, payload, reason) = tokio::time::timeout(WAIT, rejects.recv()).await.unwrap().unwrap();
    assert!(reason.starts_with("K5006"), "{reason}");
    assert!(matches!(OrderRequest::decode(&payload.unwrap()).unwrap(), OrderRequest::Cancel(c) if c.order_id == 2201));
    expect_quiet(&mut reports, 150).await;

    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_market_and_disabled_engine_get_envelope_reject() {
    let dir = tempfile::tempdir().unwrap();
    let (reply_addr, mut reports) = start_reply(true);
    let app = OrderApp::start(config(dir.path(), &reply_addr, "[engine.cna]\nenabled = false\n"))
        .await
        .unwrap();
    let (acct, mut rejects) = account(app.intake_addr()).await;

    send(&acct, new_order(3001, "ABC123", Side::Buy, px(100, 2), 1)).await;
    let (_, payload, reason) = tokio::time::timeout(WAIT, rejects.recv()).await.unwrap().unwrap();
    assert!(
        reason.contains("unknown_market") && reason.contains("unknown market"),
        "{reason}"
    );
    let OrderRequest::New(n) =
        OrderRequest::decode(&payload.expect("account receives the original rejected payload")).unwrap()
    else {
        panic!("expected a new order");
    };
    assert_eq!(n.order_id, 3001);

    send(&acct, new_order(3002, "600519", Side::Buy, px(168800, 2), 100)).await;
    let (_, _, reason) = tokio::time::timeout(WAIT, rejects.recv()).await.unwrap().unwrap();
    assert!(reason.starts_with("K6003"), "{reason}");

    expect_quiet(&mut reports, 300).await;
    assert!(app.order_index().is_empty(), "rejected orders do not enter the index");

    // Later orders still process because the rejected sequence was consumed and does not stall the channel.
    send(&acct, new_order(3003, "GBPUSD", Side::Sell, px(126500, 5), 10)).await;
    let (_, v, _) = next_report(&mut reports).await;
    assert_eq!(v.order_id, "3003");

    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ver6_heartbeat_gets_alive_on_shared_port() {
    let dir = tempfile::tempdir().unwrap();
    let (reply_addr, _reports) = start_reply(true);
    let app = OrderApp::start(config(dir.path(), &reply_addr, "")).await.unwrap();

    let mut s = tokio::net::TcpStream::connect(app.intake_addr()).await.unwrap();
    for status in [HeartbeatStatus::Start, HeartbeatStatus::Alive, HeartbeatStatus::Alive] {
        s.write_all(&build_heartbeat_frame(status)).await.unwrap();
        let mut buf = [0u8; 6];
        tokio::time::timeout(WAIT, s.read_exact(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(buf[4], 6, "the first envelope byte is Ver=6");
        assert_eq!(parse_heartbeat_frame(&buf).unwrap(), HeartbeatStatus::Alive);
    }
    // The same port still accepts K5.
    let (acct, _r) = account(app.intake_addr()).await;
    assert!(acct.any_slot_up().await);
    drop(s);
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_source_outside_allowed_peers_is_closed_unread() {
    let dir = tempfile::tempdir().unwrap();
    let (reply_addr, _reports) = start_reply(true);
    let mut cfg = config(dir.path(), &reply_addr, "");
    cfg.order.allowed_peers = vec!["192.0.2.1".parse().unwrap()];
    let app = OrderApp::start(cfg).await.unwrap();

    // Loopback is not listed: a heartbeat gets no answer and the connection is closed.
    let mut s = tokio::net::TcpStream::connect(app.intake_addr()).await.unwrap();
    let _ = s.write_all(&build_heartbeat_frame(HeartbeatStatus::Start)).await;
    let mut buf = [0u8; 6];
    let read = tokio::time::timeout(WAIT, s.read(&mut buf))
        .await
        .expect("the connection is closed in time");
    assert!(matches!(read, Ok(0) | Err(_)), "closed without an answer: {read:?}");
    app.shutdown().await.unwrap();

    // Listed (here as an IPv4-mapped IPv6 address of loopback): answered as usual.
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), &reply_addr, "");
    cfg.order.allowed_peers = vec!["192.0.2.1".parse().unwrap(), "::ffff:127.0.0.1".parse().unwrap()];
    let app = OrderApp::start(cfg).await.unwrap();
    let mut s = tokio::net::TcpStream::connect(app.intake_addr()).await.unwrap();
    s.write_all(&build_heartbeat_frame(HeartbeatStatus::Start))
        .await
        .unwrap();
    tokio::time::timeout(WAIT, s.read_exact(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(parse_heartbeat_frame(&buf).unwrap(), HeartbeatStatus::Alive);
    drop(s);
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_resends_unacked_with_poss_dup_and_keeps_34() {
    let dir = tempfile::tempdir().unwrap();

    // Phase one: reply receives but does not acknowledge.
    let (reply_a, mut seen_a) = start_reply(false);
    let app = OrderApp::start(config(dir.path(), &reply_a, "")).await.unwrap();
    let (acct, _r) = account(app.intake_addr()).await;
    send(&acct, new_order(4001, "EURUSD", Side::Buy, px(108345, 5), 1000)).await;
    send(&acct, new_order(4002, "300750", Side::Sell, px(21000, 2), 100)).await;
    let mut first: Vec<ValidatedReport> = Vec::new();
    for _ in 0..4 {
        first.push(next_report(&mut seen_a).await.1);
    }
    assert!(first.iter().all(|v| !v.poss_dup));
    let fx_max = first
        .iter()
        .filter(|v| v.sender_comp_id == "KUNLUN-FX")
        .map(|v| v.msg_seq_num)
        .max()
        .unwrap();
    assert_eq!(fx_max, 2);
    app.shutdown().await.unwrap();
    drop(acct);

    // Phase two: restart with the same data_dir and connect to a reply that acknowledges.
    let (reply_b, mut seen_b) = start_reply(true);
    let app = OrderApp::start(config(dir.path(), &reply_b, "")).await.unwrap();
    assert_eq!(app.resent_on_boot(), 4);
    assert_eq!(app.order_index().len(), 2, "journal restores the order index");
    let mut resent: Vec<ValidatedReport> = Vec::new();
    for _ in 0..4 {
        resent.push(next_report(&mut seen_b).await.1);
    }
    assert!(resent.iter().all(|v| v.poss_dup), "resends carry 43=Y");
    let key = |v: &ValidatedReport| (v.sender_comp_id.clone(), v.msg_seq_num, v.exec_id.clone());
    let mut a: Vec<_> = first.iter().map(key).collect();
    let mut b: Vec<_> = resent.iter().map(key).collect();
    a.sort();
    b.sort();
    assert_eq!(a, b, "resends preserve original 49/34/17");
    let keys_first: std::collections::BTreeSet<u64> = first.iter().map(|v| v.dedup_key).collect();
    let keys_resent: std::collections::BTreeSet<u64> = resent.iter().map(|v| v.dedup_key).collect();
    assert_eq!(keys_first, keys_resent, "deduplication key (49,56,34) is unchanged");

    // New orders continue 34 and ExecID.
    let (acct, _r) = account(app.intake_addr()).await;
    send(&acct, new_order(4003, "EURUSD", Side::Sell, px(108345, 5), 1000)).await;
    let (_, v1, _) = next_report(&mut seen_b).await;
    let (_, v2, _) = next_report(&mut seen_b).await;
    assert!(!v1.poss_dup && !v2.poss_dup);
    assert_eq!((v1.msg_seq_num, v2.msg_seq_num), (3, 4), "34 is not reused");
    let max_first_exec = first
        .iter()
        .filter(|v| v.sender_comp_id == "KUNLUN-FX")
        .filter_map(|v| v.exec_id.clone())
        .max()
        .unwrap();
    assert!(v1.exec_id.clone().unwrap() > max_first_exec);

    // Orders received after restart remain cancelable or replaceable because the index and engine book were restored.
    send(
        &acct,
        OrderRequest::Cancel(OrderCancel {
            order_id: 4004,
            orig_order_id: 4001,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "CX-4004".into(),
            orig_client_order_id: "CL-4001".into(),
        }),
    )
    .await;
    let (fix, _, d) = next_report(&mut seen_b).await;
    assert!(
        matches!(d, DecodedReport::CancelReject(_)),
        "fully filled order is too late to cancel"
    );
    assert_eq!(first_field(&fix, tags::CXL_REJECT_REASON).as_deref(), Some("0"));
    app.shutdown().await.unwrap();
    drop(acct);

    // Phase three: fully acknowledged reports are not resent.
    let (reply_c, mut seen_c) = start_reply(true);
    let app = OrderApp::start(config(dir.path(), &reply_c, "")).await.unwrap();
    assert_eq!(app.resent_on_boot(), 0);
    expect_quiet(&mut seen_c, 300).await;
    app.shutdown().await.unwrap();
}
