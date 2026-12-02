//! Per-connection lifecycle: select a K5 envelope or K8 heartbeat session from the first frame.
//!
//! # envelope session
//!
//! ```text
//! read_envelope → OrderEnvelopeReceiver::classify
//!   Handshake  -> reply HandshakeAck
//!   Process    -> InFlightTracker::enter -> handlers::handle_payload (sequential, no extra task)
//!              -> send envelope Reject first if needed -> commit -> batch CumulativeAck
//!   Dedup      -> ignore
//!   Gap        -> reply envelope NACK
//!   Heartbeat  -> reply HeartbeatAck
//! ```
//!
//! A lock serializes writes, so Reject always precedes the CumulativeAck covering its sequence.
//!
//! # Heartbeat session
//!
//! Fixed six-byte `[len=2][6][status]` frames. Start and Alive receive the current status (Stop
//! during a trading halt, otherwise Alive). The connection registers with [`HeartbeatHub`] for halt broadcasts.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::heartbeat_protocol::{
    build_heartbeat_frame, parse_heartbeat_body, HeartbeatStatus, HEARTBEAT_BODY_LEN,
};
use kunlun_common::redundant_envelope_tcp::read_envelope;
use kunlun_common::redundant_server::InFlightTracker;
use kunlun_common::uds_mux_protocol::ChannelId;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::protocol::{classify_prefix, FirstFrame, PREFIX_LEN};
use crate::handlers::envelope::{
    cumulative_ack_frame, handshake_ack_frame, heartbeat_ack_frame, reject_frame, EnvelopeDecision,
    OrderEnvelopeReceiver,
};
use crate::handlers::{handle_payload, IntakeContext, IntakeOutcome};
use crate::heartbeat::HeartbeatHub;

type Writer = Arc<Mutex<OwnedWriteHalf>>;

/// Context shared by all connections.
pub struct ServerContext {
    /// Business handlers.
    pub intake: Arc<IntakeContext>,
    /// Envelope receiver with global sequencer.
    pub receiver: Arc<OrderEnvelopeReceiver>,
    /// Heartbeat registry.
    pub hub: Arc<HeartbeatHub>,
    /// CumulativeAck batch size.
    pub ack_batch_size: u32,
    /// CumulativeAck batch interval.
    pub ack_batch_interval: Duration,
    /// First-frame deadline.
    pub first_frame_timeout: Duration,
    /// Source IPs allowed to connect (`[order] allowed_peers`); empty allows every source.
    pub allowed_peers: Vec<std::net::IpAddr>,
    /// Shutdown signal.
    pub shutdown: watch::Receiver<bool>,
    /// Per-channel in-flight barrier shared across connections. CumulativeAck reports only
    /// committed progress, so acknowledgments on a new connection cannot pass sequences still
    /// processing on an old connection.
    pub trackers: parking_lot::Mutex<HashMap<ChannelId, Arc<InFlightTracker>>>,
}

async fn write_frame(writer: &Writer, bytes: &[u8]) -> io::Result<()> {
    let mut g = writer.lock().await;
    g.write_all(bytes).await?;
    g.flush().await
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Handle a connection until it closes.
pub async fn handle_connection(stream: TcpStream, peer: SocketAddr, ctx: Arc<ServerContext>) {
    info!("order.tcpsrv: order.conn.accept peer={peer}");
    let (mut reader, writer) = stream.into_split();
    let mut prefix = [0u8; PREFIX_LEN];
    match tokio::time::timeout(ctx.first_frame_timeout, reader.read_exact(&mut prefix)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            debug!("order.tcpsrv: order.conn.close.before.frame peer={peer} err=\"{e}\"");
            return;
        }
        Err(_) => {
            warn!("order.tcpsrv: order.conn.first.frame.timeout peer={peer}");
            return;
        }
    }
    match classify_prefix(&prefix) {
        FirstFrame::Envelope => {
            let reader = std::io::Cursor::new(prefix.to_vec()).chain(reader);
            run_envelope_session(reader, Arc::new(Mutex::new(writer)), peer, &ctx).await;
        }
        FirstFrame::Heartbeat => run_heartbeat_session(reader, writer, peer, &ctx).await,
        FirstFrame::Unsupported { first_byte } => {
            warn!("order.tcpsrv: order.conn.protocol.unsupported peer={peer} first.byte={first_byte:#04x}");
        }
        FirstFrame::BadLength(len) => {
            warn!("order.tcpsrv: order.frame.length.invalid peer={peer} flen={len}");
        }
    }
    info!("order.tcpsrv: order.conn.close peer={peer}");
}

/// Acknowledgment batching state for each channel.
struct ChannelAck {
    tracker: Arc<InFlightTracker>,
    flush: JoinHandle<()>,
}

/// Periodically send channel commit progress when it advances beyond what this connection has sent.
fn spawn_ack_flush(
    writer: Writer,
    tracker: Arc<InFlightTracker>,
    cid: ChannelId,
    interval: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval.max(Duration::from_millis(1)));
        let mut sent = 0u64;
        loop {
            tick.tick().await;
            let up_to = tracker.safe_ack_up_to();
            if up_to <= sent {
                continue;
            }
            let Ok(bytes) = cumulative_ack_frame(cid, up_to) else {
                continue;
            };
            if write_frame(&writer, &bytes).await.is_err() {
                return;
            }
            sent = up_to;
        }
    })
}

async fn run_envelope_session<R: AsyncRead + Unpin>(
    mut reader: R,
    writer: Writer,
    peer: SocketAddr,
    ctx: &ServerContext,
) {
    let mut acks: HashMap<ChannelId, ChannelAck> = HashMap::new();
    let mut shutdown = ctx.shutdown.clone();
    loop {
        let env = tokio::select! {
            r = read_envelope(&mut reader) => match r {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(e) => {
                    warn!("order.tcpsrv: order.envelope.read.failed peer={peer} err=\"{e}\"");
                    break;
                }
            },
            _ = wait_shutdown(&mut shutdown) => break,
        };
        let decision = match ctx.receiver.classify(env).await {
            Ok(d) => d,
            Err(e) => {
                warn!("order.tcpsrv: order.envelope.classify.failed peer={peer} err=\"{e}\"");
                continue;
            }
        };
        let result = match decision {
            EnvelopeDecision::Handshake(hs) => {
                let role = String::from_utf8_lossy(&hs.client_role).trim_end().to_string();
                info!(
                    "order.tcpsrv: order.envelope.handshake peer={peer} cid={} role=\"{role}\" shard={} client.last.acked={}",
                    hs.channel_id.short_hex(),
                    hs.shard_id,
                    hs.client_last_acked
                );
                ensure_ack(&mut acks, &writer, hs.channel_id, ctx);
                match handshake_ack_frame(hs.channel_id) {
                    Ok(b) => write_frame(&writer, &b).await,
                    Err(e) => {
                        warn!("order.tcpsrv: handshake.ack.encode.failed err=\"{e}\"");
                        Ok(())
                    }
                }
            }
            EnvelopeDecision::Process {
                channel_id,
                seq,
                payload,
            } => {
                let tracker = ensure_ack(&mut acks, &writer, channel_id, ctx);
                tracker.enter(seq);
                let outcome = handle_payload(&ctx.intake, &payload).await;
                let mut res = Ok(());
                if let IntakeOutcome::Reject(reason) = &outcome {
                    info!(
                        "order.tcpsrv: order.envelope.reject peer={peer} cid={} seq={seq} reason=\"{reason}\"",
                        channel_id.short_hex()
                    );
                    if let Ok(b) = reject_frame(channel_id, seq, reason) {
                        res = write_frame(&writer, &b).await;
                    }
                }
                ctx.receiver.commit(channel_id, seq);
                let (emit, up_to) = tracker.exit(seq);
                if emit && res.is_ok() {
                    if let Ok(b) = cumulative_ack_frame(channel_id, up_to) {
                        res = write_frame(&writer, &b).await;
                    }
                }
                res
            }
            EnvelopeDecision::Dedup | EnvelopeDecision::Control => Ok(()),
            EnvelopeDecision::Gap { nack, .. } => write_frame(&writer, &nack).await,
            EnvelopeDecision::Heartbeat(hb) => {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                match heartbeat_ack_frame(hb.client_ts, now_ms) {
                    Ok(b) => write_frame(&writer, &b).await,
                    Err(_) => Ok(()),
                }
            }
        };
        if let Err(e) = result {
            warn!("order.tcpsrv: order.envelope.write.failed peer={peer} err=\"{e}\"");
            break;
        }
    }
    for (_, a) in acks {
        a.flush.abort();
    }
}

fn ensure_ack(
    acks: &mut HashMap<ChannelId, ChannelAck>,
    writer: &Writer,
    cid: ChannelId,
    ctx: &ServerContext,
) -> Arc<InFlightTracker> {
    acks.entry(cid)
        .or_insert_with(|| {
            let tracker = ctx
                .trackers
                .lock()
                .entry(cid)
                .or_insert_with(|| Arc::new(InFlightTracker::new(u64::from(ctx.ack_batch_size.max(1)))))
                .clone();
            let flush = spawn_ack_flush(writer.clone(), tracker.clone(), cid, ctx.ack_batch_interval);
            ChannelAck { tracker, flush }
        })
        .tracker
        .clone()
}

async fn handle_heartbeat_status(
    status: HeartbeatStatus,
    writer: &Writer,
    peer: SocketAddr,
    ctx: &ServerContext,
) -> io::Result<()> {
    match status {
        HeartbeatStatus::Alive => debug!("order.hb: recv.alive peer={peer}"),
        other => info!("order.hb: recv.status st={other:?} peer={peer}"),
    }
    if matches!(status, HeartbeatStatus::Start | HeartbeatStatus::Alive) && ctx.hub.reply_alive() {
        // Reply with current status: Stop during a halt, Alive after the market's next local day begins.
        write_frame(writer, &build_heartbeat_frame(ctx.hub.current_status())).await?;
    }
    Ok(())
}

async fn run_heartbeat_session(
    mut reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    peer: SocketAddr,
    ctx: &ServerContext,
) {
    let writer: Writer = Arc::new(Mutex::new(writer));
    // The first frame already provided [len][ver]; one status byte remains.
    let mut status_byte = [0u8; 1];
    if reader.read_exact(&mut status_byte).await.is_err() {
        return;
    }
    let first = match parse_heartbeat_body(&[kunlun_common::heartbeat_protocol::VER_HEARTBEAT, status_byte[0]]) {
        Ok(s) => s,
        Err(e) => {
            warn!("order.hb: parse.failed peer={peer} err=\"{e}\"");
            return;
        }
    };
    let stop_pending = ctx.hub.register(peer, writer.clone()).await;
    if stop_pending {
        warn!("order.hb: stop.pending.on.connect peer={peer}");
    }
    let mut ok = handle_heartbeat_status(first, &writer, peer, ctx).await.is_ok();
    let mut shutdown = ctx.shutdown.clone();
    while ok {
        let mut len = [0u8; 4];
        let read = tokio::select! {
            r = reader.read_exact(&mut len) => r,
            _ = wait_shutdown(&mut shutdown) => break,
        };
        if read.is_err() {
            break;
        }
        let n = u32::from_be_bytes(len) as usize;
        if n != HEARTBEAT_BODY_LEN {
            warn!("order.hb: frame.length.invalid peer={peer} len={n}");
            break;
        }
        let mut body = [0u8; HEARTBEAT_BODY_LEN];
        if reader.read_exact(&mut body).await.is_err() {
            break;
        }
        match parse_heartbeat_body(&body) {
            Ok(status) => {
                ok = handle_heartbeat_status(status, &writer, peer, ctx).await.is_ok();
            }
            Err(e) => {
                warn!("order.hb: parse.failed peer={peer} err=\"{e}\"");
                break;
            }
        }
    }
    ctx.hub.unregister(peer).await;
}
