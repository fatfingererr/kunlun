use crate::uds_mux_protocol::ChannelId;
use std::sync::atomic::{AtomicU64, Ordering};

// ============================================================
// Sequencer (server side)
// ============================================================

/// Sentinel value for "no frame has been seen yet".
///
/// A sentinel is used instead of a separate `AtomicBool`: two atomic fields leave a
/// window between them, and with two concurrent readers one might see "seen" while
/// the other still sees the old baseline value. Collapsing to a single atomic lets
/// "first-seen sets the baseline" and "monotonic advance" share one CAS loop,
/// leaving no race.
///
/// `u64::MAX` itself can never be a valid sequence number (sequences start at 1 and
/// increase monotonically), so there is no ambiguity in using it as the sentinel.
const UNSEEN: u64 = u64::MAX;

/// Sequencer maintained per channel on the server side.
///
/// `last_seen_seq`: the largest seq classified as Process; in-memory, not
/// persisted; a value of [`UNSEEN`] means this channel has not received any frame
/// yet.
///
/// # First Seen Sets the Baseline
///
/// After a local restart the sequence baseline resets to zero while the peer is
/// still high. If we assumed at boot that "the next frame must be 1", the first
/// frame from the peer would inevitably be classified as a Gap, and so would every
/// subsequent frame — the peer cannot supply the number we demand, both sides
/// deadlock, and all orders are silently dropped.
///
/// Therefore **the first received frame directly becomes the baseline**: no matter
/// how large its sequence number is, it is classified as Process, and only then do
/// we start requiring consecutive numbering. The trade-off is explicit — we give up
/// gap detection "at the exact moment of restart" in exchange for "being able to
/// keep accepting orders after a restart". This is the same requirement we impose
/// on downstream endpoints in our external documentation; we cannot demand it of
/// others without doing it ourselves.
///
/// # Advance Timing
///
/// `last_seen_seq` is **atomically advanced** the moment `classify` decides
/// Process, without waiting for the business worker's `commit`. When the reader
/// consumes N, N+1, N+2 in sequence it maintains monotonic advancement on its own,
/// and will not misclassify N+1 as a Gap inside the window where "the worker has
/// not yet committed N", which would otherwise trigger a NACK resend from the
/// peer. `commit()` is still called by the worker and is an idempotent no-op for
/// duplicate seqs; the core role of commit is to advance the `InFlightTracker`'s
/// `safe_ack_up_to` — i.e. the cumulative ack the server broadcasts to the client
/// always means "processed by the business layer", decoupled from reader receive
/// progress.
pub struct ChannelSequencer {
    pub channel_id: ChannelId,
    pub last_seen_seq: AtomicU64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SequencerDecision {
    /// The expected next frame; the business layer should process it
    Process,
    /// Already processed (resent due to NACK or failover replay); skip business
    /// processing
    Dedup,
    /// A seq gap was detected; the Cumulative model replies ERR, the RESEND model
    /// replies Nack [expected..seq)
    Gap { expected: u64 },
}

impl ChannelSequencer {
    pub fn new(channel_id: ChannelId) -> Self {
        Self {
            channel_id,
            last_seen_seq: AtomicU64::new(UNSEEN),
        }
    }

    /// The current sequence baseline; `None` means no frame has been received yet.
    pub fn last_seen(&self) -> Option<u64> {
        match self.last_seen_seq.load(Ordering::Acquire) {
            UNSEEN => None,
            v => Some(v),
        }
    }

    /// The current sequence baseline, returning 0 when no frame has been received
    /// yet.
    ///
    /// Used by handshake responses and status snapshots: in both places 0 already
    /// means "no progress", whereas leaking the sentinel value outward would be
    /// read by the peer as an astronomical ack that wipes out its entire pending
    /// queue.
    pub fn last_seen_or_zero(&self) -> u64 {
        self.last_seen().unwrap_or(0)
    }

    /// Classifies the handling action for a given frame.
    ///
    /// The first-seen branch (baseline is the sentinel value) directly takes
    /// `frame_seq` as the baseline and returns `Process`.
    ///
    /// The `Process` branch **atomically advances `last_seen_seq` to `frame_seq`**
    /// (CAS loop): a failure means another reader / commit just touched the
    /// sequencer, so `cur` is re-read and the judgment is retried. Advancement and
    /// classification complete in the same step, so subsequent frames can be judged
    /// against the new `last_seen_seq` immediately, without waiting for the
    /// business worker to call `commit` — eliminating spurious Gaps caused by the
    /// reader / worker speed difference.
    ///
    /// The `Dedup` / `Gap` branches only read `last_seen_seq` and do not touch
    /// state.
    pub fn classify(&self, frame_seq: u64) -> SequencerDecision {
        loop {
            let cur = self.last_seen_seq.load(Ordering::Acquire);
            if cur == UNSEEN {
                match self
                    .last_seen_seq
                    .compare_exchange(UNSEEN, frame_seq, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => {
                        return SequencerDecision::Process;
                    }
                    Err(_) => {
                        continue;
                    }
                }
            }
            if frame_seq <= cur {
                return SequencerDecision::Dedup;
            }
            let expected = cur.saturating_add(1);
            if frame_seq == expected {
                match self
                    .last_seen_seq
                    .compare_exchange(cur, frame_seq, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => {
                        return SequencerDecision::Process;
                    }
                    Err(_) => {
                        continue;
                    }
                }
            }
            return SequencerDecision::Gap { expected };
        }
    }

    /// Called by the business worker after it finishes processing the given seq.
    ///
    /// `last_seen_seq` was already atomically advanced when `classify` took the
    /// Process path, so this is an idempotent no-op for duplicate seqs; it is kept
    /// for scenarios that set state directly such as `restore` -> `commit`, and as
    /// a take-the-max safeguard against concurrent calls from multiple workers.
    ///
    /// When no frame has been received yet, this is equivalent to first-seen
    /// baseline setting — the sentinel value is `u64::MAX`, which a plain
    /// `fetch_max` would leave untouched, so it must be special-cased.
    ///
    /// The real downstream semantics of commit belong to the caller:
    /// `AckCommitter::commit` uses this seq to exit the `InFlightTracker` barrier
    /// and advance `safe_ack_up_to`, forming the cumulative ack progress line the
    /// peer sees (= the server business layer's actual processing progress).
    pub fn commit(&self, frame_seq: u64) {
        loop {
            let cur = self.last_seen_seq.load(Ordering::Acquire);
            if cur != UNSEEN && cur >= frame_seq {
                return;
            }
            if self
                .last_seen_seq
                .compare_exchange(cur, frame_seq, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return;
            }
        }
    }

    /// Forces a reset after a server restart or handshake.
    ///
    /// Return to the state where no frame has been seen, rather than sequence zero.
    /// The peer's next frame must establish the new baseline regardless of its sequence
    /// number; using zero would classify it as a gap and lock the stream again.
    pub fn reset(&self) {
        self.last_seen_seq.store(UNSEEN, Ordering::Release);
    }
}

// ============================================================
// Slot / OutboundFrame
// ============================================================
