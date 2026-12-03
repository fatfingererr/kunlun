//! Manager-app connections through the gateway: a first frame `0x02` sends the connection to a
//! fake kunlun-system manager listener (K24) with the relay header, then bytes flow both ways
//! unchanged; trading connections on the same gateway still reach dispatch. An unreachable
//! kunlun-system, or `[manager]` off, answers the login with E6003 without counting against the
//! client's address; the blocklist and connection limits apply to manager connections too, and a
//! login kunlun-system refuses for its credentials counts toward the blocklist.

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::manager::ops::Empty;
use kunlun_common::manager::{LoginCredential, LoginRequest, ManagerError, Reply, Secret, MANAGER_PROTOCOL_VERSION};
use kunlun_common::wire::client::{decode_frame, Credential, Heartbeat, Login, Upstream};
use kunlun_common::wire::manager::{
    ManagerDownstream, ManagerLogin, ManagerLoginResponse, ManagerRequest, ManagerUpstream,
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
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    tweak(&mut cfg);
    (start_with_tls(cfg, Some(acceptor), None).await.unwrap(), ca)
}

async fn try_tls_connect(addr: SocketAddr, ca_pem: &str) -> std::io::Result<(TlsStream<TcpStream>, SocketAddr)> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(ca_pem.as_bytes()).unwrap())
        .unwrap();
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = TcpStream::connect(addr).await?;
    let local = tcp.local_addr()?;
    let tls = tokio::time::timeout(
        WAIT,
        TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from("localhost").unwrap(), tcp),
    )
    .await??;
    Ok((tls, local))
}

async fn tls_connect(addr: SocketAddr, ca_pem: &str) -> (TlsStream<TcpStream>, SocketAddr) {
    try_tls_connect(addr, ca_pem)
        .await
        .expect("TLS connection to the gateway")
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

fn trading_login_frame() -> Vec<u8> {
    Upstream::Login(Login {
        full_account: "A0010000001".parse().unwrap(),
        credential: Credential::Password("pw".into()),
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

/// The refusal a manager login gets: status, error code and reason.
async fn manager_refusal<R: AsyncRead + Unpin>(s: &mut R) -> (u16, u32, Option<String>) {
    let frame = read_frame(s).await;
    let (raw, _) = decode_frame(&frame).unwrap().unwrap();
    let ManagerDownstream::LoginResponse(r) = ManagerDownstream::from_raw(&raw).unwrap() else {
        panic!("expected a manager login response");
    };
    let e = Reply::<Empty>::decode(&r.json).unwrap().error.expect("an error answer");
    assert!(e.retriable, "{e:?}");
    (r.status, e.code, e.reason)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manager_login_goes_to_system_and_bytes_flow_both_ways() {
    let (dispatch_addr, mut dispatch) = fake_upstream().await;
    let (system_addr, mut system) = fake_upstream().await;
    let (gw, ca) = start_gateway(dispatch_addr.to_string(), |c| {
        c.manager.enabled = true;
        c.manager.system_addr = system_addr.to_string();
    })
    .await;

    // The login and a request sent at once: kunlun-system gets the header, the login, the request.
    let (mut client, client_local) = tls_connect(gw.addr, &ca).await;
    let t0 = now_ms();
    let login = manager_login_frame();
    let request = ManagerUpstream::Request(ManagerRequest::new(1, &br#"{"op":"session.info"}"#[..]))
        .to_frame()
        .unwrap();
    let mut both = login.clone();
    both.extend_from_slice(&request);
    client.write_all(&both).await.unwrap();
    client.flush().await.unwrap();
    let mut up = next_relayed(&mut system).await;
    assert_eq!(
        up.header.client_addr(),
        client_local,
        "the relay header names the client"
    );
    assert!(up.header.accept_ts_ms >= t0.saturating_sub(5_000) && up.header.accept_ts_ms <= now_ms());
    assert_eq!(up.first, login, "the login frame is forwarded unchanged");
    assert_eq!(read_frame(&mut up.stream).await, request);

    // kunlun-system's bytes reach the client unchanged, even cut at odd places.
    let answer = b"\x00\x00\x00\x05\x82\x00\x00{}\x00\x00\x00\x03\xb1{}".to_vec();
    up.stream.write_all(&answer[..3]).await.unwrap();
    up.stream.flush().await.unwrap();
    up.stream.write_all(&answer[3..]).await.unwrap();
    let mut got = vec![0u8; answer.len()];
    tokio::time::timeout(WAIT, client.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, answer);
    let hb = ManagerUpstream::Heartbeat(Heartbeat { ts_ms: 7 }).to_frame().unwrap();
    client.write_all(&hb).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(read_frame(&mut up.stream).await, hb);

    // A trading login on the same gateway still goes to dispatch.
    let (mut trader, trader_local) = tls_connect(gw.addr, &ca).await;
    trader.write_all(&trading_login_frame()).await.unwrap();
    trader.flush().await.unwrap();
    let down = next_relayed(&mut dispatch).await;
    assert_eq!(
        (down.header.client_addr(), down.first),
        (trader_local, trading_login_frame())
    );
    assert!(
        system.try_recv().is_err(),
        "kunlun-system saw only the manager connection"
    );

    // A second manager login ends the connection as a protocol violation.
    wait_count(|| gw.gateway.metrics.relays_active.load(Ordering::Relaxed), 2).await;
    client.write_all(&manager_login_frame()).await.unwrap();
    client.flush().await.unwrap();
    expect_closed(&mut client).await;
    let mut buf = [0u8; 8];
    let closed = tokio::time::timeout(WAIT, up.stream.read(&mut buf)).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)), "the upstream side is closed too");
    let m = &gw.gateway.metrics;
    // The violation is counted once the relay has ended, after both sides saw the close.
    wait_count(|| m.protocol_violations.load(Ordering::Relaxed), 1).await;
    assert_eq!(m.manager_relays_total.load(Ordering::Relaxed), 1);
    assert_eq!(
        m.relays_total.load(Ordering::Relaxed),
        1,
        "the trading relay is counted apart"
    );
    drop(trader);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_port_relays_manager_logins_too() {
    let (system_addr, mut system) = fake_upstream().await;
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.gateway.backup_ports = vec![0];
        c.manager.enabled = true;
        c.manager.system_addr = system_addr.to_string();
    })
    .await;
    assert_eq!(gw.addrs.len(), 2);
    let (mut client, client_local) = tls_connect(gw.addrs[1], &ca).await;
    client.write_all(&manager_login_frame()).await.unwrap();
    client.flush().await.unwrap();
    let up = next_relayed(&mut system).await;
    assert_eq!(
        (up.header.client_addr(), up.first.clone()),
        (client_local, manager_login_frame())
    );
    assert_eq!((gw.listeners[0].accepted(), gw.listeners[1].accepted()), (0, 1));
    wait_count(|| gw.gateway.metrics.manager_relays_total.load(Ordering::Relaxed), 1).await;
    drop(client);
    drop(up);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreachable_or_disabled_system_answers_6003_without_a_ban() {
    let closed_port = format!("127.0.0.1:{}", free_port());
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.manager.enabled = true;
        c.manager.system_addr = closed_port.clone();
        c.guard.ban_after_failures = 2;
    })
    .await;
    // More refusals than the ban threshold: every one is answered, none is a failure.
    for _ in 0..4 {
        let (mut c, _) = tls_connect(gw.addr, &ca).await;
        c.write_all(&manager_login_frame()).await.unwrap();
        c.flush().await.unwrap();
        assert_eq!(
            manager_refusal(&mut c).await,
            (6003, 6003, Some("system_unavailable".into()))
        );
        expect_closed(&mut c).await;
    }
    assert_eq!(gw.gateway.metrics.system_unavailable.load(Ordering::Relaxed), 4);
    assert_eq!(gw.gateway.guard.failures(), 0);
    gw.shutdown().await;

    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.guard.ban_after_failures = 2;
    })
    .await;
    assert!(!gw.gateway.cfg.manager.enabled, "[manager] is off by default");
    for _ in 0..3 {
        let (mut c, _) = tls_connect(gw.addr, &ca).await;
        c.write_all(&manager_login_frame()).await.unwrap();
        c.flush().await.unwrap();
        assert_eq!(manager_refusal(&mut c).await, (6003, 6003, Some("not_served".into())));
        expect_closed(&mut c).await;
    }
    assert_eq!(gw.gateway.metrics.manager_refused.load(Ordering::Relaxed), 3);
    assert_eq!(gw.gateway.guard.failures(), 0);
    gw.shutdown().await;
}

/// kunlun-system's refusal of a login with `code` and `reason`.
fn refusal(code: u32, reason: &str) -> Vec<u8> {
    let r: Reply<Empty> = Reply::err(ManagerError::from_code(code, "refused").with_reason(reason));
    ManagerDownstream::LoginResponse(ManagerLoginResponse {
        status: r.status(),
        json: r.encode().unwrap().into(),
    })
    .to_frame()
    .unwrap()
}

/// One manager login through the gateway that kunlun-system answers with `answer` and closes.
async fn refused_login(gw: &RunningGateway, ca: &str, system: &mut mpsc::UnboundedReceiver<Relayed>, answer: &[u8]) {
    let (mut c, _) = tls_connect(gw.addr, ca).await;
    c.write_all(&manager_login_frame()).await.unwrap();
    c.flush().await.unwrap();
    let mut up = next_relayed(system).await;
    up.stream.write_all(answer).await.unwrap();
    up.stream.flush().await.unwrap();
    drop(up);
    assert_eq!(
        read_frame(&mut c).await,
        answer,
        "the refusal reaches the client unchanged"
    );
    expect_closed(&mut c).await;
}

async fn wait_failures(gw: &RunningGateway, n: u64) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while gw.gateway.guard.failures() < n {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} failures, not {n}",
            gw.gateway.guard.failures()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_credentials_count_toward_the_ban_and_other_refusals_do_not() {
    let (system_addr, mut system) = fake_upstream().await;
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.manager.enabled = true;
        c.manager.system_addr = system_addr.to_string();
        c.guard.ban_after_failures = 2;
    })
    .await;
    // A stale resume token, a disabled user, an unavailable store: answered, never counted.
    for (code, reason) in [
        (2200, "invalid_token"),
        (2201, "disabled"),
        (6100, "degraded"),
        (2200, "invalid_token"),
    ] {
        refused_login(&gw, &ca, &mut system, &refusal(code, reason)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(gw.gateway.guard.failures(), 0);
    assert_eq!(gw.gateway.metrics.manager_login_failed.load(Ordering::Relaxed), 0);

    // A wrong password and an attempt on a locked username ban the address.
    refused_login(&gw, &ca, &mut system, &refusal(2200, "invalid_credentials")).await;
    wait_failures(&gw, 1).await;
    refused_login(&gw, &ca, &mut system, &refusal(2200, "locked")).await;
    wait_failures(&gw, 2).await;
    assert_eq!(gw.gateway.metrics.manager_login_failed.load(Ordering::Relaxed), 2);
    assert!(try_tls_connect(gw.addr, &ca).await.is_err(), "the address is banned");
    assert!(
        system.try_recv().is_err(),
        "a banned address does not reach kunlun-system"
    );
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blocklist_and_connection_limits_cover_manager_connections() {
    let (system_addr, mut system) = fake_upstream().await;
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.manager.enabled = true;
        c.manager.system_addr = system_addr.to_string();
        c.guard.per_ip_max_concurrent = 1;
    })
    .await;
    // One manager connection per address: a second one is turned away before TLS.
    let (mut first, _) = tls_connect(gw.addr, &ca).await;
    first.write_all(&manager_login_frame()).await.unwrap();
    first.flush().await.unwrap();
    let _held = next_relayed(&mut system).await;
    assert!(
        try_tls_connect(gw.addr, &ca).await.is_err(),
        "the per-address limit applies to manager connections"
    );
    drop(first);
    drop(_held);
    gw.shutdown().await;

    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |c| {
        c.manager.enabled = true;
        c.manager.system_addr = system_addr.to_string();
        c.guard.ban_after_failures = 2;
    })
    .await;
    // Two bad first frames ban the address; a manager login from it then never gets through TLS.
    for _ in 0..2 {
        let (mut c, _) = tls_connect(gw.addr, &ca).await;
        c.write_all(&[0, 0, 0, 2, 0x30, 0]).await.unwrap();
        c.flush().await.unwrap();
        expect_closed(&mut c).await;
    }
    assert!(
        try_tls_connect(gw.addr, &ca).await.is_err(),
        "a banned address must not reach kunlun-system"
    );
    assert!(system.try_recv().is_err());
    gw.shutdown().await;
}
