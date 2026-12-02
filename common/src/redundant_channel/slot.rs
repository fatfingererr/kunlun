use super::*;
use bytes::Bytes;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use tokio::sync::{mpsc, RwLock};

/// Identity tag of a physical connection (slot index + generation).
///
/// # Why the slot index alone is not enough
///
/// After a slot disconnects and reconnects, it is a different TCP stream, and the
/// peer's sequencer state bound to the old stream may have vanished along with the
/// old connection. The question sequence rebasing must answer is "was this frame
/// written on **the same** connection that produced this NACK"; comparing slot
/// indices alone would treat two different connections as the same one, and thus
/// misclassify frames that "crossed connections and may have been processed by the
/// peer" as "provably unprocessed". The generation number increments each time a
/// connection is established, so two different connections never compare equal.
///
/// Generation 0 is reserved for "this slot has never established any connection".
/// The generation can wrap around in the extreme case, but both sides compare
/// values taken from the same counter at the same moment; a wrap only makes the
/// judgment more conservative (inequality -> fall back to dropping), and never
/// creates a false equality that misclassifies a cross-connection frame as
/// same-connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LinkTag {
    pub slot_idx: u16,
    pub gen: u32,
}

#[derive(Clone, Debug)]
pub enum SlotState {
    Up,
    Connecting { attempt: u32 },
    Down { last_err: String },
}

impl SlotState {
    pub fn is_up(&self) -> bool {
        matches!(self, SlotState::Up)
    }

    pub fn is_down(&self) -> bool {
        matches!(self, SlotState::Down { .. })
    }
}

/// A frame about to be written onto the wire.
///
/// `epoch` records "which numbering generation this sequence number was assigned
/// under". Sequence rebasing renumbers outbox entries that have not yet gone onto
/// the wire and pushes them back into the writer mpsc; if the same payload with the
/// old numbering is still sitting in the mpsc unconsumed, the peer would receive
/// two sequence-number versions of the same order. On rebase the epoch is
/// incremented, and after the writer task dequeues a frame it compares epochs,
/// discarding stale ones without writing them out — this is a necessary condition,
/// not an option, for "the same payload never appears on the wire twice".
#[derive(Clone)]
pub(crate) struct OutboundFrame {
    pub seq: u64,
    pub payload: Bytes,
    pub epoch: u32,
}

pub(crate) struct ConnectionSlot {
    pub idx: usize,
    pub state: RwLock<SlotState>,
    pub writer_tx: RwLock<Option<mpsc::Sender<OutboundFrame>>>,
    pub last_heartbeat_rtt_us: AtomicU64,
    /// How many connections this slot has established so far; 0 means it has never
    /// connected.
    ///
    /// Kept in the same struct as `writer_tx`: reading "which connection is current"
    /// and reading "where to resend" are two halves of the same judgment; keeping
    /// them apart would let the two read mutually unrelated snapshots in the middle
    /// of an active/standby switchover.
    link_gen: AtomicU32,
}

impl ConnectionSlot {
    pub(crate) fn new(idx: usize) -> Self {
        Self {
            idx,
            state: RwLock::new(SlotState::Down {
                last_err: "initial".to_string(),
            }),
            writer_tx: RwLock::new(None),
            last_heartbeat_rtt_us: AtomicU64::new(0),
            link_gen: AtomicU32::new(0),
        }
    }

    /// Begins a new connection: advances the generation and returns the identity
    /// tag of this connection.
    ///
    /// Must be called before the reader / writer tasks start, so that both tasks
    /// capture the same tag for the entire connection lifetime; calling it one step
    /// late would let early-arriving frames carry the previous connection's
    /// generation.
    pub(crate) fn begin_link(&self) -> LinkTag {
        let gen = self.link_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        LinkTag {
            slot_idx: self.idx as u16,
            gen,
        }
    }

    /// The identity tag of this slot's current connection.
    pub(crate) fn current_link(&self) -> LinkTag {
        LinkTag {
            slot_idx: self.idx as u16,
            gen: self.link_gen.load(Ordering::Acquire),
        }
    }

    pub(crate) async fn snapshot(&self) -> SlotSnapshot {
        SlotSnapshot {
            idx: self.idx,
            state: self.state.read().await.clone(),
            last_heartbeat_rtt_us: {
                let v = self.last_heartbeat_rtt_us.load(Ordering::Relaxed);
                if v == 0 {
                    None
                } else {
                    Some(v)
                }
            },
        }
    }
}
