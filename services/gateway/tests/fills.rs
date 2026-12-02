//! Fill history pages through a real gateway (TLS, `[fills]` enabled) between raw protocol
//! clients, a stand-in dispatch relay and a stand-in kunlun-data (K23).
//!
//! The scenarios follow the gateway's rules for `0x24 FillsRequest`: pages asked from kunlun-data
//! for the account the connection logged in as, with the gateway's own request numbers and the
//! byte budget of a client page; client-driven paging by cursor; the query rules answered without
//! asking kunlun-data; a request for another account rejected with 2206 without asking; no answer
//! from kunlun-data is `unavailable`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::fills::{FillRecord, FillsPage, FillsQuery, FillsResult, FILLS_MAX_PAGE_BYTES};
use kunlun_common::data_query::DataQuery;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::redundant_channel_config::RedundantChannelOverrideToml;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use kunlun_common::wire::client::{
    ClientCodec, Credential, Downstream, FillsRequest, FillsResponse, Login, LoginResponse, Upstream,
};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::relay_header::RELAY_HEADER_LEN;
use kunlun_gateway::server::{start_with_tls, RunningGateway};
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::codec::Framed;

const WAIT: Duration = Duration::from_secs(10);
/// 2026-11-02 09:30 Shanghai.
const T: i64 = 1_793_583_000_000_000;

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

/// The stored fills: five of A0010000001 in 600519 (two of one microsecond), one of another
/// account and one of another symbol.
fn stored() -> Vec<(String, String, FillRecord)> {
    let fill = |id: &str, side: u8, px: &str, t: i64| FillRecord {
        exec_id: id.into(),
        order_id: 9,
        side,
        trade_class: 0,
        qty: 300,
        px: px.into(),
        transact_us: t,
    };
    let own =
        |id: &str, side: u8, px: &str, t: i64| ("A0010000001".to_string(), "600519".to_string(), fill(id, side, px, t));
    vec![
        own("A202611020000000001", 1, "1455.0000000000", T + 1_000),
        own("A202611020000000002", 1, "1455.5000000000", T + 2_000),
        own("A202611020000000003", 2, "1460.0000000000", T + 2_000),
        own("A202611020000000004", 2, "1461.2500000000", T + 3_000),
        own("A202611020000000005", 1, "1450.0000000000", T + 4_000),
        (
            "A0010000002".into(),
            "600519".into(),
            fill("A202611020000000006", 1, "1455.0000000000", T + 1_500),
        ),
        (
            "A0010000001".into(),
            "000001".into(),
            fill("A202611020000000007", 1, "11.0000000000", T + 1_500),
        ),
    ]
}

/// Answers `[0x11][FillsQuery]` like kunlun-data: the account's fills in the symbol and range
/// after the cursor, read with `limit + 1`.
fn answer_query(q: &FillsQuery) -> FillsPage {
    let after = kunlun_common::data_query::fills::parse_fill_cursor(&q.cursor).map(|(t, id)| (t, id.to_string()));
    let limit = q.effective_limit(2_000);
    let rows: Vec<FillRecord> = stored()
        .into_iter()
        .filter(|(acct, sym, f)| {
            *acct == q.full_account.to_string() && *sym == q.symbol && (q.from_us..q.to_us).contains(&f.transact_us)
        })
        .map(|(_, _, f)| f)
        .filter(|f| {
            after
                .as_ref()
                .is_none_or(|(t, id)| (f.transact_us, f.exec_id.as_str()) > (*t, id.as_str()))
        })
        .take(limit as usize + 1)
        .collect();
    let mut rows = rows;
    rows.sort_by(|a, b| (a.transact_us, &a.exec_id).cmp(&(b.transact_us, &b.exec_id)));
    FillsPage::from_rows(q, rows, limit)
}

struct DataState {
    queries: Vec<FillsQuery>,
    silent: bool,
}

/// Stand-in kunlun-data.
struct FakeData {
    addr: String,
    state: Arc<Mutex<DataState>>,
    _server: RedundantTcpServer,
}

impl FakeData {
    async fn start() -> Self {
        let addr = format!("127.0.0.1:{}", free_port());
        let state = Arc::new(Mutex::new(DataState {
            queries: Vec::new(),
            silent: false,
        }));
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&addr, tx, 1, 5, "data    ").await.unwrap();
        let st = state.clone();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let DataQuery::CnaFills(q) = DataQuery::decode(&p.payload).unwrap() else {
                    panic!("the gateway sends fill queries only");
                };
                let silent = {
                    let mut s = st.lock().unwrap();
                    s.queries.push(q.clone());
                    s.silent
                };
                if !silent {
                    let _ = p
                        .committer
                        .commit_with_reply(p.seq, STATUS_OK, &answer_query(&q).encode().unwrap())
                        .await;
                }
            }
        });
        Self {
            addr,
            state,
            _server: server,
        }
    }

    fn queries(&self) -> Vec<FillsQuery> {
        self.state.lock().unwrap().queries.clone()
    }

    fn silence(&self) {
        self.state.lock().unwrap().silent = true;
    }
}

async fn read_frame<R: AsyncReadExt + Unpin>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr).await?;
    let mut out = hdr.to_vec();
    out.resize(4 + u32::from_be_bytes(hdr) as usize, 0);
    r.read_exact(&mut out[4..]).await?;
    Ok(out)
}

/// Accepts relay connections and answers each Login with an accepted LoginResponse for the same
/// account; the frames that follow are recorded.
struct FakeDispatch {
    addr: SocketAddr,
    ups: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl FakeDispatch {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ups: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let u = ups.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let u = u.clone();
                tokio::spawn(async move {
                    let mut hdr = [0u8; RELAY_HEADER_LEN];
                    s.read_exact(&mut hdr).await.unwrap();
                    let login = read_frame(&mut s).await.unwrap();
                    let account = match Upstream::decode(login[4], &login[5..]).unwrap() {
                        Upstream::Login(l) => l.full_account,
                        other => panic!("expected a login, got {other:?}"),
                    };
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
        Self { addr, ups }
    }

    fn upstream(&self) -> Vec<Vec<u8>> {
        self.ups.lock().unwrap().clone()
    }
}

async fn gateway(dispatch: SocketAddr, data: &str) -> (RunningGateway, String) {
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca = dev.ca_pem.clone();
    let mut cfg = GatewayConfig::default();
    cfg.gateway.bind = "127.0.0.1:0".into();
    cfg.tls.dev_self_signed = true;
    cfg.dispatch.addr = dispatch.to_string();
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    cfg.shutdown.grace_ms = 1_000;
    cfg.fills.enabled = true;
    cfg.fills.data_addr = data.to_string();
    cfg.fills.request_timeout_ms = 500;
    cfg.fills.max_pages_per_sec = 100;
    cfg.redundant_channel.overrides.insert(
        "gateway_data".into(),
        RedundantChannelOverrideToml {
            slot_count: Some(1),
            reconnect_backoff_initial_us: Some(50_000),
            reconnect_backoff_max_us: Some(300_000),
            ..RedundantChannelOverrideToml::default()
        },
    );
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
        c.io.send(&Upstream::Login(Login {
            full_account: c.account,
            credential: Credential::Password("pw".into()),
        }))
        .await
        .unwrap();
        match c.next().await {
            Downstream::LoginResponse(r) if r.accepted => {}
            other => panic!("expected the login answer, got {other:?}"),
        }
        c
    }

    async fn next(&mut self) -> Downstream {
        tokio::time::timeout(WAIT, self.io.next())
            .await
            .expect("a frame in time")
            .expect("open")
            .expect("a whole frame")
    }

    fn request(&mut self, symbol: &str, cursor: &str, limit: u16) -> FillsRequest {
        self.next_id += 1;
        FillsRequest {
            full_account: self.account,
            request_id: self.next_id,
            market: Market::CnA,
            symbol: symbol.into(),
            from_us: T,
            to_us: T + 4_000,
            cursor: cursor.into(),
            limit,
        }
    }

    async fn page(&mut self, req: FillsRequest) -> FillsResponse {
        let id = req.request_id;
        self.io.send(&Upstream::FillsRequest(req)).await.unwrap();
        match self.next().await {
            Downstream::FillsResponse(r) => {
                assert_eq!(r.request_id, id, "the answer echoes the request");
                r
            }
            other => panic!("expected a fills response, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_hold_the_logged_in_accounts_fills_and_the_client_drives_the_cursor() {
    let dispatch = FakeDispatch::start().await;
    let data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, &data.addr).await;
    assert!(gw.gateway.fills.is_some() && gw.gateway.bars.is_none() && gw.gateway.instruments.is_none());
    let mut c = Client::login(&gw, &ca, "A0010000001").await;

    // The range [T, T + 4000) in pages of two: F1 F2a, F2b F3 (F4 lies at the end, outside).
    let mut req = c.request("600519", "", 2);
    let mut got = Vec::new();
    let mut sizes = Vec::new();
    loop {
        let page = c.page(req.clone()).await;
        assert_eq!(
            (page.fills_result(), page.market, page.symbol.as_str()),
            (Some(FillsResult::Ok), 2, "600519")
        );
        sizes.push(page.items.len());
        got.extend(
            page.items
                .iter()
                .map(|f| (f.exec_id.clone(), f.side, f.price, f.qty, f.transact_us)),
        );
        if !page.has_more {
            break;
        }
        req = FillsRequest {
            cursor: page.next_cursor.clone(),
            ..c.request("600519", "", 2)
        };
    }
    assert_eq!(sizes, [2, 2]);
    let px = |m: i64| Price::new(m, 2).unwrap();
    assert_eq!(
        got,
        [
            (
                "A202611020000000001".to_string(),
                Side::Buy,
                px(145_500),
                300,
                T + 1_000
            ),
            ("A202611020000000002".into(), Side::Buy, px(145_550), 300, T + 2_000),
            ("A202611020000000003".into(), Side::Sell, px(146_000), 300, T + 2_000),
            ("A202611020000000004".into(), Side::Sell, px(146_125), 300, T + 3_000),
        ]
    );

    // kunlun-data was asked for the logged-in account with the gateway's own request numbers and
    // the byte budget of a client page.
    let qs = data.queries();
    assert!(qs
        .iter()
        .all(|q| q.full_account == fa("A0010000001") && q.max_bytes == FILLS_MAX_PAGE_BYTES && q.limit == 2));
    let ids: Vec<u64> = qs.iter().map(|q| q.request_id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "one number per query: {ids:?}");
    assert_eq!(qs[1].cursor, format!("{}:A202611020000000002", T + 2_000));
    let asked = qs.len();

    // The query rules are answered here, without asking kunlun-data.
    for (req, what) in [
        (c.request("EURUSD", "", 0), "not an A-share code"),
        (
            FillsRequest {
                market: Market::Fx,
                ..c.request("600519", "", 0)
            },
            "another market",
        ),
        (
            FillsRequest {
                to_us: T,
                ..c.request("600519", "", 0)
            },
            "an empty range",
        ),
        (c.request("600519", "x", 0), "a malformed cursor"),
    ] {
        let page = c.page(req).await;
        assert_eq!(
            (page.fills_result(), page.items.len(), page.has_more),
            (Some(FillsResult::Invalid), 0, false),
            "{what}"
        );
    }
    assert_eq!(data.queries().len(), asked);

    // Another account's fills are refused (2206) without asking kunlun-data, and nothing goes to
    // dispatch.
    let other = FillsRequest {
        full_account: fa("A0010000002"),
        ..c.request("600519", "", 0)
    };
    c.io.send(&Upstream::FillsRequest(other.clone())).await.unwrap();
    assert!(
        matches!(c.next().await, Downstream::Reject(r) if r.code == 2206 && r.ref_msg_type == 0x24 && r.client_ref == other.request_id)
    );
    assert_eq!(data.queries().len(), asked);
    assert!(
        dispatch.upstream().iter().all(|f| f[4] != 0x24),
        "fill requests stay at the gateway"
    );

    // The other account, logged in itself, gets its own fills only.
    let mut d = Client::login(&gw, &ca, "A0010000002").await;
    let req = d.request("600519", "", 0);
    let page = d.page(req).await;
    assert_eq!(
        page.items.iter().map(|f| f.exec_id.as_str()).collect::<Vec<_>>(),
        ["A202611020000000006"]
    );
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_answer_from_data_is_unavailable() {
    let dispatch = FakeDispatch::start().await;
    let data = FakeData::start().await;
    let (gw, ca) = gateway(dispatch.addr, &data.addr).await;
    let mut c = Client::login(&gw, &ca, "A0010000001").await;
    data.silence();
    let req = c.request("600519", "", 0);
    let page = c.page(req).await;
    assert_eq!(
        (page.fills_result(), page.items.len(), page.has_more),
        (Some(FillsResult::Unavailable), 0, false)
    );
    gw.shutdown().await;
}
