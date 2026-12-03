//! Bar pages through a real gateway (TLS, `[bars]` enabled) between raw protocol clients, a
//! stand-in dispatch relay and a stand-in kunlun-data (K23).
//!
//! The scenarios follow the gateway's rules for `0x22 BarsRequest`: pages asked from kunlun-data
//! with the gateway's own request numbers and the page size settled, client-driven paging by the
//! cursor, the query rules answered without asking kunlun-data, login and account checks, the
//! per-connection limits (`rate_limited`), every way of not getting an answer from kunlun-data
//! (`unavailable`), and the relay with `[bars]` off (the request reaches dispatch unchanged).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, DataQuery};
use kunlun_common::market::{Market, Price};
use kunlun_common::quote::cna::CnaBar;
use kunlun_common::redundant_channel_config::RedundantChannelOverrideToml;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_common::wire::client::{
    BarsRequest, BarsResponse, ClientCodec, Credential, Downstream, Login, LoginResponse, MarketItem, MarketSubscribe,
    Upstream,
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
/// 2026-11-02 09:30 Shanghai.
const OPEN: i64 = 1_793_583_000_000_000;
const P: i64 = 300_000_000;

fn fa(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

/// The morning of 2026-11-02: 24 complete bars, 09:35 ... 11:30.
fn morning() -> Vec<CnaBar> {
    (1..=24)
        .map(|i| CnaBar {
            bar_end_us: OPEN + i * P,
            open: "1700.00".into(),
            high: format!("17{:02}.50", i),
            low: "1699.00".into(),
            close: format!("1700.{:02}", i),
            volume: 100 * u64::try_from(i).unwrap(),
            is_final: true,
            rev: 1,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Stand-in kunlun-data
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Answer pages from the stored bars.
    Answer,
    /// Refuse with an error reply.
    ErrorReply,
    /// Never answer.
    Silent,
}

struct DataState {
    bars: Vec<CnaBar>,
    queries: Vec<BarsQuery>,
    delay: Duration,
    mode: Mode,
}

/// Answers `[0x11][BarsQuery]` like kunlun-data: keyset pages of its bars read with `limit + 1`.
struct FakeData {
    addr: String,
    state: Arc<Mutex<DataState>>,
    server: Option<RedundantTcpServer>,
}

impl FakeData {
    async fn start() -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let state = Arc::new(Mutex::new(DataState {
            bars: morning(),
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
                                let DataQuery::CnaBars(q) = DataQuery::decode(&p.payload).unwrap() else {
                                    panic!("the gateway sends bar queries only");
                                };
                                let (delay, mode, page) = {
                                    let mut s = st.lock().unwrap();
                                    s.queries.push(q.clone());
                                    let limit = q.effective_limit(1_000);
                                    let rows: Vec<CnaBar> = s
                                        .bars
                                        .iter()
                                        .filter(|b| q.wants(b.bar_end_us))
                                        .take(usize::from(limit) + 1)
                                        .cloned()
                                        .collect();
                                    (s.delay, s.mode, BarsPage::from_rows(&q, rows, limit))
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

    fn queries(&self) -> Vec<BarsQuery> {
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
/// account, and records the frames that follow.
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

/// Waits until the gateway's link to kunlun-data is up: a request before it is answered
/// unavailable.
async fn wait_data_link(gw: &RunningGateway) {
    let channel = gw.gateway.bars.as_ref().expect("[bars] enabled").channel().clone();
    let deadline = tokio::time::Instant::now() + WAIT;
    while !channel.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-data never came up"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
        cfg.bars.enabled = true;
        cfg.bars.data_addr = addr.to_string();
        cfg.bars.request_timeout_ms = 1_000;
        cfg.bars.default_limit = 10;
        cfg.bars.max_pages_per_sec = 100;
        cfg.redundant_channel.overrides.insert(
            "gateway_data".into(),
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

    fn request(&mut self, from_us: i64, to_us: i64, cursor_us: i64, limit: u16) -> BarsRequest {
        self.next_id += 1;
        BarsRequest {
            full_account: self.account,
            request_id: self.next_id,
            market: Market::CnA,
            symbol: "600519".into(),
            period_s: 300,
            from_us,
            to_us,
            cursor_us,
            limit,
            include_forming: false,
        }
    }

    async fn page(&mut self, req: BarsRequest) -> BarsResponse {
        let id = req.request_id;
        self.send(Upstream::BarsRequest(req)).await;
        match self.next().await {
            Downstream::BarsResponse(r) => {
                assert_eq!(r.request_id, id, "the answer echoes the request");
                r
            }
            other => panic!("expected a bars response, got {other:?}"),
        }
    }
}

fn result(r: &BarsResponse) -> BarsResult {
    BarsResult::from_u8(r.result).expect("a known result")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_come_from_data_and_the_client_drives_the_cursor() {
    let dispatch = FakeDispatch::start().await;
    let data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |_| {}).await;
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    wait_data_link(&gw).await;

    // The morning in pages of the default size (10): 10, 10, 4.
    let (from, to) = (OPEN, OPEN + 24 * P);
    let mut cursor = 0;
    let mut sizes = Vec::new();
    let mut ends = Vec::new();
    loop {
        let req = c.request(from, to, cursor, 0);
        let page = c.page(req).await;
        assert_eq!(result(&page), BarsResult::Ok);
        sizes.push(page.bars.len());
        ends.extend(page.bars.iter().map(|b| b.bar_end_us));
        cursor = page.next_cursor_us;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(sizes, [10, 10, 4]);
    assert_eq!(ends, (1..=24).map(|i| OPEN + i * P).collect::<Vec<_>>());
    // Prices travel as Prices, volume in shares.
    let req = c.request(OPEN, OPEN + 2 * P, 0, 0);
    let page = c.page(req).await;
    let b = &page.bars[1];
    assert_eq!(
        (b.open, b.high, b.low, b.close, b.volume, b.is_final),
        (px("1700.00"), px("1702.50"), px("1699.00"), px("1700.02"), 200, true)
    );
    assert_eq!((page.next_cursor_us, page.has_more), (OPEN + 2 * P, false));

    // kunlun-data got the gateway's own request numbers and settled page sizes.
    let req = c.request(from, to, 0, 2_000);
    assert_eq!(c.page(req).await.bars.len(), 24);
    let qs = data.queries();
    let ids: Vec<u64> = qs.iter().map(|q| q.request_id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "one number per query: {ids:?}");
    assert_eq!(qs[0].limit, 10, "limit 0 is [bars] default_limit");
    assert_eq!(qs.last().unwrap().limit, 927, "capped by the byte budget of a frame");
    assert_eq!(
        (qs[1].cursor_us, qs[1].symbol.as_str(), qs[1].market, qs[1].period_s),
        (OPEN + 10 * P, "600519", 2, 300)
    );
    let asked = qs.len();

    // The query rules are answered here, without asking kunlun-data.
    let cases = [
        (
            BarsRequest {
                period_s: 60,
                ..c.request(from, to, 0, 0)
            },
            BarsResult::UnsupportedPeriod,
        ),
        (c.request(from + 1_000_000, to, 0, 0), BarsResult::InvalidRange),
        (c.request(to, from, 0, 0), BarsResult::InvalidRange),
        (c.request(from, to, to + P, 0), BarsResult::InvalidRange),
        (
            BarsRequest {
                market: Market::Fx,
                symbol: "EURUSD".into(),
                ..c.request(from, to, 0, 0)
            },
            BarsResult::UnknownSymbol,
        ),
    ];
    for (req, want) in cases {
        let cursor = req.cursor_us;
        let page = c.page(req).await;
        assert_eq!(
            (result(&page), page.bars.len(), page.has_more, page.next_cursor_us),
            (want, 0, false, cursor)
        );
    }
    assert_eq!(data.queries().len(), asked);
    // An empty range is an ok, complete page.
    let req = c.request(OPEN - 60 * P, OPEN, 0, 0);
    let page = c.page(req).await;
    assert_eq!(
        (result(&page), page.bars.len(), page.has_more),
        (BarsResult::Ok, 0, false)
    );

    // Another account's request, and a malformed one, are rejected.
    let other = BarsRequest {
        full_account: fa("B0010000002"),
        ..c.request(from, to, 0, 0)
    };
    c.send(Upstream::BarsRequest(other.clone())).await;
    assert!(
        matches!(c.next().await, Downstream::Reject(r) if r.code == 2206 && r.ref_msg_type == 0x22 && r.client_ref == other.request_id)
    );
    let mut bad = Upstream::BarsRequest(c.request(from, to, 0, 0)).to_frame().unwrap();
    let last = bad.len() - 1;
    bad[last] = 0x80;
    c.io.get_mut().write_all(&bad).await.unwrap();
    assert!(matches!(c.next().await, Downstream::Reject(r) if r.code == 4005 && r.ref_msg_type == 0x22));

    // With [market] off, market-data requests still go to dispatch; bar requests never do.
    let sub = Upstream::MarketSubscribe(MarketSubscribe {
        full_account: c.account,
        request_id: 99,
        replace: false,
        items: vec![MarketItem::new(Market::CnA, "600519")],
    });
    c.send(sub.clone()).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while dispatch.upstream().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the subscribe never reached dispatch"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        dispatch.upstream(),
        vec![sub.to_frame().unwrap()],
        "only the subscribe was relayed"
    );
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_before_the_login_answer_and_over_the_limits_are_refused() {
    let dispatch = FakeDispatch::start().await;
    let mut data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |cfg| {
        cfg.bars.max_pages_per_sec = 2;
        cfg.bars.max_inflight_per_session = 4;
    })
    .await;

    // Two per second: the third at once is rate limited (answered, not rejected).
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    wait_data_link(&gw).await;
    let reqs: Vec<BarsRequest> = (0..3).map(|_| c.request(OPEN, OPEN + 24 * P, 0, 0)).collect();
    for r in &reqs {
        c.send(Upstream::BarsRequest(r.clone())).await;
    }
    let mut got = Vec::new();
    for _ in 0..3 {
        match c.next().await {
            Downstream::BarsResponse(r) => got.push((r.request_id, result(&r))),
            other => panic!("{other:?}"),
        }
    }
    got.sort_unstable_by_key(|(id, _)| *id);
    assert_eq!(
        got,
        [(1, BarsResult::Ok), (2, BarsResult::Ok), (3, BarsResult::RateLimited)]
    );
    // The bucket refills.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let req = c.request(OPEN, OPEN + 24 * P, 0, 0);
    assert_eq!(result(&c.page(req).await), BarsResult::Ok);
    drop(c);

    // One open request per connection: a second one while kunlun-data is slow is rate limited,
    // and the connection keeps flowing meanwhile.
    gw.shutdown().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |cfg| {
        cfg.bars.max_inflight_per_session = 1;
    })
    .await;
    data.set(Mode::Answer, Duration::from_millis(400));
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    wait_data_link(&gw).await;
    let slow = c.request(OPEN, OPEN + 24 * P, 0, 0);
    let second = c.request(OPEN, OPEN + 24 * P, 0, 0);
    c.send(Upstream::BarsRequest(slow.clone())).await;
    c.send(Upstream::BarsRequest(second.clone())).await;
    match c.next().await {
        Downstream::BarsResponse(r) => {
            assert_eq!((r.request_id, result(&r)), (second.request_id, BarsResult::RateLimited))
        }
        other => panic!("{other:?}"),
    }
    match c.next().await {
        Downstream::BarsResponse(r) => assert_eq!(
            (r.request_id, result(&r), r.bars.len()),
            (slow.request_id, BarsResult::Ok, 10)
        ),
        other => panic!("{other:?}"),
    }
    data.set(Mode::Answer, Duration::ZERO);
    let req = c.request(OPEN, OPEN + 24 * P, 0, 0);
    assert_eq!(result(&c.page(req).await), BarsResult::Ok, "the slot is free again");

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
    let req = early.request(OPEN, OPEN + P, 0, 0);
    early.send(Upstream::BarsRequest(req)).await;
    assert!(
        matches!(early.next().await, Downstream::Reject(r) if r.code == 2205 && r.ref_msg_type == 0x22 && r.client_ref == 1)
    );
    dispatch.answer_logins.send_replace(true);
    assert!(matches!(early.next().await, Downstream::LoginResponse(r) if r.accepted));
    let req = early.request(OPEN, OPEN + P, 0, 0);
    assert_eq!(
        result(&early.page(req).await),
        BarsResult::Ok,
        "answered once logged in"
    );
    gw.shutdown().await;
    data.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_answer_from_data_is_unavailable() {
    let dispatch = FakeDispatch::start().await;
    let mut data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, Some(&data.addr), |cfg| cfg.bars.request_timeout_ms = 300).await;
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let range = (OPEN, OPEN + 24 * P);
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let req = c.request(range.0, range.1, 0, 0);
        if result(&c.page(req).await) == BarsResult::Ok {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link to kunlun-data never came up"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // An error reply, and no reply in time.
    for (mode, why) in [(Mode::ErrorReply, "error reply"), (Mode::Silent, "no reply")] {
        data.set(mode, Duration::ZERO);
        let req = c.request(range.0, range.1, 0, 0);
        let started = std::time::Instant::now();
        let page = c.page(req).await;
        assert_eq!(
            (result(&page), page.bars.len(), page.has_more),
            (BarsResult::Unavailable, 0, false),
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
    let req = c.request(range.0, range.1, 0, 0);
    assert_eq!(result(&c.page(req).await), BarsResult::Unavailable);
    data.start_again().await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let req = c.request(range.0, range.1, 0, 0);
        let page = c.page(req).await;
        if result(&page) == BarsResult::Ok {
            assert_eq!(page.bars.len(), 10);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "kunlun-data never came back");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_bars_a_request_reaches_dispatch_unchanged() {
    let dispatch = FakeDispatch::start().await;
    let (gw, ca) = gateway(dispatch.addr, None, |_| {}).await;
    assert!(gw.gateway.bars.is_none());
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    let req = Upstream::BarsRequest(c.request(OPEN, OPEN + P, 0, 0));
    c.send(req.clone()).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while dispatch.upstream().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the request never reached dispatch"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(dispatch.upstream(), vec![req.to_frame().unwrap()]);
    gw.shutdown().await;
}
