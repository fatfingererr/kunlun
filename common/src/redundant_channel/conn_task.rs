use super::*;
use crate::backoff::backoff_us_no_jitter;
use crate::uds_mux_protocol::{
    encode_handshake, encode_heartbeat, encode_request, role_label, AnyFrame, FrameKind, ROLE_LABEL_LEN,
};
use anyhow::{anyhow, Result};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// Runs the reconnect loop for a given slot; once connected, starts the read /
/// write tasks and services the connection, reconnecting automatically after it
/// is torn down — this loop **never returns** (resident for the entire process
/// lifetime).
///
/// Connection lifecycle (each round):
/// 1. `Connecting` → `connect()`
///    - failure: mark `Down`, log `slot.connect.failed` (warn), reconnect after backoff
///    - success: log `slot.tcp.connected` (info), enter `handshake_and_start_io`
/// 2. `handshake_and_start_io` blocks until the connection is torn down:
///    - returns `Ok`: the connection was Up and then dropped → mark `Down`, log `slot.disconnected` (warn)
///    - returns `Err`: handshake / startup failed → mark `Down`, log `handshake.or.start.io.failed` (warn)
/// 3. backoff (log `slot.reconnecting`, info), then back to step 1
///
/// `attempt` is reset after a disconnect, so the first reconnect uses the
/// shortest backoff (fast recovery); only consecutive failures back off
/// exponentially. A reconnected slot does not actively seize active status; it
/// only joins the standby pool and takes over when the active slot dies (see
/// `dispatch_to_active` / `failover_active`), avoiding active flapping caused
/// by flaky connections.
pub async fn run_reconnect_loop<T: Transport>(channel: Arc<RedundantChannel<T>>, slot_idx: usize) {
    let mut attempt: u32 = 0;
    loop {
        {
            let mut g = channel.slots[slot_idx].state.write().await;
            *g = SlotState::Connecting { attempt };
        }
        match channel.transport.connect().await {
            Ok(stream) => {
                attempt = 0;
                // Once connected, the local side has its actual bound address:
                // log the real source `ip:port` (including the OS-assigned
                // ephemeral source port) so the peer can verify the source of
                // this connection. Same meaning as `src` on the failure path
                // (both are "the source address of our connection"); on success
                // the port is already determined too.
                let src_label = channel.transport.stream_local_label(&stream);
                info!(
                    target: "redundant_channel",
                    channel = %channel.config.channel_label,
                    slot = slot_idx,
                    src = %src_label,
                    peer = %channel.transport.peer_label(),
                    "common.redundant.channel: slot.tcp.connected"
                );
                // Advance the connection generation and take the identity tag
                // for this connection. It must be obtained before the reader /
                // writer tasks start so both tasks see the same tag for their
                // entire lifetime — the "same connection" determination made
                // by the sequence-number rebase relies entirely on it.
                let link = channel.slots[slot_idx].begin_link();
                match handshake_and_start_io(channel.clone(), slot_idx, stream, link).await {
                    Ok(()) => {
                        // The connection was Up and then torn down by the peer /
                        // network (the reader task already exited and marked it
                        // Down); overwrite last_err here so the state semantics
                        // are clear, then fall through to the backoff reconnect
                        // below.
                        {
                            let mut g = channel.slots[slot_idx].state.write().await;
                            *g = SlotState::Down {
                                last_err: "disconnected".to_string(),
                            };
                        }
                        warn!(
                            target: "redundant_channel",
                            channel = %channel.config.channel_label,
                            slot = slot_idx,
                            "common.redundant.channel: slot.disconnected"
                        );
                    }
                    Err(e) => {
                        warn!(
                            target: "redundant_channel",
                            channel = %channel.config.channel_label,
                            slot = slot_idx,
                            err = %e,
                            "common.redundant.channel: handshake.or.start.io.failed"
                        );
                        let mut g = channel.slots[slot_idx].state.write().await;
                        *g = SlotState::Down {
                            last_err: e.to_string(),
                        };
                    }
                }
            }
            Err(e) => {
                let err_str = e.to_string();
                {
                    let mut g = channel.slots[slot_idx].state.write().await;
                    *g = SlotState::Down {
                        last_err: err_str.clone(),
                    };
                }
                // Log our outbound source IP so the peer can check its IP allowlist
                // when a packet cannot leave this host. Format `err` with `?` and
                // quotes so embedded `peer=...` is not parsed as a separate field.
                let src_label = channel.transport.local_label();
                // During startup grace, failure before the first connection may mean
                // the peer listener is not ready. Log INFO slot.connect.pending and retry.
                // After a prior connection or grace expiry, treat failure as WARN.
                if channel.startup_quiet() {
                    info!(
                        target: "redundant_channel",
                        channel = %channel.config.channel_label,
                        slot = slot_idx,
                        attempt,
                        src = %src_label,
                        err = ?err_str,
                        "common.redundant.channel: slot.connect.pending"
                    );
                } else {
                    warn!(
                        target: "redundant_channel",
                        channel = %channel.config.channel_label,
                        slot = slot_idx,
                        attempt,
                        src = %src_label,
                        err = ?err_str,
                        "common.redundant.channel: slot.connect.failed"
                    );
                }
                // At debug level, show the handshake bytes and length we would send
                // after connecting. No bytes reached the peer on a failed connect;
                // this preview helps verify the expected server wire format.
                // Check enabled! to avoid encoding cost at WARN level.
                if tracing::enabled!(target: "redundant_channel", tracing::Level::DEBUG) {
                    if let Ok(hs) = encode_handshake_bytes(&channel, channel.transport.wire_codec()) {
                        debug!(
                            target: "redundant_channel",
                            channel = %channel.config.channel_label,
                            slot = slot_idx,
                            peer = %channel.transport.peer_label(),
                            src = %src_label,
                            hs_len = hs.len(),
                            hex_dump = %crate::log_format::format_hex(&hs),
                            "common.redundant.channel: slot.connect.failed.tx.hex"
                        );
                    }
                }
            }
        }
        // Share reconnect backoff across disconnects and connect failures.
        // Reset to the shortest delay after a disconnect; repeated failures back off exponentially.
        //
        // During startup, retry quickly under a lower cap and stagger slots by
        // slot_idx. After a successful connection, use the longer configured backoff.
        let dur = if channel.startup_quiet() {
            let cap = channel.config.reconnect_backoff_max_us.min(STARTUP_RECONNECT_CAP_US);
            let base = backoff_us_no_jitter(channel.config.reconnect_backoff_initial_us, cap, attempt as usize);
            let stagger = Duration::from_micros((slot_idx as u64) * STARTUP_RECONNECT_STAGGER_US);
            base + stagger
        } else {
            backoff_us_no_jitter(
                channel.config.reconnect_backoff_initial_us,
                channel.config.reconnect_backoff_max_us,
                attempt as usize,
            )
        };
        info!(
            target: "redundant_channel",
            channel = %channel.config.channel_label,
            slot = slot_idx,
            attempt,
            back_ms = dur.as_millis() as u64,
            "common.redundant.channel: slot.reconnecting"
        );
        tokio::time::sleep(dur).await;
        attempt = attempt.saturating_add(1);
    }
}

/// Handshake on a connected `stream`, start reader/writer tasks, replay the outbox,
/// mark the slot Up, and wait until the connection is torn down.
///
/// `Ok(())` means the slot was Up before the peer or network closed it; the caller
/// (`run_reconnect_loop`) should reconnect. `Err(e)` means handshake or startup
/// failed before the slot became Up; mark it Down and reconnect.
async fn handshake_and_start_io<T: Transport>(
    channel: Arc<RedundantChannel<T>>,
    slot_idx: usize,
    stream: T::Stream,
    link: LinkTag,
) -> Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let codec = channel.transport.wire_codec();

    // 1. Send Handshake.
    let hs_bytes = encode_handshake_bytes(&channel, codec)?;
    writer.write_all(&hs_bytes).await?;
    writer.flush().await?;
    // Confirm handshake bytes reached the socket. With slot.tcp.connected, this
    // distinguishes a send failure from a peer that could not parse the handshake.
    debug!(
        target: "redundant_channel",
        channel = %channel.config.channel_label,
        slot = slot_idx,
        peer = %channel.transport.peer_label(),
        hs_len = hs_bytes.len(),
        "common.redundant.channel: writer.handshake.bytes.written"
    );

    // 2. Wait for HandshakeAck where supported. Envelope receivers in order's
    //    RESEND model can be fire-and-forget; the framework treats this ACK as
    //    optional and relies on business-level idempotency if the peer does not reply.
    await_handshake_ack(&channel, slot_idx, &mut reader, codec).await?;

    // 3. Start a writer task that takes OutboundFrames from mpsc and writes them.
    let tx = spawn_writer_task(&channel, slot_idx, writer, codec, link);

    // 4. Start a reader task for server-to-client frames. Await its JoinHandle
    //    at the end; reader exit means the connection closed and reconnect is needed.
    let reader_handle = spawn_reader_task(&channel, slot_idx, reader, codec, link);

    // 5. Prevent a boot/recovery race: enqueue pending outbox entries through the
    //    locally held `tx` before publishing writer_tx and marking the slot Up.
    replay_outbox_into_tx(&channel, slot_idx, &tx).await;

    // 6. Publish writer_tx, then mark state=Up, in that order.
    publish_writer_tx_and_mark_up(&channel, slot_idx, tx).await;

    // 7. Wait for reader exit on peer close, reset, or read error. The reader marks
    //    the slot Down and clears writer_tx. The reconnect loop then backs off and
    //    reconnects. The old writer exits after all mpsc senders are dropped, so it
    //    cannot interfere with the new connection's writer.
    let _ = reader_handle.await;
    Ok(())
}

/// Step 1: Encode Handshake bytes for the wire codec: directly for Mux or in an Envelope inner payload.
fn encode_handshake_bytes<T: Transport>(channel: &Arc<RedundantChannel<T>>, codec: WireCodec) -> Result<Vec<u8>> {
    let role = role_label(&channel.config.client_role);
    let bytes = match codec {
        WireCodec::Mux => encode_handshake(
            channel.channel_id,
            channel.last_acked.load(Ordering::Acquire),
            role,
            channel.config.shard_id,
        ),
        WireCodec::Envelope => {
            // For TCP Envelope, wrap the handshake in an inner payload with kind=Handshake.
            let inner = encode_handshake(
                channel.channel_id,
                channel.last_acked.load(Ordering::Acquire),
                role,
                channel.config.shard_id,
            );
            let ef = crate::redundant_envelope_tcp::EnvelopeFrame {
                kind: FrameKind::Handshake,
                channel_id: Some(channel.channel_id),
                seq: 0,
                payload: inner,
            };
            ef.encode()?
        }
    };
    Ok(bytes)
}

/// Step 2: Wait for and consume HandshakeAck.
///
/// Mux reads one frame and requires HandshakeAck, then calls `handle_handshake_ack`.
/// An Envelope receiver in the RESEND model does not proactively ACK; skip the wait
/// and increment the handshake counter once.
async fn await_handshake_ack<T: Transport, R: tokio::io::AsyncRead + Unpin>(
    channel: &Arc<RedundantChannel<T>>,
    slot_idx: usize,
    reader: &mut R,
    codec: WireCodec,
) -> Result<()> {
    match codec {
        WireCodec::Mux => {
            let frame = crate::uds_mux_protocol::read_any_frame(reader)
                .await?
                .ok_or_else(|| anyhow!("handshake: server closed while awaiting HandshakeAck"))?;
            let ack = match frame {
                AnyFrame::HandshakeAck(a) => a,
                other => {
                    return Err(anyhow!("handshake: expected HandshakeAck, received {:?}", other));
                }
            };
            channel.handle_handshake_ack(&ack).await?;
        }
        WireCodec::Envelope => {
            // A RESEND Envelope receiver does not proactively send HandshakeAck.
            // Skip the wait and count the handshake once. This can mark a slot Up
            // even if the peer port is wrong or cannot decode Envelope frames.
            debug!(
                target: "redundant_channel",
                channel = %channel.config.channel_label,
                slot = slot_idx,
                peer = %channel.transport.peer_label(),
                "common.redundant.channel: envelope.handshake.ack.skipped"
            );
            channel.metrics.handshake_total.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(())
}

/// Step 3: Start a writer task with an mpsc queue that encodes and writes `OutboundFrame`s;
/// return its `tx` sender.
///
/// The task captures `link` at connection creation and lives only as long as that
/// connection. This identity records which link wrote each frame for sequence rebasing.
fn spawn_writer_task<T: Transport, W: AsyncWrite + Send + Unpin + 'static>(
    channel: &Arc<RedundantChannel<T>>,
    slot_idx: usize,
    mut writer: W,
    codec: WireCodec,
    link: LinkTag,
) -> mpsc::Sender<OutboundFrame> {
    let (tx, rx) = mpsc::channel::<OutboundFrame>(channel.config.writer_mpsc_capacity);
    let ch_for_writer = channel.clone();
    let cid = channel.channel_id;
    tokio::spawn(async move {
        let mut rx = rx;
        // Diagnostic boot-race trace: log the order in which the writer dequeues
        // frames. Compare with send_request.mpsc.enqueued and
        // slot.up.outbox.replay.frame to detect sequence inversion on the wire.
        let mut frames_written: u64 = 0;
        while let Some(frame) = rx.recv().await {
            let frame_seq = frame.seq;
            let frame_payload_len = frame.payload.len();
            // Log dequeue before encoding and write_all. Together with frame.sent,
            // this identifies frames queued but never written, such as encode failures.
            debug!(
                target: "redundant_channel",
                channel = %ch_for_writer.config.channel_label,
                slot = slot_idx,
                seq = frame_seq,
                payload_len = frame_payload_len,
                "common.redundant.channel: writer.task.frame.recv"
            );
            // Conservatively mark sent at dequeue, before write_all returns.
            // Success does not prove peer receipt, and failure may have queued
            // partial bytes in the kernel. On uncertainty, rebasing drops rather
            // than resends the frame to avoid duplicate orders.
            //
            // False means a stale pre-rebase sequence. Its payload has been queued
            // under a new sequence, so writing the old one would duplicate the order.
            if !ch_for_writer.mark_frame_wire_sent(frame_seq, frame.epoch, link).await {
                ch_for_writer
                    .metrics
                    .writer_stale_epoch_dropped_total
                    .fetch_add(1, Ordering::Relaxed);
                debug!(
                    target: "redundant_channel",
                    channel = %ch_for_writer.config.channel_label,
                    slot = slot_idx,
                    seq = frame_seq,
                    frame_epoch = frame.epoch,
                    cur_epoch = ch_for_writer.seq_epoch.load(Ordering::Acquire),
                    "common.redundant.channel: writer.frame.dropped.stale.epoch"
                );
                continue;
            }
            let bytes = match codec {
                WireCodec::Mux => encode_request(0x00, cid, frame.seq, &frame.payload),
                WireCodec::Envelope => {
                    let ef = crate::redundant_envelope_tcp::EnvelopeFrame {
                        kind: FrameKind::Request,
                        channel_id: Some(cid),
                        seq: frame.seq,
                        payload: frame.payload.to_vec(),
                    };
                    match ef.encode() {
                        Ok(b) => b,
                        Err(e) => {
                            warn!(
                                target: "redundant_channel",
                                channel = %ch_for_writer.config.channel_label,
                                err = %e,
                                "common.redundant.channel: envelope.encode.failed.skip.frame"
                            );
                            continue;
                        }
                    }
                }
            };
            // Rebasing can occur between encoding and write_all. Recheck the epoch
            // immediately before writing to avoid sending a stale sequence after
            // its payload was requeued under a new one.
            //
            // Skipping the old sequence is safe: either its new sequence is already
            // in flight, or rebasing classified the frame as unsafe to send.
            if ch_for_writer.seq_epoch.load(Ordering::Acquire) != frame.epoch {
                ch_for_writer
                    .metrics
                    .writer_stale_epoch_dropped_total
                    .fetch_add(1, Ordering::Relaxed);
                debug!(
                    target: "redundant_channel",
                    channel = %ch_for_writer.config.channel_label,
                    slot = slot_idx,
                    seq = frame_seq,
                    frame_epoch = frame.epoch,
                    cur_epoch = ch_for_writer.seq_epoch.load(Ordering::Acquire),
                    "common.redundant.channel: writer.frame.dropped.stale.epoch"
                );
                continue;
            }
            if let Err(e) = writer.write_all(&bytes).await {
                warn!(
                    target: "redundant_channel",
                    channel = %ch_for_writer.config.channel_label,
                    slot = slot_idx,
                    err = %e,
                    "common.redundant.channel: writer.task.write.failed.abort"
                );
                break;
            }
            frames_written = frames_written.saturating_add(1);
            // This per-frame boot-race trace is diagnostic. Keep it at debug to
            // avoid log and CPU overload; enable `redundant_channel=debug` to inspect it.
            debug!(
                target: "redundant_channel",
                channel = %ch_for_writer.config.channel_label,
                slot = slot_idx,
                seq = frame_seq,
                wbyte = bytes.len(),
                frames_written,
                "common.redundant.channel: writer.task.frame.sent"
            );
        }
    });
    tx
}

/// Step 4: Start a reader task for server-to-client frames. On exit it marks the
/// slot Down and clears writer_tx; return its JoinHandle.
///
/// Reader and writer capture the same `link` identity. A peer Nack can therefore
/// be matched to the link that wrote the frame during sequence rebasing.
fn spawn_reader_task<T: Transport, R: tokio::io::AsyncRead + Send + Unpin + 'static>(
    channel: &Arc<RedundantChannel<T>>,
    slot_idx: usize,
    mut reader: R,
    codec: WireCodec,
    link: LinkTag,
) -> tokio::task::JoinHandle<()> {
    let ch_for_reader = channel.clone();
    tokio::spawn(async move {
        loop {
            let frame_opt = match codec {
                WireCodec::Mux => match crate::uds_mux_protocol::read_any_frame(&mut reader).await {
                    Ok(Some(f)) => Some(f),
                    Ok(None) => None,
                    Err(e) => {
                        warn!(
                            target: "redundant_channel",
                            channel = %ch_for_reader.config.channel_label,
                            slot = slot_idx,
                            err = %e,
                            "common.redundant.channel: reader.failed.abort"
                        );
                        break;
                    }
                },
                WireCodec::Envelope => match crate::redundant_envelope_tcp::read_envelope(&mut reader).await {
                    Ok(Some(ef)) => match decode_envelope_to_any_frame(ef).await {
                        Ok(opt) => opt,
                        Err(e) => {
                            warn!(
                                target: "redundant_channel",
                                channel = %ch_for_reader.config.channel_label,
                                slot = slot_idx,
                                err = %e,
                                "common.redundant.channel: envelope.inner.decode.failed"
                            );
                            continue;
                        }
                    },
                    Ok(None) => None,
                    Err(e) => {
                        warn!(
                            target: "redundant_channel",
                            channel = %ch_for_reader.config.channel_label,
                            slot = slot_idx,
                            err = %e,
                            "common.redundant.channel: envelope.reader.failed.abort"
                        );
                        break;
                    }
                },
            };
            match frame_opt {
                Some(f) => {
                    handle_inbound_frame(ch_for_reader.clone(), f, link).await;
                    // NACK handling flags sequence desynchronization; close here
                    // so the reconnect loop can take over. Closing synchronously
                    // under write_order_lock during NACK handling could deadlock cleanup.
                    if ch_for_reader.take_resync_request() {
                        warn!(
                            target: "redundant_channel",
                            channel = %ch_for_reader.config.channel_label,
                            slot = slot_idx,
                            "common.redundant.channel: slot.resync.teardown"
                        );
                        break;
                    }
                }
                None => {
                    debug!(
                        target: "redundant_channel",
                        channel = %ch_for_reader.config.channel_label,
                        slot = slot_idx,
                        "common.redundant.channel: reader.peer.closed"
                    );
                    break;
                }
            }
        }
        // Reader exit marks the slot Down.
        let mut g = ch_for_reader.slots[slot_idx].state.write().await;
        *g = SlotState::Down {
            last_err: "reader_exit".to_string(),
        };
        let mut tx_g = ch_for_reader.slots[slot_idx].writer_tx.write().await;
        *tx_g = None;
    })
}

/// Step 5: Prevent boot/recovery races by enqueuing pending outbox entries through
/// the locally held `tx` under `write_order_lock`, before publishing writer_tx or marking Up.
///
/// This ordering must remain atomic under the lock:
///
///    Old order: publish writer_tx, then replay the outbox. A concurrent
///    `send_request` could see a sender and enqueue a newer sequence before replay,
///    reversing wire order and causing `req.gap.detected expected=N got=N+1`.
///
///    Current order: replay through local `tx`, then publish writer_tx. During replay,
///    `send_request` sees no published sender or Up slot and returns a transient
///    "no slot available" error without overtaking replay in mpsc.
///
///    `send_request` retries until dispatch succeeds, including the outbox push.
///    After publication, its next attempt queues behind replay in correct order.
///
///    The `active_idx == slot_idx` and ACK-model checks keep new outbound traffic
///    off standby slots; FireAndForget has an empty outbox.
async fn replay_outbox_into_tx<T: Transport>(
    channel: &Arc<RedundantChannel<T>>,
    slot_idx: usize,
    tx: &mpsc::Sender<OutboundFrame>,
) {
    if !matches!(channel.config.ack_model, AckModel::FireAndForget)
        && channel.active_idx.load(Ordering::Acquire) == slot_idx
    {
        // Hold write_order_lock throughout replay so a retrying send_request cannot
        // enqueue a new sequence until replay has fully completed.
        let _guard = channel.write_order_lock.lock().await;
        let pending = channel.outbox.iter_pending().await;
        if !pending.is_empty() {
            let depth = pending.len();
            warn!(
                target: "redundant_channel",
                channel = %channel.config.channel_label,
                slot = slot_idx,
                depth,
                "common.redundant.channel: slot.up.outbox.replay"
            );
            channel
                .metrics
                .resend_on_failover_total
                .fetch_add(depth as u64, Ordering::Relaxed);
            let epoch = channel.seq_epoch.load(Ordering::Acquire);
            for entry in pending {
                let entry_seq = entry.seq;
                let frame = OutboundFrame {
                    seq: entry.seq,
                    payload: entry.payload,
                    epoch,
                };
                if tx.send(frame).await.is_err() {
                    warn!(
                        target: "redundant_channel",
                        channel = %channel.config.channel_label,
                        slot = slot_idx,
                        "common.redundant.channel: slot.up.outbox.replay.tx.closed"
                    );
                    break;
                }
                info!(
                    target: "redundant_channel",
                    channel = %channel.config.channel_label,
                    slot = slot_idx,
                    seq = entry_seq,
                    "common.redundant.channel: slot.up.outbox.replay.frame"
                );
            }
            info!(
                target: "redundant_channel",
                channel = %channel.config.channel_label,
                slot = slot_idx,
                depth,
                "common.redundant.channel: slot.up.outbox.replay.done"
            );
        }
    }
}

/// Step 6: Publish writer_tx and mark state=Up.
///
/// Preserve the handoff order: set writer_tx before state=Up. `send_request` uses
/// `failover_active` when no sender or Up slot is available. Marking Up first could
/// briefly expose an Up slot without a sender and yield "all standby down".
/// With the sender published first, state=Up always implies dispatch can succeed.
async fn publish_writer_tx_and_mark_up<T: Transport>(
    channel: &Arc<RedundantChannel<T>>,
    slot_idx: usize,
    tx: mpsc::Sender<OutboundFrame>,
) {
    {
        let mut g = channel.slots[slot_idx].writer_tx.write().await;
        *g = Some(tx);
    }
    {
        let mut g = channel.slots[slot_idx].state.write().await;
        *g = SlotState::Up;
    }
    // Record the first successful connection. Future failures are WARN-level faults,
    // outside the quiet startup grace period.
    channel.ever_up.store(true, Ordering::Release);
    // Notify upper layers that a link is available for any state replay after reconnect.
    channel.link_up_tx.send_modify(|n| *n = n.wrapping_add(1));
    let outbox_depth_at_up = channel.outbox.iter_pending().await.len();
    let active_at_up = channel.active_idx.load(Ordering::Acquire);
    info!(
        target: "redundant_channel",
        channel = %channel.config.channel_label,
        slot = slot_idx,
        active_idx = active_at_up,
        outbox_depth = outbox_depth_at_up,
        "common.redundant.channel: slot.up.writer_tx.published"
    );
}

/// Decode an Envelope payload into `AnyFrame`. Its inner payload is a complete
/// encoded Mux frame, decoded asynchronously by `read_any_frame`.
async fn decode_envelope_to_any_frame(ef: crate::redundant_envelope_tcp::EnvelopeFrame) -> Result<Option<AnyFrame>> {
    match ef.kind {
        FrameKind::Nack
        | FrameKind::Reject
        | FrameKind::HandshakeAck
        | FrameKind::CumulativeAck
        | FrameKind::Heartbeat
        | FrameKind::HeartbeatAck
        | FrameKind::ProcessReply => {
            let mut r = &ef.payload[..];
            let frame = crate::uds_mux_protocol::read_any_frame(&mut r).await?;
            Ok(frame)
        }
        FrameKind::Request | FrameKind::Handshake => {
            // Ignore Request or Handshake envelopes on the server-to-client path.
            Ok(None)
        }
    }
}

/// Handle a frame received from the peer.
///
/// `from_link` identifies the receiving connection. Nack handling compares it with
/// the link that wrote a frame to prove the peer has not processed it. Reject handling
/// uses it to avoid applying an old link's rejection to another order after rebasing.
async fn handle_inbound_frame<T: Transport>(channel: Arc<RedundantChannel<T>>, frame: AnyFrame, from_link: LinkTag) {
    match frame {
        AnyFrame::CumulativeAck(a) => {
            if a.channel_id == channel.channel_id {
                channel.handle_server_ack(a.ack_up_to).await;
            }
        }
        AnyFrame::Nack(n) => {
            if n.channel_id == channel.channel_id {
                if let Err(e) = channel.handle_server_nack(&n.missing_seqs, Some(from_link)).await {
                    warn!(
                        target: "redundant_channel",
                        channel = %channel.config.channel_label,
                        missing_n = n.missing_seqs.len(),
                        err = %e,
                        "common.redundant.channel: nack.handle.failed"
                    );
                }
            }
        }
        AnyFrame::Reject(r) => {
            if r.channel_id == channel.channel_id {
                channel.handle_server_reject(r.seq, r.reason, from_link).await;
            }
        }
        AnyFrame::Heartbeat(_hb) => {
            // The server replies with HeartbeatAck; the client ignores Heartbeat here
            // because the heartbeat task handles connection liveness.
        }
        AnyFrame::ProcessReply(pr) => {
            // Synchronous send_request mode: resolve the oneshot for this sequence.
            if pr.channel_id == channel.channel_id {
                channel.deliver_process_reply(pr.seq, pr.status, pr.payload);
            }
        }
        AnyFrame::HandshakeAck(ack) => {
            // An Envelope server can send an Envelope-wrapped HandshakeAck without
            // the handshake step awaiting it. Align server_last_acked here and
            // advance outbox.evict_le. Mux consumes this ACK during handshake step 2.
            //
            // Do not increment handshake_total again: Mux did so in
            // handle_handshake_ack; Envelope did so during handshake step 2.
            if ack.channel_id == channel.channel_id
                && matches!(channel.config.ack_model, AckModel::Cumulative)
                && ack.server_last_acked > 0
            {
                channel.handle_server_ack(ack.server_last_acked).await;
            }
        }
        AnyFrame::Request(_) | AnyFrame::Handshake(_) => {
            // Request and Handshake do not belong on the server-to-client path.
            warn!(
                target: "redundant_channel",
                channel = %channel.config.channel_label,
                "common.redundant.channel: frame.kind.unexpected"
            );
        }
    }
}

/// Heartbeat sender task that sends to a slot every `heartbeat_interval_ms`.
///
/// After `heartbeat_miss_threshold` consecutive ACK timeouts of
/// `heartbeat_timeout_ms`, mark the slot Down and reconnect. The reader records
/// heartbeat RTT in `last_heartbeat_rtt_us`; this task only sends.
pub async fn run_heartbeat_task<T: Transport, W: AsyncWrite + Unpin>(
    channel: Arc<RedundantChannel<T>>,
    slot_idx: usize,
    mut writer: W,
) -> Result<()> {
    let interval = Duration::from_millis(channel.config.heartbeat_interval_ms);
    loop {
        tokio::time::sleep(interval).await;
        if channel.slots[slot_idx].state.read().await.is_down() {
            return Ok(());
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let hb = encode_heartbeat(FrameKind::Heartbeat, ts, 0)?;
        if writer.write_all(&hb).await.is_err() {
            return Ok(());
        }
        let _ = writer.flush().await;
    }
}

// ============================================================
// Public helper: re-export the role label.
// ============================================================

pub use crate::uds_mux_protocol::role_label as encode_role_label;

/// Return `ROLE_LABEL_LEN` for upper-layer callers.
pub const ROLE_LABEL_BYTES: usize = ROLE_LABEL_LEN;

// ============================================================
// Unit tests.
// ============================================================
