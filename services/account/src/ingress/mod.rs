//! Business handling of K4 uplink messages.
//!
//! | Uplink | Handling | Commit point |
//! |---|---|---|
//! | `Hello` | Reply `HelloAck` when the protocol version matches; otherwise no answer, so dispatch never becomes ready | after delivery |
//! | `Heartbeat` | Reply `HeartbeatAck` | after delivery |
//! | `SessionOpened` / `SessionClosed` | Update the session table | after the update |
//! | `NewOrder` / `Cancel` / `Replace` | Gate -> assign id and ClOrdID -> write cache -> enter shard, or reject; off-hours orders, and cancels and replaces of queued ones, are handled by the off-hours queue | after enqueue, queueing (store synced), or rejection |
//! | `Query` | Build the response in a separate task | after the response is delivered |
//! | `ReplyForward` | Dedup -> apply to order/reply cache -> enter shard | after applying (or detecting a duplicate) |
//!
//! DMA and Internet orders already share the same format on the K4 uplink, so the handling path is identical.

pub mod cancel;
pub mod new_order;
pub mod query;
pub mod replace;
pub mod reply_forward;

use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use tracing::{debug, info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::risk_management::Dispatcher;
use kunlun_common::wire::link::{CloseReason, LinkUp, SessionInfo, UpBody, LINK_PROTOCOL_VERSION};

pub use query::QueryService;
pub use reply_forward::{IngestOutcome, ReplyIngestor};

use crate::clordid::ClOrdIdAssigner;
use crate::gate::IntakeGate;
use crate::link::Downlink;
use crate::metrics::Metrics;
use crate::notify::OrderNotices;
use crate::order_cache::OrderCache;
use crate::order_id::OrderIdAllocator;
use crate::queue::OffHoursQueue;

/// Intake flow for new orders, cancels, and replaces.
pub struct OrderIntake {
    /// Order intake gate
    pub gate: Arc<IntakeGate>,
    /// Order id allocator
    pub ids: Arc<OrderIdAllocator>,
    /// ClOrdID assignment
    pub clordids: Arc<ClOrdIdAssigner>,
    /// Order cache
    pub cache: Arc<OrderCache>,
    /// Shard routing
    pub dispatcher: Arc<Dispatcher>,
    /// Rejection finalization
    pub notices: Arc<OrderNotices>,
    /// Counters
    pub metrics: Arc<Metrics>,
    /// Maximum time to wait for id replenishment when the id range is exhausted
    pub id_wait: Duration,
    /// Off-hours order queue
    pub queue: Arc<OffHoursQueue>,
}

/// Currently known client sessions.
#[derive(Debug, Clone)]
pub struct SessionEntry {
    /// Account
    pub full_account: Option<FullAccount>,
    /// Origin information
    pub info: SessionInfo,
}

/// Top-level entry point for the K4 uplink.
pub struct LinkHandler {
    /// Identifier of this boot
    pub boot_id: u64,
    /// Order intake
    pub intake: Arc<OrderIntake>,
    /// Queries
    pub query: Arc<QueryService>,
    /// Reply ingestion
    pub replies: Arc<ReplyIngestor>,
    /// Downlink
    pub downlink: Arc<Downlink>,
    /// Counters
    pub metrics: Arc<Metrics>,
    /// Session table
    pub sessions: DashMap<u64, SessionEntry>,
}

impl LinkHandler {
    /// Handles one uplink message (except queries, which the caller runs in a separate task via [`QueryService`]).
    ///
    /// `raw` is the raw message bytes, used for signature verification.
    pub async fn handle(&self, up: LinkUp, raw: &[u8]) {
        let session_id = up.session_id;
        match up.body {
            UpBody::Hello(h) if h.protocol_version != LINK_PROTOCOL_VERSION => {
                warn!(
                    "account.link: hello.version.mismatch peer.boot={:#x} remote={} local={LINK_PROTOCOL_VERSION} hint=\"dispatch and account must be built from the same release\"",
                    h.boot_id,
                    h.protocol_version
                );
            }
            UpBody::Hello(h) => {
                info!(
                    "account.link: hello peer.boot={:#x} version={} boot={:#x}",
                    h.boot_id, h.protocol_version, self.boot_id
                );
                self.downlink.hello_ack(self.boot_id);
            }
            UpBody::Heartbeat(ts) => self.downlink.heartbeat_ack(ts),
            UpBody::SessionOpened(info) => {
                debug!(
                    "account.link: session.opened sid={session_id} acct={:?} origin={:?} peer={}",
                    up.full_account, info.origin, info.peer
                );
                self.sessions.insert(
                    session_id,
                    SessionEntry {
                        full_account: up.full_account,
                        info,
                    },
                );
            }
            UpBody::SessionClosed(reason) => {
                let reason: CloseReason = reason;
                debug!("account.link: session.closed sid={session_id} reason={reason:?}");
                self.sessions.remove(&session_id);
            }
            UpBody::NewOrder(order) => self.intake.new_order(session_id, order, raw).await,
            UpBody::Cancel(cancel) => self.intake.cancel(session_id, cancel).await,
            UpBody::Replace(replace) => self.intake.replace(session_id, replace).await,
            UpBody::Query(q) => self.query.handle(session_id, q),
            UpBody::ReplyForward(frame) => {
                let outcome = self.replies.ingest(&frame);
                if let IngestOutcome::Invalid(reason) = &outcome {
                    warn!("account.link: reply.invalid reason=\"{reason}\" len={}", frame.len());
                }
            }
        }
    }

    /// Number of online sessions.
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }
}
