//! Gateway with fixed certificate files issued by a CA from `kunlun_common::tls_cert`.
//!
//! A client that trusts only `ca.pem` completes the TLS handshake and its Login frame reaches
//! dispatch behind the relay header; this keeps working after a restart on the same files and after
//! re-issuing the server certificate from the same CA, while a server certificate from another CA is
//! rejected by the client. `dev_self_signed = true` stays set throughout: the files always win.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::tls_cert::{self, CaBundle};
use kunlun_common::wire::client::{Credential, Login, Upstream};
use kunlun_gateway::config::GatewayConfig;
use kunlun_gateway::relay_header::{RelayHeader, RELAY_HEADER_LEN};
use kunlun_gateway::server::{start, RunningGateway};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::CertificateError;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

const WAIT: Duration = Duration::from_secs(10);

/// Issue a server certificate for `localhost` and `127.0.0.1` into `dir/server.pem` (chain) and
/// `dir/server.key`; returns the server certificate's fingerprint.
fn write_server_cert(dir: &Path, ca: &CaBundle) -> String {
    let server = tls_cert::issue_server_cert(ca, &["localhost".into(), "127.0.0.1".into()], 30).unwrap();
    std::fs::write(dir.join("server.pem"), &server.chain_pem).unwrap();
    std::fs::write(dir.join("server.key"), &server.key_pem).unwrap();
    tls_cert::inspect(&server.cert_pem).unwrap().sha256_fingerprint
}

fn config(dir: &Path, dispatch: SocketAddr) -> GatewayConfig {
    let mut cfg = GatewayConfig::default();
    cfg.gateway.bind = "127.0.0.1:0".into();
    cfg.gateway.handshake_timeout_ms = 3_000;
    cfg.tls.dev_self_signed = true;
    cfg.tls.cert_path = dir.join("server.pem").display().to_string();
    cfg.tls.key_path = dir.join("server.key").display().to_string();
    cfg.logging.dir = dir.join("logs");
    cfg.dispatch.addr = dispatch.to_string();
    cfg.dispatch.connect_timeout_ms = 1_000;
    cfg.guard.per_ip_new_per_sec = 1000;
    cfg.guard.per_ip_max_concurrent = 100;
    cfg.shutdown.grace_ms = 1_000;
    cfg
}

async fn connect(addr: SocketAddr, ca_pem: &str) -> std::io::Result<TlsStream<TcpStream>> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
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
    .await
    .expect("TLS handshake timed out")
}

fn login_frame() -> Vec<u8> {
    let full_account: FullAccount = "A0010000001".parse().unwrap();
    Upstream::Login(Login {
        full_account,
        credential: Credential::Password("fixed-cert-pw".into()),
    })
    .to_frame()
    .unwrap()
}

/// Handshake with a client that trusts `ca_pem`, send Login, and check that dispatch receives it.
async fn login_reaches_dispatch(gw: &RunningGateway, ca_pem: &str, dispatch: &TcpListener) {
    let mut client = connect(gw.addr, ca_pem)
        .await
        .expect("the client accepts the server certificate");
    let login = login_frame();
    client.write_all(&login).await.unwrap();
    client.flush().await.unwrap();

    let (mut relay, _) = tokio::time::timeout(WAIT, dispatch.accept()).await.unwrap().unwrap();
    let mut hdr = [0u8; RELAY_HEADER_LEN];
    relay.read_exact(&mut hdr).await.unwrap();
    RelayHeader::decode(&hdr).unwrap();
    let mut frame = vec![0u8; login.len()];
    relay.read_exact(&mut frame).await.unwrap();
    assert_eq!(frame, login);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_trusting_the_ca_survive_restarts_and_reissues() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let ca = tls_cert::generate_ca("kunlun test CA", 3650).unwrap();
    std::fs::write(dir.join("ca.pem"), &ca.cert_pem).unwrap();
    std::fs::write(dir.join("ca.key"), &ca.key_pem).unwrap();
    // What a client package carries.
    let ca_pem = std::fs::read_to_string(dir.join("ca.pem")).unwrap();
    let dispatch = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dispatch_addr = dispatch.local_addr().unwrap();
    let first = write_server_cert(dir, &ca);

    // Fixed certificate even though dev_self_signed = true: no development CA is generated.
    let gw = start(config(dir, dispatch_addr)).await.unwrap();
    assert!(gw.dev_ca_path.is_none());
    assert!(!dir.join("logs").join("gateway-dev-ca.pem").exists());
    login_reaches_dispatch(&gw, &ca_pem, &dispatch).await;
    gw.shutdown().await;

    // Restart on the same files.
    let gw = start(config(dir, dispatch_addr)).await.unwrap();
    login_reaches_dispatch(&gw, &ca_pem, &dispatch).await;
    gw.shutdown().await;

    // Re-issue from the same CA, read back from its files, and restart.
    let ca_from_files = CaBundle {
        cert_pem: std::fs::read_to_string(dir.join("ca.pem")).unwrap(),
        key_pem: std::fs::read_to_string(dir.join("ca.key")).unwrap(),
    };
    let second = write_server_cert(dir, &ca_from_files);
    assert_ne!(first, second, "a new server certificate");
    let gw = start(config(dir, dispatch_addr)).await.unwrap();
    login_reaches_dispatch(&gw, &ca_pem, &dispatch).await;
    gw.shutdown().await;

    // A server certificate from another CA: the client refuses the handshake.
    write_server_cert(dir, &tls_cert::generate_ca("another CA", 3650).unwrap());
    let gw = start(config(dir, dispatch_addr)).await.unwrap();
    let err = connect(gw.addr, &ca_pem).await.unwrap_err();
    let tls_err = err.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>());
    assert!(
        matches!(
            tls_err,
            Some(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer))
        ),
        "{err:?}"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), dispatch.accept())
            .await
            .is_err(),
        "nothing reaches dispatch"
    );
    gw.shutdown().await;
}

#[tokio::test]
async fn a_certificate_without_its_key_does_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let ca = tls_cert::generate_ca("kunlun test CA", 3650).unwrap();
    write_server_cert(dir.path(), &ca);
    let mut cfg = config(dir.path(), "127.0.0.1:9".parse().unwrap());
    cfg.tls.key_path = String::new();
    let err = start(cfg).await.err().expect("startup fails").to_string();
    assert!(err.contains("set both or neither"), "{err}");
}
