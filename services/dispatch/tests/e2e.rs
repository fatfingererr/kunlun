//! Dispatch end-to-end tests.
//!
//! - Mock account uses `redundant_tcp_server` to receive LinkUp, push HelloAck and downlink messages, and optionally delay acknowledgment.
//! - Mock reply uses `RedundantChannel<TcpTransport>` to send K6b `[0x06][Ver=11]`.
//! - Clients use `ClientCodec` to connect directly through DMA or send a relay header before entering through relay.
//! - Mock position uses `redundant_tcp_server` to receive K15 position queries and target changes
//!   and answer them with `commit_with_reply`, or misbehaves on request (never answers, answers
//!   another request, answers a target change with two parts, refuses with `STATUS_ERR`).
//! - Mock kunlun-system uses `redundant_tcp_server` to answer the K25 subscriptions (the directory
//!   refused, announcements accepted), push announcement sets and instant ones (`0x08`) and collect
//!   the acknowledgments (`0x09`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::{dma_signature, hash_password_with};
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::position::wire::encode_answer;
use kunlun_common::position::{
    Amount, Ccy, MarkKind, PnlAmounts, PositionQuery, PositionSnapshot, PositionTarget, TargetSnapshot, TargetSource,
    TradeClass,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{
    start_redundant_tcp_server, AckCommitter, InboundPayload, SessionPushHandle,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_ERR, STATUS_OK};
use kunlun_common::ver11_protocol;
use kunlun_common::wire::client::{
    ClientCodec, Credential, Downstream, Login, MsgType, NewOrder, OrderStatus, Query, QueryBody, QueryKind,
    QueryResponse, TargetAction, TargetSet, Upstream,
};
use kunlun_common::wire::link::{
    CloseReason, DownBody, Hello, LinkDown, LinkUp, SessionOrigin, Target, UpBody, LINK_PROTOCOL_VERSION,
};
use kunlun_common::PayloadKind;
use kunlun_dispatch::bootstrap::{start, Running};
use kunlun_dispatch::config::DispatchConfig;
use kunlun_dispatch::relay_header::RelayHeader;
use parking_lot::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;

const SECRET_HEX: &str = "6b756e6c756e2d653265";
const ACCOUNT_A: &str = "A0010000001";
const ACCOUNT_B: &str = "B0010000002";
const PASSWORD: &str = "pw-for-test";
const WAIT: Duration = Duration::from_secs(10);

fn fa(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn secret() -> Vec<u8> {
    (0..SECRET_HEX.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&SECRET_HEX[i..i + 2], 16).unwrap())
        .collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn clients_file(dir: &tempfile::TempDir) -> PathBuf {
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let text = format!(
        r#"
[[client]]
full_account = "{ACCOUNT_A}"
status = "active"
markets = ["fx", "cna"]
password_hash = "{hash}"
[client.dma]
user_id = "dma01"
api_secret = "{SECRET_HEX}"
allowed_ips = ["127.0.0.1"]

[[client]]
full_account = "{ACCOUNT_B}"
status = "active"
markets = ["fx"]
password_hash = "{hash}"
"#
    );
    let path = dir.path().join("clients.toml");
    std::fs::write(&path, text).unwrap();
    path
}

// ---------------------------------------------------------------------------
// Mock account.
// ---------------------------------------------------------------------------

/// `(seq, committer)` pairs awaiting a delayed commit.
type Held = Arc<Mutex<Vec<(u64, Arc<AckCommitter>)>>>;

struct FakeAccount {
    addr: String,
    rx: mpsc::UnboundedReceiver<LinkUp>,
    push: Arc<Mutex<Option<Arc<SessionPushHandle>>>>,
    hold_replies: Arc<AtomicBool>,
    held: Held,
}

impl FakeAccount {
    fn start() -> Self {
        Self::start_acking(LINK_PROTOCOL_VERSION)
    }

    /// Mock account answering Hello with `ack_version`.
    fn start_acking(ack_version: u16) -> Self {
        let addr = format!("127.0.0.1:{}", free_port());
        let (tx, mut inbound_rx) = mpsc::channel::<InboundPayload>(1024);
        tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "account "));
        let (up_tx, rx) = mpsc::unbounded_channel();
        let push: Arc<Mutex<Option<Arc<SessionPushHandle>>>> = Arc::new(Mutex::new(None));
        let hold_replies = Arc::new(AtomicBool::new(false));
        let held: Held = Arc::new(Mutex::new(Vec::new()));
        let (p, h, hd) = (push.clone(), hold_replies.clone(), held.clone());
        tokio::spawn(async move {
            while let Some(inbound) = inbound_rx.recv().await {
                *p.lock() = Some(inbound.push_handle.clone());
                let up = match LinkUp::decode(&inbound.payload) {
                    Ok(u) => u,
                    Err(_) => {
                        let _ = inbound.committer.commit(inbound.seq).await;
                        continue;
                    }
                };
                if let UpBody::Hello(_) = up.body {
                    let ack = LinkDown {
                        target: Target::All,
                        body: DownBody::HelloAck(Hello {
                            boot_id: 777,
                            protocol_version: ack_version,
                        }),
                    };
                    let _ = inbound.push_handle.push(&ack.encode().unwrap()).await;
                }
                let is_reply = matches!(up.body, UpBody::ReplyForward(_));
                if is_reply && h.load(Ordering::SeqCst) {
                    hd.lock().push((inbound.seq, inbound.committer.clone()));
                } else {
                    let _ = inbound.committer.commit(inbound.seq).await;
                }
                let _ = up_tx.send(up);
            }
        });
        Self {
            addr,
            rx,
            push,
            hold_replies,
            held,
        }
    }

    /// Wait for the next matching uplink, skipping other messages.
    async fn expect<F: Fn(&LinkUp) -> bool>(&mut self, f: F) -> LinkUp {
        tokio::time::timeout(WAIT, async {
            loop {
                let up = self.rx.recv().await.expect("account channel closed");
                if f(&up) {
                    return up;
                }
            }
        })
        .await
        .expect("timed out waiting for account uplink")
    }

    /// Assert that no matching uplink arrives within the interval.
    async fn expect_none<F: Fn(&LinkUp) -> bool>(&mut self, f: F, within: Duration) {
        let deadline = tokio::time::Instant::now() + within;
        while let Ok(Some(up)) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            assert!(!f(&up), "unexpected uplink {up:?}");
        }
    }

    async fn push_down(&self, msg: LinkDown) {
        let handle = self.push.lock().clone().expect("no connection yet");
        handle.push(&msg.encode().unwrap()).await.unwrap();
    }

    async fn release_held(&self) {
        let held: Vec<_> = std::mem::take(&mut *self.held.lock());
        for (seq, c) in held {
            c.commit(seq).await.unwrap();
        }
    }
}

// ---------------------------------------------------------------------------
// Mock reply.
// ---------------------------------------------------------------------------

async fn reply_channel(addr: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "reply_dispatch".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "reply   ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 50_000,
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
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ch.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "reply did not connect to dispatch"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ch
}

fn fix_body(cl: &str, pad: usize) -> Vec<u8> {
    let mut s = format!("8=FIX.4.4\x019=10\x0135=8\x0111={cl}\x01");
    if pad > 0 {
        s.push_str("58=");
        s.push_str(&"x".repeat(pad));
        s.push('\x01');
    }
    s.push_str("10=000\x01");
    s.into_bytes()
}

async fn send_reply(ch: &RedundantChannel<TcpTransport>, reply_seq: u64, account: &str, fix: &[u8]) {
    let frame = ver11_protocol::build_for(reply_seq, &fa(account), fix);
    ch.send(Bytes::from(PayloadKind::Ver11Reply.prepend(&frame)))
        .await
        .unwrap();
}

// ---------------------------------------------------------------------------
// Dispatch and clients.
// ---------------------------------------------------------------------------

struct Env {
    dispatch: Running,
    account: FakeAccount,
    reply_addr: String,
    _dir: tempfile::TempDir,
}

async fn setup_with(tweak: impl FnOnce(&mut DispatchConfig)) -> Env {
    setup_with_account(FakeAccount::start(), tweak).await
}

async fn setup_with_account(account: FakeAccount, tweak: impl FnOnce(&mut DispatchConfig)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let reply_addr = format!("127.0.0.1:{}", free_port());
    let mut cfg = DispatchConfig::default();
    cfg.relay.bind = "127.0.0.1:0".into();
    cfg.dma.enabled = true;
    cfg.dma.bind = "127.0.0.1:0".into();
    cfg.http.bind = "127.0.0.1:0".into();
    cfg.reply_ingress.bind = reply_addr.clone();
    cfg.account_link.addr = account.addr.clone();
    cfg.account_link.reconnect_backoff_initial_ms = 20;
    cfg.account_link.reconnect_backoff_max_ms = 200;
    cfg.customer.clients_path = Some(clients_file(&dir));
    tweak(&mut cfg);
    let dispatch = start(cfg).await.unwrap();
    Env {
        dispatch,
        account,
        reply_addr,
        _dir: dir,
    }
}

async fn setup() -> Env {
    setup_with(|_| {}).await
}

impl Env {
    async fn wait_ready(&self) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !self.dispatch.ctx.readiness().ready {
            assert!(
                tokio::time::Instant::now() < deadline,
                "dispatch was not ready: {:?}",
                self.dispatch.ctx.readiness()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

type Client = Framed<TcpStream, ClientCodec>;

async fn recv(c: &mut Client) -> Downstream {
    tokio::time::timeout(WAIT, c.next())
        .await
        .expect("timed out waiting for downlink")
        .expect("connection closed")
        .expect("failed to parse downlink")
}

/// Receive the next non-heartbeat downlink.
async fn recv_msg(c: &mut Client) -> Downstream {
    loop {
        match recv(c).await {
            Downstream::Heartbeat(_) => continue,
            m => {
                return m;
            }
        }
    }
}

async fn recv_none(c: &mut Client, within: Duration) {
    if let Ok(Some(Ok(m))) = tokio::time::timeout(within, c.next()).await {
        panic!("unexpected message {m:?}");
    }
}

fn dma_login(account: &str, user: &str, key: &[u8]) -> Upstream {
    let f = fa(account);
    let ts = now_ms();
    Upstream::Login(Login {
        full_account: f,
        credential: Credential::ApiKey {
            user_id: user.into(),
            ts_ms: ts,
            signature: dma_signature(key, &f, user, ts),
        },
    })
}

async fn connect_dma(addr: SocketAddr, login: Upstream) -> (Client, Downstream) {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut c = Framed::new(tcp, ClientCodec);
    c.send(&login).await.unwrap();
    let resp = recv(&mut c).await;
    (c, resp)
}

async fn login_dma(addr: SocketAddr) -> (Client, u64) {
    let (c, resp) = connect_dma(addr, dma_login(ACCOUNT_A, "dma01", &secret())).await;
    match resp {
        Downstream::LoginResponse(r) if r.accepted => (c, r.session_id),
        other => panic!("DMA login failed: {other:?}"),
    }
}

async fn login_relay(addr: SocketAddr, account: &str, client: SocketAddr) -> (Client, u64) {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&RelayHeader::new(client, now_ms()).encode())
        .await
        .unwrap();
    let mut c = Framed::new(tcp, ClientCodec);
    c.send(&Upstream::Login(Login {
        full_account: fa(account),
        credential: Credential::Password(PASSWORD.into()),
    }))
    .await
    .unwrap();
    match recv(&mut c).await {
        Downstream::LoginResponse(r) if r.accepted => (c, r.session_id),
        other => panic!("relay login failed: {other:?}"),
    }
}

fn new_order(account: &str, client_ref: u32) -> Upstream {
    Upstream::NewOrder(NewOrder {
        full_account: fa(account),
        client_ref,
        market: Some(Market::Fx),
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: Price::new(108345, 5).unwrap(),
        qty: 100_000,
    })
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dma_login_success_and_failures() {
    let mut env = setup().await;
    env.wait_ready().await;
    let dma = env.dispatch.dma_addr.unwrap();

    // Invalid signature.
    let (_c, resp) = connect_dma(dma, dma_login(ACCOUNT_A, "dma01", b"wrong")).await;
    match resp {
        Downstream::LoginResponse(r) => {
            assert!(!r.accepted);
            assert_eq!(r.reject_code, RejectCode::LoginFailed.as_u16());
        }
        other => panic!("{other:?}"),
    }
    // Invalid user_id.
    let (_c, resp) = connect_dma(dma, dma_login(ACCOUNT_A, "nobody", &secret())).await;
    assert!(matches!(resp, Downstream::LoginResponse(r) if !r.accepted));
    // Account without DMA configuration.
    let (_c, resp) = connect_dma(dma, dma_login(ACCOUNT_B, "dma01", &secret())).await;
    assert!(matches!(resp, Downstream::LoginResponse(r) if r.reject_code == RejectCode::DmaNotPermitted.as_u16()));
    // DMA entry does not accept password login.
    let (_c, resp) = connect_dma(
        dma,
        Upstream::Login(Login {
            full_account: fa(ACCOUNT_A),
            credential: Credential::Password(PASSWORD.into()),
        }),
    )
    .await;
    assert!(matches!(resp, Downstream::LoginResponse(r) if !r.accepted));

    // Success: account receives SessionOpened.
    let (_c, sid) = login_dma(dma).await;
    let up = env.account.expect(|u| matches!(u.body, UpBody::SessionOpened(_))).await;
    assert_eq!(up.session_id, sid);
    assert_eq!(up.full_account, Some(fa(ACCOUNT_A)));
    match up.body {
        UpBody::SessionOpened(info) => {
            assert_eq!(info.origin, SessionOrigin::Dma);
            assert_eq!(info.user_id, "dma01");
        }
        _ => unreachable!(),
    }

    // A non-Login first frame receives Reject 2205 (not_logged_in), then disconnects.
    let tcp = TcpStream::connect(dma).await.unwrap();
    let mut c = Framed::new(tcp, ClientCodec);
    c.send(&new_order(ACCOUNT_A, 1)).await.unwrap();
    let r = tokio::time::timeout(WAIT, c.next()).await.unwrap();
    match r {
        Some(Ok(Downstream::Reject(rej))) => assert_eq!(rej.code, 2205, "{rej:?}"),
        other => panic!("expected Reject 2205 first: {other:?}"),
    }
    let r = tokio::time::timeout(WAIT, c.next()).await.unwrap();
    assert!(
        r.is_none() || matches!(r, Some(Err(_))),
        "expected disconnection: {r:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn orders_forwarded_and_downlink_reaches_right_session() {
    let mut env = setup().await;
    env.wait_ready().await;
    let (mut dma, sid) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let (mut web, web_sid) =
        login_relay(env.dispatch.relay_addr, ACCOUNT_A, "203.0.113.9:40000".parse().unwrap()).await;
    assert_ne!(sid, web_sid);

    // Relay SessionOpened carries the client address from the relay header.
    let opened = env
        .account
        .expect(|u| u.session_id == web_sid && matches!(u.body, UpBody::SessionOpened(_)))
        .await;
    match opened.body {
        UpBody::SessionOpened(info) => {
            assert_eq!(info.origin, SessionOrigin::Relay);
            assert_eq!(info.peer, "203.0.113.9:40000".parse::<SocketAddr>().unwrap());
        }
        _ => unreachable!(),
    }

    // Submit order -> LinkUp NewOrder.
    dma.send(&new_order(ACCOUNT_A, 1)).await.unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::NewOrder(_))).await;
    assert_eq!(up.session_id, sid);
    assert_eq!(up.full_account, Some(fa(ACCOUNT_A)));
    match &up.body {
        UpBody::NewOrder(o) => assert_eq!(o.client_ref, 1),
        _ => unreachable!(),
    }

    // Queries are also forwarded.
    web.send(&Upstream::Query(Query {
        full_account: fa(ACCOUNT_A),
        request_id: 9,
        kind: QueryKind::Orders,
    }))
    .await
    .unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::Query(_))).await;
    assert_eq!(up.session_id, web_sid);

    // Account mismatch -> Reject without forwarding.
    dma.send(&new_order(ACCOUNT_B, 2)).await.unwrap();
    match recv_msg(&mut dma).await {
        Downstream::Reject(r) => {
            assert_eq!(r.code, RejectCode::SessionAccountMismatch.as_u16());
            assert_eq!(r.client_ref, 2);
        }
        other => panic!("{other:?}"),
    }
    env.account
        .expect_none(
            |u| matches!(&u.body, UpBody::NewOrder(o) if o.client_ref == 2),
            Duration::from_millis(300),
        )
        .await;

    // A malformed frame (client_ref 0) is rejected with client_ref 0.
    let mut zero_ref = Vec::new();
    zero_ref.extend_from_slice(&fa(ACCOUNT_A).to_wire());
    zero_ref.extend_from_slice(&0u32.to_be_bytes());
    zero_ref.extend_from_slice(&42u64.to_be_bytes());
    dma.get_mut()
        .write_all(&kunlun_common::wire::client::encode_frame(MsgType::Cancel.as_u8(), &zero_ref).unwrap())
        .await
        .unwrap();
    match recv_msg(&mut dma).await {
        Downstream::Reject(r) => {
            assert_eq!(
                (r.code, r.ref_msg_type, r.client_ref),
                (RejectCode::InvalidField.as_u16(), MsgType::Cancel.as_u8(), 0)
            );
        }
        other => panic!("{other:?}"),
    }

    // Downlink OrderStatus reaches only the target session.
    let status = OrderStatus {
        full_account: fa(ACCOUNT_A),
        order_id: 42,
        client_order_id: "Nrcrr9idbTdz".into(),
        client_ref: 1,
        ord_status: OrdStatus::New,
        reject_code: 0,
        ts_us: 1,
        text: String::new(),
    };
    env.account
        .push_down(LinkDown {
            target: Target::Session(sid),
            body: DownBody::OrderStatus(status.clone()),
        })
        .await;
    match recv_msg(&mut dma).await {
        Downstream::OrderStatus(s) => assert_eq!(s, status),
        other => panic!("{other:?}"),
    }
    recv_none(&mut web, Duration::from_millis(300)).await;

    // An account-targeted message reaches both sessions.
    env.account
        .push_down(LinkDown {
            target: Target::Account(fa(ACCOUNT_A)),
            body: DownBody::OrderStatus(status.clone()),
        })
        .await;
    assert!(matches!(recv_msg(&mut dma).await, Downstream::OrderStatus(_)));
    assert!(matches!(recv_msg(&mut web).await, Downstream::OrderStatus(_)));

    // Session close -> SessionClosed.
    drop(web);
    let closed = env
        .account
        .expect(|u| u.session_id == web_sid && matches!(u.body, UpBody::SessionClosed(_)))
        .await;
    assert!(matches!(closed.body, UpBody::SessionClosed(CloseReason::ClientClosed)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replies_fan_out_and_commit_waits_for_account_ack() {
    let mut env = setup().await;
    env.wait_ready().await;
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let (mut web, _) = login_relay(env.dispatch.relay_addr, ACCOUNT_A, "127.0.0.1:50000".parse().unwrap()).await;
    let (mut other, _) = login_relay(env.dispatch.relay_addr, ACCOUNT_B, "127.0.0.1:50001".parse().unwrap()).await;
    let reply = reply_channel(&env.reply_addr).await;

    // Account delays acknowledgment of ReplyForward.
    env.account.hold_replies.store(true, Ordering::SeqCst);
    let fix = fix_body("CL-9", 0);
    send_reply(&reply, 1001, ACCOUNT_A, &fix).await;

    // Both DMA and Internet sessions receive the same report.
    for c in [&mut dma, &mut web] {
        match recv_msg(c).await {
            Downstream::ExecReport(er) => {
                assert_eq!(er.reply_seq, 1001);
                assert_eq!(er.full_account, fa(ACCOUNT_A));
                assert_eq!(&er.fix[..], &fix[..]);
            }
            other => panic!("{other:?}"),
        }
    }
    recv_none(&mut other, Duration::from_millis(200)).await;

    // Account receives the original Ver=11 payload.
    let up = env.account.expect(|u| matches!(u.body, UpBody::ReplyForward(_))).await;
    assert_eq!(up.full_account, Some(fa(ACCOUNT_A)));
    match &up.body {
        UpBody::ReplyForward(v) => {
            let (seq, acct, body) = ver11_protocol::parse_full(v).unwrap();
            assert_eq!((seq, acct), (1001, fa(ACCOUNT_A)));
            assert_eq!(body, &fix[..]);
        }
        _ => unreachable!(),
    }

    // Dispatch does not commit K6b before account acknowledges.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(reply.last_acked(), 0, "must not commit before account acknowledgment");
    assert_eq!(reply.outbox_depth().await, 1);

    // Commit after account acknowledges.
    env.account.release_held().await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while reply.last_acked() < 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "not committed after account acknowledgment"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    env.account.hold_replies.store(false, Ordering::SeqCst);

    // Forward and commit reports even when the account has no connected session.
    drop(other);
    tokio::time::sleep(Duration::from_millis(100)).await;
    send_reply(&reply, 1002, ACCOUNT_B, &fix_body("CL-B", 0)).await;
    let up = env.account.expect(|u| matches!(u.body, UpBody::ReplyForward(_))).await;
    assert_eq!(up.full_account, Some(fa(ACCOUNT_B)));
    let deadline = tokio::time::Instant::now() + WAIT;
    while reply.last_acked() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "report without a session was not committed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Commit malformed payloads so they do not stall subsequent reports.
    reply.send(Bytes::from_static(b"\x06\x0b\x00")).await.unwrap();
    send_reply(&reply, 1003, ACCOUNT_A, &fix_body("CL-10", 0)).await;
    assert!(matches!(recv_msg(&mut dma).await, Downstream::ExecReport(er) if er.reply_seq == 1003));
    let deadline = tokio::time::Instant::now() + WAIT;
    while reply.last_acked() < 4 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "malformed payload was not committed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dma_priority_sends_only_to_dma() {
    let env = setup_with(|c| {
        c.reply_ingress.dma_priority = true;
    })
    .await;
    env.wait_ready().await;
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let (mut web, _) = login_relay(env.dispatch.relay_addr, ACCOUNT_A, "127.0.0.1:50002".parse().unwrap()).await;
    let reply = reply_channel(&env.reply_addr).await;
    send_reply(&reply, 7, ACCOUNT_A, &fix_body("CL-P", 0)).await;
    assert!(matches!(recv_msg(&mut dma).await, Downstream::ExecReport(er) if er.reply_seq == 7));
    recv_none(&mut web, Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_consumer_is_disconnected() {
    let mut env = setup_with(|c| {
        c.limits.session_queue_capacity = 4;
        c.limits.slow_consumer_grace_ms = 200;
    })
    .await;
    env.wait_ready().await;
    let (dma, sid) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let reply = reply_channel(&env.reply_addr).await;
    // A non-reading client receives many large reports until socket buffers and the downlink queue fill.
    for i in 0..400u64 {
        send_reply(&reply, 10_000 + i, ACCOUNT_A, &fix_body("CL-S", 60_000)).await;
    }
    let up = env
        .account
        .expect(|u| u.session_id == sid && matches!(u.body, UpBody::SessionClosed(_)))
        .await;
    assert!(
        matches!(up.body, UpBody::SessionClosed(CloseReason::SlowConsumer)),
        "{up:?}"
    );
    assert!(env.dispatch.ctx.sessions.get(sid).is_none());
    assert_eq!(env.dispatch.ctx.sessions.slow_consumer_total(), 1);
    drop(dma);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn orders_rejected_when_account_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DispatchConfig::default();
    cfg.relay.bind = "127.0.0.1:0".into();
    cfg.dma.enabled = true;
    cfg.dma.bind = "127.0.0.1:0".into();
    cfg.http.enabled = false;
    cfg.reply_ingress.bind = format!("127.0.0.1:{}", free_port());
    cfg.account_link.addr = format!("127.0.0.1:{}", free_port()); // No listener.
    cfg.customer.clients_path = Some(clients_file(&dir));
    let d = start(cfg).await.unwrap();
    assert!(!d.ctx.readiness().ready);

    let (mut c, resp) = connect_dma(d.dma_addr.unwrap(), dma_login(ACCOUNT_A, "dma01", &secret())).await;
    assert!(
        matches!(resp, Downstream::LoginResponse(r) if r.accepted),
        "login should work while account is unavailable"
    );
    c.send(&new_order(ACCOUNT_A, 9)).await.unwrap();
    match recv_msg(&mut c).await {
        Downstream::Reject(r) => {
            assert_eq!(r.code, RejectCode::DownstreamUnavailable.as_u16());
            assert_eq!(r.client_ref, 9);
            assert_eq!(r.text, "account temporarily unavailable");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_dma_enabled_nothing_listens_for_dma_clients() {
    let port = free_port();
    let env = setup_with(|c| {
        c.dma.enabled = false;
        c.dma.bind = format!("127.0.0.1:{port}");
    })
    .await;
    env.wait_ready().await;
    assert!(env.dispatch.dma_addr.is_none());
    let r = env.dispatch.ctx.readiness();
    assert!(r.ready && !r.dma_enabled && !r.dma_bound, "{r:?}");
    assert!(
        TcpStream::connect(("127.0.0.1", port)).await.is_err(),
        "nothing listens on the DMA port"
    );
    // Relay logins do not depend on the DMA port.
    let (_web, _) = login_relay(env.dispatch.relay_addr, ACCOUNT_A, "203.0.113.9:40000".parse().unwrap()).await;
}

/// The login answer to `password` for `account`, relayed for `client`, and how long it took.
async fn relay_answer(
    addr: SocketAddr,
    account: &str,
    password: &str,
    client: SocketAddr,
) -> (kunlun_common::wire::client::LoginResponse, Duration) {
    let started = tokio::time::Instant::now();
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&RelayHeader::new(client, now_ms()).encode())
        .await
        .unwrap();
    let mut c = Framed::new(tcp, ClientCodec);
    c.send(&Upstream::Login(Login {
        full_account: fa(account),
        credential: Credential::Password(password.into()),
    }))
    .await
    .unwrap();
    match recv(&mut c).await {
        Downstream::LoginResponse(r) => (r, started.elapsed()),
        other => panic!("expected a login answer: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_logins_tell_nothing_without_the_right_password_and_back_off_per_account() {
    let dir = tempfile::tempdir().unwrap();
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let clients = dir.path().join("clients.toml");
    std::fs::write(
        &clients,
        format!(
            "[[client]]\nfull_account = \"{ACCOUNT_A}\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n\n\
             [[client]]\nfull_account = \"{ACCOUNT_B}\"\nstatus = \"suspended\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n"
        )
    ).unwrap();
    let env = setup_with(|c| {
        c.customer.clients_path = Some(clients.clone());
        c.login_backoff.free_failures = 2;
        c.login_backoff.initial_delay_ms = 400;
        c.login_backoff.max_delay_ms = 400;
    })
    .await;
    env.wait_ready().await;
    let relay = env.dispatch.relay_addr;
    let client = |n: u8| SocketAddr::from(([203, 0, 113, n], 40_000));
    let failed = RejectCode::LoginFailed.as_u16();

    // An unknown account, a wrong password, and a suspended account with a wrong password: the same answer.
    let (unknown, _) = relay_answer(relay, "Z9990000009", PASSWORD, client(1)).await;
    let (wrong, _) = relay_answer(relay, ACCOUNT_A, "wrong-pw", client(2)).await;
    let (suspended, _) = relay_answer(relay, ACCOUNT_B, "wrong-pw", client(3)).await;
    for r in [&unknown, &wrong, &suspended] {
        assert!(!r.accepted);
        assert_eq!((r.reject_code, r.text.as_str()), (failed, wrong.text.as_str()), "{r:?}");
    }
    // Only the right password learns that the account is suspended.
    let (r, _) = relay_answer(relay, ACCOUNT_B, PASSWORD, client(4)).await;
    assert_eq!(r.reject_code, RejectCode::AccountDisabled.as_u16());

    // ACCOUNT_A failed once; one more failure from another address and its next login waits,
    // whatever the address and the password; the right password still logs in.
    let (_, quick) = relay_answer(relay, ACCOUNT_A, "wrong-pw", client(5)).await;
    assert!(quick < Duration::from_millis(400), "{quick:?}");
    let (r, slow) = relay_answer(relay, ACCOUNT_A, "wrong-pw", client(6)).await;
    assert_eq!(r.reject_code, failed);
    assert!(slow >= Duration::from_millis(400), "{slow:?}");
    let (r, slow) = relay_answer(relay, ACCOUNT_A, PASSWORD, client(7)).await;
    assert!(r.accepted, "{r:?}");
    assert!(slow >= Duration::from_millis(400), "{slow:?}");
    assert_eq!(env.dispatch.ctx.metrics.login_delayed.load(Ordering::Relaxed), 2);
    // The success cleared the count.
    let (_, quick) = relay_answer(relay, ACCOUNT_A, "wrong-pw", client(8)).await;
    assert!(quick < Duration::from_millis(400), "{quick:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_rejects_peers_not_allowed_and_bad_header() {
    let env = setup_with(|c| {
        c.relay.allowed_peers = vec!["192.0.2.1".parse().unwrap()];
    })
    .await;
    // A peer outside allowed_peers receives no bytes and is disconnected.
    let mut tcp = TcpStream::connect(env.dispatch.relay_addr).await.unwrap();
    let _ = tcp
        .write_all(&RelayHeader::new("127.0.0.1:1".parse().unwrap(), 1).encode())
        .await;
    let mut buf = [0u8; 16];
    let n = tokio::time::timeout(WAIT, tcp.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0);

    // An allowed source with an invalid header is disconnected.
    let env2 = setup().await;
    let mut tcp = TcpStream::connect(env2.dispatch.relay_addr).await.unwrap();
    tcp.write_all(&[0u8; 32]).await.unwrap();
    let n = tokio::time::timeout(WAIT, tcp.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0);
    assert!(env2.dispatch.ctx.metrics.relay_header_errors.load(Ordering::Relaxed) >= 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_ready_metrics_sessions_and_ban() {
    let env = setup().await;
    env.wait_ready().await;
    let http = env.dispatch.http_addr.unwrap();
    let (mut dma, sid) = login_dma(env.dispatch.dma_addr.unwrap()).await;

    let (code, body) = http_req(http, "GET", "/ready").await;
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"ready\":true"));
    let (code, body) = http_req(http, "GET", "/metrics").await;
    assert_eq!(code, 200);
    assert!(body.contains("kunlun_dispatch_login_ok_total 1"), "{body}");
    assert!(body.contains("kunlun_dispatch_sessions 1"));
    let (code, body) = http_req(http, "GET", "/admin/sessions").await;
    assert_eq!(code, 200);
    assert!(body.contains(&sid.to_string()));
    assert!(body.contains(ACCOUNT_A));

    // Blocking 127.0.0.1 closes connected sessions and rejects new connections.
    let (code, body) = http_req(http, "POST", "/admin/ban?ip=127.0.0.1&secs=60").await;
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"closed_sessions\":1"));
    let r = tokio::time::timeout(WAIT, async {
        loop {
            match dma.next().await {
                Some(Ok(Downstream::Heartbeat(_))) => continue,
                other => {
                    return other;
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(r.is_none() || matches!(r, Some(Err(_))), "{r:?}");
    let mut tcp = TcpStream::connect(env.dispatch.dma_addr.unwrap()).await.unwrap();
    let mut buf = [0u8; 8];
    let n = tokio::time::timeout(WAIT, tcp.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0);
    let (code, _) = http_req(http, "DELETE", "/admin/ban?ip=127.0.0.1").await;
    assert_eq!(code, 200);
    let (_c, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
}

async fn http_req(addr: SocketAddr, method: &str, path: &str) -> (u16, String) {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    let req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    tcp.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    tokio::time::timeout(WAIT, tcp.read_to_end(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let code = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (code, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hello_ack_of_another_protocol_version_keeps_the_link_not_ready() {
    let mut env = setup_with_account(FakeAccount::start_acking(LINK_PROTOCOL_VERSION - 1), |_| {}).await;
    env.account.expect(|u| matches!(u.body, UpBody::Hello(_))).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !env.dispatch.ctx.readiness().ready,
        "a HelloAck of another version must not make the link ready"
    );
    let (mut c, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    c.send(&new_order(ACCOUNT_A, 5)).await.unwrap();
    match recv_msg(&mut c).await {
        Downstream::Reject(r) => assert_eq!((r.code, r.client_ref), (RejectCode::DownstreamUnavailable.as_u16(), 5)),
        other => panic!("{other:?}"),
    }
    env.account
        .expect_none(|u| matches!(u.body, UpBody::NewOrder(_)), Duration::from_millis(300))
        .await;
}

// ---------------------------------------------------------------------------
// Position queries (K15).
// ---------------------------------------------------------------------------

/// What the mock kunlun-position does with a K15 request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Answer: a query with two parts (one position, then an empty last part); a target change
    /// with one part carrying its row, status 0 for `base_rev` 0 and 5013 otherwise.
    Answer,
    /// Commit without a reply.
    Mute,
    /// Answer with the parts of another request.
    WrongRequest,
    /// Answer a target change with two parts.
    TwoParts,
    /// Refuse with `STATUS_ERR`, as kunlun-position does with a request it cannot decode.
    Refuse,
}

/// A K15 request the mock kunlun-position received.
#[derive(Debug)]
enum Asked {
    Query(PositionQuery),
    Target(PositionTarget),
}

/// Mock kunlun-position answering K15 queries and target changes according to its [`Mode`].
struct FakePosition {
    addr: String,
    rx: mpsc::UnboundedReceiver<Asked>,
    mode: Arc<Mutex<Mode>>,
}

fn target_set(account: &str, request_id: u32, base_rev: u32) -> TargetSet {
    TargetSet {
        full_account: fa(account),
        request_id,
        market: Market::CnA,
        symbol: "600519".into(),
        action: TargetAction::Set,
        side: Some(Side::Buy),
        amount_minor: 300_000_000,
        base_rev,
        note: String::new(),
    }
}

/// The row kunlun-position would answer a target change with.
fn target_row(req: &PositionTarget) -> TargetSnapshot {
    let set = &req.set;
    TargetSnapshot {
        market: set.market,
        symbol: set.symbol.clone(),
        ccy: Ccy::CNY,
        trading_day: 20261106,
        side: set.side,
        amount: format!("{}.{:02}", set.amount_minor / 100, set.amount_minor % 100)
            .parse()
            .unwrap(),
        rev: set.base_rev + 1,
        set_us: 1_793_930_112_000_000,
        set_session_id: req.session_id,
        source: TargetSource::Client,
        prev_side: None,
        prev_amount: Amount::ZERO,
        legs_day: 20261106,
        day_buy_qty: 1000,
        day_buy_amt: "1705000".parse().unwrap(),
        day_sell_qty: 0,
        day_sell_amt: Amount::ZERO,
        note: set.note.clone(),
    }
}

fn position_row() -> PositionSnapshot {
    PositionSnapshot {
        market: Market::CnA,
        symbol: "600519".into(),
        trade_class: TradeClass::Cash,
        ccy: Ccy::CNY,
        trading_day: 20261030,
        q_open: 0,
        qty: 2000,
        lots: 2,
        cost: "206206".parse().unwrap(),
        avg_cost: Some(Price::new(103_103_000, 6).unwrap()),
        avg_px: Some(Price::new(103_000_000, 6).unwrap()),
        mark: Some(Price::new(10_800, 2).unwrap()),
        mark_kind: MarkKind::LastTrade,
        mark_ts_us: 1,
        mark_stale: false,
        prev_close: None,
        fifo_rev: 0,
        figures: PnlAmounts {
            day_pnl: "20000".parse().unwrap(),
            ..PnlAmounts::default()
        },
    }
}

impl FakePosition {
    fn start() -> Self {
        let addr = format!("127.0.0.1:{}", free_port());
        let (tx, mut inbound_rx) = mpsc::channel::<InboundPayload>(64);
        tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "position"));
        let (q_tx, rx) = mpsc::unbounded_channel();
        let mode = Arc::new(Mutex::new(Mode::Answer));
        let md = mode.clone();
        tokio::spawn(async move {
            while let Some(inbound) = inbound_rx.recv().await {
                let mode = *md.lock();
                let parts = if inbound.payload.first() == Some(&PayloadKind::PositionTarget.as_u8()) {
                    let req = PositionTarget::decode(&inbound.payload).expect("a K15 target change");
                    let parts = Self::target_parts(&req, mode);
                    let _ = q_tx.send(Asked::Target(req));
                    parts
                } else {
                    let req = PositionQuery::decode(&inbound.payload).expect("a K15 query");
                    let request_id = req.query.request_id + u32::from(mode == Mode::WrongRequest);
                    let _ = q_tx.send(Asked::Query(req));
                    vec![
                        QueryResponse {
                            request_id,
                            is_last: false,
                            status: 0,
                            body: QueryBody::Positions(vec![position_row()]),
                        },
                        QueryResponse {
                            request_id,
                            is_last: true,
                            status: 0,
                            body: QueryBody::Positions(vec![]),
                        },
                    ]
                };
                let _ = match mode {
                    Mode::Mute => inbound.committer.commit(inbound.seq).await,
                    Mode::Refuse => {
                        inbound
                            .committer
                            .commit_with_reply(inbound.seq, STATUS_ERR, b"undecodable request")
                            .await
                    }
                    _ => {
                        inbound
                            .committer
                            .commit_with_reply(inbound.seq, STATUS_OK, &encode_answer(&parts).unwrap())
                            .await
                    }
                };
            }
        });
        Self { addr, rx, mode }
    }

    /// Answer parts of a target change in `mode`.
    fn target_parts(req: &PositionTarget, mode: Mode) -> Vec<QueryResponse> {
        let request_id = req.set.request_id + u32::from(mode == Mode::WrongRequest);
        let status = if req.set.base_rev == 0 {
            0
        } else {
            RejectCode::TargetConflict.as_u16()
        };
        let row = QueryResponse {
            request_id,
            is_last: true,
            status,
            body: QueryBody::Targets(vec![target_row(req)]),
        };
        if mode == Mode::TwoParts {
            vec![
                QueryResponse {
                    is_last: false,
                    ..row.clone()
                },
                row,
            ]
        } else {
            vec![row]
        }
    }

    fn set_mode(&self, mode: Mode) {
        *self.mode.lock() = mode;
    }

    async fn next(&mut self) -> Asked {
        tokio::time::timeout(WAIT, self.rx.recv())
            .await
            .expect("timed out waiting for a position request")
            .expect("position channel closed")
    }

    async fn expect(&mut self) -> PositionQuery {
        match self.next().await {
            Asked::Query(q) => q,
            other => panic!("expected a position query: {other:?}"),
        }
    }

    async fn expect_target(&mut self) -> PositionTarget {
        match self.next().await {
            Asked::Target(t) => t,
            other => panic!("expected a target change: {other:?}"),
        }
    }

    async fn expect_none(&mut self, within: Duration) {
        if let Ok(Some(asked)) = tokio::time::timeout(within, self.rx.recv()).await {
            panic!("unexpected position request {asked:?}");
        }
    }
}

fn query(account: &str, request_id: u32, kind: QueryKind) -> Upstream {
    Upstream::Query(Query {
        full_account: fa(account),
        request_id,
        kind,
    })
}

async fn recv_answer(c: &mut Client) -> QueryResponse {
    match recv_msg(c).await {
        Downstream::QueryResponse(q) => q,
        other => panic!("expected a query response: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn position_queries_go_to_position_and_the_others_to_account() {
    let mut position = FakePosition::start();
    let addr = position.addr.clone();
    let mut env = setup_with(|c| {
        c.position_link.enabled = true;
        c.position_link.addr = addr;
        c.position_link.request_timeout_ms = 500;
    })
    .await;
    env.wait_ready().await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while !env.dispatch.ctx.readiness().position_link_up {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the position link never came up"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (mut dma, sid) = login_dma(env.dispatch.dma_addr.unwrap()).await;

    // Kinds 5-9 go to position with the session, kind 5 with its argument (1: the day's fills
    // matched, 2: the rounds); its answer frames reach the client as they are.
    let kinds = [
        QueryKind::Positions,
        QueryKind::PositionsIntraday,
        QueryKind::PositionsCosts,
        QueryKind::AccountPnl,
        QueryKind::OrderPnls(0),
        QueryKind::OrderPnls(9002),
        QueryKind::Targets,
        QueryKind::AccountCash,
    ];
    for (i, kind) in kinds.into_iter().enumerate() {
        let request_id = 20 + i as u32;
        dma.send(&query(ACCOUNT_A, request_id, kind)).await.unwrap();
        let first = recv_answer(&mut dma).await;
        assert_eq!((first.request_id, first.is_last, first.status), (request_id, false, 0));
        assert_eq!(first.body, QueryBody::Positions(vec![position_row()]));
        let last = recv_answer(&mut dma).await;
        assert_eq!((last.request_id, last.is_last), (request_id, true));
        let asked = position.expect().await;
        assert_eq!(
            (
                asked.session_id,
                asked.query.full_account,
                asked.query.request_id,
                asked.query.kind
            ),
            (sid, fa(ACCOUNT_A), request_id, kind)
        );
    }
    env.account
        .expect_none(|u| matches!(u.body, UpBody::Query(_)), Duration::from_millis(300))
        .await;

    // Kinds 1-4 still go to account.
    dma.send(&query(ACCOUNT_A, 30, QueryKind::Orders)).await.unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::Query(_))).await;
    assert!(
        matches!(
            up.body,
            UpBody::Query(Query {
                request_id: 30,
                kind: QueryKind::Orders,
                ..
            })
        ),
        "{up:?}"
    );
    position.expect_none(Duration::from_millis(300)).await;

    // So does the risk plan (kind 10), answered by the account's risk engine.
    dma.send(&query(ACCOUNT_A, 35, QueryKind::RiskPlan)).await.unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::Query(_))).await;
    assert_eq!(up.session_id, sid);
    assert!(
        matches!(
            up.body,
            UpBody::Query(Query {
                request_id: 35,
                kind: QueryKind::RiskPlan,
                ..
            })
        ),
        "{up:?}"
    );
    position.expect_none(Duration::from_millis(300)).await;

    // And the tasks (kind 11), answered from the account's applied trading view.
    dma.send(&query(ACCOUNT_A, 36, QueryKind::Tasks)).await.unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::Query(_))).await;
    assert_eq!(up.session_id, sid);
    assert!(
        matches!(
            up.body,
            UpBody::Query(Query {
                request_id: 36,
                kind: QueryKind::Tasks,
                ..
            })
        ),
        "{up:?}"
    );
    position.expect_none(Duration::from_millis(300)).await;

    // The account check of the session stays: another account's positions are refused and
    // position is not asked.
    dma.send(&query(ACCOUNT_B, 31, QueryKind::Positions)).await.unwrap();
    match recv_msg(&mut dma).await {
        Downstream::Reject(r) => assert_eq!(
            (r.code, r.client_ref),
            (RejectCode::SessionAccountMismatch.as_u16(), 31)
        ),
        other => panic!("{other:?}"),
    }
    position.expect_none(Duration::from_millis(300)).await;

    // Position not answering: the client gets status 6003 after the timeout; account queries
    // still work meanwhile.
    position.set_mode(Mode::Mute);
    dma.send(&query(ACCOUNT_A, 32, QueryKind::AccountPnl)).await.unwrap();
    dma.send(&query(ACCOUNT_A, 33, QueryKind::Orders)).await.unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::Query(_))).await;
    assert!(matches!(up.body, UpBody::Query(Query { request_id: 33, .. })), "{up:?}");
    let answer = recv_answer(&mut dma).await;
    assert_eq!(
        (answer.request_id, answer.is_last, answer.status, answer.body),
        (32, true, RejectCode::DownstreamUnavailable.as_u16(), QueryBody::Empty)
    );
    let m = &env.dispatch.ctx.metrics;
    let counts = (
        m.position_queries.load(Ordering::Relaxed),
        m.position_query_answered.load(Ordering::Relaxed),
        m.position_query_failed.load(Ordering::Relaxed),
    );
    assert_eq!(counts, (9, 8, 1));
    let (code, body) = http_req(env.dispatch.http_addr.unwrap(), "GET", "/metrics").await;
    assert_eq!(code, 200);
    assert!(
        body.contains("kunlun_dispatch_position_link_up 1")
            && body.contains("kunlun_dispatch_position_query_failed_total 1"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn position_down_or_disabled_is_a_status_and_account_queries_are_unaffected() {
    // Nothing listens at the position address: answered at once with 6003.
    let unused = format!("127.0.0.1:{}", free_port());
    let mut env = setup_with(|c| {
        c.position_link.enabled = true;
        c.position_link.addr = unused;
    })
    .await;
    env.wait_ready().await;
    assert!(
        env.dispatch.ctx.readiness().ready,
        "readiness does not depend on position"
    );
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let began = std::time::Instant::now();
    dma.send(&query(ACCOUNT_A, 40, QueryKind::Positions)).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    assert_eq!(
        (answer.request_id, answer.is_last, answer.status, answer.body),
        (40, true, RejectCode::DownstreamUnavailable.as_u16(), QueryBody::Empty)
    );
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
    dma.send(&query(ACCOUNT_A, 41, QueryKind::Order(7))).await.unwrap();
    let up = env.account.expect(|u| matches!(u.body, UpBody::Query(_))).await;
    assert!(
        matches!(
            up.body,
            UpBody::Query(Query {
                request_id: 41,
                kind: QueryKind::Order(7),
                ..
            })
        ),
        "{up:?}"
    );
    let (_, body) = http_req(env.dispatch.http_addr.unwrap(), "GET", "/ready").await;
    assert!(
        body.contains("\"position_link_enabled\":true") && body.contains("\"position_link_up\":false"),
        "{body}"
    );

    // Disabled (the default): answered with 4004 and nothing is connected.
    let mut env = setup().await;
    env.wait_ready().await;
    assert!(env.dispatch.ctx.position.is_none());
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    dma.send(&query(ACCOUNT_A, 42, QueryKind::OrderPnls(0))).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    assert_eq!(
        (answer.request_id, answer.status, answer.body),
        (42, RejectCode::UnsupportedMessage.as_u16(), QueryBody::Empty)
    );
    env.account
        .expect_none(|u| matches!(u.body, UpBody::Query(_)), Duration::from_millis(300))
        .await;
    dma.send(&query(ACCOUNT_A, 43, QueryKind::Orders)).await.unwrap();
    env.account
        .expect(|u| matches!(u.body, UpBody::Query(Query { request_id: 43, .. })))
        .await;
}

// ---------------------------------------------------------------------------
// Target changes (TargetSet, K15).
// ---------------------------------------------------------------------------

impl Env {
    async fn wait_position_up(&self) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !self.dispatch.ctx.readiness().position_link_up {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the position link never came up"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// `(target_requests, target_answered, target_failed)`.
    fn target_counts(&self) -> (u64, u64, u64) {
        let m = &self.dispatch.ctx.metrics;
        (
            m.target_requests.load(Ordering::Relaxed),
            m.target_answered.load(Ordering::Relaxed),
            m.target_failed.load(Ordering::Relaxed),
        )
    }
}

/// Dispatch with its position link to `position` (500 ms timeout), once the link is up.
async fn setup_with_position(position: &FakePosition, tweak: impl FnOnce(&mut DispatchConfig)) -> Env {
    let addr = position.addr.clone();
    let env = setup_with(|c| {
        c.position_link.enabled = true;
        c.position_link.addr = addr;
        c.position_link.request_timeout_ms = 500;
        tweak(c);
    })
    .await;
    env.wait_position_up().await;
    env
}

fn target(account: &str, request_id: u32, base_rev: u32) -> Upstream {
    Upstream::TargetSet(target_set(account, request_id, base_rev))
}

/// `(code, ref_msg_type, client_ref)` of the next message, which must be a `Reject`.
async fn recv_reject(c: &mut Client) -> (u16, u8, u32) {
    match recv_msg(c).await {
        Downstream::Reject(r) => (r.code, r.ref_msg_type, r.client_ref),
        other => panic!("expected a reject: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn target_changes_go_to_position_and_its_answer_reaches_the_client() {
    let mut position = FakePosition::start();
    let mut env = setup_with_position(&position, |_| {}).await;
    env.wait_ready().await;
    let (mut dma, sid) = login_dma(env.dispatch.dma_addr.unwrap()).await;

    // A set goes to position with the session; the one-part answer reaches the client as it is.
    let set = target_set(ACCOUNT_A, 50, 0);
    dma.send(&Upstream::TargetSet(set.clone())).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    let asked = position.expect_target().await;
    assert_eq!((asked.session_id, &asked.set), (sid, &set));
    assert_eq!((answer.request_id, answer.is_last, answer.status), (50, true, 0));
    assert_eq!(answer.body, QueryBody::Targets(vec![target_row(&asked)]));

    // A clear with a note reaches position unchanged; a conflict comes back with the current row.
    let clear = TargetSet {
        request_id: 51,
        action: TargetAction::Clear,
        side: None,
        amount_minor: 0,
        base_rev: 1,
        note: "分三天建仓".into(),
        ..set.clone()
    };
    dma.send(&Upstream::TargetSet(clear.clone())).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    let asked = position.expect_target().await;
    assert_eq!(asked.set, clear);
    assert_eq!(
        (answer.request_id, answer.is_last, answer.status),
        (51, true, RejectCode::TargetConflict.as_u16())
    );
    assert_eq!(answer.body, QueryBody::Targets(vec![target_row(&asked)]));

    // Another account's change: Reject 2206 echoing the request_id; position is not asked.
    dma.send(&target(ACCOUNT_B, 52, 0)).await.unwrap();
    assert_eq!(
        recv_reject(&mut dma).await,
        (
            RejectCode::SessionAccountMismatch.as_u16(),
            MsgType::TargetSet.as_u8(),
            52
        )
    );

    // A change failing its field checks (request_id 0): Reject 4005 with client_ref 0.
    let mut bad = Vec::new();
    bad.extend_from_slice(&fa(ACCOUNT_A).to_wire());
    bad.extend_from_slice(&0u32.to_be_bytes());
    bad.extend_from_slice(&[2, 6]);
    bad.extend_from_slice(b"600519");
    bad.extend_from_slice(&[1, 1]);
    bad.extend_from_slice(&300_000_000u64.to_be_bytes());
    bad.extend_from_slice(&0u32.to_be_bytes());
    bad.push(0);
    dma.get_mut()
        .write_all(&kunlun_common::wire::client::encode_frame(MsgType::TargetSet.as_u8(), &bad).unwrap())
        .await
        .unwrap();
    assert_eq!(
        recv_reject(&mut dma).await,
        (RejectCode::InvalidField.as_u16(), MsgType::TargetSet.as_u8(), 0)
    );
    position.expect_none(Duration::from_millis(300)).await;

    // Target changes never go to account.
    env.account
        .expect_none(
            |u| {
                matches!(
                    u.body,
                    UpBody::NewOrder(_) | UpBody::Cancel(_) | UpBody::Replace(_) | UpBody::Query(_)
                )
            },
            Duration::from_millis(300),
        )
        .await;

    // Position answering another request, answering with two parts, refusing the request with
    // STATUS_ERR, or not answering in time: status 6003 with the request_id.
    for (mode, request_id) in [
        (Mode::WrongRequest, 53),
        (Mode::TwoParts, 54),
        (Mode::Refuse, 55),
        (Mode::Mute, 56),
    ] {
        position.set_mode(mode);
        dma.send(&target(ACCOUNT_A, request_id, 0)).await.unwrap();
        let answer = recv_answer(&mut dma).await;
        assert_eq!(
            (answer.request_id, answer.is_last, answer.status, answer.body),
            (
                request_id,
                true,
                RejectCode::DownstreamUnavailable.as_u16(),
                QueryBody::Empty
            ),
            "{mode:?}"
        );
        assert_eq!(position.expect_target().await.set.request_id, request_id);
    }

    assert_eq!(env.target_counts(), (6, 2, 4));
    assert_eq!(env.dispatch.ctx.metrics.account_mismatch.load(Ordering::Relaxed), 1);
    let (code, body) = http_req(env.dispatch.http_addr.unwrap(), "GET", "/metrics").await;
    assert_eq!(code, 200);
    assert!(
        body.contains("kunlun_dispatch_target_requests_total 6")
            && body.contains("kunlun_dispatch_target_answered_total 2")
            && body.contains("kunlun_dispatch_target_failed_total 4"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn target_changes_share_the_order_rate_limit() {
    let mut position = FakePosition::start();
    // One message per second per account: a bucket of one token.
    let mut env = setup_with_position(&position, |c| c.rate_limit.default_per_sec = 1).await;
    env.wait_ready().await;
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let (mut web, _) = login_relay(env.dispatch.relay_addr, ACCOUNT_B, "127.0.0.1:50003".parse().unwrap()).await;

    // A new order takes the token: the change right behind it gets Reject 6001 echoing its
    // request_id, and position is not asked.
    dma.send(&new_order(ACCOUNT_A, 1)).await.unwrap();
    dma.send(&target(ACCOUNT_A, 60, 0)).await.unwrap();
    assert_eq!(
        recv_reject(&mut dma).await,
        (RejectCode::RateLimited.as_u16(), MsgType::TargetSet.as_u8(), 60)
    );
    env.account
        .expect(|u| matches!(&u.body, UpBody::NewOrder(o) if o.client_ref == 1))
        .await;
    position.expect_none(Duration::from_millis(300)).await;

    // A change takes the token: the next change and the next order both get Reject 6001.
    web.send(&target(ACCOUNT_B, 61, 0)).await.unwrap();
    web.send(&target(ACCOUNT_B, 62, 0)).await.unwrap();
    web.send(&new_order(ACCOUNT_B, 3)).await.unwrap();
    let mut got = Vec::new();
    for _ in 0..3 {
        got.push(match recv_msg(&mut web).await {
            Downstream::QueryResponse(q) => ("answer", 0, q.status, q.request_id),
            Downstream::Reject(r) => ("reject", r.ref_msg_type, r.code, r.client_ref),
            other => panic!("{other:?}"),
        });
    }
    got.sort();
    let limited = RejectCode::RateLimited.as_u16();
    assert_eq!(
        got,
        [
            ("answer", 0, 0, 61),
            ("reject", MsgType::NewOrder.as_u8(), limited, 3),
            ("reject", MsgType::TargetSet.as_u8(), limited, 62)
        ]
    );
    assert_eq!(position.expect_target().await.set.request_id, 61);
    position.expect_none(Duration::from_millis(300)).await;
    env.account
        .expect_none(
            |u| matches!(&u.body, UpBody::NewOrder(o) if o.client_ref == 3),
            Duration::from_millis(300),
        )
        .await;

    assert_eq!(env.target_counts(), (1, 1, 0));
    assert_eq!(env.dispatch.ctx.metrics.rate_limited.load(Ordering::Relaxed), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn target_changes_depend_on_position_only() {
    // Position link disabled (the default): status 4004 with the request_id; account is not asked.
    let mut env = setup().await;
    env.wait_ready().await;
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    dma.send(&target(ACCOUNT_A, 70, 0)).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    assert_eq!(
        (answer.request_id, answer.is_last, answer.status, answer.body),
        (70, true, RejectCode::UnsupportedMessage.as_u16(), QueryBody::Empty)
    );
    env.account
        .expect_none(
            |u| matches!(u.body, UpBody::NewOrder(_) | UpBody::Query(_)),
            Duration::from_millis(300),
        )
        .await;
    assert_eq!(env.target_counts(), (1, 0, 1));

    // Nothing listens at the position address: status 6003 at once.
    let unused = format!("127.0.0.1:{}", free_port());
    let env = setup_with(|c| {
        c.position_link.enabled = true;
        c.position_link.addr = unused;
    })
    .await;
    env.wait_ready().await;
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    let began = std::time::Instant::now();
    dma.send(&target(ACCOUNT_A, 71, 0)).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    assert_eq!(
        (answer.request_id, answer.is_last, answer.status, answer.body),
        (71, true, RejectCode::DownstreamUnavailable.as_u16(), QueryBody::Empty)
    );
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
    assert_eq!(env.target_counts(), (1, 0, 1));

    // Account unavailable: orders are rejected while target changes still reach position.
    let mut position = FakePosition::start();
    let no_account = format!("127.0.0.1:{}", free_port());
    let env = setup_with_position(&position, |c| c.account_link.addr = no_account).await;
    assert!(!env.dispatch.ctx.readiness().ready);
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;
    dma.send(&new_order(ACCOUNT_A, 9)).await.unwrap();
    assert_eq!(
        recv_reject(&mut dma).await,
        (RejectCode::DownstreamUnavailable.as_u16(), MsgType::NewOrder.as_u8(), 9)
    );
    dma.send(&target(ACCOUNT_A, 72, 0)).await.unwrap();
    let answer = recv_answer(&mut dma).await;
    assert_eq!((answer.request_id, answer.is_last, answer.status), (72, true, 0));
    assert_eq!(position.expect_target().await.set.request_id, 72);
    assert_eq!(env.target_counts(), (1, 1, 0));
}

// ---------------------------------------------------------------------------
// Mock kunlun-system (K25 announcements).
// ---------------------------------------------------------------------------

struct FakeSystem {
    addr: String,
    push: Arc<Mutex<Option<Arc<SessionPushHandle>>>>,
    subscribed: mpsc::UnboundedReceiver<()>,
    acks: mpsc::UnboundedReceiver<kunlun_common::announce::AnnounceAck>,
}

impl FakeSystem {
    fn start() -> Self {
        let addr = format!("127.0.0.1:{}", free_port());
        let (tx, mut inbound_rx) = mpsc::channel::<InboundPayload>(1024);
        tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "system  "));
        let push: Arc<Mutex<Option<Arc<SessionPushHandle>>>> = Arc::new(Mutex::new(None));
        let (sub_tx, subscribed) = mpsc::unbounded_channel();
        let (ack_tx, acks) = mpsc::unbounded_channel();
        let p = push.clone();
        tokio::spawn(async move {
            while let Some(inbound) = inbound_rx.recv().await {
                match inbound.payload.first() {
                    Some(0x03) => {
                        let v: serde_json::Value = serde_json::from_slice(&inbound.payload[1..]).unwrap();
                        let reply = if v["action"] == "subscribe_announcements" {
                            *p.lock() = Some(inbound.push_handle.clone());
                            serde_json::json!({ "ok": true, "boot": "b1", "set_rev": 1 })
                        } else {
                            serde_json::json!({ "ok": false, "error": "no directory here" })
                        };
                        let _ = inbound
                            .committer
                            .commit_with_reply(inbound.seq, STATUS_OK, reply.to_string().as_bytes())
                            .await;
                        if v["action"] == "subscribe_announcements" {
                            let _ = sub_tx.send(());
                        }
                    }
                    Some(0x09) => {
                        let _ = ack_tx.send(kunlun_common::announce::AnnounceAck::from_json(&inbound.payload).unwrap());
                        let _ = inbound.committer.commit(inbound.seq).await;
                    }
                    _ => {
                        let _ = inbound.committer.commit(inbound.seq).await;
                    }
                }
            }
        });
        Self {
            addr,
            push,
            subscribed,
            acks,
        }
    }

    async fn wait_subscribed(&mut self) {
        tokio::time::timeout(WAIT, self.subscribed.recv())
            .await
            .expect("dispatch subscribes to announcements")
            .unwrap();
    }

    async fn push(&self, push: kunlun_common::announce::AnnouncePush<serde_json::Value>) {
        let handle = self.push.lock().clone().expect("no subscription yet");
        handle.push(&push.payload().unwrap()).await.unwrap();
    }

    async fn ack(&mut self) -> kunlun_common::announce::AnnounceAck {
        tokio::time::timeout(WAIT, self.acks.recv())
            .await
            .expect("an acknowledgment")
            .unwrap()
    }
}

fn announcement(id: u64, rev: u32, state: &str) -> serde_json::Value {
    let start = now_ms() as i64 - 1_000;
    serde_json::json!({ "v": 1, "id": id, "rev": rev, "occ": null, "state": state, "flash": false, "code": 1001, "slug": "maintenance_upgrade",
        "cat": "maintenance", "sev": "warning", "start_ms": start, "end_ms": start + 3_600_000, "params": { "minutes": "60" },
        "texts": { "zh-CN": "系统维护升级中，预计 60 分钟后恢复。", "en": "System maintenance and upgrade in progress; expected back in about 60 minutes." } })
}

fn announce_set(
    set_rev: u64,
    items: Vec<serde_json::Value>,
) -> kunlun_common::announce::AnnouncePush<serde_json::Value> {
    kunlun_common::announce::AnnouncePush::Set {
        boot: "b1".into(),
        set_rev,
        now_ms: now_ms() as i64,
        items,
    }
}

/// The next message must be an announcement: its (id, rev, state, flash).
async fn recv_announcement(c: &mut Client) -> (u64, u64, String, bool) {
    match recv_msg(c).await {
        Downstream::Notification(n) if n.kind == 8 => {
            assert_eq!(n.market, None);
            let v: serde_json::Value = serde_json::from_str(&n.text).unwrap();
            assert_eq!(
                n.ts_ms as i64,
                v["start_ms"].as_i64().unwrap_or(n.ts_ms as i64),
                "ts_ms is the start"
            );
            (
                v["id"].as_u64().unwrap(),
                v["rev"].as_u64().unwrap(),
                v["state"].as_str().unwrap().to_string(),
                v["flash"].as_bool().unwrap(),
            )
        }
        other => panic!("expected an announcement, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn announcements_reach_every_session_and_every_later_login_while_they_last() {
    use kunlun_common::announce::{AnnounceAck, AnnouncePush};
    let mut sys = FakeSystem::start();
    let tmp = tempfile::tempdir().unwrap();
    let addr = sys.addr.clone();
    let last = tmp.path().join("directory-auth.json");
    let env = setup_with(move |c| {
        c.directory.enabled = true;
        c.directory.system_addr = addr;
        c.directory.last_applied = last;
        c.directory.retry_interval_ms = 100;
        c.announcements.enabled = true;
    })
    .await;
    env.wait_ready().await;
    sys.wait_subscribed().await;
    let relay = env.dispatch.relay_addr;
    let (mut a, _) = login_relay(relay, ACCOUNT_A, "127.0.0.1:50000".parse().unwrap()).await;
    let (mut b, _) = login_relay(relay, ACCOUNT_B, "127.0.0.1:50001".parse().unwrap()).await;
    let (mut dma, _) = login_dma(env.dispatch.dma_addr.unwrap()).await;

    // A set with one announcement: every session, DMA included; the acknowledgment counts them.
    sys.push(announce_set(1, vec![announcement(17, 1, "active")])).await;
    for c in [&mut a, &mut b, &mut dma] {
        assert_eq!(recv_announcement(c).await, (17, 1, "active".into(), false));
    }
    assert_eq!(
        sys.ack().await,
        AnnounceAck::Set {
            boot: "b1".into(),
            set_rev: 1,
            service: "kunlun-dispatch".into(),
            sessions: 3,
            new_items: 1,
            ended_items: 0
        }
    );
    // A later login gets it right after its login response.
    let (mut late, _) = login_relay(relay, ACCOUNT_B, "127.0.0.1:50002".parse().unwrap()).await;
    assert_eq!(recv_announcement(&mut late).await, (17, 1, "active".into(), false));
    let ready = http_req(env.dispatch.http_addr.unwrap(), "GET", "/ready").await.1;
    assert!(
        ready.contains("\"subscribed\":true") && ready.contains("\"held\":1"),
        "{ready}"
    );

    // Ended early: every session gets the end, and so does a later login (the tombstone).
    sys.push(announce_set(2, vec![announcement(17, 2, "ended")])).await;
    for c in [&mut a, &mut b, &mut dma, &mut late] {
        assert_eq!(recv_announcement(c).await, (17, 2, "ended".into(), false));
    }
    assert!(matches!(
        sys.ack().await,
        AnnounceAck::Set {
            set_rev: 2,
            sessions: 4,
            new_items: 0,
            ended_items: 1,
            ..
        }
    ));
    let (mut after_end, _) = login_relay(relay, ACCOUNT_A, "127.0.0.1:50003".parse().unwrap()).await;
    assert_eq!(recv_announcement(&mut after_end).await, (17, 2, "ended".into(), false));

    // An instant one: the sessions online only.
    let mut flash = announcement(30, 1, "active");
    flash["flash"] = serde_json::json!(true);
    flash["end_ms"] = serde_json::Value::Null;
    sys.push(AnnouncePush::Flash {
        boot: "b1".into(),
        flash_seq: 1,
        now_ms: now_ms() as i64,
        item: flash,
    })
    .await;
    for c in [&mut a, &mut b, &mut dma, &mut late, &mut after_end] {
        assert_eq!(recv_announcement(c).await, (30, 1, "active".into(), true));
    }
    assert_eq!(
        sys.ack().await,
        AnnounceAck::Flash {
            boot: "b1".into(),
            flash_seq: 1,
            service: "kunlun-dispatch".into(),
            sessions: 5
        }
    );
    let (mut after_flash, _) = login_relay(relay, ACCOUNT_B, "127.0.0.1:50004".parse().unwrap()).await;
    assert_eq!(
        recv_announcement(&mut after_flash).await,
        (17, 2, "ended".into(), false),
        "the tombstone, not the instant one"
    );
    recv_none(&mut after_flash, Duration::from_millis(300)).await;

    // An older set changes nothing; one without the item sends nothing (its window is over).
    sys.push(announce_set(1, vec![announcement(18, 1, "active")])).await;
    assert!(matches!(
        sys.ack().await,
        AnnounceAck::Set {
            set_rev: 1,
            sessions: 0,
            new_items: 0,
            ..
        }
    ));
    sys.push(announce_set(3, vec![])).await;
    assert!(matches!(
        sys.ack().await,
        AnnounceAck::Set {
            set_rev: 3,
            sessions: 0,
            ..
        }
    ));
    recv_none(&mut a, Duration::from_millis(300)).await;
    let (mut empty, _) = login_relay(relay, ACCOUNT_A, "127.0.0.1:50005".parse().unwrap()).await;
    recv_none(&mut empty, Duration::from_millis(300)).await;
    let metrics = http_req(env.dispatch.http_addr.unwrap(), "GET", "/metrics").await.1;
    assert!(
        metrics.contains("kunlun_dispatch_announce_frames_total{kind=\"replay\"} 3"),
        "{metrics}"
    );
    assert!(metrics.contains("kunlun_dispatch_announce_subscribed 1"));
}
