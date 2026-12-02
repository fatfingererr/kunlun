use anyhow::{anyhow, Result};
use bytes::Bytes;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

use super::ack::{AckOutcome, AckSignal, DROP_REASON_OUTBOX_CLEARED};
use super::LinkTag;

/// A single outbox entry
///
/// `wire_sent` is the core state bit of "at-most-once processing": the writer
/// task sets it to true the moment it takes this frame out of the mpsc
/// (pessimistic marking, without waiting for `write_all`). The sequence-number
/// rebase partitions on it — entries that have been on the wire are in
/// principle dropped with a reject report sent back, while entries that never
/// went on the wire are renumbered and sent.
///
/// Why pessimistic: a successful `write_all` does not mean the peer received
/// it, and a failure may still have pushed partial bytes into the kernel
/// socket buffer, so an exact determination is impossible. Since we cannot
/// tell for sure, always lean toward "sent" — better to miss one order and
/// tell the client explicitly than to let the same order be processed twice by
/// the peer.
///
/// `sent_on` records the connection on which this payload was **first** written
/// onto the wire. Honoring only the first time is deliberate: the full replay
/// after a reconnect writes the same entry onto the new connection again, and
/// if the later connection were allowed to overwrite the record, an order that
/// "may already have been processed by the peer on the old connection" would
/// look like "only ever appeared on the new connection" and would then be
/// judged provably unprocessed by the rebase and renumbered for resend — which
/// is exactly a duplicate order. Honoring only the first time amounts to
/// requiring "the entire on-wire history stays within a single connection" for
/// the determination to hold.
///
/// `last_sent_on` is overwritten on every write and records the connection
/// that **most recently** wrote this entry. It only serves the attribution of
/// peer rejects: if the entry from the full replay after a connection switch
/// is rejected by the peer, the reject comes back on the new connection, and
/// comparing only against `sent_on` would make this legitimate reject look
/// unattributable. The two fields answer different questions and must not be
/// merged.
#[derive(Clone, Debug)]
pub(crate) struct OutboxEntry {
    pub seq: u64,
    pub payload: Bytes,
    pub enq_at: Instant,
    pub wire_sent: bool,
    pub sent_on: Option<LinkTag>,
    pub last_sent_on: Option<LinkTag>,
    /// Notification endpoint for a sender tracking the outcome; stays with the entry across renumbering.
    pub ack: Option<Arc<AckSignal>>,
}

impl OutboxEntry {
    /// Notify the observer of this entry's outcome, if any.
    pub(crate) fn settle(&self, outcome: AckOutcome) {
        if let Some(a) = &self.ack {
            a.fire(outcome);
        }
    }

    /// Whether this entry has ever been written out on the `link` connection
    /// under its current sequence number.
    ///
    /// The rebase clears both connection fields, so an entry that has been
    /// renumbered but not yet written out under its new sequence number never
    /// matches — a reject from the old numbering scheme cannot land on a
    /// renumbered order.
    fn written_on(&self, link: LinkTag) -> bool {
        self.wire_sent && (self.sent_on == Some(link) || self.last_sent_on == Some(link))
    }
}

/// An entry that has been moved out of the pending queue by a peer ACK and is
/// temporarily retained for reject attribution.
#[derive(Clone, Debug)]
struct AckedEntry {
    entry: OutboxEntry,
    acked_at: Instant,
}

/// Entry-count cap of the ACKed retention area.
///
/// Rejects and ACKs are sent independently by the peer with no ordering
/// guarantee; when a reject arrives later than the cumulative ACK that covers
/// it, the entry is no longer in the pending queue and can only be recovered
/// here. The cap only prevents the retention area from growing without bound
/// with traffic.
const ACKED_TAIL_MAX_ENTRIES: usize = 4096;

/// Retention period of the ACKed retention area. Under normal conditions a
/// reject lags its ACK by milliseconds, so the retention period only needs to
/// cover the gap between the peer sending the two plus scheduling delay on the
/// reading side.
const ACKED_TAIL_RETENTION: Duration = Duration::from_secs(30);

/// The result of looking up the original payload in the pending queue and the
/// ACKed retention area when the peer rejects a sequence number.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RejectLookup {
    /// Still in the pending queue; removed, so it will not be resent or
    /// replayed again.
    Pending(Bytes),
    /// Already moved out by an ACK and still in the retention area; taken out
    /// of the retention area, so a duplicate reject of the same sequence
    /// number will not hit again.
    Acked(Bytes),
    /// The sequence number exists, but was not written out under its current
    /// sequence number on the connection the reject arrived on; attribution is
    /// unclear, nothing is taken out.
    LinkMismatch,
    /// Found in neither place.
    NotFound,
}

/// The partition result of one sequence-number rebase.
pub(crate) struct RebasePartition {
    /// Entries that have been on the wire and were removed from the outbox; the
    /// business layer must send a reject report and restore the quota for each
    /// of them.
    pub dropped: Vec<OutboxEntry>,
    /// Entries renumbered in place; redelivered under their new sequence
    /// numbers.
    ///
    /// Contains two kinds: entries that never went on the wire (first
    /// delivery), and entries that were written on the same connection whose
    /// NACK proved the peer processed none of them (renumbered resend). The
    /// count of the latter is reported separately in `same_link_n`.
    pub renumbered: Vec<OutboxEntry>,
    /// The (old seq, new seq) mapping of the renumbering, for re-keying the
    /// in-flight request table.
    pub remap: Vec<(u64, u64)>,
    /// The epoch after the bump; every resent frame carries this value.
    pub epoch: u32,
    /// Within `renumbered`, the count of entries resent because they were
    /// provably unprocessed on the same connection.
    ///
    /// Counted separately from "never on the wire": the two mean completely
    /// different things in postmortem analysis — the former means we saved an
    /// order that would otherwise have been dropped, by proof; the latter is
    /// just a normal first delivery.
    pub same_link_n: usize,
}

/// In-memory outbox without fsync or WAL.
///
/// - `entries`: FIFO order with strictly increasing sequence numbers.
/// - `total_bytes`: Current total payload size, maintained alongside `entries`.
/// - `high_water_bytes`: Backpressure threshold.
/// - `capacity_notify`: Wakes blocked senders after eviction releases capacity.
/// - `acked_tail`: Recently cumulatively acknowledged entries retained for late
///   rejections to recover original payloads. Excluded from `total_bytes` and
///   backpressure, and pruned by both count and retention age.
///
/// # Why use a synchronous Mutex
///
/// Critical sections only update or query `VecDeque` and counters, without `.await`.
/// Backpressure waits on `capacity_notify` after releasing the lock. An async mutex
/// would add lock acquisition overhead and possible yields here.
///
/// A synchronous mutex also provides a compile-time guard: `MutexGuard` is not
/// `Send`, so holding it across `.await` makes the enclosing future fail to compile.
pub(crate) struct Outbox {
    inner: Mutex<OutboxInner>,
    high_water_bytes: usize,
    capacity_notify: Notify,
}

struct OutboxInner {
    entries: VecDeque<OutboxEntry>,
    total_bytes: usize,
    acked_tail: VecDeque<AckedEntry>,
}

impl OutboxInner {
    /// Binary-search an entry by sequence; return `Ok(index)` on a match or
    /// `Err(insertion_point)` if absent.
    ///
    /// # Why binary search is valid
    ///
    /// `entries` has strictly increasing sequence numbers. Four mutation paths
    /// preserve this invariant:
    ///
    /// - `push`/`push_now` append; `write_order_lock` assigns increasing sequences
    ///   (the fire-and-forget model does not enter the outbox).
    /// - `remove_seq` preserves the order of remaining entries.
    /// - `bump_epoch_and_partition` renumbers entries in order from `new_base`.
    /// - `evict_le`/`evict_older_than` remove only from the front.
    ///
    /// `evict_le` also relies on this ordering when it stops at the first sequence above the ACK.
    ///
    /// Linear scans are acceptable in a shallow outbox, but depth grows with
    /// arrival rate times retention during downstream outages. Since
    /// `mark_sent_if_epoch_current` runs for every frame, linear lookup would make
    /// draining a full batch quadratic.
    fn find(&self, seq: u64) -> std::result::Result<usize, usize> {
        debug_assert!(
            self.entries
                .iter()
                .zip(self.entries.iter().skip(1))
                .all(|(a, b)| a.seq < b.seq),
            "outbox entries must have strictly increasing sequences for binary search"
        );
        self.entries.binary_search_by_key(&seq, |e| e.seq)
    }

    /// Prune the ACK retention tail by removing oldest entries beyond the count cap,
    /// then entries beyond the retention age.
    fn trim_acked_tail(&mut self, now: Instant) {
        while self.acked_tail.len() > ACKED_TAIL_MAX_ENTRIES {
            self.acked_tail.pop_front();
        }
        while let Some(front) = self.acked_tail.front() {
            if now.duration_since(front.acked_at) >= ACKED_TAIL_RETENTION {
                self.acked_tail.pop_front();
            } else {
                break;
            }
        }
    }
}

impl Outbox {
    pub(crate) fn new(high_water_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(OutboxInner {
                entries: VecDeque::new(),
                total_bytes: 0,
                acked_tail: VecDeque::new(),
            }),
            high_water_bytes,
            capacity_notify: Notify::new(),
        }
    }

    /// Lock internal state.
    ///
    /// A poisoned lock means a critical section panicked, so `entries` and
    /// `total_bytes` may disagree. Propagate the failure rather than send corrupt state.
    fn guard(&self) -> std::sync::MutexGuard<'_, OutboxInner> {
        self.inner.lock().expect("Outbox.inner poisoned")
    }

    /// Push an entry, waiting for eviction to release capacity if above high water.
    pub(crate) async fn push(&self, seq: u64, payload: Bytes, ack: Option<Arc<AckSignal>>) -> Result<()> {
        let need = payload.len();
        if need > self.high_water_bytes {
            return Err(anyhow!(
                "single payload of {} bytes exceeds outbox high water {}",
                need,
                self.high_water_bytes
            ));
        }
        loop {
            {
                let mut g = self.guard();
                if g.total_bytes + need <= self.high_water_bytes {
                    g.entries.push_back(OutboxEntry {
                        seq,
                        payload: payload.clone(),
                        enq_at: Instant::now(),
                        wire_sent: false,
                        sent_on: None,
                        last_sent_on: None,
                        ack: ack.clone(),
                    });
                    g.total_bytes += need;
                    return Ok(());
                }
            }
            self.capacity_notify.notified().await;
        }
    }

    /// Wait until the outbox can hold `need` bytes, up to `deadline`.
    ///
    /// Return `Ok` on capacity or `Err` on timeout. This method neither pushes
    /// nor assigns a sequence, so abandonment cannot leave a wire sequence gap.
    /// It bounds upstream backpressure when downstream remains offline.
    pub(crate) async fn await_capacity(&self, need: usize, deadline: Duration) -> Result<()> {
        if need > self.high_water_bytes {
            return Err(anyhow!(
                "single payload of {} bytes exceeds outbox high water {}",
                need,
                self.high_water_bytes
            ));
        }
        let start = Instant::now();
        loop {
            {
                let g = self.guard();
                if g.total_bytes + need <= self.high_water_bytes {
                    return Ok(());
                }
            }
            let elapsed = start.elapsed();
            if elapsed >= deadline {
                return Err(anyhow!("outbox high water backpressure timed out at {:?}", deadline));
            }
            let _ = tokio::time::timeout(deadline - elapsed, self.capacity_notify.notified()).await;
        }
    }

    /// Push after [`Self::await_capacity`] confirms capacity, without rechecking high water.
    pub(crate) async fn push_now(&self, seq: u64, payload: Bytes, ack: Option<Arc<AckSignal>>) {
        let need = payload.len();
        let mut g = self.guard();
        g.entries.push_back(OutboxEntry {
            seq,
            payload,
            enq_at: Instant::now(),
            wire_sent: false,
            sent_on: None,
            last_sent_on: None,
            ack,
        });
        g.total_bytes += need;
    }

    /// Remove an entry by sequence and return whether one was removed.
    ///
    /// Used after delivery failure. Once the business layer receives `Err`, leaving
    /// this entry in the outbox would send it on reconnect despite telling the
    /// client it was rejected. Removing it guarantees the order will never reach the wire.
    pub(crate) async fn remove_seq(&self, seq: u64) -> bool {
        let mut g = self.guard();
        let Ok(pos) = g.find(seq) else {
            return false;
        };
        let e = g.entries.remove(pos).expect("binary search returned an existing index");
        g.total_bytes = g.total_bytes.saturating_sub(e.payload.len());
        self.capacity_notify.notify_waiters();
        true
    }

    /// Decide whether a writer should send a dequeued frame and conservatively mark it sent.
    ///
    /// `true` means the frame belongs to the current sequence epoch and should be
    /// written. `false` means it carries a stale pre-rebase sequence and must be
    /// dropped to avoid sending the same order under two sequence numbers.
    ///
    /// # Why epoch comparison and marking share one lock
    ///
    /// Rebasing increments the epoch and partitions by `wire_sent` under this lock.
    /// Atomic ordering leaves each frame in one of two states:
    ///
    /// - Writer locks first: mark sent, then rebase classifies it as dropped without resend.
    /// - Rebase locks first: increment epoch; writer sees a stale frame and drops it,
    ///   while the unsent entry is renumbered for delivery.
    ///
    /// Separating either step would create a duplicate-delivery window.
    ///
    /// Return `true` for frames absent from the outbox: fire-and-forget frames
    /// and frames already removed by ACK are valid to send.
    ///
    /// # `wire_sent` and `sent_on` must be updated under one lock
    ///
    /// Rebasing reads both fields. Separate updates could expose a frame marked
    /// sent without a connection identity, causing a provably unprocessed order
    /// to be discarded or an unknown frame to be treated as same-connection.
    ///
    /// Set `sent_on` only once, recording the first connection that wrote the
    /// frame. Overwriting it on replay would erase cross-connection history;
    /// see [`OutboxEntry`].
    pub(crate) async fn mark_sent_if_epoch_current(
        &self,
        seq: u64,
        frame_epoch: u32,
        epoch: &AtomicU32,
        link: LinkTag,
    ) -> bool {
        let mut g = self.guard();
        if epoch.load(Ordering::Acquire) != frame_epoch {
            return false;
        }
        if let Ok(pos) = g.find(seq) {
            let e = &mut g.entries[pos];
            e.wire_sent = true;
            e.sent_on.get_or_insert(link);
            e.last_sent_on = Some(link);
        }
        true
    }

    /// Rebase sequences under one lock: increment the epoch, partition by
    /// `wire_sent` and `sent_on`, then renumber retained entries from `new_base`.
    ///
    /// # Three-way partition
    ///
    /// - Never written (`wire_sent == false`): renumber for first delivery.
    /// - Written on `proven_unsent`: renumber and resend. The caller has confirmed
    ///   that a NACK proves the peer processed nothing on that connection. Resending
    ///   on the same TCP stream makes the peer reject the old out-of-sequence copy
    ///   before processing the new copy.
    /// - Other written entries: remove from the outbox and let the caller report
    ///   rejection. Peer receipt is unknown, so resending could duplicate an order.
    ///
    /// `proven_unsent = None` means no connection is proven safe. In that case,
    /// the second category must be empty: an entry with `sent_on = None` must not
    /// match merely because both values are absent, which would release unknown
    /// sent frames for retransmission.
    ///
    /// `resend_sent_frames = true` separately permits resending even frames of
    /// unknown provenance. Use only when downstream is strictly idempotent by order ID.
    ///
    /// Renumbering changes only the envelope sequence, never payload bytes. Clear
    /// `sent_on` because the new sequence has not been written on any connection;
    /// retaining the prior identity could incorrectly authorize a later resend.
    pub(crate) async fn bump_epoch_and_partition(
        &self,
        new_base: u64,
        epoch: &AtomicU32,
        resend_sent_frames: bool,
        proven_unsent: Option<LinkTag>,
    ) -> RebasePartition {
        let mut g = self.guard();
        // Increment before partitioning under the same lock so a writer cannot
        // send an old sequence after its entry was classified as unsent.
        let new_epoch = epoch.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        // Retained ACK entries carry old sequences that may collide with new ones.
        // Clear them so an old rejection cannot apply to a new order.
        g.acked_tail.clear();

        let mut dropped: Vec<OutboxEntry> = Vec::new();
        let mut same_link_n = 0usize;
        if !resend_sent_frames {
            let all: Vec<OutboxEntry> = g.entries.drain(..).collect();
            let mut kept: VecDeque<OutboxEntry> = VecDeque::with_capacity(all.len());
            let mut freed = 0usize;
            for e in all {
                if !e.wire_sent {
                    kept.push_back(e);
                    continue;
                }
                let proven = match (proven_unsent, e.sent_on) {
                    (Some(p), Some(s)) => p == s,
                    _ => false,
                };
                if proven {
                    same_link_n += 1;
                    kept.push_back(e);
                } else {
                    freed += e.payload.len();
                    dropped.push(e);
                }
            }
            g.entries = kept;
            g.total_bytes = g.total_bytes.saturating_sub(freed);
        }

        // Removing entries preserves the relative order of increasing sequences;
        // renumber in that order to preserve order-to-order sequencing.
        let mut remap: Vec<(u64, u64)> = Vec::with_capacity(g.entries.len());
        for (i, e) in g.entries.iter_mut().enumerate() {
            let old = e.seq;
            let new = new_base.saturating_add(i as u64);
            e.seq = new;
            e.wire_sent = false;
            e.sent_on = None;
            e.last_sent_on = None;
            remap.push((old, new));
        }
        let renumbered: Vec<OutboxEntry> = g.entries.iter().cloned().collect();
        if !dropped.is_empty() {
            self.capacity_notify.notify_waiters();
        }
        RebasePartition {
            dropped,
            renumbered,
            remap,
            epoch: new_epoch,
            same_link_n,
        }
    }

    /// Advance the cumulative ACK, remove entries with `seq <= ack_up_to`, and return the eviction count.
    ///
    /// Move evicted entries to the ACK retention tail. A cumulative ACK says the
    /// peer sequencer passed these numbers, not that every order was accepted;
    /// a rejection may arrive later and still needs the original payload.
    pub(crate) async fn evict_le(&self, ack_up_to: u64) -> usize {
        let mut g = self.guard();
        let now = Instant::now();
        let mut count = 0usize;
        while let Some(front) = g.entries.front() {
            if front.seq <= ack_up_to {
                let e = g.entries.pop_front().unwrap();
                g.total_bytes = g.total_bytes.saturating_sub(e.payload.len());
                e.settle(AckOutcome::Acked);
                g.acked_tail.push_back(AckedEntry {
                    entry: e,
                    acked_at: now,
                });
                count += 1;
            } else {
                break;
            }
        }
        if count > 0 {
            g.trim_acked_tail(now);
            self.capacity_notify.notify_waiters();
        }
        count
    }

    /// RESEND model: retrieve a payload by sequence if still in the outbox.
    #[cfg(test)]
    pub(crate) async fn lookup(&self, seq: u64) -> Option<Bytes> {
        let g = self.guard();
        g.find(seq).ok().map(|pos| g.entries[pos].payload.clone())
    }

    /// Recover the original payload for a rejected sequence and prevent any later send.
    ///
    /// Search the pending outbox, then the ACK retention tail. Match only an entry
    /// written under its current sequence on `from_link`, because a peer rejection
    /// refers to a frame received on that connection. If rebased but not resent,
    /// or sent only on another link, return [`RejectLookup::LinkMismatch`] without
    /// mutation. Applying a rejection to the wrong order would terminate a live
    /// order and release its reserved capacity.
    ///
    /// Remove a matched entry. Leaving it pending could replay a rejected order
    /// on failover; leaving it retained could process a duplicate rejection twice.
    pub(crate) async fn take_for_reject(&self, seq: u64, from_link: LinkTag) -> RejectLookup {
        let mut g = self.guard();
        if let Ok(pos) = g.find(seq) {
            if !g.entries[pos].written_on(from_link) {
                return RejectLookup::LinkMismatch;
            }
            let e = g.entries.remove(pos).expect("binary search returned an existing index");
            g.total_bytes = g.total_bytes.saturating_sub(e.payload.len());
            e.settle(AckOutcome::Rejected);
            self.capacity_notify.notify_waiters();
            return RejectLookup::Pending(e.payload);
        }
        g.trim_acked_tail(Instant::now());
        let Some(pos) = g.acked_tail.iter().position(|a| a.entry.seq == seq) else {
            return RejectLookup::NotFound;
        };
        if !g.acked_tail[pos].entry.written_on(from_link) {
            return RejectLookup::LinkMismatch;
        }
        let a = g.acked_tail.remove(pos).expect("position returned an existing index");
        RejectLookup::Acked(a.entry.payload)
    }

    /// RESEND model: evict and return entries older than the cutoff.
    ///
    /// Return full entries, not just a count. If an expired entry never reached
    /// the wire, the caller needs its payload to send a rejection to the client.
    pub(crate) async fn evict_older_than(&self, cutoff: Instant) -> Vec<OutboxEntry> {
        let mut g = self.guard();
        let mut evicted: Vec<OutboxEntry> = Vec::new();
        while let Some(front) = g.entries.front() {
            if front.enq_at <= cutoff {
                let e = g.entries.pop_front().unwrap();
                g.total_bytes = g.total_bytes.saturating_sub(e.payload.len());
                evicted.push(e);
            } else {
                break;
            }
        }
        if !evicted.is_empty() {
            self.capacity_notify.notify_waiters();
        }
        evicted
    }

    /// Clone all pending entries in sequence order.
    pub(crate) async fn iter_pending(&self) -> Vec<OutboxEntry> {
        let g = self.guard();
        g.entries.iter().cloned().collect()
    }

    /// Best-effort depth probe for debug logs. Use `try_lock` and return `None`
    /// if busy; never block or await on the hot path.
    pub(crate) fn depth_hint(&self) -> Option<usize> {
        self.inner.try_lock().ok().map(|g| g.entries.len())
    }

    /// Return `(depth, total_bytes, oldest_age_ms)`.
    pub(crate) async fn snapshot_depth_bytes_age(&self) -> (usize, usize, u64) {
        let g = self.guard();
        let age = g
            .entries
            .front()
            .map(|e| e.enq_at.elapsed().as_millis() as u64)
            .unwrap_or(0);
        (g.entries.len(), g.total_bytes, age)
    }

    /// Clear all entries for FireAndForget mode.
    pub(crate) async fn clear(&self) -> usize {
        let mut g = self.guard();
        let count = g.entries.len();
        for e in g.entries.iter() {
            e.settle(AckOutcome::Dropped(DROP_REASON_OUTBOX_CLEARED));
        }
        g.entries.clear();
        g.total_bytes = 0;
        g.acked_tail.clear();
        if count > 0 {
            self.capacity_notify.notify_waiters();
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(n: usize) -> Bytes {
        Bytes::from(vec![b'x'; n])
    }

    /// Test connection identity; a different `gen` means a different physical connection.
    fn link(gen: u32) -> LinkTag {
        LinkTag { slot_idx: 0, gen }
    }

    async fn seeded(seqs: &[u64]) -> Outbox {
        let ob = Outbox::new(1024 * 1024);
        for &s in seqs {
            ob.push(s, payload(8), None).await.expect("sufficient capacity");
        }
        ob
    }

    #[tokio::test]
    async fn find_hits_and_misses_on_contiguous_seqs() {
        let ob = seeded(&[1, 2, 3, 4, 5]).await;
        let g = ob.guard();
        assert_eq!(g.find(1), Ok(0));
        assert_eq!(g.find(5), Ok(4));
        assert_eq!(g.find(3), Ok(2));
        assert!(g.find(6).is_err(), "missing sequence should return Err");
        assert!(g.find(0).is_err());
    }

    #[tokio::test]
    async fn find_still_correct_after_middle_removal_leaves_gaps() {
        // Removing a middle entry creates a gap but preserves binary-search ordering.
        let ob = seeded(&[10, 20, 30, 40, 50]).await;
        assert!(ob.remove_seq(30).await);
        assert!(ob.remove_seq(20).await);
        let g = ob.guard();
        assert_eq!(g.entries.len(), 3);
        assert_eq!(g.find(10), Ok(0));
        assert_eq!(g.find(40), Ok(1));
        assert_eq!(g.find(50), Ok(2));
        assert!(g.find(20).is_err(), "removed sequence should not match");
        assert!(g.find(30).is_err());
    }

    #[tokio::test]
    async fn remove_seq_reports_false_for_absent_entry() {
        let ob = seeded(&[1, 2, 3]).await;
        assert!(!ob.remove_seq(99).await);
        assert_eq!(ob.guard().entries.len(), 3);
    }

    #[tokio::test]
    async fn mark_sent_targets_the_right_entry_across_gaps() {
        let ob = seeded(&[10, 20, 30, 40]).await;
        assert!(ob.remove_seq(20).await);
        let epoch = AtomicU32::new(7);
        assert!(ob.mark_sent_if_epoch_current(30, 7, &epoch, link(1)).await);
        let g = ob.guard();
        let flags: Vec<(u64, bool)> = g.entries.iter().map(|e| (e.seq, e.wire_sent)).collect();
        assert_eq!(flags, vec![(10, false), (30, true), (40, false)]);
    }

    #[tokio::test]
    async fn mark_sent_rejects_stale_epoch_without_touching_entries() {
        let ob = seeded(&[1, 2]).await;
        let epoch = AtomicU32::new(9);
        assert!(!ob.mark_sent_if_epoch_current(1, 8, &epoch, link(1)).await);
        assert!(ob.guard().entries.iter().all(|e| !e.wire_sent));
    }

    #[tokio::test]
    async fn mark_sent_accepts_seq_absent_from_outbox() {
        // Fire-and-forget and ACK-evicted frames must still be allowed through.
        let ob = seeded(&[1, 2]).await;
        let epoch = AtomicU32::new(0);
        assert!(ob.mark_sent_if_epoch_current(99, 0, &epoch, link(1)).await);
    }

    #[tokio::test]
    async fn renumbering_keeps_entries_searchable() {
        let ob = seeded(&[100, 101, 102]).await;
        let epoch = AtomicU32::new(0);
        ob.mark_sent_if_epoch_current(100, 0, &epoch, link(1)).await;
        let part = ob.bump_epoch_and_partition(1, &epoch, false, None).await;
        assert_eq!(
            part.dropped.len(),
            1,
            "the frame already written to the wire was removed"
        );
        assert_eq!(part.renumbered.len(), 2);
        let g = ob.guard();
        assert_eq!(g.find(1), Ok(0));
        assert_eq!(g.find(2), Ok(1));
        assert!(g.find(101).is_err(), "old sequence should no longer match");
    }

    #[tokio::test]
    async fn evict_le_drops_prefix_and_keeps_rest_searchable() {
        let ob = seeded(&[1, 2, 3, 4, 5]).await;
        assert_eq!(ob.evict_le(3).await, 3);
        let g = ob.guard();
        assert_eq!(g.entries.len(), 2);
        assert_eq!(g.find(4), Ok(0));
        assert_eq!(g.find(5), Ok(1));
        assert!(g.find(3).is_err());
    }

    #[tokio::test]
    async fn lookup_returns_payload_only_for_present_seq() {
        let ob = Outbox::new(1024);
        ob.push(1, Bytes::from_static(b"one"), None).await.unwrap();
        ob.push(2, Bytes::from_static(b"two"), None).await.unwrap();
        assert_eq!(ob.lookup(2).await.as_deref(), Some(&b"two"[..]));
        assert!(ob.lookup(3).await.is_none());
    }

    #[tokio::test]
    async fn total_bytes_tracks_removals() {
        let ob = Outbox::new(1024);
        ob.push(1, payload(10), None).await.unwrap();
        ob.push(2, payload(20), None).await.unwrap();
        assert_eq!(ob.guard().total_bytes, 30);
        ob.remove_seq(1).await;
        assert_eq!(ob.guard().total_bytes, 20);
    }
}
