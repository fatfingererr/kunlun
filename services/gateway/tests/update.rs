//! Update connections through the gateway: a first frame `0x03` sends the connection to a fake
//! kunlun-system client-update listener (K29) with the relay header, then bytes flow both ways
//! unchanged (large file-data frames included); manager and trading connections on the same
//! gateway still reach their own upstreams. `[client_update]` off answers the hello with E4004
//! `not_served`, an unreachable kunlun-system with E6003 `system_unavailable`; neither counts
//! against the client's address. A second hello on the connection is a protocol violation.

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::client_update::AppVersion;
use kunlun_common::manager::{LoginCredential, LoginRequest, Secret, MANAGER_PROTOCOL_VERSION};
use kunlun_common::wire::client::{decode_frame, Heartbeat};
use kunlun_common::wire::manager::{ManagerLogin, ManagerUpstream};
use kunlun_common::wire::update::{
    Hello, HelloResult, UpdateCall, UpdateData, UpdateDownstream, UpdateHello, UpdateReply, UpdateRequest,
    UpdateUpstream, MAX_DATA_CHUNK,
};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::relay_header::{RelayHeader, RELAY_HEADER_LEN};
use kunlun_gateway::server::{start_with_tls, RunningGateway};
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

const WAIT: Duration = Duration::from_secs(10);

/// Waits until `read` returns `want`: the gateway counts a relay once its first bytes went
/// upstream, which the upstream side of a test can see before the count moves.
async fn wait_count<T: PartialEq + std::fmt::Debug>(read: impl Fn() -> T, want: T) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let now = read();
        if now == want {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the count stayed at {now:?} instead of {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

async fn start_gateway(dispatch_addr: String, tweak: impl FnOnce(&mut GatewayConfig)) -> (RunningGateway, String) {
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let ca = dev.ca_pem.clone();
    let acceptor = acceptor_from_der(dev.chain, dev.key).unwrap();
    let mut cfg = GatewayConfig::default();
    cfg.gateway.bind = "127.0.0.1:0".into();
    cfg.gateway.handshake_timeout_ms = 3_000;
    cfg.tls.dev_self_signed = true;
    cfg.dispatch.addr = dispatch_addr;
    cfg.dispatch.connect_timeout_ms = 1_000;
    cfg.manager.connect_timeout_ms = 1_000;
    cfg.client_update.connect_timeout_ms = 1_000;
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    tweak(&mut cfg);
    (start_with_tls(cfg, Some(acceptor), None).await.unwrap(), ca)
}

async fn tls_connect(addr: SocketAddr, ca_pem: &str) -> (TlsStream<TcpStream>, SocketAddr) {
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
    let local = tcp.local_addr().unwrap();
    let tls = tokio::time::timeout(
        WAIT,
        TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from("localhost").unwrap(), tcp),
    )
    .await
    .unwrap()
    .expect("TLS connection to the gateway");
    (tls, local)
}

fn hello_frame() -> Vec<u8> {
    let mut hello = Hello::new(
        "kunlun-trading-app",
        "windows",
        "x86_64-pc-windows-msvc",
        AppVersion::new(0, 0, 1),
    );
    hello.build = Some("gateway-test".into());
    UpdateUpstream::Hello(UpdateHello {
        json: hello.encode().unwrap().into(),
    })
    .to_frame()
    .unwrap()
}

fn manager_login_frame() -> Vec<u8> {
    let login = LoginRequest {
        credential: LoginCredential::Password {
            username: "admin".into(),
            password: Secret::new("admin-password-1"),
        },
        protocol_version: MANAGER_PROTOCOL_VERSION,
        client_version: Some("gateway-test".into()),
    };
    ManagerUpstream::Login(ManagerLogin {
        json: login.encode().unwrap().into(),
    })
    .to_frame()
    .unwrap()
}

async fn read_frame<R: AsyncRead + Unpin>(s: &mut R) -> Vec<u8> {
    let mut hdr = [0u8; 4];
    tokio::time::timeout(WAIT, s.read_exact(&mut hdr))
        .await
        .expect("a frame in time")
        .unwrap();
    let mut out = hdr.to_vec();
    out.resize(4 + u32::from_be_bytes(hdr) as usize, 0);
    s.read_exact(&mut out[4..]).await.unwrap();
    out
}

async fn expect_closed<R: AsyncRead + Unpin>(s: &mut R) {
    let mut buf = [0u8; 64];
    let r = tokio::time::timeout(WAIT, s.read(&mut buf))
        .await
        .expect("timed out waiting for the close");
    assert!(
        matches!(r, Ok(0) | Err(_)),
        "the connection should be closed, but read {r:?}"
    );
}

/// A relayed connection as the upstream sees it: the relay header, the first frame, the socket.
struct Relayed {
    header: RelayHeader,
    first: Vec<u8>,
    stream: TcpStream,
}

/// Accepts connections on a free port and hands each relayed connection to the test.
async fn fake_upstream() -> (SocketAddr, mpsc::UnboundedReceiver<Relayed>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut raw = [0u8; RELAY_HEADER_LEN];
            if stream.read_exact(&mut raw).await.is_err() {
                continue;
            }
            let header = RelayHeader::decode(&raw).unwrap();
            let first = read_frame(&mut stream).await;
            if tx.send(Relayed { header, first, stream }).is_err() {
                return;
            }
        }
    });
    (addr, rx)
}

async fn next_relayed(rx: &mut mpsc::UnboundedReceiver<Relayed>) -> Relayed {
    tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("a relayed connection in time")
        .expect("upstream open")
}

/// The refusal an update hello gets: status, error code, retriable and reason.
async fn update_refusal<R: AsyncRead + Unpin>(s: &mut R) -> (u16, u32, bool, Option<String>) {
    let frame = read_frame(s).await;
    let (raw, _) = decode_frame(&frame).unwrap().unwrap();
    let UpdateDownstream::HelloResponse(r) = UpdateDownstream::from_raw(&raw).unwrap() else {
        panic!("expected an update hello response");
    };
    let e = UpdateReply::<HelloResult>::decode(&r.json)
        .unwrap()
        .error
        .expect("an error answer");
    (r.status, e.code, e.retriable, e.reason)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_hello_goes_to_system_and_bytes_flow_both_ways() {
    let (dispatch_addr, mut dispatch) = fake_upstream().await;
    let (manager_addr, mut manager) = fake_upstream().await;
    let (update_addr, mut update) = fake_upstream().await;
    let (gw, ca) = start_gateway(dispatch_addr.to_string(), |c| {
        c.manager.enabled = true;
        c.manager.system_addr = manager_addr.to_string();
        c.client_update.enabled = true;
        c.client_update.system_addr = update_addr.to_string();
    })
    .await;

    // The hello and a request sent at once: the listener gets the header, the hello, the request.
    let (mut client, client_local) = tls_connect(gw.addr, &ca).await;
    let t0 = now_ms();
    let hello = hello_frame();
    let call = UpdateCall::File {
        version: AppVersion::new(0, 0, 2),
        path: "kunlun-trading-app.exe".into(),
        offset: 0,
    };
    let request = UpdateUpstream::Request(UpdateRequest::new(1, call.encode().unwrap()))
        .to_frame()
        .unwrap();
    let mut both = hello.clone();
    both.extend_from_slice(&request);
    client.write_all(&both).await.unwrap();
    client.flush().await.unwrap();
    let mut up = next_relayed(&mut update).await;
    assert_eq!(
        up.header.client_addr(),
        client_local,
        "the relay header names the client"
    );
    assert!(up.header.accept_ts_ms >= t0.saturating_sub(5_000) && up.header.accept_ts_ms <= now_ms());
    assert_eq!(up.first, hello, "the hello is forwarded unchanged");
    assert_eq!(read_frame(&mut up.stream).await, request);

    // Full-size data frames come down unchanged, even cut at odd places.
    let mut answer = Vec::new();
    for (i, last) in [(0u64, false), (1, false), (2, true)] {
        let piece = UpdateData {
            request_id: 1,
            offset: i * MAX_DATA_CHUNK as u64,
            is_last: last,
            data: Bytes::from(vec![i as u8; MAX_DATA_CHUNK]),
        };
        answer.extend_from_slice(&UpdateDownstream::Data(piece).to_frame().unwrap());
    }
    let (a, b) = answer.split_at(3);
    up.stream.write_all(a).await.unwrap();
    up.stream.flush().await.unwrap();
    up.stream.write_all(b).await.unwrap();
    let mut got = vec![0u8; answer.len()];
    tokio::time::timeout(WAIT, client.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, answer);
    let hb = UpdateUpstream::Heartbeat(Heartbeat { ts_ms: 7 }).to_frame().unwrap();
    client.write_all(&hb).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(read_frame(&mut up.stream).await, hb);

    // A manager login on the same gateway still goes to the manager listener, a trading one to dispatch.
    let (mut mgr, _) = tls_connect(gw.addr, &ca).await;
    mgr.write_all(&manager_login_frame()).await.unwrap();
    mgr.flush().await.unwrap();
    // Kept open: closing kunlun-system's side would end the manager relay before the count below.
    let mgr_up = next_relayed(&mut manager).await;
    assert_eq!(mgr_up.first, manager_login_frame());
    assert!(
        update.try_recv().is_err(),
        "the update listener saw only the update connection"
    );
    assert!(dispatch.try_recv().is_err());

    // A second hello ends the connection as a protocol violation.
    wait_count(|| gw.gateway.metrics.relays_active.load(Ordering::Relaxed), 2).await;
    client.write_all(&hello_frame()).await.unwrap();
    client.flush().await.unwrap();
    expect_closed(&mut client).await;
    let mut buf = [0u8; 8];
    let closed = tokio::time::timeout(WAIT, up.stream.read(&mut buf)).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)), "the upstream side is closed too");
    let m = &gw.gateway.metrics;
    // The violation is counted, then recorded against the address, once the relay has ended,
    // after both sides saw the close.
    wait_count(|| gw.gateway.guard.failures(), 1).await;
    assert_eq!(m.update_relays_total.load(Ordering::Relaxed), 1);
    assert_eq!(
        m.manager_relays_total.load(Ordering::Relaxed),
        1,
        "the manager relay is counted apart"
    );
    assert_eq!(m.relays_total.load(Ordering::Relaxed), 0);
    assert_eq!(m.protocol_violations.load(Ordering::Relaxed), 1);
    assert_eq!(
        gw.gateway.guard.failures(),
        1,
        "the violation counts against the address"
    );
    drop(mgr);
    drop(mgr_up);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_port_relays_update_hellos_too() {
    let (update_addr, mut update) = fake_upstream().await;
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.gateway.backup_ports = vec![0, 0];
        c.client_update.enabled = true;
        c.client_update.system_addr = update_addr.to_string();
    })
    .await;
    assert_eq!(gw.addrs.len(), 3);
    let (mut client, client_local) = tls_connect(gw.addrs[2], &ca).await;
    client.write_all(&hello_frame()).await.unwrap();
    client.flush().await.unwrap();
    let up = next_relayed(&mut update).await;
    assert_eq!(
        (up.header.client_addr(), up.first.clone()),
        (client_local, hello_frame())
    );
    let counts: Vec<u64> = gw.listeners.iter().map(|l| l.accepted()).collect();
    assert_eq!(counts, [0, 0, 1]);
    wait_count(|| gw.gateway.metrics.update_relays_total.load(Ordering::Relaxed), 1).await;
    drop(client);
    drop(up);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreachable_system_answers_6003_and_disabled_4004_without_a_ban() {
    let closed_port = format!("127.0.0.1:{}", free_port());
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.client_update.enabled = true;
        c.client_update.system_addr = closed_port.clone();
        c.guard.ban_after_failures = 2;
    })
    .await;
    // More refusals than the ban threshold: every one is answered, none is a failure.
    for _ in 0..4 {
        let (mut c, _) = tls_connect(gw.addr, &ca).await;
        c.write_all(&hello_frame()).await.unwrap();
        c.flush().await.unwrap();
        assert_eq!(
            update_refusal(&mut c).await,
            (6003, 6003, true, Some("system_unavailable".into()))
        );
        expect_closed(&mut c).await;
    }
    assert_eq!(gw.gateway.metrics.system_unavailable.load(Ordering::Relaxed), 4);
    assert_eq!(gw.gateway.metrics.update_relays_total.load(Ordering::Relaxed), 0);
    assert_eq!(gw.gateway.guard.failures(), 0);
    gw.shutdown().await;

    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.guard.ban_after_failures = 2;
    })
    .await;
    assert!(
        !gw.gateway.cfg.client_update.enabled,
        "[client_update] is off by default"
    );
    for _ in 0..3 {
        let (mut c, _) = tls_connect(gw.addr, &ca).await;
        c.write_all(&hello_frame()).await.unwrap();
        c.flush().await.unwrap();
        assert_eq!(
            update_refusal(&mut c).await,
            (4004, 4004, false, Some("not_served".into()))
        );
        expect_closed(&mut c).await;
    }
    assert_eq!(gw.gateway.metrics.update_refused.load(Ordering::Relaxed), 3);
    assert_eq!(
        gw.gateway.metrics.bad_first_frame.load(Ordering::Relaxed),
        0,
        "a hello is a valid first frame"
    );
    assert_eq!(gw.gateway.guard.failures(), 0);
    gw.shutdown().await;
}
