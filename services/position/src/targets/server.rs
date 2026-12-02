//! K15: client target changes forwarded by dispatch.
//!
//! dispatch sends every client `TargetSet` to position on the K14 listener as `[0x19
//! PositionTarget][u64 session_id][client TargetSet payload]` ([`PositionTarget`]); dispatch has
//! already checked that the change's account is the session's. The intake worker hands each one
//! to [`TargetServer::spawn`], which answers it on its own task: the engine applies it on its
//! control lane ([`EngineHandle::set_target`]), and the answer goes back as the reply bytes of
//! `commit_with_reply`: one client `QueryResponse` frame with the change's `request_id`, which
//! dispatch delivers to the session unchanged.
//!
//! | Failure | Reply |
//! |---|---|
//! | the engine does not answer within [`READ_TIMEOUT`] or is stopping | status 6000 (`service_not_ready`), empty body |
//! | payload that is not a K15 target change | envelope status `STATUS_ERR` with the reason |
//! | source outside `[intake] allowed_peers` | envelope status `STATUS_ERR` |
//!
//! A change resent after a reconnect (K15 acknowledges cumulatively) is answered like the first
//! time: the engine recognises it as a replay and writes nothing.

use std::net::IpAddr;
use std::sync::Arc;

use kunlun_common::error::RejectCode;
use kunlun_common::position::wire::{encode_answer, error_answer};
use kunlun_common::position::PositionTarget;
use kunlun_common::redundant_tcp_server::InboundPayload;
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_common::PayloadKind;
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::engine::actor::EngineHandle;
use crate::intake::server::peer_allowed;
use crate::metrics::PositionMetrics;
use crate::query::admin::READ_TIMEOUT;

/// Changes answered at the same time; further ones wait for a free slot.
pub const MAX_CONCURRENT_TARGETS: usize = 64;

/// Answers K15 target changes, each on its own task.
pub struct TargetServer {
    engine: EngineHandle,
    allowed_peers: Vec<IpAddr>,
    metrics: Arc<PositionMetrics>,
    slots: Arc<Semaphore>,
}

impl TargetServer {
    /// A server applying changes through `engine`.
    pub fn new(engine: EngineHandle, allowed_peers: Vec<IpAddr>, metrics: Arc<PositionMetrics>) -> Self {
        Self {
            engine,
            allowed_peers,
            metrics,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_TARGETS)),
        }
    }

    /// Whether `payload` is a K15 target change.
    pub fn is_target(payload: &[u8]) -> bool {
        payload.first() == Some(&PayloadKind::PositionTarget.as_u8())
    }

    /// Answer `inbound` on a new task; the task commits its sequence with the reply.
    pub fn spawn(&self, inbound: InboundPayload) {
        let (engine, metrics, slots) = (self.engine.clone(), self.metrics.clone(), self.slots.clone());
        let allowed = peer_allowed(&self.allowed_peers, inbound.peer_addr.ip());
        tokio::spawn(async move {
            let _slot = slots.acquire_owned().await;
            serve(engine, metrics, inbound, allowed).await;
        });
    }
}

/// Refuse a payload: envelope status `STATUS_ERR` with `reason`.
async fn refuse(metrics: &PositionMetrics, inbound: &InboundPayload, reason: String) {
    PositionMetrics::inc(&metrics.client_query_errors);
    warn!(
        "position.targets: refused seq={} peer=\"{}\" reason=\"{reason}\"",
        inbound.seq, inbound.peer_addr
    );
    if let Err(e) = inbound
        .committer
        .commit_with_reply(inbound.seq, STATUS_ERR, reason.as_bytes())
        .await
    {
        debug!("position.targets: reply.failed seq={} err=\"{e}\"", inbound.seq);
    }
}

async fn serve(engine: EngineHandle, metrics: Arc<PositionMetrics>, inbound: InboundPayload, allowed: bool) {
    let seq = inbound.seq;
    if !allowed {
        PositionMetrics::inc(&metrics.rejected_peer);
        refuse(
            &metrics,
            &inbound,
            format!("peer {} is not in [intake] allowed_peers", inbound.peer_addr),
        )
        .await;
        return;
    }
    let req = match PositionTarget::decode(&inbound.payload) {
        Ok(r) => r,
        Err(e) => {
            refuse(&metrics, &inbound, format!("not a position target: {e}")).await;
            return;
        }
    };
    let (session_id, request_id) = (req.session_id, req.set.request_id);
    let answer = match tokio::time::timeout(READ_TIMEOUT, engine.set_target(req)).await {
        Ok(Ok(a)) => a,
        Ok(Err(_)) | Err(_) => error_answer(request_id, RejectCode::ServiceNotReady.as_u16()),
    };
    let bytes = match encode_answer(std::slice::from_ref(&answer)) {
        Ok(b) => b,
        Err(e) => {
            refuse(&metrics, &inbound, format!("answer could not be encoded: {e}")).await;
            return;
        }
    };
    debug!(
        "position.targets: answered seq={seq} sid={session_id} request_id={request_id} status={} bytes={}",
        answer.status,
        bytes.len()
    );
    if let Err(e) = inbound.committer.commit_with_reply(seq, STATUS_OK, &bytes).await {
        debug!("position.targets: reply.failed seq={seq} err=\"{e}\"");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_payloads_are_recognised_by_their_first_byte() {
        assert!(TargetServer::is_target(b"\x19\x00"));
        assert!(!TargetServer::is_target(b"\x12\x00"));
        assert!(!TargetServer::is_target(b"\x17{}"));
        assert!(!TargetServer::is_target(b""));
    }
}
