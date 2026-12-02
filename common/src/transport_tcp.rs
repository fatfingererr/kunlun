//! `TcpTransport`: TCP transport implementation for `RedundantChannel`.
//!
//! Used for persistent K4 (dispatch ↔ account), K5 (account → order across hosts),
//! K6a (order → reply across hosts), K6b (reply → dispatch), and service → system connections.
//!
//! Provides a connection timeout (two seconds by default) and a `peer_label` for logs
//! and metrics. TCP_NODELAY is enabled by default to reduce latency for small packets.
//!
//! # TCP keepalive
//!
//! Enables `SO_KEEPALIVE` by default (probe every ten seconds after 30 seconds idle).
//! These persistent channels can be completely idle because RESEND mode has no framework
//! heartbeat. A stateful firewall or NAT may close an idle session (often after about
//! ten minutes), causing `Connection reset by peer` on the next transfer. Keepalive
//! traffic keeps the idle timer below that threshold and helps the OS detect a failed
//! peer so `reconnect_loop` can reconnect.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;

use crate::redundant_channel::{Transport, WireCodec};

/// TCP transport across hosts.
pub struct TcpTransport {
    peer_addr: String,
    connect_timeout: Duration,
    nodelay: bool,
    /// Keepalive idle threshold before probing begins.
    keepalive_time: Duration,
    /// Interval between keepalive probes.
    keepalive_interval: Duration,
}

impl TcpTransport {
    /// Creates a transport with `peer_addr` in `host:port` form.
    pub fn new(peer_addr: impl Into<String>) -> Self {
        Self {
            peer_addr: peer_addr.into(),
            connect_timeout: Duration::from_secs(2),
            nodelay: true,
            keepalive_time: Duration::from_secs(30),
            keepalive_interval: Duration::from_secs(10),
        }
    }

    /// Sets the connection timeout.
    pub fn with_connect_timeout(mut self, dur: Duration) -> Self {
        self.connect_timeout = dur;
        self
    }

    /// Sets whether TCP_NODELAY is enabled.
    pub fn with_nodelay(mut self, nodelay: bool) -> Self {
        self.nodelay = nodelay;
        self
    }

    /// Sets the TCP keepalive idle threshold and probe interval. `time` must be well
    /// below the idle timeout of any intermediary on the path to preserve the session.
    pub fn with_tcp_keepalive(mut self, time: Duration, interval: Duration) -> Self {
        self.keepalive_time = time;
        self.keepalive_interval = interval;
        self
    }
}

#[async_trait]
impl Transport for TcpTransport {
    type Stream = TcpStream;

    async fn connect(&self) -> Result<Self::Stream> {
        let fut = TcpStream::connect(&self.peer_addr);
        let stream = tokio::time::timeout(self.connect_timeout, fut)
            .await
            .map_err(|_| {
                anyhow!(
                    "tcp connect timeout after {:?} (peer={})",
                    self.connect_timeout,
                    self.peer_addr
                )
            })?
            .with_context(|| format!("tcp connect failed: peer={}", self.peer_addr))?;
        if self.nodelay {
            let _ = stream.set_nodelay(true);
        }
        // Enable SO_KEEPALIVE on a best-effort basis, as with nodelay. with_interval
        // requires socket2's "all" feature; with_retries is unavailable on Windows,
        // so use the OS default probe count.
        let ka = TcpKeepalive::new()
            .with_time(self.keepalive_time)
            .with_interval(self.keepalive_interval);
        let _ = SockRef::from(&stream).set_tcp_keepalive(&ka);
        Ok(stream)
    }

    fn peer_label(&self) -> &str {
        &self.peer_addr
    }

    fn local_label(&self) -> String {
        egress_source_ip(&self.peer_addr).unwrap_or_else(|| "-".to_string())
    }

    fn stream_local_label(&self, stream: &Self::Stream) -> String {
        stream
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "-".to_string())
    }

    fn wire_codec(&self) -> WireCodec {
        WireCodec::Envelope
    }
}

/// Determines the local source IP for outbound traffic to `peer_addr`.
///
/// A failed TCP connect does not provide a usable local source address. Connecting an
/// otherwise idle UDP socket to the target triggers the OS routing lookup. The socket's
/// local bound address is the source IP that outbound traffic would use. UDP `connect`
/// sends no packet and does not require a reachable peer, so this also works when TCP
/// cannot connect.
///
/// Returns only the IP. The OS assigns a TCP ephemeral source port on successful
/// connection, so the port cannot be known after a failed connect; reporting the UDP
/// probe's port would be misleading. Returns `None` if routing, address resolution,
/// or any other probe step fails.
fn egress_source_ip(peer_addr: &str) -> Option<String> {
    let sock = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    sock.connect(peer_addr).ok()?;
    sock.local_addr().ok().map(|addr| addr.ip().to_string())
}
