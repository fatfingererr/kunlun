//! Instrument master pages through a real gateway (TLS, `[instruments]` enabled) between raw
//! protocol clients, a stand-in dispatch relay, a stand-in kunlun-data (K23) and, for the notices,
//! a stand-in quote service (K22).
//!
//! The scenarios follow the gateway's rules for `0x23 InstrumentsRequest`: pages asked from
//! kunlun-data with the gateway's own request numbers and the byte budget of a client page,
//! client-driven paging by cursor and revision, kunlun-data's own results passed through with the
//! day's head, the query rules answered without asking kunlun-data, login and account checks, the
//! per-connection limits (`rate_limited`), every way of not getting an answer from kunlun-data
//! (`unavailable`), the notice `InstrumentsUpdated` to every logged-in connection, and the original
//! 4004 path with `[instruments]` off.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::instrument::{
    InstrumentsPage, InstrumentsQuery, InstrumentsResult, PageHead, INSTRUMENTS_MAX_PAGE_BYTES,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::instrument::{DayStatus, Flags, InstrumentPhase, InstrumentRow, InstrumentsHead};
use kunlun_common::market::Market;
use kunlun_common::quote::sub::{
    MarketEvent, MarketPhase, MarketSchedule, QuoteControl, QuoteControlAck, QuoteEventBatch, FEATURE_INSTRUMENTS,
};
use kunlun_common::redundant_channel_config::RedundantChannelOverrideToml;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer, SessionPushHandle};
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_common::wire::client::{
    ClientCodec, Credential, Downstream, InstrumentsRequest, InstrumentsResponse, Login, LoginResponse, MarketItem,
    MarketSubscribe, Upstream,
};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::relay_header::RELAY_HEADER_LEN;
use kunlun_gateway::server::{start_with_tls, RunningGateway};
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::codec::Framed;

const WAIT: Duration = Duration::from_secs(10);
/// 2026-11-12 08:00 Shanghai.
const PUBLISHED: i64 = 1_794_441_600_000_000;

fn fa(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Twenty-four shares of the Shanghai main board, `600000` … `600023`.
fn master() -> Vec<InstrumentRow> {
    (0..24)
        .map(|i| InstrumentRow {
            symbol: format!("{:06}", 600_000 + i),
            exchange: 1,
            board: 1,
            name: if i == 2 {
                "万  科Ａ".into()
            } else {
                format!("测试{i:02}")
            },
            status: 1,
            flags: if i == 3 {
                Flags::NEW_LISTING.with(Flags::NO_LIMIT)
            } else {
                Flags::NONE
            },
            prev_close_m: Some(1_000 + i64::from(i)),
            limit_up_m: (i != 3).then_some(1_100 + i64::from(i)),
            limit_down_m: (i != 3).then_some(900 + i64::from(i)),
            limit_source: 2,
            limit_pct: (i != 3).then_some(10),
            min_qty: 100,
            qty_step: 100,
            list_date: Some(19_991_110),
            total_shares: Some(29_352_177_375),
            float_shares: Some(29_352_177_375),
            industry: Some("银行Ⅱ".into()),
        })
        .collect()
}

fn head(rev: u32) -> PageHead {
    PageHead {
        trading_day: 20261112,
        rev,
        phase: Some(InstrumentPhase::Confirmed),
        total: 24,
        published_us: PUBLISHED,
        latest_day: 20261112,
        latest_status: Some(DayStatus::Ready),
    }
}

// ---------------------------------------------------------------------------
// Stand-in kunlun-data
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Answer pages from the stored rows.
    Answer,
    /// Refuse with an error reply.
    ErrorReply,
    /// Never answer.
    Silent,
}

struct DataState {
    rows: Vec<InstrumentRow>,
    rev: u32,
    queries: Vec<InstrumentsQuery>,
    delay: Duration,
    mode: Mode,
}

/// Answers `[0x11][InstrumentsQuery]` like kunlun-data: one day (2026-11-12) at revision `rev`,
/// keyset pages of its rows read with `limit + 1`, `changed` and `not_found` with the head.
struct FakeData {
    addr: String,
    state: Arc<Mutex<DataState>>,
    server: Option<RedundantTcpServer>,
}

fn answer_query(s: &DataState, q: &InstrumentsQuery) -> InstrumentsPage {
    let head = head(s.rev);
    if q.trading_day != 0 && q.trading_day != head.trading_day {
        let mut p = InstrumentsPage::empty(
            q.request_id,
            InstrumentsResult::NotFound,
            None,
            &q.cursor,
            format!("day {} is not stored", q.trading_day),
        );
        p.latest_day = head.latest_day;
        p.latest_status = head.latest_status;
        return p;
    }
    if q.rev != 0 && q.rev != head.rev {
        return InstrumentsPage::empty(
            q.request_id,
            InstrumentsResult::Changed,
            Some(&head),
            "",
            "another revision",
        );
    }
    let limit = q.effective_limit(2_000);
    let rows: Vec<InstrumentRow> = s
        .rows
        .iter()
        .filter(|r| r.symbol.as_str() > q.cursor.as_str())
        .take(limit as usize + 1)
        .cloned()
        .collect();
    InstrumentsPage::from_rows(q, &head, rows, limit)
}

impl FakeData {
    async fn start() -> Self {
        let port = free_port();
        let state = Arc::new(Mutex::new(DataState {
            rows: master(),
            rev: 2,
            queries: Vec::new(),
            delay: Duration::ZERO,
            mode: Mode::Answer,
        }));
        let addr = format!("127.0.0.1:{port}");
        let server = Self::bind(&addr, state.clone()).await;
        Self {
            addr,
            state,
            server: Some(server),
        }
    }

    async fn bind(addr: &str, state: Arc<Mutex<DataState>>) -> RedundantTcpServer {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
            match RedundantTcpServer::bind(addr, tx, 1, 5, "data    ").await {
                Ok(server) => {
                    let st = state.clone();
                    tokio::spawn(async move {
                        while let Some(p) = rx.recv().await {
                            let st = st.clone();
                            tokio::spawn(async move {
                                let DataQuery::CnaInstruments(q) = DataQuery::decode(&p.payload).unwrap() else {
                                    panic!("the gateway sends instrument queries only");
                                };
                                let (delay, mode, page) = {
                                    let mut s = st.lock().unwrap();
                                    s.queries.push(q.clone());
                                    (s.delay, s.mode, answer_query(&s, &q))
                                };
                                tokio::time::sleep(delay).await;
                                match mode {
                                    Mode::Answer => {
                                        let _ = p
                                            .committer
                                            .commit_with_reply(p.seq, STATUS_OK, &page.encode().unwrap())
                                            .await;
                                    }
                                    Mode::ErrorReply => {
                                        let _ = p
                                            .committer
                                            .commit_with_reply(p.seq, STATUS_ERR, b"peer not allowed")
                                            .await;
                                    }
                                    Mode::Silent => {}
                                }
                            });
                        }
                    });
                    return server;
                }
                Err(e) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "fake data cannot listen on {addr}: {e}"
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    fn set(&self, mode: Mode, delay: Duration) {
        let mut s = self.state.lock().unwrap();
        s.mode = mode;
        s.delay = delay;
    }

    fn publish(&self, rev: u32) {
        self.state.lock().unwrap().rev = rev;
    }

    fn queries(&self) -> Vec<InstrumentsQuery> {
        self.state.lock().unwrap().queries.clone()
    }

    async fn stop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown().await;
        }
    }

    async fn start_again(&mut self) {
        self.server = Some(Self::bind(&self.addr, self.state.clone()).await);
    }
}

// ---------------------------------------------------------------------------
// Stand-in quote service
// ---------------------------------------------------------------------------

#[derive(Default)]
struct QuoteState {
    next_seq: u64,
    controls: Vec<QuoteControl>,
    push: Option<Arc<SessionPushHandle>>,
}

/// Answers every control request with an empty acknowledgment and keeps the session to push to.
struct FakeQuote {
    state: Arc<Mutex<QuoteState>>,
    _server: RedundantTcpServer,
}

impl FakeQuote {
    async fn start(port: u16) -> Self {
        let state = Arc::new(Mutex::new(QuoteState {
            next_seq: 1,
            ..QuoteState::default()
        }));
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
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
                    QuoteControlAck {
                        request_id: req.request_id,
                        server_epoch: 1,
                        next_push_seq: s.next_seq,
                        schedules: vec![MarketSchedule {
                            market: 2,
                            cycle_s: 300,
                            bar_period_s: 300,
                            state: MarketPhase::Open,
                            fresh_until_us: 0,
                            session_closed_day: None,
                        }],
                        ..QuoteControlAck::default()
                    }
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap())
                    .await;
            }
        });
        Self { state, _server: server }
    }

    fn controls(&self) -> Vec<QuoteControl> {
        self.state.lock().unwrap().controls.clone()
    }

    async fn push(&self, events: Vec<MarketEvent>) {
        let (handle, batch) = {
            let mut s = self.state.lock().unwrap();
            let batch = QuoteEventBatch {
                server_epoch: 1,
                push_seq: s.next_seq,
                events,
            };
            s.next_seq += 1;
            (s.push.clone().expect("a session to push to"), batch)
        };
        handle.push(&batch.encode().unwrap()).await.unwrap();
    }
}

// ---------------------------------------------------------------------------
// Stand-in dispatch relay
// ---------------------------------------------------------------------------

async fn read_frame<R: AsyncReadExt + Unpin>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr).await?;
    let mut out = hdr.to_vec();
    out.resize(4 + u32::from_be_bytes(hdr) as usize, 0);
    r.read_exact(&mut out[4..]).await?;
    Ok(out)
}

/// Accepts relay connections, answers each Login with an accepted LoginResponse for the same
/// account (once `answer_logins` allows it), and records the frames that follow.
struct FakeDispatch {
    addr: SocketAddr,
    ups: Arc<Mutex<Vec<Vec<u8>>>>,
    answer_logins: watch::Sender<bool>,
}

impl FakeDispatch {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ups: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let u = ups.clone();
        let (answer_logins, gate) = watch::channel(true);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let u = u.clone();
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
                    while let Ok(f) = read_frame(&mut s).await {
                        u.lock().unwrap().push(f);
                    }
                });
            }
        });
        Self {
            addr,
            ups,
            answer_logins,
        }
    }

    fn upstream(&self) -> Vec<Vec<u8>> {
        self.ups.lock().unwrap().clone()
    }
}

// ---------------------------------------------------------------------------
// Gateway and raw clients
// ---------------------------------------------------------------------------

fn fast_channel(cfg: &mut GatewayConfig, label: &str) {
    cfg.redundant_channel.overrides.insert(
        label.into(),
        RedundantChannelOverrideToml {
            slot_count: Some(1),
            reconnect_backoff_initial_us: Some(50_000),
            reconnect_backoff_max_us: Some(300_000),
            ..RedundantChannelOverrideToml::default()
        },
    );
}

async fn gateway(
    dispatch: SocketAddr,
    data: Option<&str>,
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
    if let Some(addr) = data {
        cfg.instruments.enabled = true;
        cfg.instruments.data_addr = addr.to_string();
        cfg.instruments.request_timeout_ms = 1_000;
        cfg.instruments.max_pages_per_sec = 100;
        fast_channel(&mut cfg, "gateway_data");
    }
    tweak(&mut cfg);
    let gw = start_with_tls(cfg, Some(acceptor_from_der(dev.chain, dev.key).unwrap()), None)
        .await
        .unwrap();
    if data.is_some() {
        wait_data_link(&gw).await;
    }
    (gw, ca)
}

/// Waits until the gateway's link to kunlun-data is up: a page asked for before it is answered
/// `unavailable`, which a test that expects a page must not see.
async fn wait_data_link(gw: &RunningGateway) {
    let channel = gw
        .gateway
        .instruments
        .as_ref()
        .expect("[instruments] enabled")
        .channel()
        .clone();
    let deadline = tokio::time::Instant::now() + WAIT;
    while !channel.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-data never came up"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn with_market(cfg: &mut GatewayConfig, quote_port: u16) {
    cfg.market.enabled = true;
    cfg.market.quote_addr = format!("127.0.0.1:{quote_port}");
    cfg.market.request_timeout_ms = 1_000;
    cfg.market.max_requests_per_sec = 100;
    fast_channel(cfg, "gateway_quote");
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
}

impl Client {
    async fn login(gw: &RunningGateway, ca: &str, account: &str) -> Self {
        let io = Framed::new(tls_connect(gw.addr, ca).await, ClientCodec);
        let mut c = Self {
            io,
            account: fa(account),
            next_id: 0,
        };
        c.send(Upstream::Login(Login {
            full_account: c.account,
            credential: Credential::Password("pw".into()),
        }))
        .await;
        match c.next().await {
            Downstream::LoginResponse(r) if r.accepted => {}
            other => panic!("expected the login answer, got {other:?}"),
        }
        c
    }

    async fn send(&mut self, up: Upstream) {
        self.io.send(&up).await.unwrap();
    }

    async fn next(&mut self) -> Downstream {
        tokio::time::timeout(WAIT, self.io.next())
            .await
            .expect("a frame in time")
            .expect("open")
            .expect("a whole frame")
    }

    fn request(&mut self, trading_day: u32, rev: u32, cursor: &str, limit: u16) -> InstrumentsRequest {
        self.next_id += 1;
        InstrumentsRequest {
            full_account: self.account,
            request_id: self.next_id,
            market: Market::CnA,
            trading_day,
            rev,
            cursor: cursor.into(),
            limit,
        }
    }

    async fn page(&mut self, req: InstrumentsRequest) -> InstrumentsResponse {
        let id = req.request_id;
        self.send(Upstream::InstrumentsRequest(req)).await;
        match self.next().await {
            Downstream::InstrumentsResponse(r) => {
                assert_eq!(r.request_id, id, "the answer echoes the request");
                r
            }
            other => panic!("expected an instruments response, got {other:?}"),
        }
    }

    /// One page of the next request asked with these fields.
    async fn ask(&mut self, trading_day: u32, rev: u32, cursor: &str, limit: u16) -> InstrumentsResponse {
        let req = self.request(trading_day, rev, cursor, limit);
        self.page(req).await
    }
}

fn result(r: &InstrumentsResponse) -> InstrumentsResult {
    r.instruments_result().expect("a known result")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_come_from_data_and_the_client_drives_cursor_and_revision() {
    let dispatch = FakeDispatch::start().await;
    let data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |_| {}).await;
    assert!(gw.gateway.instruments.is_some() && gw.gateway.bars.is_none());
    let mut c = Client::login(&gw, &ca, "A0010000001").await;

    // The whole master in pages of ten: 10, 10, 4, the revision of the first page held.
    let mut req = c.request(0, 0, "", 10);
    let mut sizes = Vec::new();
    let mut codes = Vec::new();
    loop {
        let page = c.page(req.clone()).await;
        assert_eq!(result(&page), InstrumentsResult::Ok);
        assert_eq!(
            (
                page.market,
                page.trading_day,
                page.rev,
                page.phase,
                page.total,
                page.px_scale
            ),
            (2, 20261112, 2, 2, 24, 2)
        );
        assert_eq!(
            (page.latest_day, page.latest_status, page.published_us),
            (20261112, 2, PUBLISHED)
        );
        sizes.push(page.items.len());
        codes.extend(page.items.iter().map(|i| i.symbol.clone()));
        if !page.has_more {
            break;
        }
        req = InstrumentsRequest {
            rev: page.rev,
            cursor: page.next_cursor.clone(),
            ..c.request(page.trading_day, 0, "", 10)
        };
    }
    assert_eq!(sizes, [10, 10, 4]);
    assert_eq!(codes, master().iter().map(|r| r.symbol.clone()).collect::<Vec<_>>());
    // Rows travel with their codes, names and prices; absent limits stay absent.
    let page = c.ask(0, 0, "600001", 2).await;
    assert_eq!(page.items[0].name, "万  科Ａ");
    let new = &page.items[1];
    assert_eq!(
        (
            new.symbol.as_str(),
            new.limit_up_m,
            new.limit_down_m,
            new.limit_pct,
            new.prev_close_m
        ),
        ("600003", None, None, 0, Some(1_003))
    );
    assert!(new.flags.contains(Flags::NO_LIMIT));

    // kunlun-data got the gateway's own request numbers, the client's cursor and revision, and
    // the byte budget of a client page.
    let qs = data.queries();
    let ids: Vec<u64> = qs.iter().map(|q| q.request_id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "one number per query: {ids:?}");
    assert!(qs.iter().all(|q| q.max_bytes == INSTRUMENTS_MAX_PAGE_BYTES));
    assert_eq!(
        (qs[1].cursor.as_str(), qs[1].rev, qs[1].trading_day, qs[1].limit),
        ("600009", 2, 20261112, 10)
    );
    let asked = qs.len();

    // A new revision between two pages: changed, carrying the current revision.
    data.publish(3);
    let page = c.ask(20261112, 2, "600009", 10).await;
    assert_eq!(
        (result(&page), page.rev, page.items.len(), page.has_more),
        (InstrumentsResult::Changed, 3, 0, false)
    );
    // A day kunlun-data does not hold: not_found, still saying how the newest day stands.
    let page = c.ask(20261111, 0, "", 0).await;
    assert_eq!(
        (result(&page), page.latest_day, page.latest_status),
        (InstrumentsResult::NotFound, 20261112, 2)
    );
    let asked = asked + 2;

    // The query rules are answered here, without asking kunlun-data.
    let cases = [
        (
            InstrumentsRequest {
                market: Market::Fx,
                ..c.request(0, 0, "", 0)
            },
            InstrumentsResult::Invalid,
        ),
        (c.request(20261340, 0, "", 0), InstrumentsResult::Invalid),
    ];
    for (req, want) in cases {
        let page = c.page(req).await;
        assert_eq!((result(&page), page.items.len(), page.has_more), (want, 0, false));
    }
    assert_eq!(data.queries().len(), asked);

    // Another account's request, and a malformed one, are rejected.
    let other = InstrumentsRequest {
        full_account: fa("B0010000002"),
        ..c.request(0, 0, "", 0)
    };
    c.send(Upstream::InstrumentsRequest(other.clone())).await;
    assert!(
        matches!(c.next().await, Downstream::Reject(r) if r.code == 2206 && r.ref_msg_type == 0x23 && r.client_ref == other.request_id)
    );
    let mut bad = Upstream::InstrumentsRequest(c.request(0, 0, "", 0)).to_frame().unwrap();
    let cursor_len_at = 4 + 1 + 11 + 4 + 1 + 4 + 4;
    bad[cursor_len_at] = 0x40;
    c.io.get_mut().write_all(&bad).await.unwrap();
    assert!(matches!(c.next().await, Downstream::Reject(r) if r.code == 4005 && r.ref_msg_type == 0x23));
    // Nothing of it reached dispatch.
    assert!(dispatch.upstream().is_empty());
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_before_the_login_answer_and_over_the_limits_are_refused() {
    let dispatch = FakeDispatch::start().await;
    let mut data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |cfg| {
        cfg.instruments.max_pages_per_sec = 2;
        cfg.instruments.max_inflight_per_session = 4;
    })
    .await;

    // Two per second: the third at once is rate limited (answered, not rejected).
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let reqs: Vec<InstrumentsRequest> = (0..3).map(|_| c.request(0, 0, "", 0)).collect();
    for r in &reqs {
        c.send(Upstream::InstrumentsRequest(r.clone())).await;
    }
    let mut got = Vec::new();
    for _ in 0..3 {
        match c.next().await {
            Downstream::InstrumentsResponse(r) => got.push((r.request_id, result(&r))),
            other => panic!("{other:?}"),
        }
    }
    got.sort_unstable_by_key(|(id, _)| *id);
    assert_eq!(
        got,
        [
            (1, InstrumentsResult::Ok),
            (2, InstrumentsResult::Ok),
            (3, InstrumentsResult::RateLimited)
        ]
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        result(&c.ask(0, 0, "", 0).await),
        InstrumentsResult::Ok,
        "the bucket refills"
    );
    drop(c);
    gw.shutdown().await;

    // One open request per connection: a second one while kunlun-data is slow is rate limited.
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |_| {}).await;
    data.set(Mode::Answer, Duration::from_millis(400));
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let slow = c.request(0, 0, "", 0);
    let second = c.request(0, 0, "", 0);
    c.send(Upstream::InstrumentsRequest(slow.clone())).await;
    c.send(Upstream::InstrumentsRequest(second.clone())).await;
    match c.next().await {
        Downstream::InstrumentsResponse(r) => assert_eq!(
            (r.request_id, result(&r)),
            (second.request_id, InstrumentsResult::RateLimited)
        ),
        other => panic!("{other:?}"),
    }
    match c.next().await {
        Downstream::InstrumentsResponse(r) => assert_eq!(
            (r.request_id, result(&r), r.items.len()),
            (slow.request_id, InstrumentsResult::Ok, 24)
        ),
        other => panic!("{other:?}"),
    }
    data.set(Mode::Answer, Duration::ZERO);

    // A request before the login answer is rejected with 2205.
    dispatch.answer_logins.send_replace(false);
    let io = Framed::new(tls_connect(gw.addr, &ca).await, ClientCodec);
    let mut early = Client {
        io,
        account: fa("A0010000002"),
        next_id: 0,
    };
    early
        .send(Upstream::Login(Login {
            full_account: early.account,
            credential: Credential::Password("pw".into()),
        }))
        .await;
    let req = early.request(0, 0, "", 0);
    early.send(Upstream::InstrumentsRequest(req)).await;
    assert!(
        matches!(early.next().await, Downstream::Reject(r) if r.code == 2205 && r.ref_msg_type == 0x23 && r.client_ref == 1)
    );
    dispatch.answer_logins.send_replace(true);
    assert!(matches!(early.next().await, Downstream::LoginResponse(r) if r.accepted));
    assert_eq!(
        result(&early.ask(0, 0, "", 0).await),
        InstrumentsResult::Ok,
        "answered once logged in"
    );
    gw.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_answer_from_data_is_unavailable() {
    let dispatch = FakeDispatch::start().await;
    let mut data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |cfg| {
        cfg.instruments.request_timeout_ms = 300
    })
    .await;
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while result(&c.ask(0, 0, "", 0).await) != InstrumentsResult::Ok {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-data never came up"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // An error reply, and no reply in time.
    for (mode, why) in [(Mode::ErrorReply, "error reply"), (Mode::Silent, "no reply")] {
        data.set(mode, Duration::ZERO);
        let started = std::time::Instant::now();
        let page = c.ask(0, 0, "600005", 0).await;
        assert_eq!(
            (
                result(&page),
                page.items.len(),
                page.has_more,
                page.next_cursor.as_str()
            ),
            (InstrumentsResult::Unavailable, 0, false, "600005"),
            "{why}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{why}: answered within the request timeout"
        );
    }
    data.set(Mode::Answer, Duration::ZERO);

    // kunlun-data down: unavailable; back: pages again.
    data.stop().await;
    assert_eq!(result(&c.ask(0, 0, "", 0).await), InstrumentsResult::Unavailable);
    data.start_again().await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let page = c.ask(0, 0, "", 0).await;
        if result(&page) == InstrumentsResult::Ok {
            assert_eq!(page.items.len(), 24);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "kunlun-data never came back");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_versions_are_announced_to_every_logged_in_connection() {
    let dispatch = FakeDispatch::start().await;
    let data = FakeData::start().await;
    let quote_port = free_port();
    let quote = FakeQuote::start(quote_port).await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |cfg| with_market(cfg, quote_port)).await;
    eventually("the subscription declares the instruments feature", || {
        !quote.controls().is_empty()
    })
    .await;
    assert!(
        quote.controls().iter().all(|c| c.features == [FEATURE_INSTRUMENTS]),
        "{:?}",
        quote.controls()
    );

    // One connection watches a symbol, the other watches nothing: both are told.
    let mut watching = Client::login(&gw, &ca, "A0010000001").await;
    let mut idle = Client::login(&gw, &ca, "A0010000002").await;
    watching
        .send(Upstream::MarketSubscribe(MarketSubscribe {
            full_account: watching.account,
            request_id: 50,
            replace: false,
            items: vec![MarketItem::new(Market::CnA, "600519")],
        }))
        .await;
    assert!(matches!(watching.next().await, Downstream::SubscribeResponse(r) if r.request_id == 50));
    eventually("the subscribe reached the quote service", || {
        quote
            .controls()
            .iter()
            .any(|c| c.items.iter().any(|i| i.symbol == "600519"))
    })
    .await;
    let head = InstrumentsHead {
        market: 2,
        trading_day: 20261112,
        rev: 2,
        phase: InstrumentPhase::Confirmed,
        rows: 5310,
        published_us: PUBLISHED,
        limit_computed: 0,
        mismatch: 3,
    };
    quote.push(vec![MarketEvent::instruments(head.clone())]).await;
    for c in [&mut watching, &mut idle] {
        match c.next().await {
            Downstream::MarketNotice(n) => {
                assert_eq!(
                    (n.kind, n.market, n.state, n.symbol.as_str(), n.until_us),
                    (6, Some(Market::CnA), 0, "", PUBLISHED)
                );
                assert_eq!(n.text, "instruments day=20261112 rev=2 phase=confirmed rows=5310");
            }
            other => panic!("expected the notice, got {other:?}"),
        }
    }
    // Pages are still served beside the notices.
    assert_eq!(idle.ask(0, 0, "", 0).await.items.len(), 24);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_instruments_a_request_takes_the_original_4004_path() {
    // [bars] alone: the request reaches dispatch unchanged (which rejects it with 4004).
    let dispatch = FakeDispatch::start().await;
    let (gw, ca) = gateway(dispatch.addr, None, |cfg| {
        cfg.bars.enabled = true;
        cfg.bars.data_addr = format!("127.0.0.1:{}", free_port());
    })
    .await;
    assert!(gw.gateway.instruments.is_none());
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let req = Upstream::InstrumentsRequest(c.request(0, 0, "", 0));
    c.send(req.clone()).await;
    eventually("the request reached dispatch", || !dispatch.upstream().is_empty()).await;
    assert_eq!(dispatch.upstream(), vec![req.to_frame().unwrap()]);
    gw.shutdown().await;

    // [market] on, [instruments] off: the gateway rejects it with 4004 itself, and the
    // subscription declares no feature.
    let quote_port = free_port();
    let quote = FakeQuote::start(quote_port).await;
    let dispatch = FakeDispatch::start().await;
    let (gw, ca) = gateway(dispatch.addr, None, |cfg| with_market(cfg, quote_port)).await;
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let req = c.request(0, 0, "", 0);
    c.send(Upstream::InstrumentsRequest(req.clone())).await;
    assert!(
        matches!(c.next().await, Downstream::Reject(r) if r.code == 4004 && r.ref_msg_type == 0x23 && r.client_ref == req.request_id)
    );
    eventually("the subscription started", || !quote.controls().is_empty()).await;
    assert!(quote.controls().iter().all(|c| c.features.is_empty()));
    assert!(dispatch.upstream().is_empty());
    gw.shutdown().await;
}
