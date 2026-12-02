//! Internet client connection relayed by gateway over K2.
//!
//! 1. The accept gate allows only `[relay] allowed_peers` (gateway IPs).
//! 2. Read the fixed 32-byte [`RelayHeader`] before the handshake deadline to obtain the actual
//!    client address; disconnect on malformed input.
//! 3. Check the client IP against the blocklist, which includes administrative blocks and login failures.
//! 4. Continue through the shared flow: the first frame must be a password Login, followed by the uplink loop.

use std::net::SocketAddr;
use std::sync::Arc;

use kunlun_common::ip_defense::{BlacklistDecision, ConnectionPermit, FailureKind};
use kunlun_common::wire::link::SessionOrigin;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tracing::warn;

use crate::bootstrap::Context;
use crate::relay_header::{RelayHeader, RELAY_HEADER_LEN};
use crate::tcp::conn;

/// Handle a relayed connection.
pub async fn handle(ctx: Arc<Context>, mut stream: TcpStream, gateway: SocketAddr, permit: ConnectionPermit) {
    ctx.metrics.inc(&ctx.metrics.relay_accepted);
    let deadline = Instant::now() + ctx.cfg.relay_handshake_timeout();
    let mut buf = [0u8; RELAY_HEADER_LEN];
    match tokio::time::timeout_at(deadline, stream.read_exact(&mut buf)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            ctx.metrics.inc(&ctx.metrics.relay_header_errors);
            warn!("dispatch.relay: header.read.failed gateway=\"{gateway}\" err=\"{e}\"");
            return;
        }
        Err(_) => {
            ctx.metrics.inc(&ctx.metrics.handshake_timeouts);
            warn!("dispatch.relay: header.timeout gateway=\"{gateway}\"");
            return;
        }
    }
    let header = match RelayHeader::decode(&buf) {
        Ok(h) => h,
        Err(e) => {
            ctx.metrics.inc(&ctx.metrics.relay_header_errors);
            ctx.blacklist
                .record_failure(gateway.ip().to_canonical(), FailureKind::RelayHeaderFail);
            warn!("dispatch.relay: header.invalid gateway=\"{gateway}\" err=\"{e}\"");
            let _ = stream.shutdown().await;
            return;
        }
    };
    let client = header.client_addr();
    if let BlacklistDecision::Deny { bl_remaining_s, .. } = ctx.blacklist.check(client.ip()) {
        ctx.metrics.inc(&ctx.metrics.accept_rejected);
        warn!("dispatch.relay: client.blacklisted client=\"{client}\" remaining_s={bl_remaining_s}");
        let _ = stream.shutdown().await;
        return;
    }
    conn::serve(ctx, stream, SessionOrigin::Relay, client, deadline, permit).await;
}
