//! Outbound paths: K6b from reply to dispatch, and the K14 copy to position.
//!
//! - [`DispatchLink`] is a `RedundantChannel<TcpTransport>` client labeled `reply_dispatch`,
//!   sending `[0x06][Ver=11 frame]`. When dispatch is unavailable, callers retry failed sends
//!   at intervals; the channel automatically resends queued frames after reconnecting.
//! - [`AckTracker`] maps each K6a message to the K6b sequence that must be acknowledged.
//!   Commit K6a only after dispatch's cumulative acknowledgment reaches that sequence, providing
//!   end-to-end at-least-once delivery.
//! - [`PositionLink`] is a `RedundantChannel<TcpTransport>` client labeled `reply_position`
//!   that receives a bounded copy of every forwarded frame behind a circuit breaker; it never
//!   takes part in the K6a commit condition.

mod dispatch_link;
mod position_link;

pub use dispatch_link::{stop_signalled, AckTracker, DispatchLink, PendingCommit, Stopped};
pub use position_link::{Breaker, Gate, Offer, PositionLink};
