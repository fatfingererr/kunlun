//! reply -> dispatch reply ingress (K6b).
//!
//! ```text
//! reply ──envelope (cumulative ack)──► redundant_tcp_server (role "dispatch")
//!   payload = [0x06 Ver11Reply][Ver=11: 11 | reply_seq u48 | fund 4 | account 7 | FIX]
//!        │
//!        ▼ router: parse the header, pick a lane by full_account (FIFO per account, parallel across accounts)
//!   lane worker (each message in order)
//!        1. Build the client-facing downstream ExecReport (encoded only once) and push it to the
//!           sessions bound to that account (best effort)
//!        2. Forward to account via a K4 upstream ReplyForward (the Ver=11 payload verbatim); forwarded
//!           whether or not any session is online. While account is down it keeps retrying and the lane
//!           parks on this message (backpressure reaches reply's outbox)
//!        3. Hand over to the committer
//!   committer: commits on K6b only after account's K4 ack for that ReplyForward arrives
//! ```
//!
//! Each ReplyForward is sent with a K4 ack ticket (`AckTicket`); the committer commits the
//! matching K6b seq once the ticket reports that account confirmed it. If the K4 channel drops
//! that message, it is forwarded again (account deduplicates by (49,56,34)).
//!
//! Payloads that fail to parse are committed directly, so they cannot stall the cumulative ack.
//! Client push is best effort; delivery to account is end-to-end at-least-once.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::stream::{FuturesUnordered, StreamExt};
use kunlun_common::account_id::FullAccount;
use kunlun_common::redundant_channel::{AckOutcome, AckTicket};
use kunlun_common::redundant_tcp_server::{start_redundant_tcp_server, AckCommitter, InboundPayload};
use kunlun_common::ver11_protocol;
use kunlun_common::wire::client::{Downstream, ExecReport};
use kunlun_common::wire::link::{LinkUp, UpBody};
use kunlun_common::PayloadKind;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::config::ReplyIngressConfig;
use crate::fanout::Fanout;
use crate::metrics::Metrics;
use crate::router::AccountRouter;

/// Role label of the K6b server (8 bytes ASCII).
pub const SERVER_ROLE: &str = "dispatch";

struct LaneItem {
    k6b_seq: u64,
    committer: Arc<AckCommitter>,
    full_account: FullAccount,
    reply_seq: u64,
    /// Ver=11 frame (without the PayloadKind)
    ver11: Bytes,
}

/// A reply already forwarded to account, committed on K6b once account confirms it.
struct PendingCommit {
    ticket: AckTicket,
    k6b_seq: u64,
    committer: Arc<AckCommitter>,
    full_account: FullAccount,
    reply_seq: u64,
    /// The forwarded Ver=11 frame (kept for re-forwarding if the channel drops it)
    ver11: Bytes,
}
/// Runtime dependencies of the reply ingress.
#[derive(Clone)]
pub struct ReplyIngressDeps {
    /// account router
    pub router: Arc<dyn AccountRouter>,
    /// downstream fanout
    pub fanout: Fanout,
    /// counters
    pub metrics: Arc<Metrics>,
}

/// Parse a K6b payload: returns `(reply_seq, full_account)`.
pub fn parse_payload(payload: &[u8]) -> anyhow::Result<(u64, FullAccount)> {
    let (kind, body) = PayloadKind::split(payload)?;
    anyhow::ensure!(
        kind == PayloadKind::Ver11Reply,
        "PayloadKind is not Ver11Reply: {kind:?}"
    );
    let (reply_seq, fa, _fix) = ver11_protocol::parse_full(body)?;
    Ok((reply_seq, fa))
}

/// Bind the listener and start the router, lanes, and committer; returns the server task.
///
/// The address is first probed with a synchronous bind so failures surface immediately instead of
/// only showing up in the server task.
pub fn start(cfg: &ReplyIngressConfig, deps: ReplyIngressDeps) -> anyhow::Result<JoinHandle<anyhow::Result<()>>> {
    drop(
        std::net::TcpListener::bind(&cfg.bind)
            .map_err(|e| anyhow::anyhow!("reply ingress failed to bind {}: {e}", cfg.bind))?,
    );
    let lanes = cfg.lanes.max(1);
    let (inbound_tx, inbound_rx) = mpsc::channel::<InboundPayload>(cfg.lane_queue.max(1).saturating_mul(lanes));
    let server = tokio::spawn(start_redundant_tcp_server(
        cfg.bind.clone(),
        inbound_tx,
        cfg.ack_batch_size.max(1),
        cfg.ack_batch_interval_ms.max(1),
        SERVER_ROLE,
    ));

    if deps.router.links().is_empty() {
        anyhow::bail!("no account link available");
    }
    let retry_max = Duration::from_millis(cfg.forward_retry_max_ms.max(50));
    let (commit_tx, commit_rx) = mpsc::unbounded_channel::<PendingCommit>();
    tokio::spawn(committer(commit_rx, deps.clone(), retry_max));

    let mut lane_txs = Vec::with_capacity(lanes);
    for idx in 0..lanes {
        let (tx, rx) = mpsc::channel::<LaneItem>(cfg.lane_queue.max(1));
        lane_txs.push(tx);
        tokio::spawn(lane_worker(
            idx,
            rx,
            deps.clone(),
            cfg.dma_priority,
            retry_max,
            commit_tx.clone(),
        ));
    }
    tokio::spawn(route_inbound(
        inbound_rx,
        lane_txs,
        cfg.allowed_peers.clone(),
        deps.metrics.clone(),
    ));
    info!(
        "dispatch.reply: start bind=\"{}\" lanes={lanes} dma_priority={} role=\"{SERVER_ROLE}\"",
        cfg.bind, cfg.dma_priority
    );
    Ok(server)
}

fn lane_of(fa: &FullAccount, lanes: usize) -> usize {
    (kunlun_common::sharding::fnv1a_32(&fa.to_wire()) as usize) % lanes
}

async fn route_inbound(
    mut rx: mpsc::Receiver<InboundPayload>,
    lanes: Vec<mpsc::Sender<LaneItem>>,
    allowed: Vec<IpAddr>,
    metrics: Arc<Metrics>,
) {
    while let Some(inbound) = rx.recv().await {
        metrics.inc(&metrics.reply_received);
        let peer_ip = inbound.peer_addr.ip().to_canonical();
        if !allowed.is_empty() && !allowed.contains(&peer_ip) {
            warn!(
                "dispatch.reply: peer.not.allowed peer=\"{}\" seq={}",
                inbound.peer_addr, inbound.seq
            );
            metrics.inc(&metrics.reply_parse_errors);
            let _ = inbound.committer.commit(inbound.seq).await;
            continue;
        }
        match parse_payload(&inbound.payload) {
            Ok((reply_seq, full_account)) => {
                let item = LaneItem {
                    k6b_seq: inbound.seq,
                    committer: inbound.committer.clone(),
                    full_account,
                    reply_seq,
                    ver11: inbound.payload.slice(1..),
                };
                let idx = lane_of(&full_account, lanes.len());
                if lanes[idx].send(item).await.is_err() {
                    warn!("dispatch.reply: lane.closed lane={idx}");
                    return;
                }
            }
            Err(e) => {
                metrics.inc(&metrics.reply_parse_errors);
                warn!(
                    "dispatch.reply: payload.invalid seq={} len={} err=\"{e}\" action=commit",
                    inbound.seq,
                    inbound.payload.len()
                );
                let _ = inbound.committer.commit(inbound.seq).await;
            }
        }
    }
}

async fn lane_worker(
    idx: usize,
    mut rx: mpsc::Receiver<LaneItem>,
    deps: ReplyIngressDeps,
    dma_priority: bool,
    retry_max: Duration,
    commit_tx: mpsc::UnboundedSender<PendingCommit>,
) {
    let metrics = deps.metrics.clone();
    while let Some(item) = rx.recv().await {
        let fa = item.full_account;
        // 1. push to the client (the frame is encoded only once)
        let er = Downstream::ExecReport(ExecReport {
            reply_seq: item.reply_seq,
            full_account: fa,
            fix: item.ver11.slice(ver11_protocol::HEADER_SIZE..),
        });
        match er.to_frame() {
            Ok(frame) => {
                let n = deps.fanout.exec_report(&fa, Bytes::from(frame), dma_priority);
                if n == 0 {
                    metrics.inc(&metrics.reply_no_session);
                } else {
                    metrics.add(&metrics.reply_pushed, n as u64);
                }
            }
            Err(e) => warn!(
                "dispatch.reply: client.frame.encode.failed account={fa} reply_seq={} err=\"{e}\"",
                item.reply_seq
            ),
        }

        // 2. forward to account (whether or not any session is online)
        let ticket = forward_until_sent(&deps, &format!("lane{idx}"), fa, item.reply_seq, &item.ver11, retry_max).await;
        metrics.inc(&metrics.reply_forwarded);

        // 3. commit after account acks
        let pending = PendingCommit {
            ticket,
            k6b_seq: item.k6b_seq,
            committer: item.committer,
            full_account: fa,
            reply_seq: item.reply_seq,
            ver11: item.ver11,
        };
        if commit_tx.send(pending).is_err() {
            return;
        }
    }
}

/// Forward one Ver=11 frame to the responsible account as `ReplyForward`; while account is
/// unavailable, retry with backoff until it is sent. Returns the ticket tracking account's ack.
async fn forward_until_sent(
    deps: &ReplyIngressDeps,
    from: &str,
    fa: FullAccount,
    reply_seq: u64,
    ver11: &Bytes,
    retry_max: Duration,
) -> AckTicket {
    let metrics = &deps.metrics;
    let up = LinkUp {
        session_id: 0,
        full_account: Some(fa),
        body: UpBody::ReplyForward(ver11.to_vec()),
    };
    let mut backoff = Duration::from_millis(50);
    let mut warned = false;
    loop {
        let result = match deps.router.route(&fa) {
            Some(l) => l.send_ready_tracked(&up).await.map_err(|e| e.to_string()),
            None => Err("no account link serving this account".to_string()),
        };
        match result {
            Ok(ticket) => {
                if warned {
                    info!("dispatch.reply: forward.resumed from={from} account={fa} reply_seq={reply_seq}");
                }
                return ticket;
            }
            Err(e) => {
                metrics.inc(&metrics.reply_forward_retries);
                if !warned {
                    warn!("dispatch.reply: forward.blocked from={from} account={fa} reply_seq={reply_seq} err=\"{e}\" action=retry");
                    warned = true;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(retry_max);
            }
        }
    }
}

async fn wait_ack(mut p: PendingCommit) -> (AckOutcome, PendingCommit) {
    let outcome = (&mut p.ticket).await;
    (outcome, p)
}

/// Commit on K6b after account confirms each forwarded reply.
///
/// Tickets are awaited independently (the K6b server's in-flight barrier handles out-of-order
/// commits); a reply dropped by the K4 channel is forwarded again and its new ticket awaited.
async fn committer(mut rx: mpsc::UnboundedReceiver<PendingCommit>, deps: ReplyIngressDeps, retry_max: Duration) {
    let metrics = deps.metrics.clone();
    let mut waiting = FuturesUnordered::new();
    let mut rx_open = true;
    while rx_open || !waiting.is_empty() {
        tokio::select! {
            p = rx.recv(), if rx_open => match p {
                Some(p) => waiting.push(wait_ack(p)),
                None => rx_open = false,
            },
            Some((outcome, p)) = waiting.next(), if !waiting.is_empty() => {
                match outcome {
                    AckOutcome::Acked | AckOutcome::Rejected => {
                        if outcome == AckOutcome::Rejected {
                            warn!("dispatch.reply: forward.rejected k6b_seq={} reply_seq={}", p.k6b_seq, p.reply_seq);
                        }
                        if let Err(e) = p.committer.commit(p.k6b_seq).await {
                            warn!("dispatch.reply: commit.failed k6b_seq={} err=\"{e}\"", p.k6b_seq);
                        }
                        metrics.inc(&metrics.reply_committed);
                    }
                    AckOutcome::Dropped(reason) => {
                        warn!(
                            "dispatch.reply: forward.dropped account={} reply_seq={} reason={reason} action=resend",
                            p.full_account,
                            p.reply_seq
                        );
                        let ticket = forward_until_sent(&deps, "committer", p.full_account, p.reply_seq, &p.ver11, retry_max).await;
                        waiting.push(wait_ack(PendingCommit { ticket, ..p }));
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_payload_accepts_ver11_and_rejects_others() {
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let frame = ver11_protocol::build_for(42, &fa, b"8=FIX.4.4\x01");
        let payload = PayloadKind::Ver11Reply.prepend(&frame);
        assert_eq!(parse_payload(&payload).unwrap(), (42, fa));

        let wrong_kind = PayloadKind::FixReport.prepend(&frame);
        assert!(parse_payload(&wrong_kind).is_err());
        assert!(parse_payload(&[]).is_err());
        assert!(parse_payload(&[0x06, 11, 0, 0]).is_err());
    }

    #[test]
    fn same_account_same_lane() {
        let a: FullAccount = "A0010000001".parse().unwrap();
        for lanes in 1..9 {
            assert_eq!(lane_of(&a, lanes), lane_of(&a, lanes));
            assert!(lane_of(&a, lanes) < lanes);
        }
    }
}
