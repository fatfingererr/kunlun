//! Intake listener: accept loop with failure-specific backoff and rate-limited logs; a connection
//! from a source outside `[order] allowed_peers` is closed before a byte is read, the others go
//! to [`super::connection`].

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use super::connection::{handle_connection, ServerContext};

/// Minimum log interval for repeated accept failures, especially when file descriptors are exhausted.
const ACCEPT_ERR_LOG_MIN_INTERVAL: Duration = Duration::from_millis(1_000);
/// Backoff when file descriptors are exhausted.
const ACCEPT_FD_EXHAUSTION_BACKOFF: Duration = Duration::from_millis(50);
/// Consecutive non-descriptor failures before backoff; an isolated failure is often a peer reset before accept.
const ACCEPT_ERR_BACKOFF_STREAK: u32 = 10;
/// Backoff for repeated failures other than descriptor exhaustion.
const ACCEPT_ERR_BACKOFF: Duration = Duration::from_millis(100);

/// Whether `peer` may connect: listed in `allowed`, or `allowed` is empty.
pub fn peer_allowed(allowed: &[IpAddr], peer: IpAddr) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let peer = peer.to_canonical();
    allowed.iter().any(|a| a.to_canonical() == peer)
}

/// Bind the listen address.
pub async fn bind(addr: &str) -> Result<TcpListener> {
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("order.tcpsrv: failed to bind {addr}"))?;
    info!(
        "order.tcpsrv: order.boot.tcp.bound tgt={}",
        listener
            .local_addr()
            .map_or_else(|_| addr.to_string(), |a| a.to_string())
    );
    Ok(listener)
}

/// Run the accept loop, stopping on a shutdown signal.
pub fn spawn_accept_loop(
    listener: TcpListener,
    ctx: Arc<ServerContext>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut streak = 0u32;
        let mut last_log: Option<Instant> = None;
        let mut refused = 0u64;
        let mut last_refused_log: Option<Instant> = None;
        loop {
            let accepted = tokio::select! {
                r = listener.accept() => r,
                _ = shutdown.changed() => {
                    info!("order.tcpsrv: accept.stop");
                    return;
                }
            };
            let (socket, peer): (_, SocketAddr) = match accepted {
                Ok(v) => {
                    streak = 0;
                    v
                }
                Err(e) => {
                    // An accept failure must not end the loop or the service would silently stop taking connections.
                    let kind = kunlun_common::system::classify_accept_error(&e);
                    streak = streak.saturating_add(1);
                    if streak == 1 || last_log.is_none_or(|t| t.elapsed() >= ACCEPT_ERR_LOG_MIN_INTERVAL) {
                        error!("order.tcpsrv: order.accept.failed err=\"{e}\" streak={streak}");
                        last_log = Some(Instant::now());
                    }
                    if kind.is_fd_exhaustion() {
                        tokio::time::sleep(ACCEPT_FD_EXHAUSTION_BACKOFF).await;
                    } else if streak > ACCEPT_ERR_BACKOFF_STREAK {
                        tokio::time::sleep(ACCEPT_ERR_BACKOFF).await;
                    }
                    continue;
                }
            };
            if !peer_allowed(&ctx.allowed_peers, peer.ip()) {
                refused += 1;
                if last_refused_log.is_none_or(|t| t.elapsed() >= ACCEPT_ERR_LOG_MIN_INTERVAL) {
                    warn!("order.tcpsrv: peer.refused peer=\"{peer}\" refused={refused} hint=\"not in [order] allowed_peers\"");
                    last_refused_log = Some(Instant::now());
                }
                drop(socket);
                continue;
            }
            if let Err(e) = socket.set_nodelay(true) {
                warn!("order.tcpsrv: set_nodelay.failed peer={peer} err=\"{e}\"");
            }
            kunlun_common::socket_tuning::tune_internal_socket(&socket, true);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                handle_connection(socket, peer, ctx).await;
            });
        }
    })
}
