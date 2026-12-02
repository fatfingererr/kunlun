//! SDK end to end: real TLS through a real gateway to a real dispatch, with a fake account
//! service and a fake reply service.
//!
//! The scenario covers login, an order and its status, a live report, a multi-part query,
//! a heartbeat round trip, and a dispatch restart: the client reconnects on its own,
//! backfills the reports produced while it was offline, and ends up with every report
//! exactly once.
//!
//! The gateway reaches dispatch through a small TCP forwarder that stands in for the
//! dispatch relay address. Closing the forwarder makes that address refuse connections, as
//! a stopped dispatch does; reopening it points the same address at the restarted dispatch.
//! This keeps the client offline until the reports produced during the outage have reached
//! the account service, so the backfill path is exercised deterministically.
//!
//! A second scenario runs the gateway with market data (a stand-in quote service behind it):
//! a subscription gets its answer and the current value, pushes arrive, and after the connection
//! is lost and comes back the SDK subscribes again on its own.
//!
//! The last scenarios run the gateway with backup ports: the first login reaches a backup port
//! when nothing listens on the primary address; and with a forwarder standing in for the
//! primary address, cutting it makes the SDK reconnect on the backup port by itself, backfill the
//! reports produced meanwhile, and deliver every report exactly once.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use kunlun_client::{
    Client, ClientError, DisconnectReason, Event, ExecSource, Market, MarketItem, NewOrderRequest, NotificationKind,
    OrdStatus, Price, QueryKind, ReconnectPolicy, Side, TargetInfo, TrustAnchor,
};
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::hash_password_with;
use kunlun_common::engine::{ExecReport, ExecType};
use kunlun_common::fix_protocol::dialect::{encode_exec_report, Header};
use kunlun_common::order_types::{OrdType, TimeInForce};
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
use kunlun_common::quote::sub::{ControlOp, MarketEvent, QuoteControl, QuoteControlAck, QuoteEventBatch};
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{
    start_redundant_tcp_server, InboundPayload, RedundantTcpServer, SessionPushHandle,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_OK};
use kunlun_common::ver11_protocol;
use kunlun_common::wire::client::{OrderSnapshot, OrderStatus, QueryBody, QueryResponse, ReplyRecord};
use kunlun_common::wire::link::{DownBody, Hello, LinkDown, LinkUp, Target, UpBody, LINK_PROTOCOL_VERSION};
use kunlun_common::PayloadKind;
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// ClOrdID the fake account assigns to the new order.
const ORDER_CLORDID: &str = "Nrcrr9idbTdz";
const ACCOUNT: &str = "A0010000001";
const PASSWORD: &str = "sdk-test-pw";
const WAIT: Duration = Duration::from_secs(20);

fn fa() -> FullAccount {
    ACCOUNT.parse().unwrap()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// FIX 35=8 for MsgSeqNum `seq`; `poss_dup` marks a resend (43=Y).
fn report_fix(seq: u64, client_order_id: &str, poss_dup: bool) -> Vec<u8> {
    let transact = 1_793_239_200_000_000;
    let er = ExecReport {
        exec_id: format!("F20261029{seq:010}"),
        order_id: 7,
        full_account: fa(),
        client_order_id: client_order_id.into(),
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
        transact_time_us: transact,
    };
    let sending = transact + if poss_dup { 5_000_000 } else { 1_000 };
    encode_exec_report(
        &er,
        &Header::for_market(Market::Fx, "KUNLUN-ORD", seq, poss_dup, sending),
    )
}

/// Fake account service: acknowledges orders, caches forwarded reports, answers queries.
struct FakeAccount {
    addr: String,
    replies: Arc<Mutex<Vec<ReplyRecord>>>,
    changed: Arc<Notify>,
}

impl FakeAccount {
    fn start() -> Self {
        let addr = format!("127.0.0.1:{}", free_port());
        let (tx, mut rx) = tokio::sync::mpsc::channel::<InboundPayload>(256);
        tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "account "));
        let replies = Arc::new(Mutex::new(Vec::<ReplyRecord>::new()));
        let changed = Arc::new(Notify::new());
        let orders = Arc::new(Mutex::new(Vec::<OrderSnapshot>::new()));
        let (r, c) = (replies.clone(), changed.clone());
        tokio::spawn(async move {
            while let Some(inbound) = rx.recv().await {
                if let Ok(up) = LinkUp::decode(&inbound.payload) {
                    for down in Self::handle(up, &r, &orders) {
                        let _ = inbound.push_handle.push(&down.encode().unwrap()).await;
                    }
                    c.notify_waiters();
                }
                let _ = inbound.committer.commit(inbound.seq).await;
            }
        });
        Self { addr, replies, changed }
    }

    fn handle(up: LinkUp, replies: &Mutex<Vec<ReplyRecord>>, orders: &Mutex<Vec<OrderSnapshot>>) -> Vec<LinkDown> {
        let to_session = |body| LinkDown {
            target: Target::Session(up.session_id),
            body,
        };
        match up.body {
            UpBody::Hello(_) => vec![LinkDown {
                target: Target::All,
                body: DownBody::HelloAck(Hello {
                    boot_id: 5,
                    protocol_version: LINK_PROTOCOL_VERSION,
                }),
            }],
            UpBody::ReplyForward(ver11) => {
                let (reply_seq, _, fix) = ver11_protocol::parse_full(&ver11).unwrap();
                replies.lock().unwrap().push(ReplyRecord {
                    reply_seq,
                    ts_us: now_us(),
                    fix: Bytes::copy_from_slice(fix),
                });
                Vec::new()
            }
            UpBody::NewOrder(o) => {
                let order_id = 7;
                orders.lock().unwrap().push(OrderSnapshot {
                    order_id,
                    client_order_id: ORDER_CLORDID.into(),
                    market: o.market.unwrap_or(Market::Fx),
                    symbol: o.symbol.clone(),
                    side: o.side,
                    ord_type: o.ord_type,
                    tif: o.tif,
                    price: o.price,
                    qty: o.qty,
                    cum_qty: 0,
                    leaves_qty: o.qty,
                    ord_status: OrdStatus::New,
                    updated_us: now_us(),
                    avg_px: None,
                });
                vec![to_session(DownBody::OrderStatus(OrderStatus {
                    full_account: o.full_account,
                    order_id,
                    client_order_id: ORDER_CLORDID.into(),
                    client_ref: o.client_ref,
                    ord_status: OrdStatus::New,
                    reject_code: 0,
                    ts_us: now_us(),
                    text: String::new(),
                }))]
            }
            UpBody::Query(q) => {
                // One part per item plus a closing empty part, so every answer is multi-part.
                let mut bodies: Vec<QueryBody> = match q.kind {
                    QueryKind::RepliesSinceSeq(since) => replies
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|r| r.reply_seq > since)
                        .map(|r| QueryBody::Replies(vec![r.clone()]))
                        .collect(),
                    QueryKind::Orders => orders
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|o| QueryBody::Orders(vec![o.clone()]))
                        .collect(),
                    _ => Vec::new(),
                };
                bodies.push(QueryBody::Empty);
                let n = bodies.len();
                bodies
                    .into_iter()
                    .enumerate()
                    .map(|(i, body)| {
                        to_session(DownBody::QueryResponse(QueryResponse {
                            request_id: q.request_id,
                            is_last: i + 1 == n,
                            status: 0,
                            body,
                        }))
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Waits until at least `n` forwarded reports are cached.
    async fn wait_replies(&self, n: usize) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let notified = self.changed.notified();
            if self.replies.lock().unwrap().len() >= n {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "account never cached {n} reports"
            );
            let _ = tokio::time::timeout(Duration::from_millis(100), notified).await;
        }
    }
}

/// TCP forwarder standing in for the dispatch relay address.
struct RelayForwarder {
    addr: SocketAddr,
    accept: Mutex<Option<JoinHandle<()>>>,
}

impl RelayForwarder {
    fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
        let socket = TcpSocket::new_v4()?;
        socket.set_reuseaddr(true)?;
        socket.bind(addr)?;
        socket.listen(64)
    }

    fn start(target: SocketAddr) -> Self {
        let listener = Self::listen("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = listener.local_addr().unwrap();
        Self {
            addr,
            accept: Mutex::new(Some(tokio::spawn(Self::forward(listener, target)))),
        }
    }

    async fn forward(listener: TcpListener, target: SocketAddr) {
        while let Ok((mut inbound, _)) = listener.accept().await {
            tokio::spawn(async move {
                if let Ok(mut outbound) = TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    }

    /// Stops listening: new connections to the address are refused.
    async fn close(&self) {
        let handle = self.accept.lock().unwrap().take();
        if let Some(h) = handle {
            h.abort();
            let _ = h.await;
        }
    }

    /// Listens again on the same address and forwards to `target`.
    async fn open(&self, target: SocketAddr) {
        let deadline = tokio::time::Instant::now() + WAIT;
        let listener = loop {
            match Self::listen(self.addr) {
                Ok(l) => {
                    break l;
                }
                Err(e) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "cannot listen on {} again: {e}",
                        self.addr
                    );
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        };
        *self.accept.lock().unwrap() = Some(tokio::spawn(Self::forward(listener, target)));
    }
}

/// Starts a dispatch wired to the fake account; returns it with its reply ingress address.
/// Sleeps until the wall clock has moved into the next whole second.
async fn next_second() {
    let second = |t: std::time::SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    };
    let start = second(std::time::SystemTime::now());
    while second(std::time::SystemTime::now()) == start {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn start_dispatch(account_addr: &str, clients: &Path) -> (kunlun_dispatch::bootstrap::Running, String) {
    let mut cfg = kunlun_dispatch::config::DispatchConfig::default();
    cfg.relay.bind = "127.0.0.1:0".into();
    cfg.dma.bind = "127.0.0.1:0".into();
    cfg.http.enabled = false;
    cfg.reply_ingress.bind = format!("127.0.0.1:{}", free_port());
    cfg.account_link.addr = account_addr.into();
    cfg.account_link.reconnect_backoff_initial_ms = 20;
    cfg.customer.clients_path = Some(clients.to_path_buf());
    cfg.shutdown.drain_ms = 100;
    cfg.shutdown.grace_ms = 1_000;
    let reply_addr = cfg.reply_ingress.bind.clone();
    let dispatch = kunlun_dispatch::bootstrap::start(cfg).await.unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while !dispatch.ctx.link.is_ready() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "dispatch never linked to the account service"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (dispatch, reply_addr)
}

/// Fake reply service connected to a dispatch reply ingress.
async fn reply_channel(addr: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let rc = RedundantConfig {
        channel_label: "reply_dispatch".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "reply   ".into(),
        shard_id: SHARD_ID_NONE,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.to_string())),
        rc,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "reply channel never came up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ch
}

async fn send_report(reply: &RedundantChannel<TcpTransport>, reply_seq: u64, fix: &[u8]) {
    let frame = ver11_protocol::build_for(reply_seq, &fa(), fix);
    reply
        .send(Bytes::from(PayloadKind::Ver11Reply.prepend(&frame)))
        .await
        .unwrap();
}

/// Reads events into `log` until `pred` matches one; returns that event.
async fn wait_for(
    events: &mut kunlun_client::Events,
    log: &mut Vec<Event>,
    what: &str,
    pred: impl Fn(&Event) -> bool,
) -> Event {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let ev = match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Some(ev)) => ev,
            Ok(None) => panic!("event stream ended while waiting for {what}; log: {log:#?}"),
            Err(_) => panic!("timed out waiting for {what}; log: {log:#?}"),
        };
        log.push(ev.clone());
        if pred(&ev) {
            return ev;
        }
    }
}

fn exec_seq(ev: &Event) -> Option<(u64, u64, ExecSource)> {
    match ev {
        Event::Exec(e) => Some((e.reply_seq, e.meta.msg_seq_num, e.source)),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_order_report_and_reconnect_after_dispatch_restart() {
    let dir = tempfile::tempdir().unwrap();
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let clients = dir.path().join("clients.toml");
    std::fs
        ::write(&clients, format!("[[client]]\nfull_account = \"{ACCOUNT}\"\nstatus = \"active\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n"))
        .unwrap();

    let account = FakeAccount::start();
    let (dispatch1, reply1_addr) = start_dispatch(&account.addr, &clients).await;
    let relay = RelayForwarder::start(dispatch1.relay_addr);

    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca_path = dir.path().join("gateway-dev-ca.pem");
    std::fs::write(&ca_path, &dev.ca_pem).unwrap();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = relay.addr.to_string();
    gcfg.dispatch.connect_timeout_ms = 500;
    let gw = kunlun_gateway::server::start_with_tls(gcfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();
    let gw_addr = gw.addr.to_string();
    let reply1 = reply_channel(&reply1_addr).await;

    // Wrong password: rejected with 2200, not retryable
    let err = Client::builder(&gw_addr)
        .trust(TrustAnchor::CaPemFile(ca_path.clone()))
        .account(fa())
        .password("wrong")
        .connect()
        .await
        .expect_err("wrong password must be rejected");
    assert!(matches!(&err, ClientError::LoginRejected { code: 2200, .. }), "{err:?}");
    assert!(!err.is_retryable());

    // Login
    let policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(100),
        max_delay: Duration::from_millis(500),
        jitter: 0.1,
        closed_before_login_delay: Duration::from_millis(300),
        ..ReconnectPolicy::default()
    };
    let (client, mut events) = Client::builder(&gw_addr)
        .trust(TrustAnchor::CaPemFile(ca_path.clone()))
        .account(fa())
        .password(PASSWORD)
        .reconnect(policy)
        .connect()
        .await
        .unwrap();
    let mut log = Vec::new();
    wait_for(&mut events, &mut log, "login", |e| {
        matches!(e, Event::LoggedIn { reconnect: false, .. })
    })
    .await;
    let first_session = client.session_id().unwrap();

    // Order, its status, and its report
    let r = client
        .new_order(NewOrderRequest::limit(
            Market::Fx,
            "EURUSD",
            Side::Buy,
            Price::new(108_345, 5).unwrap(),
            100_000,
        ))
        .unwrap();
    let ev = wait_for(
        &mut events,
        &mut log,
        "order status",
        |e| matches!(e, Event::OrderStatus(s) if s.client_ref == r),
    )
    .await;
    let Event::OrderStatus(st) = ev else { unreachable!() };
    assert_eq!(st.order_id, 7);
    // The ClOrdID comes from the server; reports carry it as tag 11.
    let cl = st.client_order_id;
    assert_eq!(cl, ORDER_CLORDID);
    send_report(&reply1, 101, &report_fix(1, &cl, false)).await;
    let ev = wait_for(&mut events, &mut log, "live report", |e| matches!(e, Event::Exec(_))).await;
    let Event::Exec(e) = ev else { unreachable!() };
    assert_eq!((e.reply_seq, e.source, e.duplicate), (101, ExecSource::Live, false));
    assert_eq!(e.meta.cl_ord_id, cl);
    assert_eq!(e.full_account, fa());

    // Multi-part query and heartbeat round trip through the real path
    let orders = client.query(QueryKind::Orders).await.unwrap();
    assert!(orders.is_ok());
    assert_eq!(orders.parts, 2);
    assert_eq!(orders.orders.len(), 1);
    assert_eq!(orders.orders[0].client_order_id, cl);
    let rtt = client.ping().await.unwrap();
    assert!(rtt < WAIT);
    account.wait_replies(1).await;

    // Dispatch restart: its address refuses connections while it is down
    relay.close().await;
    dispatch1.shutdown().await;
    wait_for(
        &mut events,
        &mut log,
        "shutdown notice",
        |e| matches!(e, Event::Notification(n) if n.kind == NotificationKind::ServiceShutdown as u16),
    )
    .await;
    wait_for(&mut events, &mut log, "disconnect", |e| {
        matches!(
            e,
            Event::Disconnected {
                reason: DisconnectReason::ServiceShutdown
            }
        )
    })
    .await;
    wait_for(&mut events, &mut log, "a failed reconnect attempt", |e| {
        matches!(
            e,
            Event::Reconnecting {
                last_error: Some(ClientError::LoginRejected { code: 6003, .. }),
                ..
            }
        )
    })
    .await;
    assert!(matches!(
        client.new_order(NewOrderRequest::market_order(Market::Fx, "EURUSD", Side::Buy, 1)),
        Err(ClientError::Closed)
    ));

    // Dispatch numbers its sessions from the second it starts in, so the new dispatch starts in a
    // later second than the first one; otherwise its first session id could equal the old one.
    next_second().await;

    // While the client is offline, reports reach the account through the new dispatch:
    // two new ones and a resend of the first (43=Y, new reply_seq)
    let (dispatch2, reply2_addr) = start_dispatch(&account.addr, &clients).await;
    let reply2 = reply_channel(&reply2_addr).await;
    send_report(&reply2, 102, &report_fix(2, &cl, false)).await;
    send_report(&reply2, 103, &report_fix(3, &cl, false)).await;
    send_report(&reply2, 104, &report_fix(1, &cl, true)).await;
    account.wait_replies(4).await;

    // Dispatch is reachable again: reconnect, backfill
    relay.open(dispatch2.relay_addr).await;
    wait_for(&mut events, &mut log, "re-login", |e| {
        matches!(e, Event::LoggedIn { reconnect: true, .. })
    })
    .await;
    assert_ne!(client.session_id(), Some(first_session));
    let done = wait_for(&mut events, &mut log, "backfill done", |e| {
        matches!(e, Event::BackfillDone { .. })
    })
    .await;
    assert!(
        matches!(
            done,
            Event::BackfillDone {
                since_reply_seq: 101,
                replayed: 2
            }
        ),
        "{done:?}"
    );

    // Live again: a new report, a resend of one recovered by backfill, and a last new report
    send_report(&reply2, 105, &report_fix(4, &cl, false)).await;
    send_report(&reply2, 106, &report_fix(3, &cl, true)).await;
    send_report(&reply2, 107, &report_fix(5, &cl, false)).await;
    wait_for(&mut events, &mut log, "last report", |e| {
        exec_seq(e).is_some_and(|(r, _, _)| r == 107)
    })
    .await;
    assert_eq!(client.max_reply_seq(), Some(107));

    // Every report exactly once, from the expected path
    let delivered: Vec<(u64, u64, ExecSource)> = log.iter().filter_map(exec_seq).collect();
    assert_eq!(
        delivered,
        vec![
            (101, 1, ExecSource::Live),
            (102, 2, ExecSource::Backfill),
            (103, 3, ExecSource::Backfill),
            (105, 4, ExecSource::Live),
            (107, 5, ExecSource::Live)
        ],
        "log: {log:#?}"
    );
    assert!(log.iter().all(|e| !matches!(e, Event::Exec(x) if x.duplicate)));

    client.close().await;
    wait_for(&mut events, &mut log, "close", |e| {
        matches!(e, Event::Closed { error: None })
    })
    .await;
    assert!(events.recv().await.is_none());

    dispatch2.shutdown().await;
    gw.shutdown().await;
}

// ---------------------------------------------------------------------------
// Backup ports
// ---------------------------------------------------------------------------

/// TCP forwarder standing in for a gateway address; [`PortForwarder::kill`] stops it listening
/// and cuts the connections it carries.
struct PortForwarder {
    addr: SocketAddr,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl PortForwarder {
    async fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tasks = Arc::new(Mutex::new(Vec::new()));
        let conns = tasks.clone();
        let accept = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let conn = tokio::spawn(async move {
                    if let Ok(mut outbound) = TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
                conns.lock().unwrap().push(conn);
            }
        });
        tasks.lock().unwrap().push(accept);
        Self { addr, tasks }
    }

    /// Stops listening (the address then refuses connections) and cuts every connection.
    async fn kill(&self) {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for t in tasks {
            t.abort();
            let _ = t.await;
        }
    }
}

/// A gateway with one backup port in front of `dispatch`, and the CA file that verifies it.
async fn gateway_with_backup(
    dir: &Path,
    dispatch: SocketAddr,
) -> (kunlun_gateway::server::RunningGateway, std::path::PathBuf) {
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca_path = dir.join("gateway-dev-ca.pem");
    std::fs::write(&ca_path, &dev.ca_pem).unwrap();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.gateway.backup_ports = vec![0];
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = dispatch.to_string();
    gcfg.dispatch.connect_timeout_ms = 500;
    let gw = kunlun_gateway::server::start_with_tls(gcfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();
    assert_eq!(gw.addrs.len(), 2);
    (gw, ca_path)
}

fn write_clients(dir: &Path) -> std::path::PathBuf {
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let clients = dir.join("clients.toml");
    std::fs
        ::write(&clients, format!("[[client]]\nfull_account = \"{ACCOUNT}\"\nstatus = \"active\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n"))
        .unwrap();
    clients
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_login_reaches_a_backup_port_when_the_primary_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let clients = write_clients(dir.path());
    let account = FakeAccount::start();
    let (dispatch, _) = start_dispatch(&account.addr, &clients).await;
    let (gw, ca_path) = gateway_with_backup(dir.path(), dispatch.relay_addr).await;
    let primary = format!("127.0.0.1:{}", free_port());

    // Without backup ports the login fails.
    let err = Client::builder(&primary)
        .trust(TrustAnchor::CaPemFile(ca_path.clone()))
        .account(fa())
        .password(PASSWORD)
        .no_reconnect()
        .connect()
        .await
        .expect_err("nothing listens on the primary address");
    assert!(matches!(err, ClientError::Io(_)), "{err:?}");

    let (client, mut events) = Client::builder(&primary)
        .backup_ports([gw.addrs[1].port()])
        .trust(TrustAnchor::CaPemFile(ca_path))
        .account(fa())
        .password(PASSWORD)
        .no_reconnect()
        .connect()
        .await
        .unwrap();
    let mut log = Vec::new();
    wait_for(&mut events, &mut log, "login", |e| {
        matches!(e, Event::LoggedIn { reconnect: false, .. })
    })
    .await;
    assert_eq!(
        client.connected_addr(),
        Some(TargetInfo {
            index: 1,
            addr: gw.addrs[1].to_string()
        })
    );
    assert_eq!((gw.listeners[0].accepted(), gw.listeners[1].accepted()), (0, 1));
    let rtt = client.ping().await.unwrap();
    assert!(rtt < WAIT);

    client.close().await;
    dispatch.shutdown().await;
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cut_primary_address_reconnects_on_the_backup_port_and_backfills() {
    let dir = tempfile::tempdir().unwrap();
    let clients = write_clients(dir.path());
    let account = FakeAccount::start();
    let (dispatch, reply_addr) = start_dispatch(&account.addr, &clients).await;
    let (gw, ca_path) = gateway_with_backup(dir.path(), dispatch.relay_addr).await;
    let reply = reply_channel(&reply_addr).await;
    let primary = PortForwarder::start(gw.addrs[0]).await;

    // The first reconnect waits a second, long enough for the reports sent while offline to
    // reach the account service first.
    let policy = ReconnectPolicy {
        initial_delay: Duration::from_secs(1),
        max_delay: Duration::from_secs(2),
        jitter: 0.0,
        closed_before_login_delay: Duration::from_secs(1),
        ..ReconnectPolicy::default()
    };
    let (client, mut events) = Client::builder(primary.addr.to_string())
        .backup_ports([gw.addrs[1].port()])
        .trust(TrustAnchor::CaPemFile(ca_path))
        .account(fa())
        .password(PASSWORD)
        .reconnect(policy)
        .connect()
        .await
        .unwrap();
    let mut log = Vec::new();
    wait_for(&mut events, &mut log, "login", |e| {
        matches!(e, Event::LoggedIn { reconnect: false, .. })
    })
    .await;
    assert_eq!(
        client.connected_addr(),
        Some(TargetInfo {
            index: 0,
            addr: primary.addr.to_string()
        })
    );
    let first_session = client.session_id().unwrap();

    let r = client
        .new_order(NewOrderRequest::limit(
            Market::Fx,
            "EURUSD",
            Side::Buy,
            Price::new(108_345, 5).unwrap(),
            100_000,
        ))
        .unwrap();
    let ev = wait_for(
        &mut events,
        &mut log,
        "order status",
        |e| matches!(e, Event::OrderStatus(s) if s.client_ref == r),
    )
    .await;
    let Event::OrderStatus(st) = ev else { unreachable!() };
    let cl = st.client_order_id;
    send_report(&reply, 101, &report_fix(1, &cl, false)).await;
    wait_for(&mut events, &mut log, "live report", |e| {
        exec_seq(e).is_some_and(|(seq, _, _)| seq == 101)
    })
    .await;
    account.wait_replies(1).await;

    // The primary address goes away: the connection drops and the address refuses.
    primary.kill().await;
    wait_for(&mut events, &mut log, "disconnect", |e| {
        matches!(e, Event::Disconnected { .. })
    })
    .await;
    assert_eq!(client.connected_addr(), None);
    send_report(&reply, 102, &report_fix(2, &cl, false)).await;
    send_report(&reply, 103, &report_fix(3, &cl, false)).await;
    account.wait_replies(3).await;

    // One round: the primary refuses, the backup port takes the login.
    wait_for(&mut events, &mut log, "re-login", |e| {
        matches!(e, Event::LoggedIn { reconnect: true, .. })
    })
    .await;
    assert_eq!(
        client.connected_addr(),
        Some(TargetInfo {
            index: 1,
            addr: gw.addrs[1].to_string()
        })
    );
    assert_ne!(client.session_id(), Some(first_session));
    let done = wait_for(&mut events, &mut log, "backfill done", |e| {
        matches!(e, Event::BackfillDone { .. })
    })
    .await;
    assert!(
        matches!(
            done,
            Event::BackfillDone {
                since_reply_seq: 101,
                replayed: 2
            }
        ),
        "{done:?}"
    );
    let attempts = log.iter().filter(|e| matches!(e, Event::Reconnecting { .. })).count();
    assert_eq!(attempts, 1, "one round covered both addresses: {log:#?}");

    // Live again on the backup port, a resend of a backfilled report included.
    send_report(&reply, 104, &report_fix(4, &cl, false)).await;
    send_report(&reply, 105, &report_fix(2, &cl, true)).await;
    send_report(&reply, 106, &report_fix(5, &cl, false)).await;
    wait_for(&mut events, &mut log, "last report", |e| {
        exec_seq(e).is_some_and(|(seq, _, _)| seq == 106)
    })
    .await;
    let delivered: Vec<(u64, u64, ExecSource)> = log.iter().filter_map(exec_seq).collect();
    assert_eq!(
        delivered,
        vec![
            (101, 1, ExecSource::Live),
            (102, 2, ExecSource::Backfill),
            (103, 3, ExecSource::Backfill),
            (104, 4, ExecSource::Live),
            (106, 5, ExecSource::Live)
        ],
        "log: {log:#?}"
    );
    assert!(log.iter().all(|e| !matches!(e, Event::Exec(x) if x.duplicate)));
    assert_eq!(gw.listeners[1].accepted(), 1, "the reconnect went to the backup port");

    client.close().await;
    dispatch.shutdown().await;
    gw.shutdown().await;
}

// ---------------------------------------------------------------------------
// Market data through the gateway
// ---------------------------------------------------------------------------

/// Stand-in quote service: keeps the gateway's set, answers with the newest stored bar of each
/// added symbol, and pushes batches to the gateway's session.
struct FakeQuote {
    port: u16,
    state: Arc<Mutex<QuoteState>>,
    _server: RedundantTcpServer,
}

#[derive(Default)]
struct QuoteState {
    next_seq: u64,
    controls: Vec<QuoteControl>,
    set: BTreeSet<String>,
    bars: BTreeMap<String, CnaBar>,
    push: Option<Arc<SessionPushHandle>>,
}

fn cna_update(symbol: &str, bar: CnaBar) -> MarketEvent {
    MarketEvent::Cna(CnaBarUpdate {
        symbol: symbol.into(),
        period_s: 300,
        trading_day: 20261102,
        bars: vec![bar],
        fetched_us: 1,
        source: "file".into(),
        fresh_until_us: 1,
    })
}

fn cna_bar(end: i64, close: &str) -> CnaBar {
    CnaBar {
        bar_end_us: end,
        open: close.into(),
        high: close.into(),
        low: close.into(),
        close: close.into(),
        volume: 100,
        is_final: true,
        rev: 1,
    }
}

impl FakeQuote {
    async fn start() -> Self {
        let port = free_port();
        let state = Arc::new(Mutex::new(QuoteState {
            next_seq: 1,
            ..QuoteState::default()
        }));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ")
            .await
            .unwrap();
        let st = state.clone();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let req = QuoteControl::decode(&p.payload).unwrap();
                let ack = {
                    let mut s = st.lock().unwrap();
                    s.controls.push(req.clone());
                    s.push = Some(p.push_handle.clone());
                    let asked: BTreeSet<String> = req.items.iter().map(|i| i.symbol.clone()).collect();
                    match req.op {
                        ControlOp::Sync => s.set = asked.clone(),
                        ControlOp::Add => s.set.extend(asked.iter().cloned()),
                        ControlOp::Remove => s.set.retain(|x| !asked.contains(x)),
                        ControlOp::List => {}
                    }
                    let mut ack = QuoteControlAck {
                        request_id: req.request_id,
                        server_epoch: 1,
                        next_push_seq: s.next_seq,
                        ..QuoteControlAck::default()
                    };
                    ack.active = s
                        .set
                        .iter()
                        .map(|x| QuoteSymbol {
                            market: 2,
                            symbol: x.clone(),
                        })
                        .collect();
                    if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
                        for sym in &asked {
                            if let Some(b) = s.bars.get(sym) {
                                ack.catch_up.push(cna_update(sym, b.clone()));
                            }
                        }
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
            port,
            state,
            _server: server,
        }
    }

    fn store(&self, symbol: &str, bar: CnaBar) {
        self.state.lock().unwrap().bars.insert(symbol.into(), bar);
    }

    fn set(&self) -> BTreeSet<String> {
        self.state.lock().unwrap().set.clone()
    }

    async fn push(&self, symbol: &str, bar: CnaBar) {
        self.store(symbol, bar.clone());
        let (handle, batch) = {
            let mut s = self.state.lock().unwrap();
            let batch = QuoteEventBatch {
                server_epoch: 1,
                push_seq: s.next_seq,
                events: vec![cna_update(symbol, bar)],
            };
            s.next_seq += 1;
            (s.push.clone().unwrap(), batch)
        };
        handle.push(&batch.encode().unwrap()).await.unwrap();
    }

    async fn wait_set(&self, symbols: &[&str]) {
        let want: BTreeSet<String> = symbols.iter().map(|s| s.to_string()).collect();
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.set() != want {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the gateway's set at the quote service is {:?}, expected {want:?}",
                self.set()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn market_data_through_the_gateway_is_restored_after_a_reconnect() {
    const T1000: i64 = 1_793_584_800_000_000;
    let dir = tempfile::tempdir().unwrap();
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let clients = dir.path().join("clients.toml");
    std::fs
        ::write(&clients, format!("[[client]]\nfull_account = \"{ACCOUNT}\"\nstatus = \"active\"\nmarkets = [\"fx\", \"cna\"]\npassword_hash = \"{hash}\"\n"))
        .unwrap();
    let account = FakeAccount::start();
    let (dispatch1, _) = start_dispatch(&account.addr, &clients).await;
    let relay = RelayForwarder::start(dispatch1.relay_addr);
    let quote = FakeQuote::start().await;
    quote.store("600519", cna_bar(T1000, "1700.00"));

    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca_path = dir.path().join("gateway-dev-ca.pem");
    std::fs::write(&ca_path, &dev.ca_pem).unwrap();
    let mut gcfg = GatewayConfig::default();
    gcfg.gateway.bind = "127.0.0.1:0".into();
    gcfg.tls.dev_self_signed = true;
    gcfg.dispatch.addr = relay.addr.to_string();
    gcfg.dispatch.connect_timeout_ms = 500;
    gcfg.market.enabled = true;
    gcfg.market.quote_addr = format!("127.0.0.1:{}", quote.port);
    let gw = kunlun_gateway::server::start_with_tls(gcfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while quote.state.lock().unwrap().controls.is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "the gateway never synced");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let policy = ReconnectPolicy {
        initial_delay: Duration::from_millis(100),
        max_delay: Duration::from_millis(500),
        jitter: 0.1,
        closed_before_login_delay: Duration::from_millis(300),
        ..ReconnectPolicy::default()
    };
    let (client, mut events) = Client::builder(gw.addr.to_string())
        .trust(TrustAnchor::CaPemFile(ca_path.clone()))
        .account(fa())
        .password(PASSWORD)
        .reconnect(policy)
        .connect()
        .await
        .unwrap();
    let mut log = Vec::new();
    let item = MarketItem::new(Market::CnA, "600519");
    let id = client.subscribe_market(std::slice::from_ref(&item)).unwrap();
    let ev = wait_for(
        &mut events,
        &mut log,
        "the answer",
        |e| matches!(e, Event::SubscribeResult(r) if r.request_id == id),
    )
    .await;
    let Event::SubscribeResult(r) = ev else { unreachable!() };
    assert_eq!((r.status, r.active.clone()), (0, vec![item.clone()]));
    let close =
        |e: &Event, px: &str| matches!(e, Event::MarketData(d) if d.symbol == "600519" && d.close.to_string() == px);
    wait_for(&mut events, &mut log, "the current value", |e| close(e, "1700.00")).await;
    quote.wait_set(&["600519"]).await;
    quote.push("600519", cna_bar(T1000 + 300_000_000, "1701.00")).await;
    wait_for(&mut events, &mut log, "a pushed value", |e| close(e, "1701.00")).await;

    // The connection ends (dispatch restarts): the gateway drops the subscription with it.
    relay.close().await;
    dispatch1.shutdown().await;
    wait_for(&mut events, &mut log, "disconnect", |e| {
        matches!(e, Event::Disconnected { .. })
    })
    .await;
    quote.wait_set(&[]).await;
    assert!(client.market_active().is_empty());
    assert_eq!(
        client.market_subscriptions(),
        vec![item.clone()],
        "the SDK keeps what was asked for"
    );

    // Back: the SDK subscribes again on its own and gets the current value.
    let (dispatch2, _) = start_dispatch(&account.addr, &clients).await;
    relay.open(dispatch2.relay_addr).await;
    wait_for(&mut events, &mut log, "re-login", |e| {
        matches!(e, Event::LoggedIn { reconnect: true, .. })
    })
    .await;
    let ev = wait_for(&mut events, &mut log, "the answer to the re-subscription", |e| {
        matches!(e, Event::SubscribeResult(_))
    })
    .await;
    let Event::SubscribeResult(r) = ev else { unreachable!() };
    assert_eq!((r.status, r.active.clone()), (0, vec![item.clone()]));
    wait_for(&mut events, &mut log, "the current value again", |e| {
        close(e, "1701.00")
    })
    .await;
    quote.wait_set(&["600519"]).await;
    assert_eq!(client.market_active(), vec![item]);

    client.close().await;
    dispatch2.shutdown().await;
    gw.shutdown().await;
}
