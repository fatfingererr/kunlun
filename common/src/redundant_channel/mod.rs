//! `RedundantChannel<T>` — 1 active + N standby general-purpose redundant channel framework.
//!
//! # Design Goals
//!
//! Consolidate the full set of mechanisms — "cross-connection seq", "outbox",
//! "failover replay", "ack / nack / reject", "heartbeat", "reconnect with
//! backoff", and "HTTP fallback drain" — into a single framework, so that all
//! inter-service channels (TCP / UDS) share one implementation and business-layer
//! callers only see a single `send(payload).await` method.
//!
//! # Three Ack Models
//!
//! - `Cumulative`: the server proactively pushes `CumulativeAck { up_to }`, and the
//!   client evicts all `seq <= up_to` entries from `outbox`; used by K4, K6a, K6b,
//!   and system queries.
//! - `Resend { retention_ms }`: the server does not ack proactively, and the client
//!   keeps sending; the server detects gaps and proactively replies with
//!   `Nack { missing_seqs }`, and the client pulls entries from the outbox to resend;
//!   outbox entries older than the retention period are assumed to have been
//!   processed successfully by the peer and are silently evicted; used by K5
//!   (account -> order).
//! - `FireAndForget`: the outbox evicts immediately after send without waiting for
//!   any response; used for loss-tolerant messages such as heartbeats.
//!
//! # Slot Topology
//!
//! `RedundantChannel` holds `slots: Arc<[ConnectionSlot]>`, typically `slot_count=2`
//! (1 active + 1 standby), though higher values may be configured. `active_idx` is
//! maintained by an `AtomicUsize`; when the active slot's write fails or its
//! heartbeat times out, `failover_active` switches to a healthy standby and replays
//! `outbox.iter_pending()` in seq order.
//!
//! # Ordering Guarantee
//!
//! Each slot serializes writes through an internal
//! `mpsc::Sender<OutboundFrame>(writer_mpsc_capacity)`; `send().await` returns as
//! soon as the frame is pushed into the channel, and the number of in-flight frames
//! is bounded by the channel capacity, which determines throughput. At any moment a
//! single `RedundantChannel` has only one active slot accepting outbound frames, so
//! wire order matches `seq`.

#![allow(clippy::module_inception)]

use std::time::Duration;

mod ack;
mod channel;
mod config;
mod conn_task;
mod metrics;
mod outbox;
mod sequencer;
mod slot;
#[cfg(test)]
mod tests;

pub use ack::{AckOutcome, AckTicket, DROP_REASON_CHANNEL_CLOSED, DROP_REASON_OUTBOX_CLEARED};
pub use channel::{RedundantChannel, ServerPushHandler};
pub use config::{AckModel, HttpFallback, RedundantConfig, RejectNotifier, Transport, WireCodec};
pub use conn_task::{encode_role_label, run_heartbeat_task, run_reconnect_loop, ROLE_LABEL_BYTES};
pub use metrics::{ChannelSnapshot, FallbackState, RedundantMetrics, SlotSnapshot};
pub use sequencer::{ChannelSequencer, SequencerDecision};
pub use slot::{LinkTag, SlotState};

pub(crate) use ack::AckSignal;
pub(crate) use outbox::{Outbox, OutboxEntry, RebasePartition, RejectLookup};
pub(crate) use slot::{ConnectionSlot, OutboundFrame};

// ============================================================
// Tuning constants for startup-time connection races
// ============================================================

/// Startup grace period: measured from channel creation; during this window, if no
/// slot has ever connected successfully, connection failures are treated as a benign
/// startup race ("the peer's listening port is not ready yet") and logged at INFO
/// rather than WARN.
///
/// If no slot has ever connected even after this grace period, it is considered a
/// genuine anomaly (the upstream may simply not be running) and escalated to WARN.
const STARTUP_WARN_GRACE: Duration = Duration::from_secs(10);

/// Upper bound on reconnect backoff during startup. In steady state (disconnect
/// after a successful connection) the configured longer backoff is used to avoid
/// flapping; during startup (never connected) this low cap enables fast retries, so
/// the peer's listening port is connected to within about 1 second of binding,
/// shortening the time to first connection.
const STARTUP_RECONNECT_CAP_US: u64 = 1_000_000;

// ============================================================
// Short reason codes for channel-side proactive drops
// ============================================================
//
// These two strings appear in log fields and are passed to the business layer's
// `RejectNotifier::on_dropped`; they form a stable contract: ops alerting rules
// and business-layer routing both consume them. To add a reason, add a constant —
// do not write literals at call sites.

/// Dropped during sequence rebase: this entry was written onto the wire on a
/// **different** connection; whether the peer received it is indeterminate, so it
/// is not resent.
///
/// Frames written on the same connection that produced the NACK do not take this
/// path — that NACK proves the peer has never processed any frame on this
/// connection, and those frames are renumbered and resent.
pub const DROP_REASON_SEQ_DESYNC_REBASE: &str = "seq_desync_rebase";

/// Dropped because the pending queue entry expired: the peer never accepted it
/// within the retention period, and this entry never went onto the wire.
pub const DROP_REASON_OUTBOX_RETENTION_EXPIRED: &str = "outbox_retention_expired";

/// Base stagger offset for each slot during startup. When multiple shards x
/// multiple slots start simultaneously, a fixed offset of `slot_idx * this value`
/// spreads out retry timing, avoiding a thundering herd from synchronized retries;
/// it is deterministic (no randomness introduced), so the offset for a given
/// slot_idx is stable and predictable.
const STARTUP_RECONNECT_STAGGER_US: u64 = 50_000;
