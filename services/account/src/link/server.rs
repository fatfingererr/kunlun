//! K4 uplink listener and worker.
//!
//! The worker processes messages in arrival order and commits each message after its order is
//! queued or rejected, its report is applied or identified as a duplicate, or its query response
//! is delivered. Dispatch advances its cumulative acknowledgment from these commits. Messages
//! that cannot be decoded or come from disallowed peers must also be committed so the channel
//! does not stall.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::wire::link::LinkUp;

use crate::config::{AccountLinkSection, ROLE_LABEL};
use crate::ingress::LinkHandler;
use crate::metrics::Metrics;

/// Start the K4 listener and worker; return an error if binding fails.
pub async fn start_link_server(
    cfg: &AccountLinkSection,
    handler: Arc<LinkHandler>,
) -> Result<(JoinHandle<()>, JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel::<InboundPayload>(4096);
    let bind = cfg.bind.clone();
    let mut server = tokio::spawn(start_redundant_tcp_server(
        bind.clone(),
        tx,
        cfg.ack_batch_size,
        cfg.ack_batch_interval_ms,
        ROLE_LABEL,
    ));
    // A listener that cannot bind exits immediately; allow time for that failure to surface.
    if let Ok(joined) = tokio::time::timeout(Duration::from_millis(300), &mut server).await {
        match joined {
            Ok(Err(e)) => bail!("K4 listener failed to bind {bind}: {e}"),
            Ok(Ok(())) => bail!("K4 listener exited unexpectedly"),
            Err(e) => bail!("K4 listener task failed: {e}"),
        }
    }
    let server = tokio::spawn(async move {
        match server.await {
            Ok(Err(e)) => warn!("account.link: listener.stopped err=\"{e}\""),
            Ok(Ok(())) => {}
            Err(e) => warn!("account.link: listener.task.failed err=\"{e}\""),
        }
    });
    info!("account.link: listen addr={bind}");
    let allowed = cfg.allowed_peers.clone();
    let worker = tokio::spawn(run_worker(rx, handler, allowed));
    Ok((server, worker))
}

async fn run_worker(mut rx: mpsc::Receiver<InboundPayload>, handler: Arc<LinkHandler>, allowed: Vec<IpAddr>) {
    while let Some(inbound) = rx.recv().await {
        let peer = inbound.peer_addr.ip();
        if !allowed.is_empty() && !allowed.contains(&peer) {
            Metrics::inc(&handler.metrics.link_peer_denied);
            warn!("account.link: peer.denied peer={}", inbound.peer_addr);
            commit(&inbound).await;
            continue;
        }
        if handler.downlink.set_handle(&inbound.push_handle) {
            info!(
                "account.link: dispatch.attached peer={} cid={}",
                inbound.peer_addr,
                inbound.channel_id.short_hex()
            );
        }
        match LinkUp::decode(&inbound.payload) {
            Ok(up) => handler.handle(up, &inbound.payload).await,
            Err(e) => {
                Metrics::inc(&handler.metrics.link_decode_failed);
                warn!(
                    "account.link: decode.failed seq={} len={} err=\"{e}\"",
                    inbound.seq,
                    inbound.payload.len()
                );
            }
        }
        commit(&inbound).await;
    }
    info!("account.link: worker.stop");
}

async fn commit(inbound: &InboundPayload) {
    if let Err(e) = inbound.committer.commit(inbound.seq).await {
        warn!("account.link: commit.failed seq={} err=\"{e}\"", inbound.seq);
    }
}
