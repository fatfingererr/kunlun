//! Server-side helper components for `RedundantChannel`.
//!
//! The client-side framework (`redundant_channel`) handles outbox / failover /
//! ack / nack / reject; the server side must:
//! - decode wire frames (mux or TCP envelope)
//! - map `channel_id` to the corresponding `ChannelSequencer`
//! - apply `classify` to each `RequestFrame` to decide Process / Dedup / Gap
//! - Cumulative model: reply ERR on gap; after advancing, send CumulativeAck on
//!   the batch interval
//! - RESEND model: proactively send Nack { [expected..frame.seq) } on gap, and
//!   send Reject on business errors
//!
//! This module provides shared utilities so the TCP and UDS server
//! implementations do not have to repeat this boilerplate.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use dashmap::DashMap;

use crate::redundant_channel::{ChannelSequencer, SequencerDecision};
use crate::uds_mux_protocol::ChannelId;

// ============================================================
// Per-channel sequencer registry
// ============================================================

/// The server maintains a sequencer for every handshaken channel.
///
/// key = `ChannelId`, value = sequencer. Under the RESEND model, the expected
/// seq can be restored from the business cache at server startup.
pub struct SequencerRegistry {
    inner: DashMap<ChannelId, Arc<ChannelSequencer>>,
}

impl Default for SequencerRegistry {
    fn default() -> Self {
        Self { inner: DashMap::new() }
    }
}

impl SequencerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Get or create the sequencer for the given channel; a sequencer created on
    /// first sight starts with "no frame seen yet", so the first frame from the
    /// peer establishes the baseline regardless of its sequence number
    /// (first-seen establishes the baseline).
    pub fn get_or_create(&self, channel_id: ChannelId) -> Arc<ChannelSequencer> {
        if let Some(v) = self.inner.get(&channel_id) {
            return v.clone();
        }
        let seq = Arc::new(ChannelSequencer::new(channel_id));
        self.inner.entry(channel_id).or_insert(seq).clone()
    }

    /// Get an existing sequencer; returns None if absent
    pub fn get(&self, channel_id: ChannelId) -> Option<Arc<ChannelSequencer>> {
        self.inner.get(&channel_id).map(|r| r.clone())
    }

    /// Restore mode: directly set a channel's `last_seen_seq` (used when the
    /// server pulls it back from the business cache at startup)
    pub fn restore(&self, channel_id: ChannelId, last_seen_seq: u64) {
        let entry = self.get_or_create(channel_id);
        entry.last_seen_seq.store(last_seen_seq, Ordering::Release);
    }

    /// Remove the given channel (e.g. on receiving a Handshake reset)
    pub fn forget(&self, channel_id: ChannelId) {
        self.inner.remove(&channel_id);
    }

    /// Snapshot all known channels as (channel_id, last_seen_seq)
    pub fn snapshot(&self) -> HashMap<ChannelId, u64> {
        self.inner
            .iter()
            .map(|kv| (*kv.key(), kv.value().last_seen_or_zero()))
            .collect()
    }
}

// ============================================================
// Per-channel commit progress (shared across connections)
// ============================================================

/// Sequence and commit progress for one channel, shared by all connections from the same client.
///
/// Reported acknowledgments (`HandshakeAck.server_last_acked` and
/// `CumulativeAck.ack_up_to`) always use [`InFlightTracker::safe_ack_up_to`]: the
/// highest contiguous committed sequence, rather than the sequencer's received progress.
/// The tracker is scoped to the channel, so:
///
/// - A new connection's HandshakeAck (late standby or reconnect) does not acknowledge
///   frames still being processed by the business layer. The client retains and resends
///   them after reconnecting; the sequencer deduplicates any repeats.
/// - A commit on a new connection cannot pass a lower sequence still being processed
///   on an older connection.
pub struct ChannelProgress {
    /// channel id
    pub channel_id: ChannelId,
    /// Receive progress, classified as Process, Dedup, or Gap.
    pub sequencer: Arc<ChannelSequencer>,
    /// Commit progress and in-flight barrier.
    pub tracker: Arc<InFlightTracker>,
}

/// Server-wide [`ChannelProgress`] registry keyed by `channel_id`.
pub struct ProgressRegistry {
    inner: DashMap<ChannelId, Arc<ChannelProgress>>,
    batch_size: u64,
}

impl ProgressRegistry {
    /// Constructs a registry; `batch_size` is the cumulative acknowledgment batch size.
    pub fn new(batch_size: u64) -> Self {
        Self {
            inner: DashMap::new(),
            batch_size: batch_size.max(1),
        }
    }

    /// Gets or creates progress for a channel; a new sequencer uses the first frame as its baseline.
    pub fn get_or_create(&self, channel_id: ChannelId) -> Arc<ChannelProgress> {
        if let Some(v) = self.inner.get(&channel_id) {
            return v.clone();
        }
        let p = Arc::new(ChannelProgress {
            channel_id,
            sequencer: Arc::new(ChannelSequencer::new(channel_id)),
            tracker: Arc::new(InFlightTracker::new(self.batch_size)),
        });
        self.inner.entry(channel_id).or_insert(p).clone()
    }

    /// Gets existing progress.
    pub fn get(&self, channel_id: ChannelId) -> Option<Arc<ChannelProgress>> {
        self.inner.get(&channel_id).map(|r| r.clone())
    }

    /// Number of known channels.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether the registry contains no channels.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

// ============================================================
// InFlightTracker — Cumulative ack batching + in-flight barrier
// ============================================================

/// Tracks the set of seqs on the server side that have "entered the business
/// pipeline but not yet committed", and computes the "safely broadcastable"
/// cumulative ack ceiling under that premise.
///
/// # Design rationale
///
/// Cumulative ack contract: `ack=K` means "all seq <= K have been durably
/// persisted", and the client immediately runs `outbox.evict_le(K)` on receipt.
/// If server workers run per-account / per-shard in parallel (a high seq may
/// commit before a low seq), advancing the ack purely via
/// `fetch_max(committed_seq)` would push the ack past low seqs that have not
/// committed yet, violating the contract; once the client evicts and then
/// crashes and restarts, the corresponding seqs are lost permanently.
///
/// This tracker adds an in-flight barrier:
/// - `enter(seq)` is called after the reader classifies a frame as Process and
///   before the payload is sent up the worker mpsc, adding the seq to the
///   inflight set.
/// - `exit(seq)` is called after the worker finishes processing, removing the
///   seq from the inflight set and recomputing
///   `safe_ack_up_to = if empty { high_water } else { min(inflight) - 1 }`.
/// - The cumulative ack broadcast externally always uses `safe_ack_up_to`,
///   guaranteeing "ack=K -> every seq <= K has left in-flight = has committed
///   (or never entered, e.g. Dedup/Gap)".
///
/// # Invariant
///
/// `safe_ack_up_to <= min(inflight) - 1`; if inflight is empty then
/// `safe_ack_up_to == high_water`, and `safe_ack_up_to` is strictly
/// monotonically non-decreasing.
///
/// # Locking strategy
///
/// `inflight` (BTreeSet) uses `std::sync::Mutex`; enter/exit are both fast
/// (O(log N), N = in-flight count, typically <= inbound_cap ~ 8K, nanosecond
/// scale), so no async Mutex is needed.
/// `safe_ack` / `high_water` / `pending_count` are atomics, giving batcher
/// pollers lock-free reads.
pub struct InFlightTracker {
    inflight: Mutex<BTreeSet<u64>>,
    /// The externally broadcastable ack ceiling; enter leaves it alone, exit
    /// updates it based on the inflight state
    safe_ack: AtomicU64,
    /// The largest seq entered so far; when inflight fully exits, safe_ack
    /// degenerates to this value
    high_water: AtomicU64,
    /// When batch_size is reached, exit returns (true, safe_ack) to tell the
    /// caller to emit an ack
    pending_count: AtomicU64,
    batch_size: u64,
}

impl InFlightTracker {
    pub fn new(batch_size: u64) -> Self {
        Self {
            inflight: Mutex::new(BTreeSet::new()),
            safe_ack: AtomicU64::new(0),
            high_water: AtomicU64::new(0),
            pending_count: AtomicU64::new(0),
            batch_size: batch_size.max(1),
        }
    }

    /// Mark a seq as entering the in-flight barrier; called immediately after
    /// the reader classifies it as Process, before payload_tx.send.
    pub fn enter(&self, seq: u64) {
        let mut g = self.inflight.lock().expect("InFlightTracker.inflight poisoned");
        g.insert(seq);
        // high_water takes the max; independent of lock-internal ordering, fetch_max suffices
        loop {
            let cur = self.high_water.load(Ordering::Acquire);
            if seq <= cur {
                break;
            }
            match self
                .high_water
                .compare_exchange_weak(cur, seq, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(_) => continue,
            }
        }
    }

    /// Mark a seq as committed; returns `(should_emit, safe_ack_up_to)`.
    ///
    /// `should_emit=true` means the caller should immediately send a
    /// `CumulativeAck { ack_up_to: safe_ack_up_to }`; otherwise the caller may
    /// defer to the next round (flush or the next exit).
    ///
    /// `safe_ack_up_to` is always <= `min(in-flight)` - 1; if everything has
    /// exited it equals `high_water`, so the client's
    /// `outbox.evict_le(safe_ack_up_to)` never wrongly discards a seq that has
    /// not truly committed.
    pub fn exit(&self, seq: u64) -> (bool, u64) {
        let new_safe = {
            let mut g = self.inflight.lock().expect("InFlightTracker.inflight poisoned");
            g.remove(&seq);
            match g.iter().next() {
                Some(&min) => min.saturating_sub(1),
                None => self.high_water.load(Ordering::Acquire),
            }
        };
        // safe_ack is monotonically non-decreasing: enforced via fetch_max
        // (in theory it never regresses, but with many exits and enters heavily
        // interleaved, the invariant must still be enforced by atomics)
        let prev = self.safe_ack.load(Ordering::Acquire);
        if new_safe > prev {
            // Use a CAS loop so a store does not overwrite a larger value computed by a concurrent exit
            loop {
                let cur = self.safe_ack.load(Ordering::Acquire);
                if new_safe <= cur {
                    break;
                }
                match self
                    .safe_ack
                    .compare_exchange_weak(cur, new_safe, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => break,
                    Err(_) => continue,
                }
            }
        }
        let n = self.pending_count.fetch_add(1, Ordering::AcqRel) + 1;
        let safe_now = self.safe_ack.load(Ordering::Acquire);
        if n >= self.batch_size {
            self.pending_count.store(0, Ordering::Release);
            (true, safe_now)
        } else {
            (false, safe_now)
        }
    }

    /// Actively flush on timer / connection close; returns `(has_pending, safe_ack_up_to)`.
    pub fn flush(&self) -> (bool, u64) {
        let n = self.pending_count.swap(0, Ordering::AcqRel);
        let safe = self.safe_ack.load(Ordering::Acquire);
        (n > 0, safe)
    }

    /// Get the current in-flight count (for metrics / tests)
    pub fn inflight_count(&self) -> usize {
        self.inflight.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Get the current pending (un-emitted exits) count
    pub fn pending_count(&self) -> u64 {
        self.pending_count.load(Ordering::Acquire)
    }

    /// Get the current externally broadcastable cumulative ack ceiling (for
    /// metrics / tests)
    pub fn safe_ack_up_to(&self) -> u64 {
        self.safe_ack.load(Ordering::Acquire)
    }

    /// Get the largest seq entered so far (for metrics / tests)
    pub fn high_water(&self) -> u64 {
        self.high_water.load(Ordering::Acquire)
    }
}

// ============================================================
// Gap collector — decides which Nacks to send under the RESEND model
// ============================================================

/// When a frame with `seq > expected` arrives, add all of [expected..seq) to
/// the pending NACK set. This helper holds no business responsibility for the
/// input frame; it purely computes missing seqs.
pub fn missing_seqs_for_gap(expected: u64, frame_seq: u64) -> Vec<u64> {
    if frame_seq <= expected {
        return Vec::new();
    }
    (expected..frame_seq).collect()
}

/// Convert a sequencer decision into a server-side action: for the RESEND model
/// return the Nack list; for the Cumulative model the corresponding response is
/// that the sequencer should send ERR and close the connection.
pub fn nack_payload_from_decision(decision: SequencerDecision, frame_seq: u64) -> Vec<u64> {
    match decision {
        SequencerDecision::Gap { expected } => missing_seqs_for_gap(expected, frame_seq),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uds_mux_protocol::ChannelId;

    #[test]
    fn test_registry_get_or_create_returns_same_arc() {
        let r = SequencerRegistry::new();
        let cid = ChannelId::new_v4();
        let a = r.get_or_create(cid);
        let b = r.get_or_create(cid);
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn test_registry_restore() {
        let r = SequencerRegistry::new();
        let cid = ChannelId::new_v4();
        r.restore(cid, 100);
        let s = r.get(cid).unwrap();
        assert_eq!(s.last_seen_seq.load(Ordering::Acquire), 100);
    }

    #[test]
    fn test_registry_forget() {
        let r = SequencerRegistry::new();
        let cid = ChannelId::new_v4();
        r.get_or_create(cid);
        r.forget(cid);
        assert!(r.get(cid).is_none());
    }

    #[test]
    fn progress_registry_shares_tracker_per_channel() {
        let r = ProgressRegistry::new(4);
        let cid = ChannelId::new_v4();
        let a = r.get_or_create(cid);
        let b = r.get_or_create(cid);
        assert!(Arc::ptr_eq(&a.tracker, &b.tracker));
        assert!(Arc::ptr_eq(&a.sequencer, &b.sequencer));
        let other = r.get_or_create(ChannelId::new_v4());
        assert!(!Arc::ptr_eq(&a.tracker, &other.tracker));
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn shared_tracker_holds_ack_below_frame_from_previous_connection() {
        // The old connection receives 1 and 2 (2 committed, 1 still in progress),
        // while the new connection receives and commits 3. The shared tracker's safe
        // acknowledgment remains at 0; it cannot pass uncommitted sequence 1.
        let r = ProgressRegistry::new(1);
        let cid = ChannelId::new_v4();
        let old_conn = r.get_or_create(cid);
        assert_eq!(old_conn.sequencer.classify(1), SequencerDecision::Process);
        old_conn.tracker.enter(1);
        assert_eq!(old_conn.sequencer.classify(2), SequencerDecision::Process);
        old_conn.tracker.enter(2);
        old_conn.tracker.exit(2);
        let new_conn = r.get_or_create(cid);
        assert_eq!(
            new_conn.sequencer.classify(1),
            SequencerDecision::Dedup,
            "sequencer deduplicates resent sequence 1"
        );
        assert_eq!(new_conn.sequencer.classify(3), SequencerDecision::Process);
        new_conn.tracker.enter(3);
        new_conn.tracker.exit(3);
        assert_eq!(new_conn.tracker.safe_ack_up_to(), 0);
        old_conn.tracker.exit(1);
        assert_eq!(new_conn.tracker.safe_ack_up_to(), 3);
    }

    #[test]
    fn test_missing_seqs_for_gap_basic() {
        assert_eq!(missing_seqs_for_gap(5, 8), vec![5, 6, 7]);
    }

    #[test]
    fn test_missing_seqs_for_gap_no_gap() {
        assert!(missing_seqs_for_gap(5, 5).is_empty());
        assert!(missing_seqs_for_gap(5, 4).is_empty());
    }

    // ============================================================
    // InFlightTracker
    // ============================================================

    #[test]
    fn inflight_sequential_enter_exit_advances_ack() {
        let t = InFlightTracker::new(1);
        for s in 1..=5u64 {
            t.enter(s);
            let (emit, safe) = t.exit(s);
            assert!(emit, "batch_size=1 -> every exit emits");
            assert_eq!(safe, s, "in FIFO mode safe_ack follows seq progress");
        }
        assert_eq!(t.inflight_count(), 0);
        assert_eq!(t.high_water(), 5);
    }

    #[test]
    fn inflight_out_of_order_exit_holds_ack_at_min_inflight_minus_one() {
        let t = InFlightTracker::new(1);
        // Simulate three lanes each entering seq=1/2/3; lanes 2 and 3 finish first
        t.enter(1);
        t.enter(2);
        t.enter(3);
        let (_, safe_after_2) = t.exit(2);
        assert_eq!(
            safe_after_2, 0,
            "seq=1 still inflight, safe_ack should be stuck at min(inflight)-1 = 0"
        );
        let (_, safe_after_3) = t.exit(3);
        assert_eq!(safe_after_3, 0, "seq=1 still inflight, safe_ack still stuck at 0");
        let (_, safe_after_1) = t.exit(1);
        assert_eq!(
            safe_after_1, 3,
            "inflight cleared, safe_ack degenerates to high_water=3"
        );
    }

    #[test]
    fn inflight_batch_threshold_triggers_emit() {
        let t = InFlightTracker::new(3);
        t.enter(1);
        t.enter(2);
        t.enter(3);
        let (emit1, _) = t.exit(1);
        let (emit2, _) = t.exit(2);
        let (emit3, safe3) = t.exit(3);
        assert!(!emit1);
        assert!(!emit2);
        assert!(emit3, "the 3rd exit hits batch_size");
        assert_eq!(safe3, 3);
        assert_eq!(t.pending_count(), 0, "pending_count resets to zero after emit");
    }

    #[test]
    fn inflight_flush_returns_current_safe_ack() {
        let t = InFlightTracker::new(100);
        t.enter(10);
        t.enter(11);
        t.exit(11); // out-of-order, safe still stuck at 9
        let (has_pending, safe) = t.flush();
        assert!(has_pending);
        assert_eq!(safe, 9);
        // no new exit, another flush should be (false, 9)
        let (has_pending2, safe2) = t.flush();
        assert!(!has_pending2);
        assert_eq!(safe2, 9);
    }

    #[test]
    fn inflight_high_water_monotonic_under_enter() {
        let t = InFlightTracker::new(1);
        t.enter(5);
        t.enter(3); // a smaller seq must not lower high_water
        assert_eq!(t.high_water(), 5);
        t.enter(10);
        assert_eq!(t.high_water(), 10);
    }

    #[test]
    fn inflight_safe_ack_never_exceeds_min_inflight() {
        let t = InFlightTracker::new(1);
        t.enter(1);
        t.enter(2);
        t.enter(3);
        // exit order 3 -> 2 -> 1
        let (_, s3) = t.exit(3);
        let (_, s2) = t.exit(2);
        let (_, s1) = t.exit(1);
        assert_eq!(s3, 0);
        assert_eq!(s2, 0);
        assert_eq!(s1, 3);
        // invariant: at any moment safe_ack <= min(inflight)-1 (or == high_water if empty)
    }

    #[tokio::test]
    async fn inflight_concurrent_enter_exit_preserves_invariant() {
        let t = Arc::new(InFlightTracker::new(1));
        let n = 1000u64;
        let mut handles = Vec::new();
        for s in 1..=n {
            let t_cloned = Arc::clone(&t);
            handles.push(tokio::spawn(async move {
                t_cloned.enter(s);
                // simulate random processing delay — yield to create interleaving
                tokio::task::yield_now().await;
                t_cloned.exit(s);
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        // all processed -> inflight empty, safe_ack should == high_water == n
        assert_eq!(t.inflight_count(), 0);
        assert_eq!(t.high_water(), n);
        assert_eq!(t.safe_ack_up_to(), n);
    }

    #[tokio::test]
    async fn inflight_interleaved_enter_exit_never_crosses_inflight() {
        // Stress test: multiple rounds of "enter a batch -> exit out of order"
        // interleaved, checking safe_ack <= min(inflight)-1 after each exit
        let t = Arc::new(InFlightTracker::new(1));
        // Phase 1: enter 1..=10
        for s in 1..=10u64 {
            t.enter(s);
        }
        // Phase 2: exit the even seqs out of order; after they exit, inflight = {1,3,5,7,9}, min=1
        for s in [2u64, 4, 6, 8, 10] {
            t.exit(s);
            assert_eq!(
                t.safe_ack_up_to(),
                0,
                "1 still inflight after evens exit, safe_ack should == 0"
            );
        }
        // Phase 3: exit 1, inflight={3,5,7,9}, safe_ack should == 2
        t.exit(1);
        assert_eq!(t.safe_ack_up_to(), 2);
        // Phase 4: enter 11 (high_water=11), inflight={3,5,7,9,11}, safe_ack still stuck at 2
        t.enter(11);
        assert_eq!(t.safe_ack_up_to(), 2);
        // Phase 5: exit 3,5,7,9 leaving inflight={11}, safe_ack should == 10
        for s in [3u64, 5, 7, 9] {
            t.exit(s);
        }
        assert_eq!(t.safe_ack_up_to(), 10);
        // Phase 6: exit 11, inflight empty -> safe_ack == high_water == 11
        t.exit(11);
        assert_eq!(t.safe_ack_up_to(), 11);
    }
}
