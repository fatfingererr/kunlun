//! gateway end to end with an rcgen development certificate: clients reach a fake or a real
//! dispatch relay through the gateway.
//!
//! Normal client flows use the `kunlun-client` SDK. Tests that inspect the relayed bytes or
//! deliberately send malformed or abusive frames use raw TLS sockets.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use kunlun_client::{Client, ClientBuilder, ClientError, NewOrderRequest, TrustAnchor};
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::hash_password_with;
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::wire::client::{
    ClientCodec, Credential, Downstream, ExecReport, Login, LoginResponse, NewOrder, Upstream,
};
use kunlun_common::wire::link::{
    DownBody, Hello, LinkDown, LinkUp, SessionOrigin, Target, UpBody, LINK_PROTOCOL_VERSION,
};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::relay_header::{RelayHeader, RELAY_HEADER_LEN};
use kunlun_gateway::server::{start_with_tls, RunningGateway};
use kunlun_gateway::tls::{acceptor_from_der, generate_dev_certificate};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::codec::Framed;

const WAIT: Duration = Duration::from_secs(10);
const ACCOUNT: &str = "A0010000001";
const PASSWORD: &str = "gw-test-pw";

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
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    tweak(&mut cfg);
    (start_with_tls(cfg, Some(acceptor), None).await.unwrap(), ca)
}

/// SDK client for [`ACCOUNT`] at `addr` that trusts `ca_pem`, without reconnect.
fn sdk_client(addr: SocketAddr, ca_pem: &str, password: &str) -> ClientBuilder {
    Client::builder(addr.to_string())
        .trust(TrustAnchor::CaPem(ca_pem.as_bytes().to_vec()))
        .account(fa())
        .password(password)
        .login_timeout(WAIT)
        .no_reconnect()
}

/// Forwards one TCP connection to `target`; returns the address to connect to, and the local
/// address of the forwarded connection, which is the client address the gateway sees.
async fn forward_once(target: SocketAddr) -> (SocketAddr, oneshot::Receiver<SocketAddr>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut inbound, _) = listener.accept().await.unwrap();
        let mut outbound = TcpStream::connect(target).await.unwrap();
        let _ = tx.send(outbound.local_addr().unwrap());
        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
    });
    (addr, rx)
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
    let tls = TlsConnector::from(Arc::new(cfg))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    (tls, local)
}

fn login_frame() -> Vec<u8> {
    Upstream::Login(Login {
        full_account: fa(),
        credential: Credential::Password(PASSWORD.into()),
    })
    .to_frame()
    .unwrap()
}

fn order_frame(client_ref: u32) -> Vec<u8> {
    Upstream::NewOrder(NewOrder {
        full_account: fa(),
        client_ref,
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

async fn read_frame(s: &mut TcpStream) -> Vec<u8> {
    let mut hdr = [0u8; 4];
    s.read_exact(&mut hdr).await.unwrap();
    let len = u32::from_be_bytes(hdr) as usize;
    let mut out = hdr.to_vec();
    out.resize(4 + len, 0);
    s.read_exact(&mut out[4..]).await.unwrap();
    out
}

/// Reads until EOF or an error (the connection was closed).
async fn expect_closed<S: AsyncReadExt + Unpin>(s: &mut S) {
    let mut buf = [0u8; 64];
    let r = tokio::time::timeout(WAIT, s.read(&mut buf))
        .await
        .expect("timed out waiting for the close");
    assert!(
        matches!(r, Ok(0) | Err(_)),
        "the connection should be closed, but read {r:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_header_and_bidirectional_passthrough() {
    let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw, ca) = start_gateway(fake.local_addr().unwrap().to_string(), |_| {}).await;
    let (mut client, client_local) = tls_connect(gw.addr, &ca).await;
    let t0 = now_ms();

    // Login and the first order back to back
    let login = login_frame();
    let order = order_frame(1);
    client.write_all(&login).await.unwrap();
    client.write_all(&order).await.unwrap();
    client.flush().await.unwrap();

    let (mut d, _) = tokio::time::timeout(WAIT, fake.accept()).await.unwrap().unwrap();
    let mut hdr = [0u8; RELAY_HEADER_LEN];
    d.read_exact(&mut hdr).await.unwrap();
    let h = RelayHeader::decode(&hdr).unwrap();
    assert_eq!(h.client_addr(), client_local);
    assert!(h.accept_ts_ms >= t0.saturating_sub(5_000) && h.accept_ts_ms <= now_ms() + 1);
    assert_eq!(read_frame(&mut d).await, login);
    assert_eq!(read_frame(&mut d).await, order);

    // Downstream frames reach the client unchanged
    let resp = Downstream::LoginResponse(LoginResponse {
        accepted: true,
        reject_code: 0,
        full_account: fa(),
        session_id: 99,
        server_time_ms: 1,
        text: "ok".into(),
    });
    let er = Downstream::ExecReport(ExecReport {
        reply_seq: 5,
        full_account: fa(),
        fix: bytes::Bytes::from_static(b"8=FIX.4.4\x01"),
    });
    d.write_all(&resp.to_frame().unwrap()).await.unwrap();
    d.write_all(&er.to_frame().unwrap()).await.unwrap();
    let mut framed = Framed::new(client, ClientCodec);
    assert_eq!(
        tokio::time::timeout(WAIT, framed.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        resp
    );
    assert_eq!(
        tokio::time::timeout(WAIT, framed.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        er
    );

    // Later upstream frames keep passing through
    let order2 = order_frame(2);
    framed.get_mut().write_all(&order2).await.unwrap();
    framed.get_mut().flush().await.unwrap();
    assert_eq!(read_frame(&mut d).await, order2);

    // A second Login after logging in: the gateway drops the relay
    framed.get_mut().write_all(&login_frame()).await.unwrap();
    framed.get_mut().flush().await.unwrap();
    expect_closed(&mut d).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while gw
        .gateway
        .metrics
        .protocol_violations
        .load(std::sync::atomic::Ordering::Relaxed)
        != 1
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the protocol violation was not counted"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_login_or_oversized_first_frame_is_rejected() {
    let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw, ca) = start_gateway(fake.local_addr().unwrap().to_string(), |_| {}).await;

    let (mut c, _) = tls_connect(gw.addr, &ca).await;
    c.write_all(&order_frame(3)).await.unwrap();
    c.flush().await.unwrap();
    expect_closed(&mut c).await;

    let (mut c, _) = tls_connect(gw.addr, &ca).await;
    c.write_all(&70_000u32.to_be_bytes()).await.unwrap();
    c.write_all(&[0x01]).await.unwrap();
    c.flush().await.unwrap();
    expect_closed(&mut c).await;

    // dispatch must not receive any connection
    assert!(tokio::time::timeout(Duration::from_millis(300), fake.accept())
        .await
        .is_err());
    assert_eq!(
        gw.gateway
            .metrics
            .bad_first_frame
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        gw.gateway
            .metrics
            .relays_total
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_failures_get_banned() {
    let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (gw, ca) = start_gateway(fake.local_addr().unwrap().to_string(), |c| {
        c.guard.ban_after_failures = 2;
    })
    .await;
    for _ in 0..2 {
        let (mut c, _) = tls_connect(gw.addr, &ca).await;
        c.write_all(&order_frame(4)).await.unwrap();
        c.flush().await.unwrap();
        expect_closed(&mut c).await;
    }
    // Third attempt: silently rejected, the TLS handshake never completes
    let tcp = TcpStream::connect(gw.addr).await.unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(ca.as_bytes()).unwrap())
        .unwrap();
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let r = tokio::time::timeout(
        WAIT,
        TlsConnector::from(Arc::new(cfg)).connect(ServerName::try_from("localhost").unwrap(), tcp),
    )
    .await
    .unwrap();
    assert!(r.is_err(), "a banned IP must not complete the TLS handshake");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dispatch_unavailable_returns_login_reject() {
    let (gw, ca) = start_gateway(format!("127.0.0.1:{}", free_port()), |_| {}).await;
    let err = sdk_client(gw.addr, &ca, PASSWORD)
        .connect()
        .await
        .expect_err("dispatch is unreachable");
    match &err {
        ClientError::LoginRejected { code, .. } => assert_eq!(*code, RejectCode::DownstreamUnavailable.as_u16()),
        other => panic!("{other:?}"),
    }
    assert!(err.is_retryable(), "an unreachable dispatch is worth retrying");
}

// ---------------------------------------------------------------------------
// Through the gateway into a real dispatch
// ---------------------------------------------------------------------------

/// Fake account: answers HelloAck, commits everything, and hands every upstream message to the test.
fn fake_account() -> (String, mpsc::UnboundedReceiver<LinkUp>) {
    let addr = format!("127.0.0.1:{}", free_port());
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(256);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 2, "account "));
    let (up_tx, up_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(inbound) = rx.recv().await {
            if let Ok(up) = LinkUp::decode(&inbound.payload) {
                if matches!(up.body, UpBody::Hello(_)) {
                    let ack = LinkDown {
                        target: Target::All,
                        body: DownBody::HelloAck(Hello {
                            boot_id: 1,
                            protocol_version: LINK_PROTOCOL_VERSION,
                        }),
                    };
                    let _ = inbound.push_handle.push(&ack.encode().unwrap()).await;
                }
                let _ = up_tx.send(up);
            }
            let _ = inbound.committer.commit(inbound.seq).await;
        }
    });
    (addr, up_rx)
}

async fn start_dispatch(
    account_addr: &str,
    dir: &tempfile::TempDir,
    allowed: Vec<std::net::IpAddr>,
) -> kunlun_dispatch::bootstrap::Running {
    let hash = hash_password_with(PASSWORD, argon2::Params::new(8, 1, 1, None).unwrap()).unwrap();
    let clients = dir.path().join("clients.toml");
    std::fs
        ::write(&clients, format!("[[client]]\nfull_account = \"{ACCOUNT}\"\nstatus = \"active\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n"))
        .unwrap();
    let mut cfg = kunlun_dispatch::config::DispatchConfig::default();
    cfg.relay.bind = "127.0.0.1:0".into();
    cfg.relay.allowed_peers = allowed;
    cfg.dma.bind = "127.0.0.1:0".into();
    cfg.http.enabled = false;
    cfg.reply_ingress.bind = format!("127.0.0.1:{}", free_port());
    cfg.account_link.addr = account_addr.to_string();
    cfg.account_link.reconnect_backoff_initial_ms = 20;
    cfg.customer.clients_path = Some(clients);
    kunlun_dispatch::bootstrap::start(cfg).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_through_gateway_into_real_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let (account_addr, mut ups) = fake_account();
    let d = start_dispatch(&account_addr, &dir, vec!["127.0.0.1".parse().unwrap()]).await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while !d.ctx.link.is_ready() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (gw, ca) = start_gateway(d.relay_addr.to_string(), |_| {}).await;
    let (via, client_addr) = forward_once(gw.addr).await;
    let (client, _events) = sdk_client(via, &ca, PASSWORD).connect().await.unwrap();
    let sid = client.session_id().unwrap();
    let local = client_addr.await.unwrap();

    // The account sees a relay session whose peer is the client's real address
    let opened = tokio::time::timeout(WAIT, async {
        loop {
            let up = ups.recv().await.unwrap();
            if let UpBody::SessionOpened(info) = up.body {
                return (up.session_id, info);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(opened.0, sid);
    assert_eq!(opened.1.origin, SessionOrigin::Relay);
    assert_eq!(opened.1.peer, local);

    // An order travels gateway -> dispatch -> account
    let order = NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Sell, Price::new(108_000, 5).unwrap(), 1000)
        .with_tif(TimeInForce::Ioc);
    let client_ref = client.new_order(order).unwrap();
    let up = tokio::time::timeout(WAIT, async {
        loop {
            let up = ups.recv().await.unwrap();
            if matches!(up.body, UpBody::NewOrder(_)) {
                return up;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(up.session_id, sid);
    match up.body {
        UpBody::NewOrder(o) => assert_eq!(o.client_ref, client_ref),
        other => panic!("{other:?}"),
    }

    // Wrong password: dispatch rejects the login and the gateway passes the answer through
    let err = sdk_client(gw.addr, &ca, "wrong")
        .connect()
        .await
        .expect_err("wrong password");
    assert!(
        matches!(&err, ClientError::LoginRejected { code, .. } if *code == RejectCode::LoginFailed.as_u16()),
        "{err:?}"
    );
    client.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dispatch_relay_rejects_gateway_not_in_allowed_peers() {
    let dir = tempfile::tempdir().unwrap();
    let (account_addr, _ups) = fake_account();
    // The relay only allows 192.0.2.1; the local gateway is not on the list
    let d = start_dispatch(&account_addr, &dir, vec!["192.0.2.1".parse().unwrap()]).await;
    let (gw, ca) = start_gateway(d.relay_addr.to_string(), |_| {}).await;
    let err = sdk_client(gw.addr, &ca, PASSWORD)
        .connect()
        .await
        .expect_err("relay connection refused by dispatch");
    assert!(
        matches!(err, ClientError::Io(_)),
        "a relay connection outside allowed_peers must be closed without an answer: {err:?}"
    );
    assert_eq!(d.ctx.sessions.len(), 0);
}
