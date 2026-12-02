//! Shared server framework for `RedundantChannel<UdsTransport>`.
//!
//! # Topology
//!
//! The peer uses `RedundantChannel<UdsTransport>` in Cumulative mode. This server
//! accepts connections through a UnixListener. For each accepted stream:
//!
//! 1. Receive Handshake (kind=0x03), align channel_id, and reply with HandshakeAck.
//! 2. Repeatedly read mux frames:
//!    - `Request`: Apply ChannelSequencer.classify.
//!      - `Process`: Send `req.payload` to the business channel. After processing,
//!        the worker calls `committer.commit(seq)` to advance cumulative ACK.
//!      - `Dedup`: Ignore silently.
//!      - `Gap`: Send a mux Nack listing missing sequences for retransmission.
//!    - `Heartbeat`: Reply with HeartbeatAck.
//! 3. Send CumulativeAck after `ack_batch_size` records or `ack_batch_interval_ms` ms.
//!
//! The sequencer and in-flight barrier are shared across connections by channel ID
//! ([`ProgressRegistry`]). HandshakeAck and CumulativeAck report the highest
//! contiguous committed sequence.
//!
//! # Business payload convention
//!
//! Byte zero of `RequestFrame.payload` is the PayloadKind discriminator; the business
//! body starts at byte one. This matches the byte prefixed by the client-side
//! `RedundantChannel<UdsTransport>::send`. Business handlers decode both portions.
//!
//! # Public API
//!
//! `start_redundant_uds_server(socket_path, payload_tx, ack_batch_size, ack_batch_interval_ms)`
//! A long-running listener sends payloads to business workers through
//! `mpsc::Sender<InboundPayload>`. A worker **must** call
//! `inbound.committer.commit(seq)` after processing to advance ACK.
//!
//! # Security note
//!
//! This UDS server expects trusted local connections. A 0600 socket permission
//! is recommended; the framework does not additionally authenticate peers.

#![cfg(unix)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use bytes::Bytes;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, info, warn};

use crate::redundant_channel::{ChannelSequencer, SequencerDecision};
use crate::redundant_server::{missing_seqs_for_gap, InFlightTracker, ProgressRegistry};
use crate::uds_mux_protocol::{
    encode_cumulative_ack, encode_handshake_ack, encode_heartbeat, encode_nack, read_any_frame, role_label, AnyFrame,
    ChannelId, FrameKind, HANDSHAKE_STATUS_OK, MAX_NACK_COUNT,
};

/// Message delivered to a business worker.
pub struct InboundPayload {
    pub channel_id: ChannelId,
    pub seq: u64,
    pub payload: Bytes,
    /// Committer called after processing to trigger cumulative ACK batching.
    pub committer: Arc<AckCommitter>,
    /// Monotonic time when the reader received the frame, used to measure scheduling
    /// delays through reader, router, and lane. It does not affect business logic.
    pub recv_at: Instant,
}

/// ACK batcher for one connection, shared by business workers.
///
/// Contains an `InFlightTracker`. The reader calls `enter_inflight(seq)` after
/// classifying Process; the worker calls `commit(seq)` after processing. The tracker
/// computes the safe cumulative ACK limit as high_water when nothing is in flight,
/// or `min(inflight)-1` otherwise. Thus ACK K means every sequence through K has
/// committed, and client `outbox.evict_le(K)` cannot drop in-flight entries.
///
/// This holds even when per-account or per-shard workers commit higher sequences
/// before lower ones. A single FIFO worker naturally reduces to ACK equal to seq.
pub struct AckCommitter {
    sequencer: Arc<ChannelSequencer>,
    tracker: Arc<InFlightTracker>,
    /// Serialized writer for outbound mux frames.
    writer: Arc<Mutex<tokio::net::unix::OwnedWriteHalf>>,
    channel_id: ChannelId,
}

impl AckCommitter {
    /// Called after the reader classifies a frame as Process and before
    /// `payload_tx.send`, adding its sequence to the in-flight barrier.
    pub fn enter_inflight(&self, seq: u64) {
        self.tracker.enter(seq);
    }

    /// Called after a worker processes a sequence. Removes it from in-flight
    /// and may immediately broadcast CumulativeAck based on the tracker result.
    pub async fn commit(&self, seq: u64) -> Result<()> {
        self.sequencer.commit(seq);
        let (should_emit, ack_up_to) = self.tracker.exit(seq);
        if should_emit {
            let bytes = encode_cumulative_ack(self.channel_id, ack_up_to);
            let mut g = self.writer.lock().await;
            g.write_all(&bytes).await?;
            g.flush().await?;
            debug!(
                "common.redundant.uds.server: ack.flush.ok cid={} ack.up.to={}",
                channel_id_short(self.channel_id.as_bytes()),
                ack_up_to
            );
        }
        Ok(())
    }

    /// After processing a sequence in query/reply mode, sends ProcessReply with
    /// a reply payload and advances cumulative ACK.
    pub async fn commit_with_reply(&self, seq: u64, status: u8, reply_payload: &[u8]) -> Result<()> {
        self.sequencer.commit(seq);
        // Write ProcessReply.
        let bytes = crate::uds_mux_protocol::encode_process_reply(self.channel_id, seq, status, reply_payload);
        {
            let mut g = self.writer.lock().await;
            g.write_all(&bytes).await?;
            g.flush().await?;
        }
        // Advance cumulative ACK using the in-flight tracker's safe limit.
        let (should_emit, ack_up_to) = self.tracker.exit(seq);
        if should_emit {
            let ack_bytes = encode_cumulative_ack(self.channel_id, ack_up_to);
            let mut g = self.writer.lock().await;
            g.write_all(&ack_bytes).await?;
            g.flush().await?;
        }
        Ok(())
    }
}

/// Starts a RedundantChannel UDS server.
///
/// - `socket_path`: UDS path used by the client.
/// - `payload_tx`: Channel delivering `InboundPayload` to workers; caller drains it.
/// - `ack_batch_size` / `ack_batch_interval_ms`: Batch settings.
/// - `server_role`: Eight-byte, space-padded ASCII role, such as `"account "`,
///   `"dispatch"`, or `"reply   "`.
pub async fn start_redundant_uds_server(
    socket_path: String,
    payload_tx: mpsc::Sender<InboundPayload>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
    server_role: &'static str,
) -> Result<()> {
    // Ensure the parent directory exists.
    if let Some(parent_dir) = std::path::Path::new(&socket_path).parent() {
        if !parent_dir.as_os_str().is_empty() && !parent_dir.exists() {
            info!(
                "common.redundant.uds.server: dir.created path=\"{p}\"",
                p = parent_dir.display()
            );
            std::fs::create_dir_all(parent_dir)?;
        }
    }
    let _ = std::fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)?;
    info!("common.redundant.uds.server: listening path=\"{socket_path}\" role=\"{server_role}\"");

    // Restrict trusted local connections to 0600 permissions.
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        if let Err(e) = std::fs::set_permissions(&socket_path, perms) {
            warn!("common.redundant.uds.server: perm.set.failed path=\"{socket_path}\" err=\"{e}\"");
        }
    }

    let registry = Arc::new(ProgressRegistry::new(u64::from(ack_batch_size)));

    loop {
        let (stream, _addr) = listener.accept().await?;
        let tx_clone = payload_tx.clone();
        let registry_clone = registry.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_one_connection(
                stream,
                tx_clone,
                registry_clone,
                ack_batch_size,
                ack_batch_interval_ms,
                server_role,
            )
            .await
            {
                warn!("common.redundant.uds.server: conn.handle.failed err=\"{e}\"");
            }
        });
    }
}

/// Session identity and ACK barrier returned after `recv_handshake` aligns successfully.
struct AcceptedHandshake {
    channel_id: ChannelId,
    sequencer: Arc<ChannelSequencer>,
    tracker: Arc<InFlightTracker>,
}

/// Borrowed context shared by frame handlers in one session's main loop.
struct ConnectionLoopCtx<'a> {
    channel_id: ChannelId,
    sequencer: &'a Arc<ChannelSequencer>,
    committer: &'a Arc<AckCommitter>,
    payload_tx: &'a mpsc::Sender<InboundPayload>,
    writer: &'a Arc<Mutex<tokio::net::unix::OwnedWriteHalf>>,
}

async fn handle_one_connection(
    stream: UnixStream,
    payload_tx: mpsc::Sender<InboundPayload>,
    registry: Arc<ProgressRegistry>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
    server_role: &'static str,
) -> Result<()> {
    let (reader, writer) = stream.into_split();
    let mut reader = reader;
    let writer = Arc::new(Mutex::new(writer));

    // 1. Receive Handshake.
    let accepted = recv_handshake(&mut reader, &registry, ack_batch_size, server_role).await?;
    let AcceptedHandshake {
        channel_id,
        sequencer,
        tracker,
    } = accepted;

    // 2. Send HandshakeAck.
    let ack_sent = Arc::new(AtomicU64::new(0));
    send_handshake_ack(&writer, channel_id, &tracker, &ack_sent, server_role).await?;

    // 3. Interval-based ACK flush task uses safe_ack_up_to from the tracker,
    //    never passing an uncommitted in-flight sequence.
    let closed = Arc::new(AtomicBool::new(false));
    spawn_ack_flush_task(
        &writer,
        &tracker,
        channel_id,
        ack_batch_interval_ms,
        ack_sent,
        closed.clone(),
    );
    let _close_guard = CloseOnDrop(closed);

    let committer = Arc::new(AckCommitter {
        sequencer: sequencer.clone(),
        tracker: tracker.clone(),
        writer: writer.clone(),
        channel_id,
    });

    let ctx = ConnectionLoopCtx {
        channel_id,
        sequencer: &sequencer,
        committer: &committer,
        payload_tx: &payload_tx,
        writer: &writer,
    };

    // 4. Main loop.
    loop {
        let frame = match read_any_frame(&mut reader).await {
            Ok(Some(f)) => f,
            Ok(None) => {
                info!(
                    "common.redundant.uds.server: peer.closed cid={}",
                    channel_id_short(channel_id.as_bytes())
                );
                break;
            }
            Err(e) => {
                warn!("common.redundant.uds.server: read.frame.failed err=\"{e}\"");
                break;
            }
        };
        // Time the frame was read from the socket, for downstream scheduling measurements.
        let recv_at = Instant::now();
        match frame {
            AnyFrame::Request(req) => {
                if handle_request_frame(&ctx, req, recv_at).await.is_break() {
                    break;
                }
            }
            AnyFrame::Heartbeat(hb) => {
                respond_heartbeat_ack(&writer, hb).await?;
            }
            AnyFrame::HandshakeAck(_)
            | AnyFrame::CumulativeAck(_)
            | AnyFrame::Nack(_)
            | AnyFrame::Reject(_)
            | AnyFrame::ProcessReply(_)
            | AnyFrame::Handshake(_) => {
                debug!("common.redundant.uds.server: frame.non.business.ignore");
            }
        }
    }
    Ok(())
}

/// Stops the connection's ACK flush task on disconnect, including early error returns.
struct CloseOnDrop(Arc<AtomicBool>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Step 1: Receive Handshake (kind=0x03), align channel_id, and establish sequencer/tracker.
async fn recv_handshake(
    reader: &mut tokio::net::unix::OwnedReadHalf,
    registry: &Arc<ProgressRegistry>,
    ack_batch_size: u32,
    server_role: &'static str,
) -> Result<AcceptedHandshake> {
    let frame = read_any_frame(reader)
        .await?
        .ok_or_else(|| anyhow::anyhow!("handshake: peer closed the stream first"))?;
    let hs = match frame {
        AnyFrame::Handshake(h) => h,
        other => {
            return Err(anyhow::anyhow!("handshake: expected Handshake, got {:?}", other));
        }
    };
    let channel_id = hs.channel_id;
    let _ = ack_batch_size;
    let progress = registry.get_or_create(channel_id);
    let sequencer = progress.sequencer.clone();
    let tracker = progress.tracker.clone();
    info!(
        "common.redundant.uds.server: handshake.recv cid={} client.last.acked={} hs.shd={:#06x} role=\"{server_role}\"",
        channel_id_short(channel_id.as_bytes()),
        hs.client_last_acked,
        hs.shard_id
    );
    Ok(AcceptedHandshake {
        channel_id,
        sequencer,
        tracker,
    })
}

/// Step 2: Send HandshakeAck with committed progress and the role label.
async fn send_handshake_ack(
    writer: &Arc<Mutex<tokio::net::unix::OwnedWriteHalf>>,
    channel_id: ChannelId,
    tracker: &Arc<InFlightTracker>,
    ack_sent: &Arc<AtomicU64>,
    server_role: &'static str,
) -> Result<()> {
    let server_last_acked = tracker.safe_ack_up_to();
    ack_sent.fetch_max(server_last_acked, Ordering::AcqRel);
    let role = role_label(server_role);
    let ack = encode_handshake_ack(channel_id, server_last_acked, role, HANDSHAKE_STATUS_OK, &[])?;
    {
        let mut g = writer.lock().await;
        g.write_all(&ack).await?;
        g.flush().await?;
    }
    Ok(())
}

/// Step 3: Start the interval-based ACK flush task. The tracker supplies
/// safe_ack_up_to so timer-triggered batches cannot pass uncommitted sequences.
fn spawn_ack_flush_task(
    writer: &Arc<Mutex<tokio::net::unix::OwnedWriteHalf>>,
    tracker: &Arc<InFlightTracker>,
    channel_id: ChannelId,
    ack_batch_interval_ms: u64,
    ack_sent: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
) {
    let writer = writer.clone();
    let tracker = tracker.clone();
    let interval = Duration::from_millis(ack_batch_interval_ms.max(1));
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            if closed.load(Ordering::Acquire) {
                break;
            }
            // Send an ACK if this connection trails the channel's committed progress.
            let ack_up_to = tracker.safe_ack_up_to();
            if ack_up_to > ack_sent.load(Ordering::Acquire) {
                let bytes = encode_cumulative_ack(channel_id, ack_up_to);
                let mut g = writer.lock().await;
                if g.write_all(&bytes).await.is_err() {
                    break;
                }
                if g.flush().await.is_err() {
                    break;
                }
                ack_sent.fetch_max(ack_up_to, Ordering::AcqRel);
            }
        }
    });
}

/// Handles `AnyFrame::Request` in the main loop. Injected `recv_at` records when
/// the caller read the frame for downstream latency measurement.
///
/// `ControlFlow::Break(())` tells the caller to exit because payload_tx closed.
/// CID mismatch, Dedup, and Gap return `ControlFlow::Continue(())`.
async fn handle_request_frame(
    ctx: &ConnectionLoopCtx<'_>,
    req: crate::uds_mux_protocol::RequestFrame,
    recv_at: Instant,
) -> std::ops::ControlFlow<()> {
    use std::ops::ControlFlow;
    let channel_id = ctx.channel_id;
    if req.channel_id != channel_id {
        warn!(
            "common.redundant.uds.server: req.cid.mismatch.handshake hs.cid={}",
            channel_id_short(channel_id.as_bytes())
        );
        return ControlFlow::Continue(());
    }
    match ctx.sequencer.classify(req.seq) {
        SequencerDecision::Process => {
            // Enter the in-flight barrier before payload_tx.send. Frames queued
            // in mpsc are still in flight and cannot be acknowledged before commit.
            ctx.committer.enter_inflight(req.seq);
            let payload = Bytes::from(req.payload);
            let msg = InboundPayload {
                channel_id,
                seq: req.seq,
                payload,
                committer: ctx.committer.clone(),
                recv_at,
            };
            if ctx.payload_tx.send(msg).await.is_err() {
                warn!("common.redundant.uds.server: payload.tx.closed reason=\"end connection\"");
                return ControlFlow::Break(());
            }
        }
        SequencerDecision::Dedup => {
            debug!(
                "common.redundant.uds.server: req.dedup seq={} cid={}",
                req.seq,
                channel_id_short(channel_id.as_bytes())
            );
        }
        SequencerDecision::Gap { expected } => {
            respond_gap_with_nack(ctx, expected, req.seq).await;
        }
    }
    ControlFlow::Continue(())
}

/// On `SequencerDecision::Gap`, sends a mux Nack listing missing sequences when
/// peer seq exceeds expected.
///
/// Cumulative mode also sends Nack. A startup race can leave unsent entries in the
/// client outbox while a newer send reaches the wire, skipping a sequence without
/// failover or deduplication. The server would otherwise remain stuck at the gap.
async fn respond_gap_with_nack(ctx: &ConnectionLoopCtx<'_>, expected: u64, got_seq: u64) {
    let channel_id = ctx.channel_id;
    let missing_raw = missing_seqs_for_gap(expected, got_seq);
    let missing: Vec<u64> = if missing_raw.len() > (MAX_NACK_COUNT as usize) {
        missing_raw.into_iter().take(MAX_NACK_COUNT as usize).collect()
    } else {
        missing_raw
    };
    let missing_n = missing.len();
    warn!(
        "common.redundant.uds.server: req.gap.detected cid={} expected={} got={} missing.n={missing_n}",
        channel_id_short(channel_id.as_bytes()),
        expected,
        got_seq
    );
    match encode_nack(channel_id, &missing) {
        Ok(bytes) => {
            let mut g = ctx.writer.lock().await;
            if let Err(e) = g.write_all(&bytes).await {
                warn!(
                    "common.redundant.uds.server: nack.write.failed cid={} err=\"{e}\"",
                    channel_id_short(channel_id.as_bytes())
                );
            } else if let Err(e) = g.flush().await {
                warn!(
                    "common.redundant.uds.server: nack.flush.failed cid={} err=\"{e}\"",
                    channel_id_short(channel_id.as_bytes())
                );
            }
        }
        Err(e) => {
            warn!(
                "common.redundant.uds.server: nack.encode.failed cid={} err=\"{e}\"",
                channel_id_short(channel_id.as_bytes())
            );
        }
    }
}

/// Handles `AnyFrame::Heartbeat` by sending HeartbeatAck.
async fn respond_heartbeat_ack(
    writer: &Arc<Mutex<tokio::net::unix::OwnedWriteHalf>>,
    hb: crate::uds_mux_protocol::HeartbeatFrame,
) -> Result<()> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let bytes = encode_heartbeat(FrameKind::HeartbeatAck, hb.client_ts, ts)?;
    let mut g = writer.lock().await;
    g.write_all(&bytes).await?;
    g.flush().await?;
    Ok(())
}

fn channel_id_short(bytes: &[u8; 16]) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2], bytes[3])
}
