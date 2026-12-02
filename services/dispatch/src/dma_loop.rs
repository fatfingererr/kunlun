//! Connection handling for directly connected DMA clients (K3).
//!
//! 1. The accept gate only allows source IPs on a client's DMA allowlist, and limits
//!    per-IP concurrency and new-connection rate.
//! 2. TLS is optional (`[dma.tls] enabled`); when enabled, the TLS handshake also counts
//!    against the handshake deadline.
//! 3. The first frame must be a Login (API key signature); see [`crate::dma_login`] for
//!    verification details.
//! 4. After login, DMA clients share the same upstream loop as Internet clients: account
//!    ownership checks, per-account rate limiting, and forwarding to account.
//!
//! Consecutive login or protocol failures accumulate toward the blacklist; once the
//! threshold is reached, connections from that IP are silently rejected during the ban.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use kunlun_common::ip_defense::{ConnectionPermit, FailureKind};
use kunlun_common::wire::link::SessionOrigin;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tracing::warn;

use crate::bootstrap::Context;
use crate::tcp::conn;

/// Build a TLS acceptor from PEM files.
pub fn load_tls_acceptor(cert_path: &Path, key_path: &Path) -> anyhow::Result<TlsAcceptor> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| anyhow::anyhow!("failed to read certificate {}: {e}", cert_path.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| anyhow::anyhow!("failed to parse certificate {}: {e}", cert_path.display()))?;
    anyhow::ensure!(
        !certs.is_empty(),
        "certificate file {} contains no certificates",
        cert_path.display()
    );
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| anyhow::anyhow!("failed to read private key {}: {e}", key_path.display()))?;
    tls_acceptor_from_der(certs, key)
}

/// Build a TLS acceptor from a DER certificate chain and private key (ring backend, does not depend on a global provider).
pub fn tls_acceptor_from_der(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> anyhow::Result<TlsAcceptor> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

/// Handle a single DMA connection.
pub async fn handle(ctx: Arc<Context>, stream: TcpStream, peer: SocketAddr, permit: ConnectionPermit) {
    ctx.metrics.inc(&ctx.metrics.dma_accepted);
    let deadline = Instant::now() + ctx.cfg.dma_handshake_timeout();
    match ctx.dma_tls.clone() {
        None => conn::serve(ctx, stream, SessionOrigin::Dma, peer, deadline, permit).await,
        Some(acceptor) => match tokio::time::timeout_at(deadline, acceptor.accept(stream)).await {
            Ok(Ok(tls)) => conn::serve(ctx, tls, SessionOrigin::Dma, peer, deadline, permit).await,
            Ok(Err(e)) => {
                ctx.blacklist
                    .record_failure(peer.ip().to_canonical(), FailureKind::TlsHandshakeFail);
                warn!("dispatch.dma: tls.handshake.failed peer=\"{peer}\" err=\"{e}\"");
            }
            Err(_) => {
                ctx.metrics.inc(&ctx.metrics.handshake_timeouts);
                ctx.blacklist
                    .record_failure(peer.ip().to_canonical(), FailureKind::SlowHandshake);
                warn!("dispatch.dma: tls.handshake.timeout peer=\"{peer}\"");
            }
        },
    }
}
