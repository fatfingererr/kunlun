//! The gateway's backup listeners (`[gateway] backup_ports`): every listener serves exactly as the
//! primary one, with one set of connection limits and one blocklist for all of them; a port that
//! cannot be bound stops the start and names the address; shutdown closes every port; each
//! listener counts what it accepted.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use kunlun_client::{Client, Event, TrustAnchor};
use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::wire::client::{decode_frame, Credential, Downstream, Login, LoginResponse, NewOrder, Upstream};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::relay_header::RELAY_HEADER_LEN;
use kunlun_gateway::server::{listeners_summary, start_with_tls, RunningGateway};
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

const WAIT: Duration = Duration::from_secs(10);
const ACCOUNT: &str = "A0010000001";

fn fa() -> FullAccount {
    ACCOUNT.parse().unwrap()
}

fn config(dispatch_addr: String, tweak: impl FnOnce(&mut GatewayConfig)) -> GatewayConfig {
    let mut cfg = GatewayConfig::default();
    cfg.gateway.bind = "127.0.0.1:0".into();
    cfg.gateway.backup_ports = vec![0, 0];
    cfg.gateway.handshake_timeout_ms = 3_000;
    cfg.tls.dev_self_signed = true;
    cfg.dispatch.addr = dispatch_addr;
    cfg.dispatch.connect_timeout_ms = 1_000;
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    tweak(&mut cfg);
    cfg
}

/// A gateway with a primary and two backup listeners on free ports, and its CA certificate.
async fn start_gateway(dispatch_addr: String, tweak: impl FnOnce(&mut GatewayConfig)) -> (RunningGateway, String) {
    let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
    let acceptor = acceptor_from_der(dev.chain, dev.key).unwrap();
    (
        start_with_tls(config(dispatch_addr, tweak), Some(acceptor), None)
            .await
            .unwrap(),
        dev.ca_pem,
    )
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn try_tls_connect(addr: SocketAddr, ca_pem: &str) -> std::io::Result<TlsStream<TcpStream>> {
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
    tokio::time::timeout(
        WAIT,
        TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from("localhost").unwrap(), tcp),
    )
    .await?
}

async fn read_frame<R: AsyncRead + Unpin>(s: &mut R) -> std::io::Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    s.read_exact(&mut hdr).await?;
    let mut out = hdr.to_vec();
    out.resize(4 + u32::from_be_bytes(hdr) as usize, 0);
    s.read_exact(&mut out[4..]).await?;
    Ok(out)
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

/// Stand-in dispatch relay: accepts every login, holds each connection open until the client
/// leaves, and reports every login it saw.
async fn fake_dispatch() -> (SocketAddr, mpsc::UnboundedReceiver<Login>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut session_id = 0;
        while let Ok((mut stream, _)) = listener.accept().await {
            session_id += 1;
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut header = [0u8; RELAY_HEADER_LEN];
                if stream.read_exact(&mut header).await.is_err() {
                    return;
                }
                let Ok(frame) = read_frame(&mut stream).await else {
                    return;
                };
                let Ok(Some((raw, _))) = decode_frame(&frame) else {
                    return;
                };
                let Ok(Upstream::Login(login)) = Upstream::from_raw(&raw) else {
                    return;
                };
                let answer = Downstream::LoginResponse(LoginResponse {
                    accepted: true,
                    reject_code: 0,
                    full_account: login.full_account,
                    session_id,
                    server_time_ms: 1,
                    text: "ok".into(),
                });
                let _ = tx.send(login);
                if stream.write_all(&answer.to_frame().unwrap()).await.is_err() {
                    return;
                }
                // Hold the connection until the client goes away.
                while read_frame(&mut stream).await.is_ok() {}
            });
        }
    });
    (addr, rx)
}

fn login_frame() -> Vec<u8> {
    Upstream::Login(Login {
        full_account: fa(),
        credential: Credential::Password("pw".into()),
    })
    .to_frame()
    .unwrap()
}

fn order_frame() -> Vec<u8> {
    Upstream::NewOrder(NewOrder {
        full_account: fa(),
        client_ref: 1,
        market: Some(Market::Fx),
        symbol: "EURUSD".into(),
        side: Side::Sell,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Ioc,
        price: Price::new(108_000, 5).unwrap(),
        qty: 1000,
    })
    .to_frame()
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_listener_serves_logins_and_counts_what_it_accepted() {
    let (dispatch_addr, mut logins) = fake_dispatch().await;
    let (gw, ca) = start_gateway(dispatch_addr.to_string(), |_| {}).await;
    assert_eq!(gw.addrs.len(), 3);
    assert_eq!(gw.addr, gw.addrs[0], "addr stays the primary listener");
    let ports: std::collections::BTreeSet<u16> = gw.addrs.iter().map(|a| a.port()).collect();
    assert_eq!(ports.len(), 3, "three different ports: {:?}", gw.addrs);
    assert!(
        gw.addrs.iter().all(|a| a.ip().is_loopback()),
        "the backups listen on the host of bind: {:?}",
        gw.addrs
    );
    let indexes: Vec<usize> = gw.listeners.iter().map(|l| l.index).collect();
    assert_eq!(indexes, [0, 1, 2]);
    assert_eq!(
        gw.listeners.iter().map(|l| l.task_name()).collect::<Vec<_>>(),
        ["accept", "accept.backup1", "accept.backup2"]
    );

    // The SDK logs in on every port, one after another.
    for (i, addr) in gw.addrs.iter().enumerate() {
        let (client, mut events) = Client::builder(addr.to_string())
            .trust(TrustAnchor::CaPem(ca.as_bytes().to_vec()))
            .account(fa())
            .password("pw")
            .login_timeout(WAIT)
            .no_reconnect()
            .connect()
            .await
            .unwrap_or_else(|e| panic!("login on listener {i} ({addr}): {e}"));
        assert!(matches!(
            events.recv().await,
            Some(Event::LoggedIn { reconnect: false, .. })
        ));
        let login = tokio::time::timeout(WAIT, logins.recv()).await.unwrap().unwrap();
        assert_eq!(login.full_account, fa());
        client.close().await;
    }
    // A second connection on the first backup port.
    let mut extra = try_tls_connect(gw.addrs[1], &ca).await.unwrap();
    extra.write_all(&login_frame()).await.unwrap();
    extra.flush().await.unwrap();
    tokio::time::timeout(WAIT, logins.recv()).await.unwrap().unwrap();

    let counts: Vec<u64> = gw.listeners.iter().map(|l| l.accepted()).collect();
    assert_eq!(counts, [1, 2, 1]);
    let m = &gw.gateway.metrics;
    assert_eq!(
        m.accepted.load(std::sync::atomic::Ordering::Relaxed),
        4,
        "the shared counters add up every listener"
    );
    // The relay counter moves after dispatch has the login.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let relays = m.relays_total.load(std::sync::atomic::Ordering::Relaxed);
        if relays == 4 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "relays_total stayed at {relays} instead of 4"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let a = &gw.addrs;
    assert_eq!(
        listeners_summary(&gw.listeners).unwrap(),
        format!("listeners={}:1/{}:2/{}:1", a[0], a[1], a[2])
    );
    assert_eq!(
        listeners_summary(&gw.listeners[..1]),
        None,
        "a gateway without backup ports keeps its stats line"
    );
    drop(extra);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gateway_without_backup_ports_has_one_listener() {
    let (dispatch_addr, _logins) = fake_dispatch().await;
    let (gw, _ca) = start_gateway(dispatch_addr.to_string(), |c| c.gateway.backup_ports.clear()).await;
    assert_eq!(gw.addrs, [gw.addr]);
    assert_eq!(gw.listeners.len(), 1);
    assert_eq!(listeners_summary(&gw.listeners), None);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_port_in_use_stops_the_start_and_names_the_address() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let primary = free_port();
    let dev = generate_dev_certificate(&["127.0.0.1".into()]).unwrap();
    let acceptor = acceptor_from_der(dev.chain, dev.key).unwrap();
    let cfg = config(format!("127.0.0.1:{}", free_port()), |c| {
        c.gateway.bind = format!("127.0.0.1:{primary}");
        c.gateway.backup_ports = vec![0, taken_port];
    });
    let err = start_with_tls(cfg, Some(acceptor.clone()), None)
        .await
        .err()
        .expect("a backup port in use stops the start")
        .to_string();
    assert!(
        err.contains(&format!("gateway could not bind backup 127.0.0.1:{taken_port}")),
        "{err}"
    );
    // The listeners bound before the failure are closed again.
    drop(std::net::TcpListener::bind(("127.0.0.1", primary)).expect("the primary port is free again"));

    // The primary port in use: the message names it without "backup".
    let cfg = config(format!("127.0.0.1:{}", free_port()), |c| {
        c.gateway.bind = format!("127.0.0.1:{taken_port}");
        c.gateway.backup_ports = vec![0];
    });
    let err = start_with_tls(cfg, Some(acceptor), None)
        .await
        .err()
        .expect("the primary port in use stops the start")
        .to_string();
    assert!(
        err.contains(&format!("gateway could not bind 127.0.0.1:{taken_port}")),
        "{err}"
    );
    drop(taken);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_per_address_limit_covers_every_port() {
    let (dispatch_addr, mut logins) = fake_dispatch().await;
    let (gw, ca) = start_gateway(dispatch_addr.to_string(), |c| c.guard.per_ip_max_concurrent = 1).await;
    let mut held = try_tls_connect(gw.addrs[0], &ca).await.unwrap();
    held.write_all(&login_frame()).await.unwrap();
    held.flush().await.unwrap();
    tokio::time::timeout(WAIT, logins.recv()).await.unwrap().unwrap();
    // The address already has its one connection: the backup ports turn it away before TLS too.
    for backup in &gw.addrs[1..] {
        assert!(
            try_tls_connect(*backup, &ca).await.is_err(),
            "the per-address limit applies on {backup}"
        );
    }
    assert_eq!(
        gw.gateway.metrics.rejected.load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        gw.listeners[1].accepted() + gw.listeners[2].accepted(),
        2,
        "rejected sockets were accepted by their listener"
    );
    drop(held);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ban_earned_on_one_port_holds_on_every_port() {
    let (dispatch_addr, _logins) = fake_dispatch().await;
    let (gw, ca) = start_gateway(dispatch_addr.to_string(), |c| c.guard.ban_after_failures = 2).await;
    for _ in 0..2 {
        let mut c = try_tls_connect(gw.addrs[0], &ca).await.unwrap();
        c.write_all(&order_frame()).await.unwrap();
        c.flush().await.unwrap();
        expect_closed(&mut c).await;
    }
    for addr in &gw.addrs {
        assert!(
            try_tls_connect(*addr, &ca).await.is_err(),
            "a banned address must not complete TLS on {addr}"
        );
    }
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_closes_every_port() {
    let (dispatch_addr, _logins) = fake_dispatch().await;
    let (gw, ca) = start_gateway(dispatch_addr.to_string(), |_| {}).await;
    let addrs = gw.addrs.clone();
    for addr in &addrs {
        drop(try_tls_connect(*addr, &ca).await.unwrap());
    }
    gw.shutdown().await;
    for addr in &addrs {
        let r = tokio::time::timeout(WAIT, TcpStream::connect(addr))
            .await
            .expect("the connect ends in time");
        assert!(r.is_err(), "{addr} still accepts connections after shutdown");
    }
}
