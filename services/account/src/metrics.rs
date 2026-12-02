//! In-process counters and gauges exposed by the `/admin/query` summary (`counters`) and
//! integration tests.

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

/// Observability counters incremented with `Relaxed` ordering.
#[derive(Debug, Default)]
pub struct Metrics {
    /// New orders admitted by the order gate and written to the cache.
    pub orders_accepted: AtomicU64,
    /// New orders rejected by the gate, risk engine, forwarding path, or downstream service.
    pub orders_rejected: AtomicU64,
    /// Accepted cancel requests.
    pub cancels_accepted: AtomicU64,
    /// Accepted replace requests.
    pub replaces_accepted: AtomicU64,
    /// Rejected cancel or replace requests.
    pub lifecycle_rejected: AtomicU64,
    /// Completed queries.
    pub queries: AtomicU64,
    /// Applied execution reports.
    pub replies_applied: AtomicU64,
    /// Duplicate execution reports skipped.
    pub replies_duplicate: AtomicU64,
    /// Execution reports that could not be parsed.
    pub replies_invalid: AtomicU64,
    /// Reports not applied to order state because FIX 4.4 quantities are inconsistent (`38 = 14 + 151` for open orders; `151 = 0` for closed orders).
    pub replies_qty_inconsistent: AtomicU64,
    /// Reports without a matching order.
    pub replies_orphan: AtomicU64,
    /// Order requests forwarded to the order service.
    pub forwarded: AtomicU64,
    /// Forwarding failures caused by unavailable routes or channel rejection.
    pub forward_failed: AtomicU64,
    /// Envelope rejects returned by the order service.
    pub downstream_rejects: AtomicU64,
    /// Messages dropped by the channel.
    pub downstream_dropped: AtomicU64,
    /// Downlink messages dropped while dispatch was disconnected.
    pub downlink_dropped: AtomicU64,
    /// Downlink messages pushed.
    pub downlink_sent: AtomicU64,
    /// K4 messages skipped because the peer was not allowed.
    pub link_peer_denied: AtomicU64,
    /// K4 messages that could not be decoded.
    pub link_decode_failed: AtomicU64,
    /// New orders taken by the off-hours queue.
    pub queue_accepted: AtomicU64,
    /// Queued orders canceled before their release.
    pub queue_canceled: AtomicU64,
    /// Queued orders not released within their window, or expired by an operator.
    pub queue_expired: AtomicU64,
    /// Queued orders amended in place.
    pub queue_amended: AtomicU64,
    /// Queued orders forwarded to the order service at their release.
    pub queue_released: AtomicU64,
    /// Queued orders rejected at their release (gate, risk, or forwarding).
    pub queue_release_rejected: AtomicU64,
    /// Releases that started late within their window.
    pub queue_release_late: AtomicU64,
    /// Milliseconds releases waited for a halt, the order link, or the risk engine.
    pub queue_release_blocked_ms: AtomicU64,
    /// Releases whose last order left at or after the window's open, or that could not drain
    /// within the release lead at the configured rate.
    pub queue_release_overrun: AtomicU64,
    /// New orders refused because the queue reached a limit.
    pub queue_full_rejected: AtomicU64,
    /// New orders refused because their type is not queued (IOC, FOK, market orders) or their
    /// release lies beyond the horizon.
    pub queue_type_rejected: AtomicU64,
    /// Queued orders whose ClOrdID was reassigned at release.
    pub queue_clordid_reassigned: AtomicU64,
    /// Version of kunlun-quote's trading calendar the off-hours queue uses; 0 while it uses the
    /// holiday file alone (a gauge).
    pub calendar_version: AtomicU64,
    /// 1 while kunlun-quote answers K30 with the subscription accepted, 0 otherwise (a gauge).
    pub calendar_link_up: AtomicU64,
    /// Baseline requests to kunlun-system (`risk_baseline`).
    pub risk_baseline_requests: AtomicU64,
    /// Baseline requests to be asked again: `not_ready`, `unavailable`, refused, or failed.
    pub risk_baseline_retries: AtomicU64,
    /// Baselines received and handed to the shards.
    pub risk_baseline_received: AtomicU64,
    /// Orders, replace requests, and queue pre-checks a shadow-mode market let pass although
    /// its checks refused them.
    pub risk_shadow_would_reject: AtomicU64,
    /// Risk engine errors: failed writes or flushes of its log, failed reports, failed opens.
    pub risk_engine_errors: AtomicU64,
    /// Differences between the risk engines and the order cache found at start.
    pub risk_reconcile_mismatches: AtomicU64,
}

impl Metrics {
    /// Increment a counter.
    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Add `n` to a counter.
    pub fn add(counter: &AtomicU64, n: u64) {
        counter.fetch_add(n, Ordering::Relaxed);
    }

    /// Set a gauge.
    pub fn set(gauge: &AtomicU64, value: u64) {
        gauge.store(value, Ordering::Relaxed);
    }

    /// Read a counter.
    pub fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }

    /// Return the counters as JSON.
    pub fn to_json(&self) -> Value {
        let g = Self::get;
        json!({
            "orders_accepted": g(&self.orders_accepted),
            "orders_rejected": g(&self.orders_rejected),
            "cancels_accepted": g(&self.cancels_accepted),
            "replaces_accepted": g(&self.replaces_accepted),
            "lifecycle_rejected": g(&self.lifecycle_rejected),
            "queries": g(&self.queries),
            "replies_applied": g(&self.replies_applied),
            "replies_duplicate": g(&self.replies_duplicate),
            "replies_invalid": g(&self.replies_invalid),
            "replies_qty_inconsistent": g(&self.replies_qty_inconsistent),
            "replies_orphan": g(&self.replies_orphan),
            "forwarded": g(&self.forwarded),
            "forward_failed": g(&self.forward_failed),
            "downstream_rejects": g(&self.downstream_rejects),
            "downstream_dropped": g(&self.downstream_dropped),
            "downlink_dropped": g(&self.downlink_dropped),
            "downlink_sent": g(&self.downlink_sent),
            "link_peer_denied": g(&self.link_peer_denied),
            "link_decode_failed": g(&self.link_decode_failed),
            "queue_accepted": g(&self.queue_accepted),
            "queue_canceled": g(&self.queue_canceled),
            "queue_expired": g(&self.queue_expired),
            "queue_amended": g(&self.queue_amended),
            "queue_released": g(&self.queue_released),
            "queue_release_rejected": g(&self.queue_release_rejected),
            "queue_release_late": g(&self.queue_release_late),
            "queue_release_blocked_ms": g(&self.queue_release_blocked_ms),
            "queue_release_overrun": g(&self.queue_release_overrun),
            "queue_full_rejected": g(&self.queue_full_rejected),
            "queue_type_rejected": g(&self.queue_type_rejected),
            "queue_clordid_reassigned": g(&self.queue_clordid_reassigned),
            "calendar_version": g(&self.calendar_version),
            "calendar_link_up": g(&self.calendar_link_up),
            "risk_baseline_requests": g(&self.risk_baseline_requests),
            "risk_baseline_retries": g(&self.risk_baseline_retries),
            "risk_baseline_received": g(&self.risk_baseline_received),
            "risk_shadow_would_reject": g(&self.risk_shadow_would_reject),
            "risk_engine_errors": g(&self.risk_engine_errors),
            "risk_reconcile_mismatches": g(&self.risk_reconcile_mismatches),
        })
    }
}
