//! K14/K15/K27 listener and its single intake worker.
//!
//! The `redundant_tcp_server` listener (`[intake] bind`, role `position`) handles envelopes,
//! handshakes, sequencing, and cumulative acknowledgments; every payload goes to one worker, which
//! processes payloads in arrival order:
//!
//! 1. **Queries and target changes:** a `0x12 PositionQuery` payload (K15, from dispatch) is
//!    handed to [`QueryServer::spawn`], a `0x19 PositionTarget` payload (K15, a client's target
//!    change, from dispatch) to [`TargetServer::spawn`], a `0x17 PositionAdminQuery` payload (K27,
//!    from kunlun-system) to [`SystemQueryServer::spawn`]; each answers on its own task with
//!    `commit_with_reply`, and the worker moves on at once.
//! 2. **Allow-list:** a payload from a source outside `[intake] allowed_peers` (empty allows
//!    every source) is dead-lettered as `peer_not_allowed`.
//! 3. **Route by the first byte ([`PayloadKind`]):** `0x06 Ver11Reply` is a report copy from
//!    reply; any other kind is dead-lettered as `unsupported_payload_kind`.
//! 4. **Decode** ([`decode::decode`]); a frame that cannot be booked is dead-lettered with its
//!    reason.
//! 5. **Book** it through the engine ([`EngineHandle::ingest`]), which answers once the report is
//!    applied and in the WAL.
//! 6. **Commit** the payload's sequence, so reply's channel acknowledges it.
//!
//! | Case | Committed |
//! |---|---|
//! | Dead-lettered payload | after its dead-letter record is written |
//! | Booked report (including duplicates) | after the engine appended it to the WAL |
//! | Stop or engine gone while processing | never; reply resends after reconnecting and the dedup set drops what was already booked |
//! | Client query or target change (K15), or system query (K27) | by its own task, with the answer as reply bytes |

use std::net::IpAddr;
use std::sync::Arc;

use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::PayloadKind;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use super::decode::{self, DecodeCtx};
use crate::engine::actor::EngineHandle;
use crate::engine::FillSource;
use crate::metrics::PositionMetrics;
use crate::query::client::QueryServer;
use crate::query::system::SystemQueryServer;
use crate::store::dead_letter::{DeadLetter, DeadLetterWriter};
use crate::targets::TargetServer;

/// Dead-letter reason of a payload from a source outside the allow-list.
pub const REASON_PEER_NOT_ALLOWED: &str = "peer_not_allowed";
/// Dead-letter reason of a payload whose first byte is not a known kind.
pub const REASON_UNSUPPORTED_KIND: &str = "unsupported_payload_kind";

/// Whether `peer` may send; an empty list allows every source. IPv4-mapped IPv6 addresses
/// compare as IPv4.
pub fn peer_allowed(allowed: &[IpAddr], peer: IpAddr) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let peer = peer.to_canonical();
    allowed.iter().any(|a| a.to_canonical() == peer)
}

/// Bind the K14/K15 listener; payloads go to `tx`.
pub async fn bind(
    addr: &str,
    tx: mpsc::Sender<InboundPayload>,
    ack_batch_size: u32,
    ack_batch_interval_ms: u64,
) -> anyhow::Result<RedundantTcpServer> {
    RedundantTcpServer::bind(addr, tx, ack_batch_size, ack_batch_interval_ms, crate::ROLE).await
}

/// The worker gave up on the current payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

/// The single worker turning K14 payloads into engine reports and handing K15 queries and target
/// changes and K27 queries on.
pub struct IntakeWorker {
    /// Source allow-list; empty allows every source.
    pub allowed_peers: Vec<IpAddr>,
    /// Decoding context.
    pub decode: Arc<DecodeCtx>,
    /// Engine.
    pub engine: EngineHandle,
    /// Dead-letter file.
    pub dead_letter: Arc<DeadLetterWriter>,
    /// Counters.
    pub metrics: Arc<PositionMetrics>,
    /// Answers client queries.
    pub queries: QueryServer,
    /// Applies and answers client target changes.
    pub targets: TargetServer,
    /// Answers kunlun-system's queries.
    pub system_queries: SystemQueryServer,
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow() {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

impl IntakeWorker {
    /// Process payloads until stopped, the listener closes, or the engine is gone.
    pub async fn run(self, mut rx: mpsc::Receiver<InboundPayload>, mut stop: watch::Receiver<bool>) {
        info!("position.intake: worker.start peers={:?}", self.allowed_peers);
        loop {
            let inbound = tokio::select! {
                biased;
                _ = stopped(&mut stop) => break,
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
            };
            if QueryServer::is_query(&inbound.payload) {
                self.queries.spawn(inbound);
                continue;
            }
            if TargetServer::is_target(&inbound.payload) {
                self.targets.spawn(inbound);
                continue;
            }
            if SystemQueryServer::is_query(&inbound.payload) {
                self.system_queries.spawn(inbound);
                continue;
            }
            if self.handle(&inbound).await.is_err() {
                break;
            }
            if let Err(e) = inbound.committer.commit(inbound.seq).await {
                warn!("position.intake: commit.failed seq={} err=\"{e}\"", inbound.seq);
            }
        }
        info!("position.intake: worker.stop {}", self.metrics.summary());
    }

    async fn handle(&self, inbound: &InboundPayload) -> Result<(), Stopped> {
        let peer = inbound.peer_addr;
        if !peer_allowed(&self.allowed_peers, peer.ip()) {
            PositionMetrics::inc(&self.metrics.rejected_peer);
            let detail = format!("peer {peer} is not in [intake] allowed_peers");
            self.dead_letter(
                inbound,
                REASON_PEER_NOT_ALLOWED,
                detail,
                None,
                Some(String::from_utf8_lossy(&inbound.payload).into_owned()),
            );
            return Ok(());
        }
        let frame = match PayloadKind::split(&inbound.payload) {
            Ok((PayloadKind::Ver11Reply, _)) => inbound.payload.slice(1..),
            Ok((kind, _)) => {
                self.dead_letter(
                    inbound,
                    REASON_UNSUPPORTED_KIND,
                    format!("payload kind {kind:?} is not accepted on K14"),
                    None,
                    None,
                );
                return Ok(());
            }
            Err(e) => {
                self.dead_letter(inbound, REASON_UNSUPPORTED_KIND, e.to_string(), None, None);
                return Ok(());
            }
        };
        let report = match decode::decode(frame.clone(), &self.decode, FillSource::Live) {
            Ok(r) => r,
            Err(e) => {
                self.dead_letter(
                    inbound,
                    e.reason,
                    e.detail,
                    e.reply_seq,
                    Some(decode::frame_text(&frame)),
                );
                return Ok(());
            }
        };
        match self.engine.ingest(report).await {
            Ok(_) => Ok(()),
            Err(e) => {
                error!("position.intake: engine.gone seq={} err=\"{e}\"", inbound.seq);
                Err(Stopped)
            }
        }
    }

    fn dead_letter(
        &self,
        inbound: &InboundPayload,
        reason: &str,
        detail: String,
        reply_seq: Option<u64>,
        fix: Option<String>,
    ) {
        PositionMetrics::inc(&self.metrics.reports_received);
        self.metrics.record_dead_letter(reason);
        let rec = DeadLetter {
            ts_us: crate::engine::actor::micros(chrono::Utc::now()),
            reason: reason.to_string(),
            detail: detail.clone(),
            intake_seq: Some(inbound.seq),
            peer: Some(inbound.peer_addr.to_string()),
            reply_seq,
            fix,
        };
        match self.dead_letter.append(&rec) {
            Ok(p) => warn!(
                "position.intake: dead.letter seq={} reason={reason} detail=\"{detail}\" path=\"{}\"",
                inbound.seq,
                p.display()
            ),
            Err(e) => error!(
                "position.intake: dead.letter.write.failed seq={} reason={reason} detail=\"{detail}\" err=\"{e}\"",
                inbound.seq
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_list() {
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let other: IpAddr = "10.0.0.1".parse().unwrap();
        assert!(peer_allowed(&[], other));
        assert!(peer_allowed(&[local], mapped));
        assert!(!peer_allowed(&[local], other));
    }
}
