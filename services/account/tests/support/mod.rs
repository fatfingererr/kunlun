//! Shared integration-test support: mock system, order, dispatch, and quote endpoints and account
//! process startup.
#![allow(dead_code)]

use std::collections::HashSet;
use std::net::TcpListener as StdListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::DirectoryPush;
use kunlun_common::engine::{EngineOutput, ExecReport, ExecType};
use kunlun_common::fix_protocol::dialect::{self, Header};
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::quote::sub::{
    ControlFailure, MarketEvent, QuoteControl, QuoteControlAck, QuoteEventBatch, QuoteRefusal, FEATURE_CALENDAR,
};
use kunlun_common::redundant_channel::{
    run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig, ServerPushHandler,
};
use kunlun_common::redundant_envelope_tcp::{read_envelope, EnvelopeFrame};
use kunlun_common::redundant_tcp_server::{
    start_redundant_tcp_server, InboundPayload, RedundantTcpServer, SessionPushHandle,
};
use kunlun_common::system_redundant_client::{
    KIND_PREFIX_DIRECTORY_ACK, KIND_PREFIX_QUERY, KIND_PREFIX_READY, KIND_PREFIX_STOP_SENDING, KIND_PREFIX_SUBSCRIBE,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{
    encode_cumulative_ack, encode_handshake_ack, encode_heartbeat, encode_reject, read_any_frame, role_label, AnyFrame,
    ChannelId, FrameKind, HANDSHAKE_STATUS_OK, SHARD_ID_NONE, STATUS_OK,
};
use kunlun_common::ver11_protocol;
use kunlun_common::wire::client::{Cancel, NewOrder, Query, QueryKind, Replace};
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::link::{DownBody, Hello, LinkDown, LinkUp, UpBody, LINK_PROTOCOL_VERSION};
use kunlun_common::wire::order::OrderRequest;

pub const WAIT: Duration = Duration::from_secs(15);

/// Find a currently available local port.
pub fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn fa(n: u32) -> FullAccount {
    FullAccount::from_fund_number("A001", n).unwrap()
}

// ============================================================
// system
// ============================================================

/// Mock system: allocate inclusive order ID ranges, accept subscriptions, push trading halts,
/// receive ready signals, push `trading` views to the directory subscription and record their
/// acknowledgments, and answer `risk_baseline` with the answer set last (a refusal, as an
/// earlier kunlun-system gives, until one is set).
pub struct FakeSystem {
    pub port: u16,
    push: Arc<Mutex<Option<Arc<SessionPushHandle>>>>,
    readies: Mutex<mpsc::UnboundedReceiver<Value>>,
    pub ranges_granted: Arc<AtomicU64>,
    directory: Arc<Mutex<Option<Arc<SessionPushHandle>>>>,
    directory_acks: Arc<Mutex<Vec<Value>>>,
    baseline: Arc<Mutex<Value>>,
    baseline_requests: Arc<Mutex<Vec<Value>>>,
}

impl FakeSystem {
    pub async fn start(first: u64, size: u64) -> Arc<Self> {
        let port = free_port();
        let (tx, mut rx) = mpsc::channel(256);
        tokio::spawn(start_redundant_tcp_server(
            format!("127.0.0.1:{port}"),
            tx,
            1,
            5,
            "system  ",
        ));
        let push: Arc<Mutex<Option<Arc<SessionPushHandle>>>> = Arc::new(Mutex::new(None));
        let (ready_tx, ready_rx) = mpsc::unbounded_channel();
        let granted = Arc::new(AtomicU64::new(0));
        let push2 = push.clone();
        let granted2 = granted.clone();
        let directory: Arc<Mutex<Option<Arc<SessionPushHandle>>>> = Arc::new(Mutex::new(None));
        let directory_acks: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let baseline = Arc::new(Mutex::new(
            serde_json::json!({ "ok": false, "error": "unknown action risk_baseline" }),
        ));
        let baseline_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let (directory2, acks2, baseline2, requests2) = (
            directory.clone(),
            directory_acks.clone(),
            baseline.clone(),
            baseline_requests.clone(),
        );
        tokio::spawn(async move {
            let next = AtomicU64::new(first);
            while let Some(inb) = rx.recv().await {
                let kind = inb.payload.first().copied().unwrap_or(0);
                let body: Value = serde_json::from_slice(inb.payload.get(1..).unwrap_or(&[])).unwrap_or(Value::Null);
                match kind {
                    KIND_PREFIX_QUERY if body["action"] == "allocate_range" => {
                        let start = next.fetch_add(size, Ordering::SeqCst);
                        granted2.fetch_add(1, Ordering::SeqCst);
                        let reply = serde_json::json!({ "ok": true, "kind": "order_id", "start": start, "end": start + size - 1 });
                        let _ = inb
                            .committer
                            .commit_with_reply(inb.seq, STATUS_OK, reply.to_string().as_bytes())
                            .await;
                    }
                    KIND_PREFIX_QUERY if body["action"] == "risk_baseline" => {
                        requests2.lock().push(body.clone());
                        let reply = baseline2.lock().clone();
                        let _ = inb
                            .committer
                            .commit_with_reply(inb.seq, STATUS_OK, reply.to_string().as_bytes())
                            .await;
                    }
                    KIND_PREFIX_SUBSCRIBE if body["action"] == "subscribe_directory" => {
                        *directory2.lock() = Some(inb.push_handle.clone());
                        let _ = inb
                            .committer
                            .commit_with_reply(inb.seq, STATUS_OK, br#"{"ok":true}"#)
                            .await;
                    }
                    KIND_PREFIX_DIRECTORY_ACK => {
                        acks2.lock().push(body);
                        let _ = inb.committer.commit(inb.seq).await;
                    }
                    KIND_PREFIX_SUBSCRIBE => {
                        *push2.lock() = Some(inb.push_handle.clone());
                        let _ = inb
                            .committer
                            .commit_with_reply(inb.seq, STATUS_OK, br#"{"ok":true}"#)
                            .await;
                    }
                    KIND_PREFIX_READY => {
                        let _ = ready_tx.send(body);
                        let _ = inb.committer.commit(inb.seq).await;
                    }
                    _ => {
                        let _ = inb.committer.commit(inb.seq).await;
                    }
                }
            }
        });
        Arc::new(Self {
            port,
            push,
            readies: Mutex::new(ready_rx),
            ranges_granted: granted,
            directory,
            directory_acks,
            baseline,
            baseline_requests,
        })
    }

    /// Answer every later `risk_baseline` request with `reply`.
    pub fn set_baseline(&self, reply: Value) {
        *self.baseline.lock() = reply;
    }

    /// The `risk_baseline` requests received so far.
    pub fn baseline_requests(&self) -> Vec<Value> {
        self.baseline_requests.lock().clone()
    }

    /// Wait until at least `n` `risk_baseline` requests arrived.
    pub async fn wait_baseline_requests(&self, n: usize) -> Vec<Value> {
        let deadline = Instant::now() + WAIT;
        loop {
            let got = self.baseline_requests();
            if got.len() >= n {
                return got;
            }
            assert!(
                Instant::now() < deadline,
                "account sent {} of {n} risk_baseline requests",
                got.len()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Push `view` to the directory subscription (waiting for it) and wait for its
    /// acknowledgment; return the acknowledgment.
    pub async fn push_directory(&self, view: &DirectoryPush) -> Value {
        let deadline = Instant::now() + WAIT;
        let handle = loop {
            if let Some(h) = self.directory.lock().clone() {
                break h;
            }
            assert!(Instant::now() < deadline, "account did not subscribe to the directory");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        handle.push(&view.encode().unwrap()).await.unwrap();
        let generation = view.manifest.generation;
        loop {
            if let Some(ack) = self
                .directory_acks
                .lock()
                .iter()
                .find(|a| a["generation"] == generation)
                .cloned()
            {
                return ack;
            }
            assert!(
                Instant::now() < deadline,
                "account did not acknowledge generation {generation}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn wait_subscribed(&self) {
        let deadline = Instant::now() + WAIT;
        while self.push.lock().is_none() {
            assert!(
                Instant::now() < deadline,
                "account did not subscribe to the control channel"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn push(&self, json: Value) {
        self.wait_subscribed().await;
        let h = self.push.lock().clone().unwrap();
        let mut payload = vec![KIND_PREFIX_STOP_SENDING];
        payload.extend_from_slice(json.to_string().as_bytes());
        h.push(&payload).await.unwrap();
    }

    pub async fn next_ready(&self) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Ok(v) = self.readies.lock().try_recv() {
                return v;
            }
            assert!(Instant::now() < deadline, "timed out waiting for ready");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

// ============================================================
// order
// ============================================================

/// Mock order: envelope server that receives K5 orders and rejects new orders for a designated
/// instrument. While paused it listens on nothing and drops its connections, so account sees
/// the order link down; resumed, it listens on the same port again.
pub struct FakeOrder {
    pub port: u16,
    received: Mutex<mpsc::UnboundedReceiver<OrderRequest>>,
    reject_symbols: Arc<Mutex<HashSet<String>>>,
    paused: watch::Sender<bool>,
    conn: OrderConnShared,
    accept: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// What every connection of a [`FakeOrder`] shares.
#[derive(Clone)]
struct OrderConnShared {
    tx: mpsc::UnboundedSender<OrderRequest>,
    reject_symbols: Arc<Mutex<HashSet<String>>>,
    seen: Arc<Mutex<HashSet<(ChannelId, u64)>>>,
    paused: watch::Receiver<bool>,
}

/// Listener on `127.0.0.1:port`, able to reuse the port of a listener the same fake closed.
fn order_listener(port: u16) -> TcpListener {
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.set_reuseaddr(true).unwrap();
    sock.bind(std::net::SocketAddr::from(([127, 0, 0, 1], port))).unwrap();
    sock.listen(64).unwrap()
}

fn spawn_accept(listener: TcpListener, shared: OrderConnShared) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let shared = shared.clone();
            tokio::spawn(async move {
                let _ = order_conn(stream, shared).await;
            });
        }
    })
}

impl FakeOrder {
    pub async fn start() -> Arc<Self> {
        let listener = order_listener(0);
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::unbounded_channel();
        let reject_symbols: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        let (paused, paused_rx) = watch::channel(false);
        let conn = OrderConnShared {
            tx,
            reject_symbols: reject_symbols.clone(),
            seen: Arc::new(Mutex::new(HashSet::new())),
            paused: paused_rx,
        };
        let accept = spawn_accept(listener, conn.clone());
        Arc::new(Self {
            port,
            received: Mutex::new(rx),
            reject_symbols,
            paused,
            conn,
            accept: Mutex::new(Some(accept)),
        })
    }

    pub fn reject_symbol(&self, symbol: &str) {
        self.reject_symbols.lock().insert(symbol.to_string());
    }

    /// Stop listening and drop every connection until [`FakeOrder::resume`].
    pub fn pause(&self) {
        let _ = self.paused.send(true);
        if let Some(task) = self.accept.lock().take() {
            task.abort();
        }
    }

    /// Listen on the same port and serve again.
    pub fn resume(&self) {
        let _ = self.paused.send(false);
        let mut accept = self.accept.lock();
        if accept.is_none() {
            *accept = Some(spawn_accept(order_listener(self.port), self.conn.clone()));
        }
    }

    pub async fn next(&self) -> OrderRequest {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Ok(r) = self.received.lock().try_recv() {
                return r;
            }
            assert!(Instant::now() < deadline, "order did not receive a request");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub fn try_next(&self) -> Option<OrderRequest> {
        self.received.lock().try_recv().ok()
    }
}

async fn write_env(w: &mut tokio::net::tcp::OwnedWriteHalf, ef: EnvelopeFrame) -> anyhow::Result<()> {
    w.write_all(&ef.encode()?).await?;
    w.flush().await?;
    Ok(())
}

/// Wait until `paused` reads `true`.
async fn until_paused(paused: &mut watch::Receiver<bool>) {
    while !*paused.borrow_and_update() {
        if paused.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn order_conn(stream: TcpStream, shared: OrderConnShared) -> anyhow::Result<()> {
    let OrderConnShared {
        tx,
        reject_symbols,
        seen,
        mut paused,
    } = shared;
    if *paused.borrow_and_update() {
        return Ok(());
    }
    let (mut r, mut w) = stream.into_split();
    let hs = read_envelope(&mut r).await?.ok_or_else(|| anyhow::anyhow!("closed"))?;
    let mut inner = &hs.payload[..];
    let Some(AnyFrame::Handshake(h)) = read_any_frame(&mut inner).await? else {
        anyhow::bail!("not a handshake");
    };
    let cid = h.channel_id;
    let ack = encode_handshake_ack(cid, 0, role_label("order   "), HANDSHAKE_STATUS_OK, &[])?;
    write_env(
        &mut w,
        EnvelopeFrame {
            kind: FrameKind::HandshakeAck,
            channel_id: Some(cid),
            seq: 0,
            payload: ack,
        },
    )
    .await?;
    loop {
        let env = tokio::select! {
            env = read_envelope(&mut r) => env?,
            () = until_paused(&mut paused) => return Ok(()),
        };
        let Some(env) = env else {
            break;
        };
        match env.kind {
            FrameKind::Heartbeat => {
                let mut inner = &env.payload[..];
                if let Some(AnyFrame::Heartbeat(hb)) = read_any_frame(&mut inner).await? {
                    let ack = encode_heartbeat(FrameKind::HeartbeatAck, hb.client_ts, 0)?;
                    write_env(
                        &mut w,
                        EnvelopeFrame {
                            kind: FrameKind::HeartbeatAck,
                            channel_id: None,
                            seq: 0,
                            payload: ack,
                        },
                    )
                    .await?;
                }
            }
            FrameKind::Request => {
                if !seen.lock().insert((cid, env.seq)) {
                    continue;
                }
                let req = OrderRequest::decode(&env.payload)?;
                let reject = match &req {
                    OrderRequest::New(n) => reject_symbols.lock().contains(&n.symbol),
                    _ => false,
                };
                if reject {
                    let rej = encode_reject(cid, env.seq, "K5003 unknown_symbol rejected by order")?;
                    write_env(
                        &mut w,
                        EnvelopeFrame {
                            kind: FrameKind::Reject,
                            channel_id: Some(cid),
                            seq: env.seq,
                            payload: rej,
                        },
                    )
                    .await?;
                } else {
                    let ack = encode_cumulative_ack(cid, env.seq);
                    write_env(
                        &mut w,
                        EnvelopeFrame {
                            kind: FrameKind::CumulativeAck,
                            channel_id: Some(cid),
                            seq: 0,
                            payload: ack,
                        },
                    )
                    .await?;
                }
                let _ = tx.send(req);
            }
            _ => {}
        }
    }
    Ok(())
}

// ============================================================
// quote
// ============================================================

/// Mock kunlun-quote (K30): answers every control request (`0x15`), with its trading calendar
/// when the request declares `calendar` (none while it has no calendar), records the requests,
/// and pushes numbered batches to the session of the last request. While refusing, every request
/// is answered with E2207 (subscriber not on the allowlist).
pub struct FakeQuote {
    pub port: u16,
    state: Arc<Mutex<QuoteState>>,
    server: Mutex<Option<RedundantTcpServer>>,
}

#[derive(Default)]
struct QuoteState {
    next_seq: u64,
    controls: Vec<QuoteControl>,
    push: Option<Arc<SessionPushHandle>>,
    calendar: Option<CalendarSnapshot>,
    refuse: bool,
}

impl FakeQuote {
    /// Listening on a free port, answering with `calendar`.
    pub async fn start(calendar: Option<CalendarSnapshot>) -> Self {
        Self::start_on(0, calendar, false).await
    }

    /// Listening on `port` (0: a free one), answering with `calendar`, or refusing every request.
    pub async fn start_on(port: u16, calendar: Option<CalendarSnapshot>, refuse: bool) -> Self {
        let state = Arc::new(Mutex::new(QuoteState {
            next_seq: 1,
            calendar,
            refuse,
            ..QuoteState::default()
        }));
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ")
            .await
            .unwrap();
        let st = state.clone();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let Ok(req) = QuoteControl::decode(&p.payload) else {
                    let _ = p.committer.commit(p.seq).await;
                    continue;
                };
                let ack = {
                    let mut s = st.lock();
                    s.controls.push(req.clone());
                    s.push = Some(p.push_handle.clone());
                    let mut ack = QuoteControlAck {
                        request_id: req.request_id,
                        server_epoch: 1,
                        next_push_seq: s.next_seq,
                        ..QuoteControlAck::default()
                    };
                    if s.refuse {
                        ack.error = Some(ControlFailure::new(
                            QuoteRefusal::SubscriberNotAllowed,
                            format!("subscriber \"{}\" is not allowed", req.subscriber),
                        ));
                    } else if req.has_feature(FEATURE_CALENDAR) {
                        ack.calendar = s.calendar.clone();
                    }
                    ack
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap())
                    .await;
            }
        });
        Self {
            port: server.local_addr().port(),
            state,
            server: Mutex::new(Some(server)),
        }
    }

    /// Control requests received so far.
    pub fn controls(&self) -> Vec<QuoteControl> {
        self.state.lock().controls.clone()
    }

    /// Wait until at least `n` control requests arrived.
    pub async fn wait_controls(&self, n: usize) -> Vec<QuoteControl> {
        let deadline = Instant::now() + WAIT;
        loop {
            let controls = self.controls();
            if controls.len() >= n {
                return controls;
            }
            assert!(
                Instant::now() < deadline,
                "kunlun-quote received {} of {n} control requests",
                controls.len()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Answer the next requests normally (`false`) or with E2207 (`true`), with `calendar`.
    pub fn answer_with(&self, refuse: bool, calendar: Option<CalendarSnapshot>) {
        let mut s = self.state.lock();
        s.refuse = refuse;
        s.calendar = calendar;
    }

    /// Make `calendar` the current one and push it to the session of the last request.
    pub async fn push_calendar(&self, calendar: CalendarSnapshot) {
        let (handle, batch) = {
            let mut s = self.state.lock();
            s.calendar = Some(calendar.clone());
            let batch = QuoteEventBatch {
                server_epoch: 1,
                push_seq: s.next_seq,
                events: vec![MarketEvent::calendar(calendar)],
            };
            s.next_seq += 1;
            (s.push.clone().expect("no session yet"), batch)
        };
        handle.push(&batch.encode().unwrap()).await.unwrap();
    }

    /// Stop listening and close every connection.
    pub async fn stop(&self) {
        let server = self.server.lock().take();
        if let Some(server) = server {
            server.shutdown().await;
        }
    }
}

// ============================================================
// dispatch
// ============================================================

struct PushCollector(mpsc::UnboundedSender<LinkDown>);

impl ServerPushHandler for PushCollector {
    fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
        if let Ok(d) = LinkDown::decode(&payload) {
            let _ = self.0.send(d);
        }
    }
}

/// Mock dispatch: K4 client that sends uplink messages and receives pushed downlink messages.
pub struct FakeDispatch {
    pub channel: Arc<RedundantChannel<TcpTransport>>,
    downs: Mutex<mpsc::UnboundedReceiver<LinkDown>>,
    sent: AtomicU64,
}

impl FakeDispatch {
    pub async fn connect(port: u16) -> Self {
        let cfg = RedundantConfig {
            channel_label: "account_link".into(),
            slot_count: 1,
            ack_model: AckModel::Cumulative,
            client_role: "dispatch".into(),
            shard_id: SHARD_ID_NONE,
            heartbeat_interval_ms: 200,
            reconnect_backoff_initial_us: 50_000,
            reconnect_backoff_max_us: 500_000,
            ..RedundantConfig::default()
        };
        let ch = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(format!("127.0.0.1:{port}"))),
            cfg,
            None,
            None,
        );
        let (tx, rx) = mpsc::unbounded_channel();
        ch.set_server_push_handler(Arc::new(PushCollector(tx)));
        tokio::spawn(run_reconnect_loop(ch.clone(), 0));
        let deadline = Instant::now() + WAIT;
        while !ch.any_slot_up().await {
            assert!(Instant::now() < deadline, "dispatch could not connect to account");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d = Self {
            channel: ch,
            downs: Mutex::new(rx),
            sent: AtomicU64::new(0),
        };
        d.send(LinkUp {
            session_id: 0,
            full_account: None,
            body: UpBody::Hello(Hello {
                boot_id: 7,
                protocol_version: LINK_PROTOCOL_VERSION,
            }),
        })
        .await;
        d.expect(|m| matches!(m.body, DownBody::HelloAck(_))).await;
        d
    }

    /// Connect without the handshake (for protocol-version tests).
    pub async fn connect_raw(port: u16) -> Self {
        let cfg = RedundantConfig {
            channel_label: "account_link".into(),
            slot_count: 1,
            ack_model: AckModel::Cumulative,
            client_role: "dispatch".into(),
            shard_id: SHARD_ID_NONE,
            heartbeat_interval_ms: 200,
            reconnect_backoff_initial_us: 50_000,
            reconnect_backoff_max_us: 500_000,
            ..RedundantConfig::default()
        };
        let ch = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(format!("127.0.0.1:{port}"))),
            cfg,
            None,
            None,
        );
        let (tx, rx) = mpsc::unbounded_channel();
        ch.set_server_push_handler(Arc::new(PushCollector(tx)));
        tokio::spawn(run_reconnect_loop(ch.clone(), 0));
        let deadline = Instant::now() + WAIT;
        while !ch.any_slot_up().await {
            assert!(Instant::now() < deadline, "dispatch could not connect to account");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self {
            channel: ch,
            downs: Mutex::new(rx),
            sent: AtomicU64::new(0),
        }
    }

    /// Next downlink message within `timeout`, if any.
    pub async fn recv_within(&self, timeout: Duration) -> Option<LinkDown> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(m) = self.downs.lock().try_recv() {
                return Some(m);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Send an uplink message and return its sequence number.
    pub async fn send(&self, up: LinkUp) -> u64 {
        self.channel.send(Bytes::from(up.encode().unwrap())).await.unwrap();
        self.sent.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub async fn new_order(&self, session_id: u64, order: NewOrder) -> u64 {
        let fa = order.full_account;
        self.send(LinkUp {
            session_id,
            full_account: Some(fa),
            body: UpBody::NewOrder(order),
        })
        .await
    }

    pub async fn cancel(&self, session_id: u64, fa: FullAccount, client_ref: u32, order_id: u64) -> u64 {
        self.send(LinkUp {
            session_id,
            full_account: Some(fa),
            body: UpBody::Cancel(Cancel {
                full_account: fa,
                client_ref,
                order_id,
            }),
        })
        .await
    }

    pub async fn replace(
        &self,
        session_id: u64,
        fa: FullAccount,
        client_ref: u32,
        order_id: u64,
        change: ReplaceChange,
    ) -> u64 {
        let body = UpBody::Replace(Replace {
            full_account: fa,
            client_ref,
            order_id,
            change,
        });
        self.send(LinkUp {
            session_id,
            full_account: Some(fa),
            body,
        })
        .await
    }

    pub async fn reply_forward(&self, frame: Vec<u8>, fa: FullAccount) -> u64 {
        self.send(LinkUp {
            session_id: 0,
            full_account: Some(fa),
            body: UpBody::ReplyForward(frame),
        })
        .await
    }

    pub async fn query(&self, session_id: u64, fa: FullAccount, request_id: u32, kind: QueryKind) -> u64 {
        self.send(LinkUp {
            session_id,
            full_account: Some(fa),
            body: UpBody::Query(Query {
                full_account: fa,
                request_id,
                kind,
            }),
        })
        .await
    }

    /// Wait for account's cumulative acknowledgment of `seq`.
    pub async fn wait_acked(&self, seq: u64) {
        let deadline = Instant::now() + WAIT;
        while self.channel.last_acked() < seq {
            assert!(
                Instant::now() < deadline,
                "account did not acknowledge seq={seq} (last={})",
                self.channel.last_acked()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Wait for a matching downlink message, skipping other messages.
    pub async fn expect(&self, pred: impl Fn(&LinkDown) -> bool) -> LinkDown {
        let deadline = Instant::now() + WAIT;
        loop {
            let got = self.downs.lock().try_recv();
            match got {
                Ok(m) if pred(&m) => return m,
                Ok(_) => continue,
                Err(_) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the expected downlink message"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    }
}

pub fn limit_order(fa: FullAccount, client_ref: u32, symbol: &str, qty: u64, mantissa: i64, scale: u8) -> NewOrder {
    NewOrder {
        full_account: fa,
        client_ref,
        market: None,
        symbol: symbol.to_string(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: Price::new(mantissa, scale).unwrap(),
        qty,
    }
}

/// Build a Ver=11 frame containing an FX execution report.
#[allow(clippy::too_many_arguments)]
pub fn fx_report(
    fa: FullAccount,
    order_id: u64,
    cl: &str,
    exec_type: ExecType,
    status: OrdStatus,
    qty: u64,
    cum: u64,
    leaves: u64,
    last: u64,
    msg_seq: u64,
    reply_seq: u64,
    poss_dup: bool,
) -> Vec<u8> {
    let now_us = chrono::Utc::now().timestamp_micros();
    let er = ExecReport {
        exec_id: format!("F{}{:010}", chrono::Utc::now().format("%Y%m%d"), msg_seq),
        order_id,
        full_account: fa,
        client_order_id: cl.to_string(),
        orig_client_order_id: None,
        market: Market::Fx,
        exchange: None,
        symbol: "EURUSD".into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        exec_type,
        ord_status: status,
        order_qty: qty,
        price: Some(Price::new(108_345, 5).unwrap()),
        last_qty: last,
        last_px: if last > 0 {
            Some(Price::new(108_340, 5).unwrap())
        } else {
            None
        },
        cum_qty: cum,
        leaves_qty: leaves,
        avg_px: (cum > 0).then(|| Price::new(108_340, 5).unwrap()),
        text: None,
        ord_rej_reason: None,
        transact_time_us: now_us,
    };
    let h = Header::for_market(Market::Fx, "KUNLUN-ORD", msg_seq, poss_dup, now_us);
    let fix = dialect::encode_output(&EngineOutput::Exec(er), &h);
    ver11_protocol::build_for(reply_seq, &fa, &fix)
}

// ============================================================
// Account process.
// ============================================================

/// An account process.
pub struct AccountProc {
    child: tokio::process::Child,
    pub k4_port: u16,
    pub http_port: u16,
    pub dir: PathBuf,
}

fn repo_file(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel)
}

fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Variable of the ClOrdID master key, referenced by the generated `account.toml`.
pub const CLORDID_KEY_VAR: &str = "KUNLUN_CLORDID_KEY";

/// Variable naming the file the off-hours queue reads its time from.
pub const QUEUE_CLOCK_VAR: &str = kunlun_account::queue::CLOCK_FILE_VAR;

/// File the account's off-hours queue reads its time from: an RFC 3339 instant that stands
/// still until [`QueueClock::set`].
pub struct QueueClock {
    pub path: PathBuf,
}

impl QueueClock {
    /// Clock file `queue_clock.txt` in `dir`, reading `at`.
    pub fn new(dir: &Path, at: &str) -> Self {
        let me = Self {
            path: dir.join("queue_clock.txt"),
        };
        me.set(at);
        me
    }

    /// Move the queue's time to `at` (RFC 3339). A reader that catches the file half written
    /// keeps its last reading.
    pub fn set(&self, at: &str) {
        std::fs::write(&self.path, at).unwrap();
    }
}

/// Fixed ClOrdID master key of the integration tests.
pub const TEST_CLORDID_KEY: &str = "6b756e6c756e2d6163636f756e742d666c6f772d746573742d6b65792d303031";

/// The test master key.
pub fn test_clordid_key() -> kunlun_common::clordid::ClOrdIdKey {
    kunlun_common::clordid::ClOrdIdKey::from_hex(TEST_CLORDID_KEY).unwrap()
}

/// Write `dir/test.env` with the fixed ClOrdID key, so the generated `account.toml` loads
/// without any secret in the repo.
fn write_test_env(dir: &Path) -> PathBuf {
    let text = format!("# Generated by the account integration tests\n{CLORDID_KEY_VAR}={TEST_CLORDID_KEY}\n");
    let path = dir.join("test.env");
    std::fs::write(&path, text).unwrap();
    path
}

/// Write configuration in `dir`, with fresh K4 and HTTP ports and data under `dir/data`.
pub fn write_config(dir: &Path, system_port: u16, order_port: u16) -> (PathBuf, u16, u16) {
    let k4 = free_port();
    let http = free_port();
    std::fs::copy(repo_file("configs/dev/clients.toml"), dir.join("clients.toml")).unwrap();
    std::fs::copy(repo_file("configs/dev/instruments.toml"), dir.join("instruments.toml")).unwrap();
    write_test_env(dir);
    let routes = format!(
        r#"
[order_routing]
on_no_match = "reject"
on_unknown_market = "fx"

[endpoint_defaults]
shards = 1
slots_per_shard = 2
outbox_wait_ms = 500

[[endpoint]]
name = "order_1"
kind = "default"
addr = "127.0.0.1:{order_port}"

[[route]]
id = "all"
account = "*"
order = "*"
market = "*"
endpoint = "order_1"
"#
    );
    std::fs::write(dir.join("routes.toml"), routes).unwrap();
    let cfg = format!(
        r#"
[account]
data_dir = "{data}"
http_bind = "127.0.0.1:{http}"
routes = "routes.toml"
clients = "clients.toml"
instruments = "instruments.toml"
audit = true

[account_link]
bind = "127.0.0.1:{k4}"

[order_link]
poll_interval_ms = 50
down_threshold = 2

[shards]
count = 2

[system]
addr = "127.0.0.1:{system_port}"
boot_wait_ms = 10000
request_timeout_ms = 2000
retry_interval_ms = 200
control_poll_ms = 50

[clordid]
key = "${{KUNLUN_CLORDID_KEY}}"

[logging]
level = "info"
ansi = false

[redundant_channel.defaults]
heartbeat_interval_ms = 200
reconnect_backoff_initial_us = 50000
reconnect_backoff_max_us = 500000

[redundant_channel.overrides.order_forward]
ack_model = "resend"
resend_retention_ms = 30000

[redundant_channel.overrides.system]
slot_count = 1
"#,
        data = slash(&dir.join("data"))
    );
    let path = dir.join("account.toml");
    std::fs::write(&path, cfg).unwrap();
    (path, k4, http)
}

impl AccountProc {
    /// Start and wait until ready with a connected downstream.
    pub async fn start(dir: &Path, system_port: u16, order_port: u16) -> Self {
        Self::start_with(dir, system_port, order_port, |t| t).await
    }

    /// [`AccountProc::start`] with `account.toml` rewritten by `edit`.
    pub async fn start_with(
        dir: &Path,
        system_port: u16,
        order_port: u16,
        edit: impl FnOnce(String) -> String,
    ) -> Self {
        Self::launch(dir, system_port, order_port, edit, None).await
    }

    /// [`AccountProc::start_with`] with the off-hours queue reading its time from `clock`.
    pub async fn start_with_clock(
        dir: &Path,
        system_port: u16,
        order_port: u16,
        edit: impl FnOnce(String) -> String,
        clock: &QueueClock,
    ) -> Self {
        Self::launch(dir, system_port, order_port, edit, Some(&clock.path)).await
    }

    async fn launch(
        dir: &Path,
        system_port: u16,
        order_port: u16,
        edit: impl FnOnce(String) -> String,
        clock: Option<&Path>,
    ) -> Self {
        let (cfg, mut k4_port, mut http_port) = write_config(dir, system_port, order_port);
        let text = std::fs::read_to_string(&cfg).unwrap();
        let edited = edit(text);
        std::fs::write(&cfg, &edited).unwrap();
        // A port picked free can be taken by another test before the service binds it; the start
        // is then tried again on fresh ports, with the same configuration otherwise.
        let mut attempt = 1;
        loop {
            match Self::spawn_ready(dir, &cfg, k4_port, http_port, clock).await {
                Ok(me) => return me,
                Err(log) if attempt < 3 && log.contains("Address already in use") => {
                    let (_, k4, http) = write_config(dir, system_port, order_port);
                    let text = edited
                        .replace(&format!("127.0.0.1:{k4_port}"), &format!("127.0.0.1:{k4}"))
                        .replace(&format!("127.0.0.1:{http_port}"), &format!("127.0.0.1:{http}"));
                    std::fs::write(&cfg, text).unwrap();
                    (k4_port, http_port) = (k4, http);
                    attempt += 1;
                }
                Err(log) => panic!(
                    "account was not ready
{log}"
                ),
            }
        }
    }

    /// Start the service and wait until it is ready with its order link up; the log of this
    /// start when it exits or stays not ready.
    async fn spawn_ready(
        dir: &Path,
        cfg: &Path,
        k4_port: u16,
        http_port: u16,
        clock: Option<&Path>,
    ) -> Result<Self, String> {
        let log_path = dir.join("account.log");
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .unwrap();
        let log_start = log.metadata().map(|m| m.len() as usize).unwrap_or(0);
        let log2 = log.try_clone().unwrap();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-account"));
        cmd.arg("--config")
            .arg(cfg)
            .env("KUNLUN_ENV_FILE", dir.join("test.env"));
        // The generated file is the only source of the secrets, whatever the caller's shell exports.
        for name in [CLORDID_KEY_VAR, QUEUE_CLOCK_VAR] {
            cmd.env_remove(name);
        }
        if let Some(path) = clock {
            cmd.env(QUEUE_CLOCK_VAR, path);
        }
        let child = cmd
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log2))
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut me = Self {
            child,
            k4_port,
            http_port,
            dir: dir.to_path_buf(),
        };
        let this_start = |me: &Self| me.log().get(log_start..).unwrap_or_default().to_string();
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(s) = me.try_summary().await {
                if s["ready"] == true && s["order_link_up"] == true {
                    return Ok(me);
                }
            }
            if matches!(me.child.try_wait(), Ok(Some(_))) || Instant::now() >= deadline {
                let _ = me.child.kill().await;
                let _ = me.child.wait().await;
                return Err(this_start(&me));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("account.log")).unwrap_or_default()
    }

    pub async fn kill(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }

    async fn http_get(&self, path: &str) -> Option<Value> {
        let mut s = TcpStream::connect(("127.0.0.1", self.http_port)).await.ok()?;
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf))
            .await
            .ok()?
            .ok()?;
        let text = String::from_utf8_lossy(&buf);
        let body = text.split_once("\r\n\r\n")?.1;
        serde_json::from_str(body).ok()
    }

    /// `GET` an administration path and return its JSON body.
    pub async fn get_json(&self, path: &str) -> Value {
        self.http_get(path)
            .await
            .unwrap_or_else(|| panic!("GET {path} failed\n{}", self.log()))
    }

    /// `POST` to an administration path: the status code and the JSON body (`Null` for none).
    pub async fn http_post(&self, path: &str) -> (u16, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", self.http_port)).await.unwrap();
        let req = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let text = String::from_utf8_lossy(&buf);
        let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    pub async fn try_summary(&self) -> Option<Value> {
        self.http_get("/admin/query?type=summary").await
    }

    pub async fn summary(&self) -> Value {
        self.try_summary()
            .await
            .unwrap_or_else(|| panic!("summary failed\n{}", self.log()))
    }

    pub async fn orders(&self, fa: FullAccount) -> Value {
        self.http_get(&format!("/admin/query?type=orders&account={fa}"))
            .await
            .unwrap()
    }

    pub async fn replies(&self, fa: FullAccount) -> Value {
        self.http_get(&format!("/admin/query?type=replies&account={fa}"))
            .await
            .unwrap()
    }

    /// Entries of the off-hours queue (`/admin/query?type=queue`).
    pub async fn queue(&self) -> Value {
        self.http_get("/admin/query?type=queue").await.unwrap()
    }

    /// Poll the summary until `pred` holds.
    pub async fn wait_summary(&self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(s) = self.try_summary().await {
                if pred(&s) {
                    return s;
                }
            }
            if Instant::now() >= deadline {
                panic!(
                    "timed out waiting for {what}
{}",
                    self.log()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn counter(&self, name: &str) -> u64 {
        self.summary().await["counters"][name].as_u64().unwrap_or(0)
    }

    /// Service trading day the ClOrdIDs are keyed with.
    pub async fn service_day(&self) -> u32 {
        self.summary().await["service_day"].as_u64().unwrap() as u32
    }
}

/// Start account with `account.toml` rewritten by `edit` and `test.env` replaced by `env`;
/// return its exit status and output.
pub async fn run_with_config(
    dir: &Path,
    edit: impl FnOnce(String) -> String,
    env: &str,
) -> (std::process::ExitStatus, String) {
    let (cfg, _, _) = write_config(dir, free_port(), free_port());
    let text = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, edit(text)).unwrap();
    std::fs::write(dir.join("test.env"), env).unwrap();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-account"));
    cmd.arg("--config")
        .arg(&cfg)
        .env("KUNLUN_ENV_FILE", dir.join("test.env"));
    for name in [CLORDID_KEY_VAR, QUEUE_CLOCK_VAR] {
        cmd.env_remove(name);
    }
    let out = tokio::time::timeout(WAIT, cmd.output())
        .await
        .expect("account must exit")
        .unwrap();
    (
        out.status,
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}
