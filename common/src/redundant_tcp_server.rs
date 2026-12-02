//! Generic RedundantChannel<TcpTransport> server framework using Envelope framing.
//!
//! # Topology
//!
//! A peer client uses `RedundantChannel<TcpTransport>` with cumulative ACKs and
//! Envelope framing. This server accepts each stream through `TcpListener`:
//!
//! 1. Receive an Envelope-wrapped Mux Handshake to align channel_id and immediately
//!    return an Envelope-wrapped HandshakeAck.
//! 2. Repeatedly read `EnvelopeFrame` in the main loop:
//!    - `Request`: classify with ChannelSequencer.
//!      - `Process`: forward `payload` to the business channel. The worker calls
//!        `committer.commit(seq)`, `commit_with_reply(..)`, or `reject(..)` to advance ACKs.
//!      - `Dedup`: ignore silently.
//!      - `Gap`: return an Envelope-wrapped Nack listing missing sequences.
//!    - `Heartbeat`: decode the inner Mux Heartbeat and return HeartbeatAck.
//! 3. Flush ACKs after `ack_batch_size` entries or every `ack_batch_interval_ms` ms.
//!    envelope wrapped CumulativeAck
//!
//! # ACK semantics: report committed progress only
//!
//! The sequencer ([`crate::redundant_channel::ChannelSequencer`]) and in-flight
//! barrier ([`crate::redundant_server::InFlightTracker`]) are scoped by channel ID.
//! Active, standby, and reconnected links share one [`ProgressRegistry`] entry.
//!
//! - HandshakeAck `server_last_acked` and each CumulativeAck report the highest
//!   contiguous committed sequence (`InFlightTracker::safe_ack_up_to`), not merely
//!   received frames. The client retains in-flight entries across reconnects and
//!   resends them; the sequencer deduplicates repeats.
//! - A commit on a new connection cannot bypass a lower sequence still in flight
//!   on an old connection.
//! - Each link has a periodic ACK flush task. If its sent ACK trails channel commit
//!   progress, it sends an update, even when the commit originated on a closed link.
//!
//! # Reply and push routing
//!
//! `commit_with_reply`, `reject`, and [`SessionPushHandle::push`] prefer the link
//! that carried the request. If it closed, they use the newest live link on the
//! same channel, so push handles survive client reconnects.
//!
//! # Business payload contract
//!
//! For Request frames, `EnvelopeFrame.payload` is the original Mux Request payload,
//! matching the UDS server. Callers may place a discriminator in byte zero, such
//! as KIND_PREFIX_QUERY, HEARTBEAT, or SUBSCRIBE, for business workers to parse.
//!
//! # Public API
//!
//! - [`RedundantTcpServer::bind`] binds first (port zero returns the assigned address)
//!   and serves in the background. [`RedundantTcpServer::shutdown`] stops accepting
//!   and closes existing connections; [`RedundantTcpServer::is_finished`] tells an owner
//!   that the accept loop ended on its own.
//! - [`start_redundant_tcp_server`] is a convenience entry point that serves until
//!   the listener fails.
//!
//! Each `InboundPayload` carries an `Arc<SessionPushHandle>`. Callers can retain it
//! for server-initiated pushes, such as a halt notification, and later send an
//! Envelope-wrapped ProcessReply through `SessionPushHandle::push(payload)`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use bytes::Bytes;
use dashmap::DashMap;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Mutex};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::redundant_channel::SequencerDecision;
use crate::redundant_envelope_tcp::{read_envelope, EnvelopeFrame, EnvelopeMagicMismatch};
use crate::redundant_server::{missing_seqs_for_gap, ChannelProgress, ProgressRegistry};
use crate::uds_mux_protocol::{
    encode_cumulative_ack, encode_handshake_ack, encode_heartbeat, encode_nack, encode_process_reply, encode_reject,
    read_any_frame, role_label, AnyFrame, ChannelId, FrameKind, HANDSHAKE_STATUS_OK, MAX_NACK_COUNT, STATUS_OK,
};

type SharedWriter = Arc<Mutex<tokio::net::tcp::OwnedWriteHalf>>;

// ============================================================
// Message packet delivered to a business worker.
// ============================================================

/// Inbound payload for a business worker. The caller uses `committer` to advance
/// cumulative ACKs or send a reply. Retain `push_handle` for later server-initiated
/// Envelope-wrapped ProcessReply messages through `SessionPushHandle::push`.
///
/// `peer_addr` is the peer socket address from TCP `accept()` for this session,
/// available for business-level IP allowlist checks.
pub struct InboundPayload {
    pub channel_id: ChannelId,
    pub seq: u64,
    pub payload: Bytes,
    /// Committer called after business processing to batch cumulative ACKs or send a reply.
    pub committer: Arc<AckCommitter>,
    /// Server-initiated push handle, such as for halt notices; optional for callers.
    pub push_handle: Arc<SessionPushHandle>,
    /// Peer TCP socket address, fixed at accept time, for IP allowlists and audit.
    pub peer_addr: SocketAddr,
}

// ============================================================
// Connection writer and channel hub.
// ============================================================

/// Writer for one connection and its latest sent cumulative ACK.
struct LinkWriter {
    id: u64,
    writer: SharedWriter,
    /// Highest ACK sent on this connection, including HandshakeAck.
    ack_sent: AtomicU64,
    /// Connection ended or write failed; no further writes.
    closed: AtomicBool,
}

impl LinkWriter {
    async fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "connection closed"));
        }
        let mut g = self.writer.lock().await;
        let r = async {
            g.write_all(bytes).await?;
            g.flush().await
        }
        .await;
        if r.is_err() {
            self.closed.store(true, Ordering::Release);
        }
        r
    }

    /// Send CumulativeAck if this connection's last sent ACK trails `ack_up_to`.
    async fn send_ack_if_behind(&self, channel_id: ChannelId, ack_up_to: u64) -> std::io::Result<()> {
        if ack_up_to <= self.ack_sent.load(Ordering::Acquire) {
            return Ok(());
        }
        let bytes = encode_ack_envelope(channel_id, ack_up_to).map_err(std::io::Error::other)?;
        self.write(&bytes).await?;
        self.ack_sent.fetch_max(ack_up_to, Ordering::AcqRel);
        Ok(())
    }
}

/// Shared state for one client channel: commit progress and live connections.
struct ChannelHub {
    channel_id: ChannelId,
    progress: Arc<ChannelProgress>,
    /// Live connections, newest last.
    links: std::sync::Mutex<Vec<Arc<LinkWriter>>>,
    /// Channel-local server-push sequence, independent of client-to-server sequences.
    push_seq: AtomicU64,
}

impl ChannelHub {
    fn links(&self) -> std::sync::MutexGuard<'_, Vec<Arc<LinkWriter>>> {
        self.links.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn attach(&self, link: Arc<LinkWriter>) {
        self.links().push(link);
    }

    fn detach(&self, link_id: u64) {
        self.links().retain(|l| l.id != link_id);
    }

    fn live_count(&self) -> usize {
        self.links()
            .iter()
            .filter(|l| !l.closed.load(Ordering::Acquire))
            .count()
    }

    /// Candidate links: `prefer` first if live, then others newest to oldest.
    fn route(&self, prefer: u64) -> Vec<Arc<LinkWriter>> {
        let g = self.links();
        let mut v = Vec::with_capacity(g.len());
        if let Some(p) = g.iter().find(|l| l.id == prefer && !l.closed.load(Ordering::Acquire)) {
            v.push(p.clone());
        }
        for l in g.iter().rev() {
            if l.id != prefer && !l.closed.load(Ordering::Acquire) {
                v.push(l.clone());
            }
        }
        v
    }

    /// Write a frame to a live link, preferring `prefer`; return Err if all fail.
    async fn write_one(&self, prefer: u64, bytes: &[u8]) -> Result<()> {
        for link in self.route(prefer) {
            match link.write(bytes).await {
                Ok(()) => {
                    return Ok(());
                }
                Err(e) => {
                    debug!(
                        "common.redundant.tcp.server: link.write.failed cid={} link={} err=\"{e}\"",
                        self.channel_id.short_hex(),
                        link.id
                    );
                }
            }
        }
        Err(anyhow!(
            "channel {} has no live connections",
            self.channel_id.short_hex()
        ))
    }

    /// Send a cumulative ACK, preferring `prefer`. If all links fail, periodic
    /// flush or the next HandshakeAck will catch up.
    async fn emit_ack(&self, prefer: u64, ack_up_to: u64) {
        for link in self.route(prefer) {
            if link.send_ack_if_behind(self.channel_id, ack_up_to).await.is_ok() {
                debug!(
                    "common.redundant.tcp.server: ack.flush.ok cid={} ack.up.to={ack_up_to}",
                    self.channel_id.short_hex()
                );
                return;
            }
        }
    }
}

/// Server-wide channel registry.
struct Channels {
    progress: ProgressRegistry,
    hubs: DashMap<ChannelId, Arc<ChannelHub>>,
    next_link_id: AtomicU64,
}

impl Channels {
    fn new(ack_batch_size: u32) -> Self {
        Self {
            progress: ProgressRegistry::new(u64::from(ack_batch_size)),
            hubs: DashMap::new(),
            next_link_id: AtomicU64::new(1),
        }
    }

    fn hub(&self, channel_id: ChannelId) -> Arc<ChannelHub> {
        if let Some(h) = self.hubs.get(&channel_id) {
            return h.clone();
        }
        let hub = Arc::new(ChannelHub {
            channel_id,
            progress: self.progress.get_or_create(channel_id),
            links: std::sync::Mutex::new(Vec::new()),
            push_seq: AtomicU64::new(0),
        });
        self.hubs.entry(channel_id).or_insert(hub).clone()
    }
}

fn encode_ack_envelope(channel_id: ChannelId, ack_up_to: u64) -> Result<Vec<u8>> {
    let inner = encode_cumulative_ack(channel_id, ack_up_to);
    EnvelopeFrame {
        kind: FrameKind::CumulativeAck,
        channel_id: Some(channel_id),
        seq: 0,
        payload: inner,
    }
    .encode()
}

// ============================================================
// session push handle (server-initiated push primitive)
// ============================================================

/// Server-push handle for one client. Callers can send an Envelope-wrapped
/// `ProcessReply` containing any business payload.
///
/// Prefer the connection from which the handle originated; if closed, use the
/// client's newest live connection. The handle remains valid after reconnect.
///
/// # Push sequence design
///
/// Pushed `ProcessReply` sequences set the high bit (`0x8000_0000_0000_0000 |`)
/// to distinguish them from normal client `pending_requests`. A nonpending reply
/// can be routed to the server-push callback.
pub struct SessionPushHandle {
    hub: Arc<ChannelHub>,
    link_id: u64,
}

impl SessionPushHandle {
    /// Send a server-push payload through an Envelope-wrapped ProcessReply.
    /// The caller defines its payload and kind prefix. Return Err if no link is live.
    pub async fn push(&self, payload: &[u8]) -> Result<()> {
        let seq = self.hub.push_seq.fetch_add(1, Ordering::AcqRel) + 1;
        // The high bit separates push sequences from client requests so
        // pending_requests lookup misses and invokes the server-push callback.
        let push_seq = 0x8000_0000_0000_0000u64 | seq;
        let channel_id = self.hub.channel_id;
        let inner = encode_process_reply(channel_id, push_seq, STATUS_OK, payload);
        let bytes = (EnvelopeFrame {
            kind: FrameKind::ProcessReply,
            channel_id: Some(channel_id),
            seq: push_seq,
            payload: inner,
        })
        .encode()?;
        self.hub.write_one(self.link_id, &bytes).await
    }

    /// Associated client channel ID.
    pub fn channel_id(&self) -> ChannelId {
        self.hub.channel_id
    }

    /// Whether this client currently has a live connection.
    pub fn is_connected(&self) -> bool {
        self.hub.live_count() > 0
    }
}

// ============================================================
// ACK committer used by business workers.
// ============================================================

/// Business worker entry point for cumulative ACKs, shared by all links of a client.
///
/// After classifying Process, the reader calls `enter_inflight(seq)`; the worker
/// calls `commit(seq)` after processing. The tracker publishes `high_water` when
/// in-flight is empty, otherwise `min(inflight)-1`. Thus ACK K means every
/// sequence through K has committed, so client `outbox.evict_le(K)` is safe.
///
/// This holds even when account or shard workers commit higher sequences first;
/// a single FIFO worker naturally produces ACK equal to the committed sequence.
///
/// An ACK write failure on a closed link is not fatal: progress is stored on the
/// channel and reaches the client through another link's flush or the next HandshakeAck.
pub struct AckCommitter {
    hub: Arc<ChannelHub>,
    link_id: u64,
}

impl AckCommitter {
    /// Called by the reader after Process classification and before payload_tx.send
    /// to add the sequence to the in-flight barrier.
    pub fn enter_inflight(&self, seq: u64) {
        self.hub.progress.tracker.enter(seq);
    }

    /// Advance the cumulative ACK.
    pub async fn commit(&self, seq: u64) -> Result<()> {
        self.hub.progress.sequencer.commit(seq);
        let (should_emit, ack_up_to) = self.hub.progress.tracker.exit(seq);
        if should_emit {
            self.hub.emit_ack(self.link_id, ack_up_to).await;
        }
        Ok(())
    }

    /// Synchronous request/reply mode: send ProcessReply and advance cumulative ACK.
    ///
    /// Return Err if no live link can carry the reply, while still advancing the
    /// commit. The client request will time out and its caller decides on retries.
    pub async fn commit_with_reply(&self, seq: u64, status: u8, reply_payload: &[u8]) -> Result<()> {
        self.hub.progress.sequencer.commit(seq);
        let channel_id = self.hub.channel_id;
        let inner = encode_process_reply(channel_id, seq, status, reply_payload);
        let bytes = (EnvelopeFrame {
            kind: FrameKind::ProcessReply,
            channel_id: Some(channel_id),
            seq,
            payload: inner,
        })
        .encode()?;
        let written = self.hub.write_one(self.link_id, &bytes).await;
        let (should_emit, ack_up_to) = self.hub.progress.tracker.exit(seq);
        if should_emit {
            self.hub.emit_ack(self.link_id, ack_up_to).await;
        }
        written
    }

    /// Business rejection: send an Envelope Reject with a reason, then commit the sequence.
    ///
    /// Reject is written on the same link before the cumulative ACK that covers
    /// its sequence. Client `RejectNotifier::on_reject` receives the original payload and reason.
    pub async fn reject(&self, seq: u64, reason: &str) -> Result<()> {
        let channel_id = self.hub.channel_id;
        let inner = encode_reject(channel_id, seq, reason)?;
        let bytes = (EnvelopeFrame {
            kind: FrameKind::Reject,
            channel_id: Some(channel_id),
            seq,
            payload: inner,
        })
        .encode()?;
        if let Err(e) = self.hub.write_one(self.link_id, &bytes).await {
            warn!(
                "common.redundant.tcp.server: reject.write.failed cid={} seq={seq} err=\"{e}\"",
                channel_id.short_hex()
            );
        }
        self.commit(seq).await
    }

    /// Highest contiguous committed sequence for this client, reported as ACK progress.
    pub fn committed_up_to(&self) -> u64 {
        self.hub.progress.tracker.safe_ack_up_to()
    }

    /// Associated client channel ID.
    pub fn channel_id(&self) -> ChannelId {
        self.hub.channel_id
    }
}

// ============================================================
// Listener implementation.
// ============================================================

/// Bound RedundantChannel TCP server serving in the background.
pub struct RedundantTcpServer {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<Result<()>>,
}

impl RedundantTcpServer {
    /// Bind `bind_addr` and start serving in the background.
    ///
    /// - `payload_tx`: Channel carrying `InboundPayload` to business workers.
    ///   Callers drain it and commit, reply, or reject after processing.
    /// - `ack_batch_size`/`ack_batch_interval_ms`: ACK batching settings.
    /// - `server_role`: Eight-byte ASCII label, right-padded with spaces, such as
    ///   `"system  "` or `"reply   "`, sent in HandshakeAck for peer verification.
    ///
    /// Return Err on bind failure. Port zero is allowed; read the assigned address
    /// through [`Self::local_addr`].
    pub async fn bind(
        bind_addr: &str,
        payload_tx: mpsc::Sender<InboundPayload>,
        ack_batch_size: u32,
        ack_batch_interval_ms: u64,
        server_role: &'static str,
    ) -> Result<Self> {
        let listener = TcpListener::bind(bind_addr).await?;
        let local_addr = listener.local_addr()?;
        info!("common.redundant.tcp.server: listening addr=\"{local_addr}\" role=\"{server_role}\"");
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(accept_loop(
            listener,
            payload_tx,
            ack_batch_size,
            ack_batch_interval_ms,
            server_role,
            shutdown_rx,
        ));
        Ok(Self {
            local_addr,
            shutdown_tx,
            task,
        })
    }

    /// Actual bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Whether the accept loop has ended (listener failure or shutdown); [`Self::join`] then
    /// returns at once with the reason.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Stop accepting, close existing connections, and await the background task.
    ///
    /// `InboundPayload`s already sent to workers remain valid. Later commits
    /// update progress but have no live connection to write to.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }

    /// Await the background task after listener failure or explicit shutdown.
    pub async fn join(self) -> Result<()> {
        match self.task.await {
            Ok(r) => r,
            Err(e) => Err(anyhow!("redundant tcp server task terminated: {e}")),
        }
    }
}

/// Start a RedundantChannel TCP server and serve until the listener fails.
///
/// Uses the same parameters as [`RedundantTcpServer::bind`]. Use that API when
/// the bound address or shutdown control is needed.
pub async fn start_redundant_tcp_server(
    bind_addr: String,
    payload_tx: mpsc::Sender<InboundPayload>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
    server_role: &'static str,
) -> Result<()> {
    RedundantTcpServer::bind(
        &bind_addr,
        payload_tx,
        ack_batch_size,
        ack_batch_interval_ms,
        server_role,
    )
    .await?
    .join()
    .await
}

async fn accept_loop(
    listener: TcpListener,
    payload_tx: mpsc::Sender<InboundPayload>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
    server_role: &'static str,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let channels = Arc::new(Channels::new(ack_batch_size));
    loop {
        let (stream, peer) = tokio::select! {
            r = listener.accept() => r?,
            _ = wait_shutdown(&mut shutdown) => {
                info!("common.redundant.tcp.server: shutdown role=\"{server_role}\"");
                return Ok(());
            }
        };
        // src is the accepted peer and dst is the local listener. Include both
        // so logs identify the service and port without tracing the link backward.
        let local_addr = stream.local_addr().ok();
        let local = local_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let src_port = local_addr.map(|a| a.port()).unwrap_or(0);
        let conn = Connection {
            peer_addr: peer,
            payload_tx: payload_tx.clone(),
            channels: channels.clone(),
            ack_batch_interval_ms,
            server_role,
            src_port,
            shutdown: shutdown.clone(),
        };
        tokio::spawn(async move {
            if let Err(e) = conn.run(stream).await {
                log_connection_error(&e, peer, &local, server_role, src_port);
            }
        });
    }
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            // If the sender was dropped without shutdown, keep serving.
            std::future::pending::<()>().await;
        }
    }
}

/// Central connection-error logging point.
///
/// A first byte other than `0xC4` often means another protocol reached this port;
/// log ERROR with that byte. Log other errors at WARN. Include peer src, local dst,
/// and role in every message for diagnosis.
fn log_connection_error(err: &anyhow::Error, src: SocketAddr, dst: &str, server_role: &'static str, src_port: u16) {
    if let Some(mm) = err.downcast_ref::<EnvelopeMagicMismatch>() {
        error!(
            "common.redundant.tcp.server: conn.rejected.misdirected src=\"{src}\" src.port={src_port} dst=\"{dst}\" role=\"{server_role}\" first.byte={got:#04x} err=\"{err}\" hint=\"peer is not speaking the 0xC4 envelope protocol on this port\"",
            got = mm.got
        );
        return;
    }
    warn!(
        "common.redundant.tcp.server: conn.closed src=\"{src}\" src.port={src_port} dst=\"{dst}\" role=\"{server_role}\" err=\"{err}\""
    );
}

/// One accepted connection.
struct Connection {
    peer_addr: SocketAddr,
    payload_tx: mpsc::Sender<InboundPayload>,
    channels: Arc<Channels>,
    ack_batch_interval_ms: u64,
    server_role: &'static str,
    src_port: u16,
    shutdown: watch::Receiver<bool>,
}

/// Borrowed context shared by frame handlers in one session's main loop.
struct ConnectionLoopCtx<'a> {
    hub: &'a Arc<ChannelHub>,
    link: &'a Arc<LinkWriter>,
    committer: &'a Arc<AckCommitter>,
    push_handle: &'a Arc<SessionPushHandle>,
    payload_tx: &'a mpsc::Sender<InboundPayload>,
    peer_addr: SocketAddr,
}

impl Connection {
    async fn run(mut self, stream: TcpStream) -> Result<()> {
        let peer = self.peer_addr.to_string();
        let src_port = self.src_port;
        // Disable Nagle on internal low-latency links; log failures as nonfatal warnings.
        if let Err(e) = stream.set_nodelay(true) {
            warn!("common.redundant.tcp.server: set_nodelay.failed peer=\"{peer}\" src.port={src_port} err=\"{e}\"");
        }
        // On receive, disable delayed ACK and enable busy polling to reduce wakeup latency.
        crate::socket_tuning::tune_internal_socket(&stream, true);
        let (mut reader, writer) = stream.into_split();
        let writer: SharedWriter = Arc::new(Mutex::new(writer));

        // 1. Receive an Envelope-wrapped Handshake.
        let channel_id = tokio::select! {
            r = recv_handshake(&mut reader, &peer, self.server_role, src_port) => r?,
            _ = wait_shutdown(&mut self.shutdown) => return Ok(()),
        };
        let hub = self.channels.hub(channel_id);
        let link = Arc::new(LinkWriter {
            id: self.channels.next_link_id.fetch_add(1, Ordering::Relaxed),
            writer,
            ack_sent: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });

        // 2. Return an Envelope-wrapped HandshakeAck with committed progress,
        //    then register the link so HandshakeAck is its first frame.
        send_handshake_ack(&hub, &link, self.server_role).await?;
        hub.attach(link.clone());

        // 3. Background ACK flush sends updates when this link trails channel progress.
        spawn_ack_flush_task(hub.clone(), link.clone(), self.ack_batch_interval_ms);

        let committer = Arc::new(AckCommitter {
            hub: hub.clone(),
            link_id: link.id,
        });
        let push_handle = Arc::new(SessionPushHandle {
            hub: hub.clone(),
            link_id: link.id,
        });
        let ctx = ConnectionLoopCtx {
            hub: &hub,
            link: &link,
            committer: &committer,
            push_handle: &push_handle,
            payload_tx: &self.payload_tx,
            peer_addr: self.peer_addr,
        };

        // 4. Main loop.
        let mut shutdown = self.shutdown.clone();
        let result = main_loop(&mut reader, &ctx, &mut shutdown, src_port).await;
        link.closed.store(true, Ordering::Release);
        hub.detach(link.id);
        result
    }
}

async fn main_loop(
    reader: &mut tokio::net::tcp::OwnedReadHalf,
    ctx: &ConnectionLoopCtx<'_>,
    shutdown: &mut watch::Receiver<bool>,
    src_port: u16,
) -> Result<()> {
    let channel_id = ctx.hub.channel_id;
    loop {
        let env = tokio::select! {
            r = read_envelope(reader) => match r {
                Ok(Some(e)) => e,
                Ok(None) => {
                    info!(
                        "common.redundant.tcp.server: peer.closed cid={} src.port={src_port}",
                        channel_id.short_hex()
                    );
                    return Ok(());
                }
                Err(e) => {
                    warn!(
                        "common.redundant.tcp.server: read.envelope.failed src.port={src_port} err=\"{e}\""
                    );
                    return Ok(());
                }
            },
            _ = wait_shutdown(shutdown) => return Ok(()),
        };
        match env.kind {
            FrameKind::Request => {
                let flow = tokio::select! {
                    f = handle_request_frame(ctx, env) => f,
                    _ = wait_shutdown(shutdown) => return Ok(()),
                };
                if flow.is_break() {
                    return Ok(());
                }
            }
            FrameKind::Heartbeat => {
                respond_heartbeat_ack(ctx.link, env).await?;
            }
            FrameKind::HandshakeAck
            | FrameKind::CumulativeAck
            | FrameKind::Nack
            | FrameKind::Reject
            | FrameKind::ProcessReply
            | FrameKind::HeartbeatAck
            | FrameKind::Handshake => {
                debug!(
                    "common.redundant.tcp.server: envelope.non.business.ignore kind={:?}",
                    env.kind
                );
            }
        }
    }
}

/// Step 1: Receive an Envelope-wrapped Handshake and extract channel_id.
///
/// Return Err if the peer closes early or either outer or inner kind is not Handshake.
async fn recv_handshake(
    reader: &mut tokio::net::tcp::OwnedReadHalf,
    peer: &str,
    server_role: &'static str,
    src_port: u16,
) -> Result<ChannelId> {
    let env = read_envelope(reader)
        .await?
        .ok_or_else(|| anyhow!("handshake: peer closed stream before sending"))?;
    if !matches!(env.kind, FrameKind::Handshake) {
        return Err(anyhow!(
            "handshake: expected envelope kind=Handshake, got {:?}",
            env.kind
        ));
    }
    let mut inner = &env.payload[..];
    let inner_frame = read_any_frame(&mut inner)
        .await?
        .ok_or_else(|| anyhow!("handshake: envelope inner is empty"))?;
    let hs = match inner_frame {
        AnyFrame::Handshake(h) => h,
        other => {
            return Err(anyhow!("handshake: expected inner Handshake, got {:?}", other));
        }
    };
    info!(
        "common.redundant.tcp.server: handshake.recv peer=\"{peer}\" src.port={src_port} cid={} client.last.acked={} role=\"{server_role}\"",
        hs.channel_id.short_hex(),
        hs.client_last_acked
    );
    Ok(hs.channel_id)
}

/// Step 2: Send an Envelope-wrapped HandshakeAck with committed progress and role label.
async fn send_handshake_ack(hub: &Arc<ChannelHub>, link: &Arc<LinkWriter>, server_role: &'static str) -> Result<()> {
    let role = role_label(server_role);
    let committed = hub.progress.tracker.safe_ack_up_to();
    let ack_inner = encode_handshake_ack(hub.channel_id, committed, role, HANDSHAKE_STATUS_OK, &[])?;
    let ack_bytes = (EnvelopeFrame {
        kind: FrameKind::HandshakeAck,
        channel_id: Some(hub.channel_id),
        seq: 0,
        payload: ack_inner,
    })
    .encode()?;
    link.write(&ack_bytes).await?;
    link.ack_sent.fetch_max(committed, Ordering::AcqRel);
    debug!(
        "common.redundant.tcp.server: handshake.ack.sent cid={} committed={committed} received={}",
        hub.channel_id.short_hex(),
        hub.progress.sequencer.last_seen_or_zero()
    );
    Ok(())
}

/// Step 3: Start an ACK flush task. Send an update when this link trails channel
/// `safe_ack_up_to` (at most `min(inflight)-1`); stop when the link closes.
fn spawn_ack_flush_task(hub: Arc<ChannelHub>, link: Arc<LinkWriter>, ack_batch_interval_ms: u64) {
    let interval = Duration::from_millis(ack_batch_interval_ms.max(1));
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if link.closed.load(Ordering::Acquire) {
                break;
            }
            let safe = hub.progress.tracker.safe_ack_up_to();
            if link.send_ack_if_behind(hub.channel_id, safe).await.is_err() {
                break;
            }
        }
    });
}

/// Handle the main loop's `FrameKind::Request` branch after classification.
///
/// Return `ControlFlow::Break(())` if payload_tx closed and the caller should exit.
/// For channel-ID mismatch, Dedup, or Gap, return `Continue(())` for the next frame.
async fn handle_request_frame(ctx: &ConnectionLoopCtx<'_>, env: EnvelopeFrame) -> std::ops::ControlFlow<()> {
    use std::ops::ControlFlow;
    let channel_id = ctx.hub.channel_id;
    if env.channel_id != Some(channel_id) {
        warn!(
            "common.redundant.tcp.server: req.cid.mismatch.handshake hs.cid={}",
            channel_id.short_hex()
        );
        return ControlFlow::Continue(());
    }
    match ctx.hub.progress.sequencer.classify(env.seq) {
        SequencerDecision::Process => {
            // Enter the in-flight barrier before payload_tx.send: a frame waiting
            // in mpsc is still in flight and ACK cannot pass its uncommitted sequence.
            ctx.committer.enter_inflight(env.seq);
            let payload = Bytes::from(env.payload);
            let msg = InboundPayload {
                channel_id,
                seq: env.seq,
                payload,
                committer: ctx.committer.clone(),
                push_handle: ctx.push_handle.clone(),
                peer_addr: ctx.peer_addr,
            };
            if ctx.payload_tx.send(msg).await.is_err() {
                warn!("common.redundant.tcp.server: payload.tx.closed reason=\"end connection\"");
                return ControlFlow::Break(());
            }
        }
        SequencerDecision::Dedup => {
            debug!(
                "common.redundant.tcp.server: req.dedup seq={} cid={}",
                env.seq,
                channel_id.short_hex()
            );
        }
        SequencerDecision::Gap { expected } => {
            respond_gap_with_nack(ctx, expected, env.seq).await;
        }
    }
    ControlFlow::Continue(())
}

/// On `SequencerDecision::Gap` (peer sequence above expected), send an
/// Envelope-wrapped Nack requesting missing sequences.
///
/// Proactively Nack even with cumulative ACKs. A startup race can leave unsent
/// entries in the client outbox without triggering failover or deduplication.
/// Waiting for failover alone could leave the server stuck before the gap.
async fn respond_gap_with_nack(ctx: &ConnectionLoopCtx<'_>, expected: u64, got_seq: u64) {
    let channel_id = ctx.hub.channel_id;
    let missing_raw = missing_seqs_for_gap(expected, got_seq);
    let missing: Vec<u64> = if missing_raw.len() > (MAX_NACK_COUNT as usize) {
        missing_raw.into_iter().take(MAX_NACK_COUNT as usize).collect()
    } else {
        missing_raw
    };
    let missing_n = missing.len();
    warn!(
        "common.redundant.tcp.server: req.gap.detected cid={} expected={} got={} missing.n={missing_n}",
        channel_id.short_hex(),
        expected,
        got_seq
    );
    let bytes = encode_nack(channel_id, &missing).and_then(|inner| {
        (EnvelopeFrame {
            kind: FrameKind::Nack,
            channel_id: Some(channel_id),
            seq: 0,
            payload: inner,
        })
        .encode()
    });
    match bytes {
        Ok(bytes) => {
            if let Err(e) = ctx.link.write(&bytes).await {
                warn!(
                    "common.redundant.tcp.server: nack.write.failed cid={} err=\"{e}\"",
                    channel_id.short_hex()
                );
            }
        }
        Err(e) => {
            warn!(
                "common.redundant.tcp.server: nack.encode.failed cid={} err=\"{e}\"",
                channel_id.short_hex()
            );
        }
    }
}

/// Handle the main loop's Heartbeat branch: decode inner v4 Heartbeat and return
/// an Envelope-wrapped HeartbeatAck.
async fn respond_heartbeat_ack(link: &Arc<LinkWriter>, env: EnvelopeFrame) -> Result<()> {
    // The Envelope Heartbeat contains a v4 frame; wrap HeartbeatAck in an Envelope too.
    let mut inner_buf = &env.payload[..];
    let inner_frame = read_any_frame(&mut inner_buf).await.ok().flatten();
    if let Some(AnyFrame::Heartbeat(hb)) = inner_frame {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let ack_inner = encode_heartbeat(FrameKind::HeartbeatAck, hb.client_ts, ts)?;
        let bytes = (EnvelopeFrame {
            kind: FrameKind::HeartbeatAck,
            channel_id: None,
            seq: 0,
            payload: ack_inner,
        })
        .encode()?;
        link.write(&bytes).await?;
    }
    Ok(())
}
