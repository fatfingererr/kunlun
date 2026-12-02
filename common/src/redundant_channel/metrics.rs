use super::*;
use std::sync::atomic::AtomicU64;

#[derive(Clone, Debug)]
pub struct SlotSnapshot {
    pub idx: usize,
    pub state: SlotState,
    pub last_heartbeat_rtt_us: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ChannelSnapshot {
    pub channel_label: String,
    pub outbox_depth: usize,
    pub outbox_bytes: usize,
    pub outbox_oldest_age_ms: u64,
    pub last_acked: u64,
    pub current_seq: u64,
    pub slots: Vec<SlotSnapshot>,
    pub active_idx: usize,
    pub fallback_state: FallbackState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackState {
    /// Using the wire path
    Wire,
    /// Draining the outbox to HTTP; not accepting new wire traffic
    Draining,
    /// The outbox has been fully drained; subsequent sends all go over HTTP
    Http,
}

// ============================================================
// Metrics
// ============================================================

/// Pure in-memory metrics counters; scraped by the service or mapped to Prometheus
pub struct RedundantMetrics {
    pub failover_total: AtomicU64,
    pub handshake_total: AtomicU64,
    pub send_blocked_us: AtomicU64,
    pub http_fallback_drain_started_total: AtomicU64,

    // Cumulative ACK model
    pub ack_lag_seq: AtomicU64,
    pub resend_on_failover_total: AtomicU64,
    pub dedup_seen_total: AtomicU64,

    // RESEND model
    pub nack_received_total: AtomicU64,
    pub nack_evicted_total: AtomicU64,
    pub reject_received_total: AtomicU64,
    /// Number of rejects from the peer for which the original payload was recovered
    /// (still in the pending queue, or within the already-ACKed retention region).
    pub reject_resolved_total: AtomicU64,
    /// Number of rejects from the peer for which the original payload could not be
    /// recovered; each one is an order requiring manual cleanup.
    pub reject_unresolved_total: AtomicU64,
    pub outbox_evicted_total: AtomicU64,

    // Sequence desync / backpressure / lock contention
    /// Number of NACKs judged "unsatisfiable" — every sequence the peer requests is
    /// below the outbox low-water mark, meaning the two sides' sequence baselines
    /// have desynchronized, and resending any frame would only produce another Gap.
    pub nack_unsatisfiable_total: AtomicU64,
    /// Number of times a connection teardown and rebuild was requested due to
    /// sequence desync.
    pub resync_requested_total: AtomicU64,
    /// Number of times the reset budget was exhausted and the channel entered the
    /// degraded state (rejecting new sends).
    pub link_degraded_total: AtomicU64,
    /// Number of times the NACK resend loop aborted early because the writer mpsc
    /// was full.
    pub resend_aborted_backpressure_total: AtomicU64,
    /// Number of times `send_bounded` timed out waiting for `write_order_lock` and
    /// refused to send.
    pub send_lock_timeout_total: AtomicU64,
    /// Total microseconds `send_bounded` spent waiting for `write_order_lock`;
    /// combined with `send_lock_wait_count` this yields the average wait time.
    pub send_lock_wait_us: AtomicU64,
    /// Number of times `send_bounded` acquired `write_order_lock`.
    pub send_lock_wait_count: AtomicU64,

    // Sequence rebasing
    /// Number of sequence rebases actually executed (those skipped by throttling
    /// are not counted).
    pub seq_rebase_total: AtomicU64,
    /// Number of frames renumbered and sent during rebase because they "never went
    /// onto the wire" — these are first-time deliveries, not resends.
    pub seq_rebase_unsent_frames_total: AtomicU64,
    /// Number of frames renumbered and resent during rebase because they were
    /// "provably unprocessed by the peer on the same connection".
    ///
    /// Counted separately from `seq_rebase_unsent_frames_total`: this counter
    /// rising means the peer's sequencer did not keep its existing baseline across
    /// the reconnect, and we used the proof to rescue orders that would otherwise
    /// have been dropped. It reflects the peer's behavior, not our traffic volume.
    pub seq_rebase_resent_same_link_frames_total: AtomicU64,
    /// Number of frames dropped during rebase because they "went onto the wire on a
    /// different connection, and whether the peer processed them cannot be proven";
    /// each one should have a corresponding reject report.
    pub seq_rebase_dropped_sent_frames_total: AtomicU64,
    /// Number of times rebasing exceeded the rolling-window soft cap, or the peer's
    /// expected value stayed unchanged consecutively.
    ///
    /// This counter rising means rebasing did not solve the problem (the peer may
    /// not be running a sequencer at all) and human intervention is needed; it does
    /// **not** mean sending was stopped.
    pub seq_rebase_throttled_total: AtomicU64,
    /// Number of NACKs ignored outright in the degraded state, triggering no
    /// resend.
    pub nack_ignored_degraded_total: AtomicU64,
    /// Number of frames dropped by the writer task due to a stale epoch (old
    /// numbering left over from before a rebase).
    pub writer_stale_epoch_dropped_total: AtomicU64,
    /// Number of entries reclaimed from the pending queue after a delivery failure.
    ///
    /// Reclaiming implements the semantic "send returned Err <=> this entry will
    /// never go onto the wire"; the counter rising means orders were rejected on
    /// the spot, and should correspond one-to-one with the business layer's
    /// order-rejection logs.
    pub dispatch_rollback_total: AtomicU64,
}

impl Default for RedundantMetrics {
    fn default() -> Self {
        Self {
            failover_total: AtomicU64::new(0),
            handshake_total: AtomicU64::new(0),
            send_blocked_us: AtomicU64::new(0),
            http_fallback_drain_started_total: AtomicU64::new(0),
            ack_lag_seq: AtomicU64::new(0),
            resend_on_failover_total: AtomicU64::new(0),
            dedup_seen_total: AtomicU64::new(0),
            nack_received_total: AtomicU64::new(0),
            nack_evicted_total: AtomicU64::new(0),
            reject_received_total: AtomicU64::new(0),
            reject_resolved_total: AtomicU64::new(0),
            reject_unresolved_total: AtomicU64::new(0),
            outbox_evicted_total: AtomicU64::new(0),
            nack_unsatisfiable_total: AtomicU64::new(0),
            resync_requested_total: AtomicU64::new(0),
            link_degraded_total: AtomicU64::new(0),
            resend_aborted_backpressure_total: AtomicU64::new(0),
            send_lock_timeout_total: AtomicU64::new(0),
            send_lock_wait_us: AtomicU64::new(0),
            send_lock_wait_count: AtomicU64::new(0),
            seq_rebase_total: AtomicU64::new(0),
            seq_rebase_unsent_frames_total: AtomicU64::new(0),
            seq_rebase_resent_same_link_frames_total: AtomicU64::new(0),
            seq_rebase_dropped_sent_frames_total: AtomicU64::new(0),
            seq_rebase_throttled_total: AtomicU64::new(0),
            nack_ignored_degraded_total: AtomicU64::new(0),
            writer_stale_epoch_dropped_total: AtomicU64::new(0),
            dispatch_rollback_total: AtomicU64::new(0),
        }
    }
}

// ============================================================
// RedundantChannel
// ============================================================
