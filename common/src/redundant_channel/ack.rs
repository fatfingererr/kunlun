//! Acknowledgment tracking for an individual send.
//!
//! [`RedundantChannel::send_with_ack`](super::RedundantChannel::send_with_ack) returns
//! an [`AckTicket`] tied to the queued payload rather than its sequence number. It keeps
//! tracking that payload after sequence rebasing. The outcome is reported exactly once:
//!
//! | Outcome | When |
//! |---|---|
//! | [`AckOutcome::Acked`] | The peer's cumulative acknowledgment covers the payload (including HandshakeAck alignment); in RESEND mode, it also covers natural removal after the retention period without a resend request |
//! | [`AckOutcome::Rejected`] | The peer explicitly rejects the payload |
//! | [`AckOutcome::Dropped`] | The channel discards it (sequence rebasing or expiration before transmission), or the channel is dropped |

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};

use tokio::sync::oneshot;

/// The channel was dropped and this send will never receive an outcome.
pub const DROP_REASON_CHANNEL_CLOSED: &str = "channel_closed";
/// The pending send queue was cleared in full.
pub const DROP_REASON_OUTBOX_CLEARED: &str = "outbox_cleared";

/// Final outcome of one send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckOutcome {
    /// The peer acknowledged this send through a cumulative acknowledgment.
    Acked,
    /// The peer explicitly rejected it; details arrive through `RejectNotifier::on_reject`.
    Rejected,
    /// The channel discarded it; the value is a short reason code such as `seq_desync_rebase`.
    Dropped(&'static str),
}

/// Outcome notification attached to a pending queue entry; fires only once.
#[derive(Debug)]
pub(crate) struct AckSignal {
    tx: Mutex<Option<oneshot::Sender<AckOutcome>>>,
}

impl AckSignal {
    pub(crate) fn new() -> (std::sync::Arc<Self>, oneshot::Receiver<AckOutcome>) {
        let (tx, rx) = oneshot::channel();
        (
            std::sync::Arc::new(Self {
                tx: Mutex::new(Some(tx)),
            }),
            rx,
        )
    }

    /// Sends the outcome; subsequent calls have no effect.
    pub(crate) fn fire(&self, outcome: AckOutcome) {
        let tx = self.tx.lock().ok().and_then(|mut g| g.take());
        if let Some(tx) = tx {
            let _ = tx.send(outcome);
        }
    }
}

/// Acknowledgment ticket returned by [`RedundantChannel::send_with_ack`](super::RedundantChannel::send_with_ack).
///
/// Implements `Future` and can be awaited directly. `seq()` is the sequence assigned
/// at send time; channel numbering may change after rebasing, but the ticket keeps
/// tracking the same payload.
#[derive(Debug)]
pub struct AckTicket {
    seq: u64,
    rx: oneshot::Receiver<AckOutcome>,
}

impl AckTicket {
    pub(crate) fn new(seq: u64, rx: oneshot::Receiver<AckOutcome>) -> Self {
        Self { seq, rx }
    }

    /// Sequence number assigned at send time.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Checks the outcome without waiting; returns `None` while pending.
    pub fn try_outcome(&mut self) -> Option<AckOutcome> {
        match self.rx.try_recv() {
            Ok(o) => Some(o),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(AckOutcome::Dropped(DROP_REASON_CHANNEL_CLOSED)),
        }
    }
}

impl Future for AckTicket {
    type Output = AckOutcome;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<AckOutcome> {
        match Pin::new(&mut self.rx).poll(cx) {
            Poll::Ready(Ok(o)) => Poll::Ready(o),
            Poll::Ready(Err(_)) => Poll::Ready(AckOutcome::Dropped(DROP_REASON_CHANNEL_CLOSED)),
            Poll::Pending => Poll::Pending,
        }
    }
}
