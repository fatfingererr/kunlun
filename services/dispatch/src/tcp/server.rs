//! Generic accept loop shared by relay and DMA listeners.
//!
//! Every new connection passes three gates in order. A failure is rejected silently after a
//! randomized delay, with no response bytes:
//!
//! 1. Blocklist (manual administration blocks or accumulated login failures). For relay, the peer
//!    is gateway, so check the client IP after reading the relay header.
//! 2. Source allowlist (`allowed_peers` for relay; all DMA-allowed addresses in client data for DMA).
//! 3. Connection gate: global limit, per-IP concurrency, and per-IP new-connection rate. An RAII
//!    permit is returned automatically when the connection ends.
//!
//! Each listener's connection handler enforces its handshake timeout from the time of accept.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::graceful_shutdown::ShutdownToken;
use kunlun_common::ip_defense::{
    silent_reject, BlacklistDecision, ConnectionGuard, ConnectionPermit, GuardDeny, IpBlacklist, SilentRejectReason,
};
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};

use crate::metrics::Metrics;

/// Source-allow decision.
pub type AllowFn = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

/// Admission policy for the accept loop.
#[derive(Clone)]
pub struct AcceptPolicy {
    /// Listener name for logging.
    pub name: &'static str,
    /// Whether to check the blocklist at accept time.
    pub check_blacklist: bool,
    /// Source allowlist.
    pub allow: AllowFn,
    /// Connection gate.
    pub guard: Arc<ConnectionGuard>,
    /// Blocklist.
    pub blacklist: Arc<IpBlacklist>,
    /// Counters.
    pub metrics: Arc<Metrics>,
}

/// Build an allow decision from a fixed list; an empty list rejects everyone.
pub fn allow_list(peers: Vec<IpAddr>) -> AllowFn {
    let peers: Vec<IpAddr> = peers.into_iter().map(|p| p.to_canonical()).collect();
    Arc::new(move |ip| peers.contains(&ip))
}

fn reject(stream: TcpStream, reason: SilentRejectReason, metrics: &Metrics) {
    metrics.inc(&metrics.accept_rejected);
    tokio::spawn(silent_reject(stream, reason));
}

/// Run the accept loop until shutdown, spawning `handler` for each admitted connection.
pub async fn run_accept_loop<F, Fut>(
    listener: TcpListener,
    policy: AcceptPolicy,
    mut shutdown: ShutdownToken,
    handler: F,
) where
    F: Fn(TcpStream, SocketAddr, ConnectionPermit) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let local = listener.local_addr().map(|a| a.to_string()).unwrap_or_default();
    info!("dispatch.tcp: listen name={} addr=\"{local}\"", policy.name);
    let mut consecutive_errors: u32 = 0;
    loop {
        let accepted = tokio::select! {
            _ = shutdown.wait() => break,
            r = listener.accept() => r,
        };
        let (stream, peer) = match accepted {
            Ok(x) => {
                consecutive_errors = 0;
                x
            }
            Err(e) => {
                consecutive_errors = consecutive_errors.saturating_add(1);
                if consecutive_errors <= 3 || consecutive_errors.is_power_of_two() {
                    warn!(
                        "dispatch.tcp: accept.failed name={} err=\"{e}\" consecutive={consecutive_errors}",
                        policy.name
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let ip = peer.ip().to_canonical();
        if policy.check_blacklist {
            if let BlacklistDecision::Deny { .. } = policy.blacklist.check(ip) {
                reject(
                    stream,
                    SilentRejectReason::Blacklisted {
                        ip,
                        reason_label: "blacklisted",
                    },
                    &policy.metrics,
                );
                continue;
            }
        }
        if !(policy.allow)(ip) {
            warn!("dispatch.tcp: peer.not.allowed name={} peer=\"{peer}\"", policy.name);
            reject(
                stream,
                SilentRejectReason::ProtocolAbuse {
                    ip,
                    kind: "peer_not_allowed",
                },
                &policy.metrics,
            );
            continue;
        }
        let permit = match policy.guard.admit(ip) {
            Ok(p) => p,
            Err(deny) => {
                let reason = match deny {
                    GuardDeny::GlobalLimitExceeded => SilentRejectReason::ConnGuardGlobal,
                    GuardDeny::PerIpLimitExceeded(used) => SilentRejectReason::ConnGuardPerIp { ip, used },
                    GuardDeny::PerIpRateExceeded(retry_after_ms) => {
                        SilentRejectReason::ConnGuardRate { ip, retry_after_ms }
                    }
                };
                reject(stream, reason, &policy.metrics);
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        tokio::spawn(handler(stream, peer, permit));
    }
    info!("dispatch.tcp: listen.stopped name={}", policy.name);
}
