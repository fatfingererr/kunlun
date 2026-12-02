//! K6b outbound channel and acknowledgment tracking.
//!
//! # Per-message acknowledgments
//!
//! [`DispatchLink::send_until_ok`] uses `RedundantChannel::send_with_ack` and returns an AckTicket
//! for the message. The ticket follows that message in the pending queue and completes when
//! dispatch's cumulative acknowledgment covers it, even after sequence rebasing.
//!
//! # Commit order
//!
//! The tracking queue is FIFO: later messages cannot commit before dispatch acknowledges earlier
//! ones. Messages such as dead-letter entries need no forwarding and have no ticket, but enter
//! the same queue and commit only after earlier forwarded reports are acknowledged. Thus K6a
//! commits never pass reports still awaiting dispatch acknowledgment.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::redundant_channel::{run_reconnect_loop, AckOutcome, AckTicket, RedundantChannel, RejectNotifier};
use kunlun_common::redundant_channel_config::ResolvedRedundantChannelConfig;
use kunlun_common::redundant_tcp_server::AckCommitter;
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tracing::{debug, error, info, warn};

use crate::metrics::ReplyMetrics;

/// Abandon current work after a stop signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

/// Wait for a stop signal; a dropped sender also counts as stopped.
pub async fn stop_signalled(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow() {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

/// Log and count channel-dropped frames; their K6a reports may already be committed and require manual fix-log reconciliation.
struct DropLogger {
    metrics: Arc<ReplyMetrics>,
}

#[async_trait::async_trait]
impl RejectNotifier for DropLogger {
    async fn on_reject(&self, seq: u64, _payload: Option<Bytes>, reason: String) {
        ReplyMetrics::inc(&self.metrics.dispatch_dropped);
        error!("reply.forward: k6b.rejected seq={seq} reason=\"{reason}\"");
    }

    async fn on_dropped(&self, seq: u64, payload: Bytes, reason: &str) {
        ReplyMetrics::inc(&self.metrics.dispatch_dropped);
        error!(
            "reply.forward: k6b.dropped seq={seq} len={} reason=\"{reason}\"",
            payload.len()
        );
    }
}

/// K6b client.
pub struct DispatchLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    last_assigned: AtomicU64,
    retry_backoff: Duration,
    metrics: Arc<ReplyMetrics>,
    addr: String,
}

impl DispatchLink {
    /// Build the channel and start connecting in the background without waiting.
    pub fn spawn(
        addr: &str,
        resolved: &ResolvedRedundantChannelConfig,
        role: &str,
        retry_backoff: Duration,
        metrics: Arc<ReplyMetrics>,
    ) -> Arc<Self> {
        let cfg = resolved.to_runtime(role, SHARD_ID_NONE);
        let slot_count = cfg.slot_count.max(1);
        let notifier: Arc<dyn RejectNotifier> = Arc::new(DropLogger {
            metrics: metrics.clone(),
        });
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(addr.to_string())),
            cfg,
            None,
            Some(notifier),
        );
        for slot in 0..slot_count {
            tokio::spawn(run_reconnect_loop(channel.clone(), slot));
        }
        info!(
            "reply.forward: k6b.start addr=\"{addr}\" slots={slot_count} cid={}",
            channel.channel_id.short_hex()
        );
        Arc::new(Self {
            channel,
            last_assigned: AtomicU64::new(0),
            retry_backoff,
            metrics,
            addr: addr.to_string(),
        })
    }

    /// Retry sending a payload at intervals until success or stop; return its AckTicket.
    pub async fn send_until_ok(&self, payload: Bytes, stop: &mut watch::Receiver<bool>) -> Result<AckTicket, Stopped> {
        let mut attempt: u64 = 0;
        loop {
            if *stop.borrow() {
                return Err(Stopped);
            }
            let sent = tokio::select! {
                r = self.channel.send_with_ack(payload.clone()) => r,
                _ = stop_signalled(stop) => return Err(Stopped),
            };
            match sent {
                Ok(ticket) => {
                    let seq = ticket.seq();
                    self.last_assigned.store(seq, Ordering::Release);
                    if attempt > 0 {
                        info!("reply.forward: k6b.send.recovered att={attempt} seq={seq}");
                    }
                    return Ok(ticket);
                }
                Err(e) => {
                    attempt += 1;
                    ReplyMetrics::inc(&self.metrics.send_retry);
                    if attempt == 1 || attempt.is_multiple_of(50) {
                        warn!(
                            "reply.forward: k6b.send.failed addr=\"{}\" att={attempt} back.ms={} err=\"{e}\"",
                            self.addr,
                            self.retry_backoff.as_millis()
                        );
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(self.retry_backoff) => {}
                        _ = stop_signalled(stop) => return Err(Stopped),
                    }
                }
            }
        }
    }

    /// Highest channel sequence acknowledged by dispatch.
    pub fn last_acked(&self) -> u64 {
        self.channel.last_acked()
    }

    /// Last channel sequence enqueued for sending, or zero if none.
    pub fn last_assigned(&self) -> u64 {
        self.last_assigned.load(Ordering::Acquire)
    }

    /// Pending queue depth.
    pub async fn outbox_depth(&self) -> usize {
        self.channel.outbox_depth().await
    }

    /// Whether any connection is online.
    pub async fn is_up(&self) -> bool {
        self.channel.any_slot_up().await
    }
}

/// K6a message awaiting commit.
pub struct PendingCommit {
    /// K6b AckTicket for a forwarded report. `None` means no forwarding was needed, such as
    /// dead-letter, and this message can commit after all preceding messages are acknowledged.
    pub forwarded: Option<AckTicket>,
    /// K6a sequence number.
    pub intake_seq: u64,
    /// K6a committer for this connection.
    pub committer: Arc<AckCommitter>,
}

struct Queued {
    item: PendingCommit,
    _permit: OwnedSemaphorePermit,
}

/// Tracker that commits K6a as dispatch acknowledgments advance.
pub struct AckTracker {
    tx: mpsc::UnboundedSender<Queued>,
    permits: Arc<Semaphore>,
    capacity: usize,
}

impl AckTracker {
    /// Start tracking with `capacity` pending entries; [`Self::push`] waits when full.
    pub fn spawn(capacity: usize, metrics: Arc<ReplyMetrics>) -> Arc<Self> {
        let capacity = capacity.max(1);
        let (tx, rx) = mpsc::unbounded_channel::<Queued>();
        tokio::spawn(run_tracker(rx, metrics));
        Arc::new(Self {
            tx,
            permits: Arc::new(Semaphore::new(capacity)),
            capacity,
        })
    }

    /// Enqueue an entry, waiting for backpressure at capacity.
    pub async fn push(&self, item: PendingCommit) {
        let permit = match self.permits.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => {
                return;
            }
        };
        if self.tx.send(Queued { item, _permit: permit }).is_err() {
            warn!("reply.forward: tracker.closed");
        }
    }

    /// Entries currently awaiting commit.
    pub fn pending(&self) -> usize {
        self.capacity - self.permits.available_permits()
    }

    /// Wait for all commits or timeout; return whether the queue drained.
    pub async fn wait_drained(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.pending() == 0 {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

async fn run_tracker(mut rx: mpsc::UnboundedReceiver<Queued>, metrics: Arc<ReplyMetrics>) {
    while let Some(q) = rx.recv().await {
        let Queued { item, _permit } = q;
        if let Some(ticket) = item.forwarded {
            let seq = ticket.seq();
            match ticket.await {
                AckOutcome::Acked => {}
                AckOutcome::Rejected => {
                    ReplyMetrics::inc(&metrics.dispatch_dropped);
                    error!(
                        "reply.forward: k6b.rejected seq={seq} intake.seq={} action=commit",
                        item.intake_seq
                    );
                }
                AckOutcome::Dropped(reason) => {
                    ReplyMetrics::inc(&metrics.dispatch_dropped);
                    error!(
                        "reply.forward: k6b.dropped seq={seq} intake.seq={} reason={reason} action=commit",
                        item.intake_seq
                    );
                }
            }
        }
        match item.committer.commit(item.intake_seq).await {
            Ok(()) => ReplyMetrics::inc(&metrics.committed),
            Err(e) => {
                ReplyMetrics::inc(&metrics.commit_failed);
                debug!("reply.forward: k6a.commit.failed seq={} err=\"{e}\"", item.intake_seq);
            }
        }
    }
}
