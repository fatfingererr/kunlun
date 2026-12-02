//! System's sole inbound listener (default `127.0.0.1:7777`) and request dispatch.
//!
//! `redundant_tcp_server` handles envelopes, handshakes, sequencing, cumulative acknowledgments,
//! and server push. This module routes by the first payload byte:
//!
//! | First byte | Destination |
//! |---|---|
//! | `0x01` query | Query worker, then `commit_with_reply` |
//! | `0x02` heartbeat | Commit directly without a reply |
//! | `0x03` subscribe | Subscribe worker (`subscribe_control`, `subscribe_directory` with `[directory] enabled`, or `subscribe_announcements` with `[announcements] enabled`), then `commit_with_reply` |
//! | `0x05` ready | Ready worker, then commit |
//! | `0x07` directory ack | Directory acknowledgment worker, then commit |
//! | `0x09` announcement ack | Announcement acknowledgment worker, then commit |
//! | Other | Warn and commit to avoid stalling cumulative acknowledgment |
//!
//! `0x04`, `0x06` and `0x08` are system-to-client push types and do not appear inbound. Each
//! inbound message updates that channel's push target (control, directory and announcement
//! subscribers) so pushes use a client's new connection after reconnecting.

use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use kunlun_common::redundant_tcp_server::{
    start_redundant_tcp_server, AckCommitter, InboundPayload, SessionPushHandle,
};
use kunlun_common::system_redundant_client::{
    KIND_PREFIX_ANNOUNCE_ACK, KIND_PREFIX_DIRECTORY_ACK, KIND_PREFIX_HEARTBEAT, KIND_PREFIX_QUERY, KIND_PREFIX_READY,
    KIND_PREFIX_SUBSCRIBE,
};
use kunlun_common::uds_mux_protocol::ChannelId;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::account_registry::AccountRegistry;
use crate::announce::Announcements;
use crate::directory::Directory;

/// Inbound message kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundKind {
    /// Synchronous query.
    Query,
    /// Heartbeat.
    Heartbeat,
    /// Control-channel subscription.
    Subscribe,
    /// Drain complete.
    Ready,
    /// Acknowledgment of a directory push.
    DirectoryAck,
    /// Acknowledgment of an announcement push.
    AnnounceAck,
}

impl InboundKind {
    /// Classify by first byte; return `Err(byte)` for unknown values.
    pub fn from_byte(b: u8) -> Result<Self, u8> {
        match b {
            KIND_PREFIX_QUERY => Ok(Self::Query),
            KIND_PREFIX_HEARTBEAT => Ok(Self::Heartbeat),
            KIND_PREFIX_SUBSCRIBE => Ok(Self::Subscribe),
            KIND_PREFIX_READY => Ok(Self::Ready),
            KIND_PREFIX_DIRECTORY_ACK => Ok(Self::DirectoryAck),
            KIND_PREFIX_ANNOUNCE_ACK => Ok(Self::AnnounceAck),
            other => Err(other),
        }
    }
}

/// Message sent to a worker after removing the first byte.
pub struct Frame {
    /// client channel
    pub channel_id: ChannelId,
    /// Envelope sequence number.
    pub seq: u64,
    /// JSON body.
    pub body: Bytes,
    /// Commit and reply handle.
    pub committer: Arc<AckCommitter>,
    /// Push handle for this connection.
    pub push_handle: Arc<SessionPushHandle>,
    /// Peer address.
    pub peer: SocketAddr,
}

/// Worker entry points.
pub struct Dispatchers {
    /// query worker
    pub query: mpsc::Sender<Frame>,
    /// subscribe worker
    pub subscribe: mpsc::Sender<Frame>,
    /// ready worker
    pub ready: mpsc::Sender<Frame>,
    /// directory acknowledgment worker
    pub directory_ack: mpsc::Sender<Frame>,
    /// announcement acknowledgment worker
    pub announce_ack: mpsc::Sender<Frame>,
    /// The directory, whose subscribers' push targets follow reconnects too.
    pub directory: Option<Directory>,
    /// The announcements, whose subscribers' push targets follow reconnects too.
    pub announcements: Option<Announcements>,
}

/// Start the listener and dispatch task; its JoinHandle returns `Err` on bind failure.
pub fn spawn_listener(
    bind: String,
    dispatchers: Dispatchers,
    registry: Arc<AccountRegistry>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
) -> JoinHandle<anyhow::Result<()>> {
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(1024);
    tokio::spawn(async move {
        while let Some(inbound) = rx.recv().await {
            if !route_one(inbound, &dispatchers, &registry).await {
                break;
            }
        }
    });
    info!("system.listener: start addr=\"{bind}\" ack.batch={ack_batch_size} ack.ms={ack_batch_interval_ms}");
    tokio::spawn(start_redundant_tcp_server(
        bind,
        tx,
        ack_batch_size,
        ack_batch_interval_ms,
        crate::ROLE,
    ))
}

async fn route_one(inbound: InboundPayload, d: &Dispatchers, registry: &AccountRegistry) -> bool {
    registry.refresh_push(&inbound.channel_id, inbound.peer_addr, &inbound.push_handle);
    if let Some(dir) = &d.directory {
        dir.subscribers()
            .refresh_push(&inbound.channel_id, inbound.peer_addr, &inbound.push_handle);
    }
    if let Some(a) = &d.announcements {
        a.refresh_push(&inbound.channel_id, inbound.peer_addr, &inbound.push_handle);
    }
    let Some(&first) = inbound.payload.first() else {
        warn!(
            "system.listener: payload.empty seq={} cid={}",
            inbound.seq,
            inbound.channel_id.short_hex()
        );
        let _ = inbound.committer.commit(inbound.seq).await;
        return true;
    };
    let kind = match InboundKind::from_byte(first) {
        Ok(k) => k,
        Err(b) => {
            warn!(
                "system.listener: kind.unknown byte={b:#04x} seq={} cid={}",
                inbound.seq,
                inbound.channel_id.short_hex()
            );
            let _ = inbound.committer.commit(inbound.seq).await;
            return true;
        }
    };
    if kind == InboundKind::Heartbeat {
        debug!("system.listener: heartbeat cid={}", inbound.channel_id.short_hex());
        let _ = inbound.committer.commit(inbound.seq).await;
        return true;
    }
    let frame = Frame {
        channel_id: inbound.channel_id,
        seq: inbound.seq,
        body: inbound.payload.slice(1..),
        committer: inbound.committer,
        push_handle: inbound.push_handle,
        peer: inbound.peer_addr,
    };
    let target = match kind {
        InboundKind::Query => &d.query,
        InboundKind::Subscribe => &d.subscribe,
        InboundKind::Ready => &d.ready,
        InboundKind::DirectoryAck => &d.directory_ack,
        InboundKind::AnnounceAck => &d.announce_ack,
        InboundKind::Heartbeat => unreachable!("heartbeat already handled"),
    };
    if target.send(frame).await.is_err() {
        warn!("system.listener: worker.closed kind={kind:?}");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_bytes_match_client_constants() {
        assert_eq!(InboundKind::from_byte(0x01), Ok(InboundKind::Query));
        assert_eq!(InboundKind::from_byte(0x02), Ok(InboundKind::Heartbeat));
        assert_eq!(InboundKind::from_byte(0x03), Ok(InboundKind::Subscribe));
        assert_eq!(InboundKind::from_byte(0x05), Ok(InboundKind::Ready));
        assert_eq!(InboundKind::from_byte(0x07), Ok(InboundKind::DirectoryAck));
        assert_eq!(InboundKind::from_byte(0x09), Ok(InboundKind::AnnounceAck));
        // 0x04, 0x06 and 0x08 are only for pushes.
        assert_eq!(InboundKind::from_byte(0x04), Err(0x04));
        assert_eq!(InboundKind::from_byte(0x06), Err(0x06));
        assert_eq!(InboundKind::from_byte(0x08), Err(0x08));
        assert_eq!(InboundKind::from_byte(0x00), Err(0x00));
    }
}
