//! K5 envelope receiver: classification, sequence handling, and control frames sent back to account.
//!
//! # Sequencing
//!
//! - A server-global [`SequencerRegistry`] stores the sequencer by `channel_id`, preserving
//!   sequence across account connection changes, slot switches, and reconnects.
//! - On first sight of a channel, process its first frame regardless of sequence number. This
//!   establishes the baseline after order restarts even if account's sequence is already high.
//! - `Process` goes to business handling, `Dedup` is ignored, and `Gap` returns a NACK listing
//!   `[expected, seq)` for at most 1024 sequences.
//!
//! # Responses (always enveloped)
//!
//! | Situation | Envelope kind | Inner content |
//! |---|---|---|
//! | Handshake | HandshakeAck | `server_last_acked = 0` in RESEND mode, plus role |
//! | Gap | Nack | missing seqs |
//! | Intake rejection | Reject | `(channel_id, seq, reason)` |
//! | Processing complete | CumulativeAck | Safely committed batched acknowledgment watermark |
//! | Heartbeat | HeartbeatAck | client ts + server ts |

use std::sync::Arc;

use anyhow::Result;
use kunlun_common::redundant_channel::SequencerDecision;
use kunlun_common::redundant_envelope_tcp::EnvelopeFrame;
use kunlun_common::redundant_server::{missing_seqs_for_gap, SequencerRegistry};
use kunlun_common::uds_mux_protocol::{
    encode_cumulative_ack, encode_handshake_ack, encode_heartbeat, encode_nack, encode_reject, read_any_frame,
    role_label, AnyFrame, ChannelId, FrameKind, HandshakeFrame, HeartbeatFrame, HANDSHAKE_STATUS_OK, MAX_NACK_COUNT,
    MAX_REJECT_REASON_LEN,
};
use tracing::{debug, warn};

/// Server role label in HandshakeAck, padded to eight bytes on the right.
pub const SERVER_ROLE: &str = "order   ";

/// Classification of one envelope.
#[derive(Debug)]
pub enum EnvelopeDecision {
    /// Expected business frame.
    Process {
        /// channel
        channel_id: ChannelId,
        /// Sequence number.
        seq: u64,
        /// K5 payload
        payload: Vec<u8>,
    },
    /// Already processed; ignore.
    Dedup,
    /// Sequence gap; send this enveloped NACK.
    Gap {
        /// envelope bytes
        nack: Vec<u8>,
        /// Expected sequence.
        expected: u64,
        /// Received sequence.
        got: u64,
    },
    /// Peer handshake.
    Handshake(HandshakeFrame),
    /// Connection-level heartbeat.
    Heartbeat(HeartbeatFrame),
    /// Other frame, with wrong direction or no required action.
    Control,
}

/// Envelope receiver shared across the server.
#[derive(Default)]
pub struct OrderEnvelopeReceiver {
    registry: Arc<SequencerRegistry>,
}

impl OrderEnvelopeReceiver {
    /// Create with an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Global sequencer registry.
    pub fn registry(&self) -> &Arc<SequencerRegistry> {
        &self.registry
    }

    /// Classify an envelope.
    pub async fn classify(&self, frame: EnvelopeFrame) -> Result<EnvelopeDecision> {
        match frame.kind {
            FrameKind::Request => self.classify_request(frame),
            FrameKind::Handshake => {
                let mut inner = &frame.payload[..];
                match read_any_frame(&mut inner).await? {
                    Some(AnyFrame::Handshake(hs)) => {
                        // Create without resetting so a channel continues its sequence after reconnecting.
                        self.registry.get_or_create(hs.channel_id);
                        Ok(EnvelopeDecision::Handshake(hs))
                    }
                    other => {
                        warn!("order.envelope: handshake.inner.unexpected frame={other:?}");
                        Ok(EnvelopeDecision::Control)
                    }
                }
            }
            FrameKind::Heartbeat => {
                let mut inner = &frame.payload[..];
                match read_any_frame(&mut inner).await.ok().flatten() {
                    Some(AnyFrame::Heartbeat(hb)) => Ok(EnvelopeDecision::Heartbeat(hb)),
                    _ => Ok(EnvelopeDecision::Control),
                }
            }
            FrameKind::HeartbeatAck => Ok(EnvelopeDecision::Control),
            FrameKind::Reject
            | FrameKind::Nack
            | FrameKind::CumulativeAck
            | FrameKind::ProcessReply
            | FrameKind::HandshakeAck => {
                warn!(
                    "order.envelope: unexpected.inbound kind={:?} cid={:?}",
                    frame.kind, frame.channel_id
                );
                Ok(EnvelopeDecision::Control)
            }
        }
    }

    fn classify_request(&self, frame: EnvelopeFrame) -> Result<EnvelopeDecision> {
        let Some(cid) = frame.channel_id else {
            warn!("order.envelope: request.channel.id.missing seq={}", frame.seq);
            return Ok(EnvelopeDecision::Dedup);
        };
        let seq = frame.seq;
        match self.registry.get_or_create(cid).classify(seq) {
            SequencerDecision::Process => Ok(EnvelopeDecision::Process {
                channel_id: cid,
                seq,
                payload: frame.payload,
            }),
            SequencerDecision::Dedup => {
                debug!("order.envelope: dedup cid={} seq={seq}", cid.short_hex());
                Ok(EnvelopeDecision::Dedup)
            }
            SequencerDecision::Gap { expected } => {
                let missing: Vec<u64> = missing_seqs_for_gap(expected, seq)
                    .into_iter()
                    .take(MAX_NACK_COUNT as usize)
                    .collect();
                warn!(
                    "order.envelope: gap cid={} expected={expected} got={seq} missing.n={}",
                    cid.short_hex(),
                    missing.len()
                );
                let nack = wrap(FrameKind::Nack, Some(cid), 0, encode_nack(cid, &missing)?)?;
                Ok(EnvelopeDecision::Gap {
                    nack,
                    expected,
                    got: seq,
                })
            }
        }
    }

    /// Advance the channel sequence after business processing; idempotent because Process already advanced it.
    pub fn commit(&self, channel_id: ChannelId, seq: u64) {
        if let Some(s) = self.registry.get(channel_id) {
            s.commit(seq);
        }
    }
}

fn wrap(kind: FrameKind, channel_id: Option<ChannelId>, seq: u64, inner: Vec<u8>) -> Result<Vec<u8>> {
    EnvelopeFrame {
        kind,
        channel_id,
        seq,
        payload: inner,
    }
    .encode()
}

/// HandshakeAck with `server_last_acked` always zero in RESEND mode.
pub fn handshake_ack_frame(channel_id: ChannelId) -> Result<Vec<u8>> {
    let inner = encode_handshake_ack(channel_id, 0, role_label(SERVER_ROLE), HANDSHAKE_STATUS_OK, &[])?;
    wrap(FrameKind::HandshakeAck, Some(channel_id), 0, inner)
}

/// Reject, truncating an oversized reason at a UTF-8 boundary.
pub fn reject_frame(channel_id: ChannelId, seq: u64, reason: &str) -> Result<Vec<u8>> {
    let max = MAX_REJECT_REASON_LEN as usize;
    let mut end = reason.len().min(max);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    wrap(
        FrameKind::Reject,
        Some(channel_id),
        seq,
        encode_reject(channel_id, seq, &reason[..end])?,
    )
}

/// CumulativeAck frame.
pub fn cumulative_ack_frame(channel_id: ChannelId, ack_up_to: u64) -> Result<Vec<u8>> {
    wrap(
        FrameKind::CumulativeAck,
        Some(channel_id),
        0,
        encode_cumulative_ack(channel_id, ack_up_to),
    )
}

/// HeartbeatAck frame.
pub fn heartbeat_ack_frame(client_ts: u64, server_ts: u64) -> Result<Vec<u8>> {
    wrap(
        FrameKind::HeartbeatAck,
        None,
        0,
        encode_heartbeat(FrameKind::HeartbeatAck, client_ts, server_ts)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::redundant_envelope_tcp::read_envelope;
    use kunlun_common::uds_mux_protocol::{encode_handshake, SHARD_ID_NONE};

    fn cid() -> ChannelId {
        ChannelId::from_bytes([0xaa; 16])
    }

    fn req(seq: u64) -> EnvelopeFrame {
        EnvelopeFrame {
            kind: FrameKind::Request,
            channel_id: Some(cid()),
            seq,
            payload: vec![1, 2, 3],
        }
    }

    async fn decode_inner(bytes: &[u8]) -> (FrameKind, AnyFrame) {
        let mut r = bytes;
        let env = read_envelope(&mut r).await.unwrap().unwrap();
        let mut inner = &env.payload[..];
        (env.kind, read_any_frame(&mut inner).await.unwrap().unwrap())
    }

    #[tokio::test]
    async fn first_seen_sets_baseline_then_requires_contiguity() {
        let rx = OrderEnvelopeReceiver::new();
        // Process the first observed frame even if its sequence is high.
        assert!(matches!(
            rx.classify(req(500)).await.unwrap(),
            EnvelopeDecision::Process { seq: 500, .. }
        ));
        assert!(matches!(rx.classify(req(500)).await.unwrap(), EnvelopeDecision::Dedup));
        assert!(matches!(
            rx.classify(req(501)).await.unwrap(),
            EnvelopeDecision::Process { seq: 501, .. }
        ));
        match rx.classify(req(505)).await.unwrap() {
            EnvelopeDecision::Gap { nack, expected, got } => {
                assert_eq!((expected, got), (502, 505));
                let (kind, inner) = decode_inner(&nack).await;
                assert_eq!(kind, FrameKind::Nack);
                assert!(matches!(inner, AnyFrame::Nack(n) if n.missing_seqs == vec![502, 503, 504]));
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn registry_is_shared_and_handshake_does_not_reset() {
        let rx = OrderEnvelopeReceiver::new();
        assert!(matches!(
            rx.classify(req(10)).await.unwrap(),
            EnvelopeDecision::Process { .. }
        ));
        let hs = encode_handshake(cid(), 0, role_label("account "), SHARD_ID_NONE);
        let env = EnvelopeFrame {
            kind: FrameKind::Handshake,
            channel_id: Some(cid()),
            seq: 0,
            payload: hs,
        };
        assert!(matches!(rx.classify(env).await.unwrap(), EnvelopeDecision::Handshake(h) if h.channel_id == cid()));
        // Continue sequencing on another connection with the same receiver.
        assert!(matches!(rx.classify(req(10)).await.unwrap(), EnvelopeDecision::Dedup));
        assert!(matches!(
            rx.classify(req(11)).await.unwrap(),
            EnvelopeDecision::Process { .. }
        ));
        rx.commit(cid(), 11);
        assert_eq!(rx.registry().snapshot().get(&cid()), Some(&11));
    }

    #[tokio::test]
    async fn control_frames_are_enveloped() {
        let (kind, inner) = decode_inner(&reject_frame(cid(), 7, "K5002 unknown_market").unwrap()).await;
        assert_eq!(kind, FrameKind::Reject);
        assert!(matches!(inner, AnyFrame::Reject(r) if r.seq == 7 && r.reason == "K5002 unknown_market"));
        let long = "é".repeat(1000);
        assert!(
            reject_frame(cid(), 1, &long).is_ok(),
            "an oversized reason is truncated without failure"
        );
        let (kind, inner) = decode_inner(&handshake_ack_frame(cid()).unwrap()).await;
        assert_eq!(kind, FrameKind::HandshakeAck);
        assert!(
            matches!(inner, AnyFrame::HandshakeAck(a) if a.server_last_acked == 0 && &a.server_role == b"order   ")
        );
        let (kind, inner) = decode_inner(&cumulative_ack_frame(cid(), 42).unwrap()).await;
        assert_eq!(kind, FrameKind::CumulativeAck);
        assert!(matches!(inner, AnyFrame::CumulativeAck(a) if a.ack_up_to == 42));
        let (kind, _) = decode_inner(&heartbeat_ack_frame(1, 2).unwrap()).await;
        assert_eq!(kind, FrameKind::HeartbeatAck);
    }
}
