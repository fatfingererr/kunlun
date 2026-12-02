//! K6a listener and sequential worker.
//!
//! The `redundant_tcp_server` listener handles envelopes, handshakes, sequencing, and cumulative
//! acknowledgments. It passes each payload to one worker, which processes in arrival order
//! without parallelism, preserving order's send order toward dispatch.
//!
//! Commit timing by message:
//!
//! | Case | Commit timing |
//! |---|---|
//! | Source IP not allowed | Immediately, without processing payload |
//! | Invalid (written to dead-letter) | After earlier forwarded reports are acknowledged by dispatch |
//! | Normally forwarded | After dispatch acknowledges its K6b AckTicket |
//!
//! With `[position_link] enabled = true`, a forwarded frame is also offered to position after
//! the dispatch send ([`PositionLink::offer`]); the offer is bounded by its deadline and breaker
//! and does not change the commit timing above.

use std::net::IpAddr;
use std::sync::Arc;

use bytes::Bytes;
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, InboundPayload};
use kunlun_common::ver11_protocol;
use kunlun_common::PayloadKind;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::dead_letter::{DeadLetterRecord, DeadLetterWriter};
use crate::fix_log::{now_us, FixLogHandle};
use crate::forward::{stop_signalled, AckTracker, DispatchLink, PendingCommit, PositionLink, Stopped};
use crate::intake::validate::{extract_fix, peer_allowed, validate_fix, Rejection, REASON_PEER_NOT_ALLOWED};
use crate::metrics::ReplyMetrics;
use crate::resolve::AccountResolver;
use crate::seq::ReplySeqGenerator;

/// Start the K6a listener; its JoinHandle returns `Err` on bind failure.
pub fn spawn_listener(
    bind: String,
    tx: mpsc::Sender<InboundPayload>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
) -> JoinHandle<anyhow::Result<()>> {
    info!("reply.intake: listener.start addr=\"{bind}\" ack.batch={ack_batch_size} ack.ms={ack_batch_interval_ms}");
    tokio::spawn(start_redundant_tcp_server(
        bind,
        tx,
        ack_batch_size,
        ack_batch_interval_ms,
        crate::ROLE,
    ))
}

/// Single worker processing inbound reports in order.
pub struct IntakeWorker {
    /// Source allowlist; empty means unrestricted.
    pub allowed_peers: Vec<IpAddr>,
    /// Fix-log writer.
    pub fix_log: FixLogHandle,
    /// Dead-letter writer.
    pub dead_letter: Arc<DeadLetterWriter>,
    /// Account resolver.
    pub resolver: Arc<dyn AccountResolver>,
    /// Reply-sequence generator.
    pub seqgen: Arc<ReplySeqGenerator>,
    /// K6b outbound link.
    pub link: Arc<DispatchLink>,
    /// K14 copy to position; `None` when `[position_link] enabled = false`.
    pub position: Option<Arc<PositionLink>>,
    /// K6a commit tracker.
    pub tracker: Arc<AckTracker>,
    /// Counters.
    pub metrics: Arc<ReplyMetrics>,
}

impl IntakeWorker {
    /// Process until stopped or the listener closes. Do not commit an in-progress message on stop;
    /// order resends it after reconnecting.
    ///
    /// Return the receiver on exit. Shutdown retains it while waiting for dispatch acknowledgments
    /// so inbound connections stay online and commits for forwarded reports can reach order.
    pub async fn run(
        self,
        mut rx: mpsc::Receiver<InboundPayload>,
        mut stop: watch::Receiver<bool>,
    ) -> mpsc::Receiver<InboundPayload> {
        info!(
            "reply.intake: worker.start resolver={} peers={:?}",
            self.resolver.name(),
            self.allowed_peers
        );
        loop {
            let inbound = tokio::select! {
                biased;
                _ = stop_signalled(&mut stop) => break,
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
            };
            if self.handle(inbound, &mut stop).await.is_err() {
                break;
            }
        }
        info!("reply.intake: worker.stop {}", self.metrics.summary());
        rx
    }

    async fn handle(&self, inbound: InboundPayload, stop: &mut watch::Receiver<bool>) -> Result<(), Stopped> {
        let intake_seq = inbound.seq;
        let peer = inbound.peer_addr;
        if !peer_allowed(&self.allowed_peers, peer.ip()) {
            // Do not forward; preserve the raw payload in dead-letter and commit after earlier forwarded reports.
            ReplyMetrics::inc(&self.metrics.rejected_peer);
            warn!("reply.intake: peer.rejected peer=\"{peer}\" seq={intake_seq} action=dead_letter");
            let rej = Rejection {
                reason: REASON_PEER_NOT_ALLOWED,
                detail: format!("peer {peer} is not in [intake] allowed_peers"),
            };
            let raw = inbound.payload.to_vec();
            return self.reject(rej, &inbound, now_us(), raw, stop).await;
        }
        ReplyMetrics::inc(&self.metrics.received);
        let received_at_us = now_us();

        let fix = match extract_fix(&inbound.payload) {
            Ok(f) => f,
            Err(rej) => {
                let raw = inbound.payload.to_vec();
                return self.reject(rej, &inbound, received_at_us, raw, stop).await;
            }
        };
        self.fix_log.record(received_at_us, fix).await;

        let report = match validate_fix(fix) {
            Ok(r) => r,
            Err(rej) => {
                let raw = fix.to_vec();
                return self.reject(rej, &inbound, received_at_us, raw, stop).await;
            }
        };
        let full_account = match self.resolver.resolve(fix) {
            Ok(fa) => fa,
            Err(miss) => {
                let rej = Rejection {
                    reason: miss.reason_code(),
                    detail: miss.detail().to_string(),
                };
                let raw = fix.to_vec();
                return self.reject(rej, &inbound, received_at_us, raw, stop).await;
            }
        };

        let reply_seq = tokio::select! {
            v = self.seqgen.next() => v,
            _ = stop_signalled(stop) => return Err(Stopped),
        };
        let frame =
            Bytes::from(PayloadKind::Ver11Reply.prepend(&ver11_protocol::build_for(reply_seq, &full_account, fix)));
        let ticket = self.link.send_until_ok(frame.clone(), stop).await?;
        let k6b_seq = ticket.seq();
        ReplyMetrics::inc(&self.metrics.forwarded);
        if let Some(position) = &self.position {
            position.offer(frame).await;
        }
        debug!(
            "reply.intake: fwd intake.seq={intake_seq} reply.seq={reply_seq} k6b.seq={k6b_seq} fa={full_account} 35={:?} 49={} 34={} 37={}",
            report.report_type,
            report.sender_comp_id,
            report.msg_seq_num,
            report.order_id
        );
        self.enqueue(
            PendingCommit {
                forwarded: Some(ticket),
                intake_seq,
                committer: inbound.committer,
            },
            stop,
        )
        .await
    }

    /// Queue for commit tracking, waiting at capacity; abandon without commit if stopped while waiting.
    async fn enqueue(&self, item: PendingCommit, stop: &mut watch::Receiver<bool>) -> Result<(), Stopped> {
        tokio::select! {
            _ = self.tracker.push(item) => Ok(()),
            _ = stop_signalled(stop) => Err(Stopped),
        }
    }

    /// Write dead-letter, log and count the error, then queue commit after earlier forwarded reports are acknowledged.
    async fn reject(
        &self,
        rej: Rejection,
        inbound: &InboundPayload,
        ts_us: u64,
        raw: Vec<u8>,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), Stopped> {
        self.metrics.record_dead_letter(rej.reason);
        let rec = DeadLetterRecord {
            ts_us,
            reason: rej.reason.to_string(),
            peer: inbound.peer_addr.to_string(),
            intake_seq: inbound.seq,
            raw,
        };
        match self.dead_letter.append(rec).await {
            Ok(path) => {
                error!(
                    "reply.intake: dead.letter seq={} reason={} detail=\"{}\" path=\"{}\"",
                    inbound.seq,
                    rej.reason,
                    rej.detail,
                    path.display()
                );
            }
            Err(e) => {
                ReplyMetrics::inc(&self.metrics.dead_letter_write_failed);
                error!(
                    "reply.intake: dead.letter.write.failed seq={} reason={} detail=\"{}\" err=\"{e}\"",
                    inbound.seq, rej.reason, rej.detail
                );
            }
        }
        let item = PendingCommit {
            forwarded: None,
            intake_seq: inbound.seq,
            committer: inbound.committer.clone(),
        };
        self.enqueue(item, stop).await
    }
}
