//! Market-data subscriptions through a real gateway (TLS, `[market]` enabled) between raw
//! protocol clients, a stand-in dispatch relay and a stand-in quote service (K22).
//!
//! The scenarios follow the gateway's subscription rules: the empty `sync` at startup, one `add`
//! for many connections and a `remove` only after the last one leaves, whatever way it leaves
//! (unsubscribe, close, dispatch ending the session), idempotent repeats, independent connections
//! of one account, the per-connection limit, quote restarts and outages, requests before the login
//! answer, rate limits, and the relay without `[market]` (unchanged bytes). A connection found
//! dead by TCP keepalive ends its relay like any other I/O error, so it is cleaned up on the same
//! path as a closed one (the keepalive setting itself is checked by the session's unit tests).

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
use kunlun_common::quote::sub::{
    ControlOp, MarketEvent, MarketPhase, MarketSchedule, QuoteControl, QuoteControlAck, QuoteEventBatch, SubItem,
};
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::redundant_channel_config::RedundantChannelOverrideToml;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer, SessionPushHandle};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_common::wire::client::{
    ClientCodec, Credential, Downstream, Login, LoginResponse, MarketData, MarketItem, MarketNotice,
    MarketRejectReason, MarketSubscribe, MarketUnsubscribe, SubscribeResponse, Upstream,
};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::market::hub::{QUOTE_AVAILABLE_TEXT, QUOTE_UNAVAILABLE_TEXT};
use kunlun_gateway::relay_header::RELAY_HEADER_LEN;
use kunlun_gateway::server::{start_with_tls, RunningGateway};
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::codec::Framed;

const WAIT: Duration = Duration::from_secs(10);
/// 2026-11-02 10:00 Shanghai.
const T1000: i64 = 1_793_584_800_000_000;
const P: i64 = 300_000_000;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn fa(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn cna(s: &str) -> MarketItem {
    MarketItem::new(Market::CnA, s)
}

fn bar(end: i64, close: &str, rev: u32) -> CnaBar {
    CnaBar {
        bar_end_us: end,
        open: close.into(),
        high: close.into(),
        low: close.into(),
        close: close.into(),
        volume: 1_000,
        is_final: true,
        rev,
    }
}

fn update(symbol: &str, bars: Vec<CnaBar>) -> MarketEvent {
    MarketEvent::Cna(CnaBarUpdate {
        symbol: symbol.into(),
        period_s: 300,
        trading_day: 20261102,
        bars,
        fetched_us: 1,
        source: "file".into(),
        fresh_until_us: T1000 + 2 * P,
    })
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---------------------------------------------------------------------------
// Stand-in quote service
// ---------------------------------------------------------------------------

#[derive(Default)]
struct QuoteState {
    epoch: u64,
    next_seq: u64,
    controls: Vec<QuoteControl>,
    sets: BTreeMap<String, BTreeSet<String>>,
    bars: BTreeMap<String, Vec<CnaBar>>,
    push: Option<Arc<SessionPushHandle>>,
}

/// Keeps the subscriber's set like kunlun-quote (subscriptions survive its restarts), answers
/// with catch-up from stored bars (the newest one without `since_us`), pushes numbered batches.
struct FakeQuote {
    port: u16,
    state: Arc<Mutex<QuoteState>>,
    server: Option<RedundantTcpServer>,
}

impl FakeQuote {
    async fn start(port: u16) -> Self {
        let state = Arc::new(Mutex::new(QuoteState {
            epoch: 1,
            next_seq: 1,
            ..QuoteState::default()
        }));
        let server = Self::bind(port, state.clone()).await;
        Self {
            port,
            state,
            server: Some(server),
        }
    }

    async fn bind(port: u16, state: Arc<Mutex<QuoteState>>) -> RedundantTcpServer {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
            match RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ").await {
                Ok(server) => {
                    let st = state.clone();
                    tokio::spawn(async move {
                        while let Some(p) = rx.recv().await {
                            let req = QuoteControl::decode(&p.payload).unwrap();
                            let ack = {
                                let mut s = st.lock().unwrap();
                                s.controls.push(req.clone());
                                s.push = Some(p.push_handle.clone());
                                answer(&mut s, &req)
                            };
                            let _ = p
                                .committer
                                .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap())
                                .await;
                        }
                    });
                    return server;
                }
                Err(e) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "fake quote cannot listen on {port}: {e}"
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    async fn stop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown().await;
        }
        let mut s = self.state.lock().unwrap();
        s.push = None;
    }

    /// Listen again: the next server epoch, numbering from 1, subscriptions kept.
    async fn start_again(&mut self) {
        {
            let mut s = self.state.lock().unwrap();
            s.epoch += 1;
            s.next_seq = 1;
        }
        self.server = Some(Self::bind(self.port, self.state.clone()).await);
    }

    fn controls(&self) -> Vec<QuoteControl> {
        self.state.lock().unwrap().controls.clone()
    }

    fn ops(&self, op: ControlOp) -> Vec<Vec<String>> {
        self.controls()
            .into_iter()
            .filter(|c| c.op == op)
            .map(|c| c.items.into_iter().map(|i| i.symbol).collect())
            .collect()
    }

    fn set(&self) -> BTreeSet<String> {
        self.state
            .lock()
            .unwrap()
            .sets
            .get("gateway")
            .cloned()
            .unwrap_or_default()
    }

    fn store(&self, symbol: &str, b: CnaBar) {
        let mut s = self.state.lock().unwrap();
        let bars = s.bars.entry(symbol.into()).or_default();
        bars.retain(|x| x.bar_end_us != b.bar_end_us);
        bars.push(b);
        bars.sort_by_key(|x| x.bar_end_us);
    }

    async fn push(&self, events: Vec<MarketEvent>) {
        let (handle, batch) = {
            let mut s = self.state.lock().unwrap();
            let batch = QuoteEventBatch {
                server_epoch: s.epoch,
                push_seq: s.next_seq,
                events,
            };
            s.next_seq += 1;
            (s.push.clone().expect("a session to push to"), batch)
        };
        handle.push(&batch.encode().unwrap()).await.unwrap();
    }

    async fn wait_set(&self, symbols: &[&str]) {
        let want: BTreeSet<String> = symbols.iter().map(|s| s.to_string()).collect();
        eventually(&format!("the gateway's set at the quote service is {want:?}"), || {
            self.set() == want
        })
        .await;
    }
}

fn answer(s: &mut QuoteState, req: &QuoteControl) -> QuoteControlAck {
    let mut ack = QuoteControlAck {
        request_id: req.request_id,
        server_epoch: s.epoch,
        next_push_seq: s.next_seq,
        ..QuoteControlAck::default()
    };
    let set = s.sets.entry(req.subscriber.clone()).or_default();
    let asked: BTreeSet<String> = req.items.iter().map(|i| i.symbol.clone()).collect();
    match req.op {
        ControlOp::Sync => {
            ack.removed = set
                .difference(&asked)
                .map(|x| QuoteSymbol {
                    market: 2,
                    symbol: x.clone(),
                })
                .collect();
            *set = asked;
        }
        ControlOp::Add => set.extend(asked),
        ControlOp::Remove => set.retain(|x| !asked.contains(x)),
        ControlOp::List => {}
    }
    ack.active = set
        .iter()
        .map(|x| QuoteSymbol {
            market: 2,
            symbol: x.clone(),
        })
        .collect();
    if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
        for it in &req.items {
            let bars = s.bars.get(&it.symbol).cloned().unwrap_or_default();
            let pick: Vec<CnaBar> = match it.since_us {
                Some(since) => bars.into_iter().filter(|b| b.bar_end_us > since).collect(),
                None => bars.last().cloned().into_iter().collect(),
            };
            if !pick.is_empty() {
                ack.catch_up.push(update(&it.symbol, pick));
            }
        }
    }
    ack.schedules = vec![MarketSchedule {
        market: 2,
        cycle_s: 300,
        bar_period_s: 300,
        state: MarketPhase::Open,
        fresh_until_us: 0,
        session_closed_day: None,
    }];
    ack
}

// ---------------------------------------------------------------------------
// Stand-in dispatch relay
// ---------------------------------------------------------------------------

struct DispatchConn {
    ups: Arc<Mutex<Vec<Vec<u8>>>>,
    close: Option<oneshot::Sender<()>>,
}

/// Accepts relay connections, answers each Login (after `answer_logins` allows it) with an
/// accepted LoginResponse for the same account, and records the frames that follow.
struct FakeDispatch {
    addr: SocketAddr,
    conns: Arc<Mutex<Vec<DispatchConn>>>,
    answer_logins: watch::Sender<bool>,
}

async fn read_frame<R: AsyncReadExt + Unpin>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr).await?;
    let mut out = hdr.to_vec();
    out.resize(4 + u32::from_be_bytes(hdr) as usize, 0);
    r.read_exact(&mut out[4..]).await?;
    Ok(out)
}

impl FakeDispatch {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let conns: Arc<Mutex<Vec<DispatchConn>>> = Arc::default();
        let (answer_logins, gate) = watch::channel(true);
        let c = conns.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let c = c.clone();
                let mut gate = gate.clone();
                tokio::spawn(async move {
                    let mut hdr = [0u8; RELAY_HEADER_LEN];
                    s.read_exact(&mut hdr).await.unwrap();
                    let login = read_frame(&mut s).await.unwrap();
                    let account = match Upstream::decode(login[4], &login[5..]).unwrap() {
                        Upstream::Login(l) => l.full_account,
                        other => panic!("expected a login, got {other:?}"),
                    };
                    let _ = gate.wait_for(|open| *open).await;
                    let resp = Downstream::LoginResponse(LoginResponse {
                        accepted: true,
                        reject_code: 0,
                        full_account: account,
                        session_id: 1,
                        server_time_ms: 1,
                        text: "ok".into(),
                    });
                    s.write_all(&resp.to_frame().unwrap()).await.unwrap();
                    let ups: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
                    let (close, mut closed) = oneshot::channel();
                    c.lock().unwrap().push(DispatchConn {
                        ups: ups.clone(),
                        close: Some(close),
                    });
                    loop {
                        tokio::select! {
                            _ = &mut closed => break,
                            f = read_frame(&mut s) => match f {
                                Ok(f) => ups.lock().unwrap().push(f),
                                Err(_) => break,
                            },
                        }
                    }
                });
            }
        });
        Self {
            addr,
            conns,
            answer_logins,
        }
    }

    /// End the relay session of the `i`-th connection (dispatch closes it).
    fn close(&self, i: usize) {
        if let Some(tx) = self.conns.lock().unwrap()[i].close.take() {
            let _ = tx.send(());
        }
    }

    fn upstream(&self, i: usize) -> Vec<Vec<u8>> {
        self.conns.lock().unwrap()[i].ups.lock().unwrap().clone()
    }
}

// ---------------------------------------------------------------------------
// Gateway and raw clients
// ---------------------------------------------------------------------------

async fn gateway(
    dispatch: SocketAddr,
    quote_port: Option<u16>,
    tweak: impl FnOnce(&mut GatewayConfig),
) -> (RunningGateway, String) {
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca = dev.ca_pem.clone();
    let mut cfg = GatewayConfig::default();
    cfg.gateway.bind = "127.0.0.1:0".into();
    cfg.tls.dev_self_signed = true;
    cfg.dispatch.addr = dispatch.to_string();
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    cfg.shutdown.grace_ms = 1_000;
    if let Some(port) = quote_port {
        cfg.market.enabled = true;
        cfg.market.quote_addr = format!("127.0.0.1:{port}");
        cfg.market.resync_ms = 60_000;
        cfg.market.request_timeout_ms = 1_000;
        cfg.market.max_requests_per_sec = 100;
        cfg.redundant_channel.overrides.insert(
            "gateway_quote".into(),
            RedundantChannelOverrideToml {
                slot_count: Some(1),
                reconnect_backoff_initial_us: Some(50_000),
                reconnect_backoff_max_us: Some(300_000),
                ..RedundantChannelOverrideToml::default()
            },
        );
    }
    tweak(&mut cfg);
    (
        start_with_tls(cfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
            .await
            .unwrap(),
        ca,
    )
}

async fn tls_connect(addr: SocketAddr, ca_pem: &str) -> TlsStream<TcpStream> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(ca_pem.as_bytes()).unwrap())
        .unwrap();
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = TcpStream::connect(addr).await.unwrap();
    TlsConnector::from(Arc::new(cfg))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap()
}

/// A protocol client that logged in through the gateway.
struct Client {
    io: Framed<TlsStream<TcpStream>, ClientCodec>,
    account: FullAccount,
    next_id: u32,
    /// Frames read while waiting for something else.
    seen: Vec<Downstream>,
}

impl Client {
    /// Connect and send the login; `wait_login` waits for the accepted answer.
    async fn open(gw: &RunningGateway, ca: &str, account: &str, wait_login: bool) -> Self {
        let io = Framed::new(tls_connect(gw.addr, ca).await, ClientCodec);
        let mut c = Self {
            io,
            account: fa(account),
            next_id: 0,
            seen: Vec::new(),
        };
        c.send(Upstream::Login(Login {
            full_account: c.account,
            credential: Credential::Password("pw".into()),
        }))
        .await;
        if wait_login {
            c.wait("login", |d| {
                matches!(d, Downstream::LoginResponse(r) if r.accepted).then_some(())
            })
            .await;
        }
        c
    }

    async fn login(gw: &RunningGateway, ca: &str, account: &str) -> Self {
        Self::open(gw, ca, account, true).await
    }

    async fn send(&mut self, up: Upstream) {
        self.io.send(&up).await.unwrap();
    }

    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    /// Read frames until `f` matches one; the others are kept in `seen`.
    async fn wait<T>(&mut self, what: &str, mut f: impl FnMut(&Downstream) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let d = match tokio::time::timeout_at(deadline, self.io.next()).await {
                Ok(Some(Ok(d))) => d,
                Ok(other) => panic!(
                    "connection ended while waiting for {what}: {other:?}; seen {:?}",
                    self.seen
                ),
                Err(_) => panic!("timed out waiting for {what}; seen {:?}", self.seen),
            };
            if let Some(v) = f(&d) {
                return v;
            }
            self.seen.push(d);
        }
    }

    async fn subscribe(&mut self, symbols: &[&str], replace: bool) -> SubscribeResponse {
        let request_id = self.id();
        let items = symbols.iter().map(|s| cna(s)).collect();
        self.send(Upstream::MarketSubscribe(MarketSubscribe {
            full_account: self.account,
            request_id,
            replace,
            items,
        }))
        .await;
        self.response(request_id).await
    }

    async fn unsubscribe(&mut self, symbols: &[&str]) -> SubscribeResponse {
        let request_id = self.id();
        let items = symbols.iter().map(|s| cna(s)).collect();
        self.send(Upstream::MarketUnsubscribe(MarketUnsubscribe {
            full_account: self.account,
            request_id,
            all: symbols.is_empty(),
            items,
        }))
        .await;
        self.response(request_id).await
    }

    async fn response(&mut self, request_id: u32) -> SubscribeResponse {
        self.wait(&format!("the answer to request {request_id}"), |d| match d {
            Downstream::SubscribeResponse(r) if r.request_id == request_id => Some(r.clone()),
            Downstream::Reject(r) if r.client_ref == request_id => panic!("request {request_id} rejected: {r:?}"),
            _ => None,
        })
        .await
    }

    async fn data(&mut self, symbol: &str) -> MarketData {
        self.wait(&format!("a value of {symbol}"), |d| match d {
            Downstream::MarketData(m) if m.symbol == symbol => Some(m.clone()),
            _ => None,
        })
        .await
    }

    async fn notice(&mut self, text: &str) -> MarketNotice {
        self.wait(&format!("a notice {text:?}"), |d| match d {
            Downstream::MarketNotice(n) if n.text == text => Some(n.clone()),
            _ => None,
        })
        .await
    }
}

fn symbols(r: &SubscribeResponse) -> Vec<String> {
    r.active.iter().map(|i| i.symbol.clone()).collect()
}

/// Gateway, dispatch and quote, with the gateway's first request (the empty sync) seen.
async fn setup(tweak: impl FnOnce(&mut GatewayConfig)) -> (RunningGateway, String, FakeDispatch, FakeQuote) {
    let quote = FakeQuote::start(free_port()).await;
    let dispatch = FakeDispatch::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(quote.port), tweak).await;
    eventually("the gateway's first sync", || !quote.controls().is_empty()).await;
    let first = &quote.controls()[0];
    assert_eq!(
        (first.op, first.subscriber.as_str(), first.items.as_slice()),
        (ControlOp::Sync, "gateway", &[] as &[SubItem]),
        "a sync of nothing first"
    );
    (gw, ca, dispatch, quote)
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

/// One `add` for five connections of three accounts, a `remove` only after the last one is gone,
/// however each one leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_add_for_many_connections_and_a_remove_after_the_last() {
    let (gw, ca, dispatch, quote) = setup(|_| {}).await;
    quote.store("600519", bar(T1000, "1700.00", 1));
    let mut clients = Vec::new();
    for account in [
        "A0010000001",
        "A0010000001",
        "B0010000002",
        "B0010000002",
        "C0010000003",
    ] {
        let mut c = Client::login(&gw, &ca, account).await;
        assert_eq!(symbols(&c.subscribe(&["600519"], false).await), ["600519"]);
        // The current value follows the answer (from the add's catch-up for the first one).
        assert_eq!(c.data("600519").await.close, px("1700.00"));
        clients.push(c);
    }
    quote.wait_set(&["600519"]).await;
    let refs = gw.gateway.market.as_ref().unwrap().refs();
    assert_eq!(refs, vec![(cna("600519"), 5)]);
    assert_eq!(
        quote.ops(ControlOp::Add),
        vec![vec!["600519".to_string()]],
        "one add for five connections"
    );

    // A push reaches every connection.
    quote.store("600519", bar(T1000 + P, "1701.00", 1));
    quote
        .push(vec![update("600519", vec![bar(T1000 + P, "1701.00", 1)])])
        .await;
    for c in &mut clients {
        assert_eq!(c.data("600519").await.close, px("1701.00"));
    }

    // Four leave: unsubscribe, unsubscribe all, client close, dispatch ends the session.
    let mut c5 = clients.pop().unwrap();
    let c4 = clients.pop().unwrap();
    let _c3 = clients.pop().unwrap();
    let mut c2 = clients.pop().unwrap();
    let mut c1 = clients.pop().unwrap();
    assert!(symbols(&c1.unsubscribe(&["600519"]).await).is_empty());
    assert!(symbols(&c2.unsubscribe(&[]).await).is_empty());
    drop(c4);
    dispatch.close(2);
    let hub = gw.gateway.market.clone().unwrap();
    eventually("four connections left", || hub.refs() == vec![(cna("600519"), 1)]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        quote.ops(ControlOp::Remove).is_empty(),
        "no remove while one connection has it"
    );
    assert_eq!(quote.set(), BTreeSet::from(["600519".to_string()]));

    // The last one leaves.
    assert!(symbols(&c5.unsubscribe(&["600519"]).await).is_empty());
    quote.wait_set(&[]).await;
    assert_eq!(
        quote.ops(ControlOp::Remove),
        vec![vec!["600519".to_string()]],
        "one remove after the last"
    );
    assert!(hub.refs().is_empty());
    gw.shutdown().await;
}

/// Repeats, unknown unsubscribes, two connections of one account, the per-connection limit, and
/// the account check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeats_are_idempotent_connections_independent_and_limited() {
    let (gw, ca, _dispatch, quote) = setup(|c| c.market.max_symbols_per_connection = 3).await;
    quote.store("600519", bar(T1000, "1700.00", 1));
    let mut a1 = Client::login(&gw, &ca, "A0010000001").await;
    let mut a2 = Client::login(&gw, &ca, "A0010000001").await;
    a1.subscribe(&["600519"], false).await;
    a1.data("600519").await;
    // Again: the same answer and the current value again, no new request to quote.
    assert_eq!(symbols(&a1.subscribe(&["600519"], false).await), ["600519"]);
    assert_eq!(a1.data("600519").await.close, px("1700.00"));
    quote.wait_set(&["600519"]).await;
    assert_eq!(quote.ops(ControlOp::Add).len(), 1);
    // Unsubscribing what the connection does not have.
    let r = a1.unsubscribe(&["000001"]).await;
    assert_eq!(symbols(&r), ["600519"]);
    assert_eq!(
        (r.rejected.len(), r.rejected[0].reason),
        (1, MarketRejectReason::NotSubscribed.as_u8())
    );
    // Two connections of one account; one leaves, the other keeps receiving.
    a2.subscribe(&["600519"], false).await;
    a2.data("600519").await;
    a1.unsubscribe(&["600519"]).await;
    quote.store("600519", bar(T1000 + P, "1702.00", 1));
    quote
        .push(vec![update("600519", vec![bar(T1000 + P, "1702.00", 1)])])
        .await;
    assert_eq!(a2.data("600519").await.close, px("1702.00"));
    assert!(quote.ops(ControlOp::Remove).is_empty());
    // At most three symbols per connection here; other markets and shapes are refused.
    let r = a2.subscribe(&["000001", "300750", "600000", "EURUSD"], false).await;
    assert_eq!(symbols(&r), ["000001", "300750", "600519"]);
    let reasons: Vec<(String, u8)> = r.rejected.iter().map(|x| (x.item.symbol.clone(), x.reason)).collect();
    assert_eq!(
        reasons,
        vec![
            ("EURUSD".to_string(), MarketRejectReason::UnknownSymbol.as_u8()),
            ("600000".to_string(), MarketRejectReason::ConnectionLimit.as_u8())
        ]
    );
    quote.wait_set(&["000001", "300750", "600519"]).await;
    // A request for another account is refused (2206).
    let request_id = a2.id();
    a2.send(Upstream::MarketSubscribe(MarketSubscribe {
        full_account: fa("B0010000002"),
        request_id,
        replace: false,
        items: vec![cna("600000")],
    }))
    .await;
    let rej = a2
        .wait("2206", |d| match d {
            Downstream::Reject(r) if r.client_ref == request_id => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!((rej.code, rej.ref_msg_type), (2206, 0x20));
    // Closing the last connection removes everything at once.
    drop(a1);
    drop(a2);
    quote.wait_set(&[]).await;
    gw.shutdown().await;
}

/// While kunlun-quote is away, subscriptions work locally and clients are told; when it
/// is back, the union is synchronised and pushes flow again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quote_outage_is_announced_and_the_union_resynchronised() {
    // Reconcile every second, so a stopped quote service is noticed quickly.
    let (gw, ca, _dispatch, mut quote) = setup(|c| c.market.resync_ms = 1_000).await;
    quote.store("600519", bar(T1000, "1700.00", 1));
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    c.subscribe(&["600519"], false).await;
    c.data("600519").await;
    quote.wait_set(&["600519"]).await;

    quote.stop().await;
    let n = c.notice(QUOTE_UNAVAILABLE_TEXT).await;
    assert_eq!((n.kind, n.market), (2, None));
    // Meanwhile: subscribe and unsubscribe are answered, and the notice follows a subscription.
    assert_eq!(symbols(&c.subscribe(&["000001"], false).await), ["000001", "600519"]);
    c.notice(QUOTE_UNAVAILABLE_TEXT).await;
    assert_eq!(symbols(&c.unsubscribe(&["600519"]).await), ["000001"]);

    // Back (a restart: next epoch, the old set still stored): a sync of the union aligns it.
    quote.store("000001", bar(T1000, "11.50", 1));
    quote.start_again().await;
    quote.wait_set(&["000001"]).await;
    c.notice(QUOTE_AVAILABLE_TEXT).await;
    assert_eq!(c.data("000001").await.close, px("11.50"));
    let last_sync = quote.ops(ControlOp::Sync).last().cloned().unwrap();
    assert_eq!(last_sync, vec!["000001".to_string()]);
    quote
        .push(vec![update("000001", vec![bar(T1000 + P, "11.60", 1)])])
        .await;
    assert_eq!(c.data("000001").await.close, px("11.60"));
    gw.shutdown().await;
}

/// A request before the login answer is refused (2205); more requests
/// per second than allowed are refused (6001); the connection keeps working.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_before_the_login_answer_and_over_the_rate_are_refused() {
    let (gw, ca, dispatch, quote) = setup(|c| c.market.max_requests_per_sec = 2).await;
    dispatch.answer_logins.send_replace(false);
    let mut c = Client::open(&gw, &ca, "A0010000001", false).await;
    let request_id = c.id();
    c.send(Upstream::MarketSubscribe(MarketSubscribe {
        full_account: c.account,
        request_id,
        replace: false,
        items: vec![cna("600519")],
    }))
    .await;
    let rej = c
        .wait("2205", |d| match d {
            Downstream::Reject(r) if r.client_ref == request_id => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(rej.code, 2205);
    dispatch.answer_logins.send_replace(true);
    c.wait("login", |d| {
        matches!(d, Downstream::LoginResponse(r) if r.accepted).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    // Two per second: the third request at once is refused.
    let ids: Vec<u32> = (0..3).map(|_| c.id()).collect();
    for id in &ids {
        c.send(Upstream::MarketSubscribe(MarketSubscribe {
            full_account: c.account,
            request_id: *id,
            replace: false,
            items: vec![cna("600519")],
        }))
        .await;
    }
    c.response(ids[0]).await;
    c.response(ids[1]).await;
    let rej = c
        .wait("6001", |d| match d {
            Downstream::Reject(r) if r.client_ref == ids[2] => Some(r.clone()),
            _ => None,
        })
        .await;
    assert_eq!(rej.code, 6001);
    quote.wait_set(&["600519"]).await;
    // Market-data requests never reached dispatch.
    assert!(dispatch.upstream(0).is_empty(), "{:?}", dispatch.upstream(0));
    gw.shutdown().await;
}

/// Without `[market]` the gateway relays as a pure front end: market-data requests go to dispatch
/// unchanged and the downlink is a byte copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_market_everything_is_relayed_unchanged() {
    let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw, ca) = gateway(fake.local_addr().unwrap(), None, |_| {}).await;
    assert!(gw.gateway.market.is_none());
    let mut client = tls_connect(gw.addr, &ca).await;
    let login = Upstream::Login(Login {
        full_account: fa("A0010000001"),
        credential: Credential::Password("pw".into()),
    })
    .to_frame()
    .unwrap();
    let sub = Upstream::MarketSubscribe(MarketSubscribe {
        full_account: fa("A0010000001"),
        request_id: 1,
        replace: false,
        items: vec![cna("600519")],
    })
    .to_frame()
    .unwrap();
    client.write_all(&login).await.unwrap();
    client.write_all(&sub).await.unwrap();
    client.flush().await.unwrap();
    let (mut d, _) = tokio::time::timeout(WAIT, fake.accept()).await.unwrap().unwrap();
    let mut hdr = [0u8; RELAY_HEADER_LEN];
    d.read_exact(&mut hdr).await.unwrap();
    assert_eq!(read_frame(&mut d).await.unwrap(), login);
    assert_eq!(read_frame(&mut d).await.unwrap(), sub, "relayed to dispatch unchanged");
    d.write_all(b"raw-bytes").await.unwrap();
    let mut got = [0u8; 9];
    tokio::time::timeout(WAIT, client.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&got, b"raw-bytes", "the downlink is a byte copy");
    gw.shutdown().await;
}
