//! K4 downlink: account pushes `LinkDown` to dispatch.
//!
//! - Keep the push handle for the latest dispatch connection. The first uplink message after
//!   dispatch reconnects replaces the handle.
//! - Send all downlink messages in order through one queue. Shard threads, the forwarding task,
//!   and the uplink worker may all enqueue messages.
//! - If no handle is available or a push fails, log and drop the message. A disconnected dispatch
//!   implies disconnected clients, which can recover the data with queries after reconnecting.

use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::OrdStatus;
use kunlun_common::redundant_tcp_server::SessionPushHandle;
use kunlun_common::risk::RiskChanged;
use kunlun_common::task::TaskChanged;
use kunlun_common::wire::client::{MsgType, Notification, NotificationKind, OrderStatus, QueryResponse, Reject};
use kunlun_common::wire::link::{DownBody, Hello, LinkDown, Target};

use crate::metrics::Metrics;
use crate::util::{now_ms, now_us};

/// Downlink sender.
pub struct Downlink {
    tx: mpsc::Sender<LinkDown>,
    handle: Mutex<Option<Arc<SessionPushHandle>>>,
    metrics: Arc<Metrics>,
}

impl Downlink {
    /// Create a downlink and pass the returned receiver to [`Downlink::run`].
    pub fn new(capacity: usize, metrics: Arc<Metrics>) -> (Arc<Self>, mpsc::Receiver<LinkDown>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Arc::new(Self {
                tx,
                handle: Mutex::new(None),
                metrics,
            }),
            rx,
        )
    }

    /// Install the latest push handle; return `true` if the connection changed.
    pub fn set_handle(&self, h: &Arc<SessionPushHandle>) -> bool {
        let mut g = self.handle.lock();
        if g.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, h)) {
            return false;
        }
        *g = Some(h.clone());
        true
    }

    /// Whether a dispatch connection is available.
    pub fn is_connected(&self) -> bool {
        self.handle.lock().is_some()
    }

    /// Enqueue a downlink message without blocking; count and drop it if the queue is full.
    pub fn post(&self, msg: LinkDown) {
        if let Err(e) = self.tx.try_send(msg) {
            Metrics::inc(&self.metrics.downlink_dropped);
            warn!("account.down: queue.full.drop err=\"{e}\"");
        }
    }

    /// Send loop.
    pub async fn run(self: Arc<Self>, mut rx: mpsc::Receiver<LinkDown>) {
        while let Some(msg) = rx.recv().await {
            let handle = self.handle.lock().clone();
            let Some(h) = handle else {
                Metrics::inc(&self.metrics.downlink_dropped);
                debug!("account.down: no.dispatch.drop target={:?}", msg.target);
                continue;
            };
            let bytes = match msg.encode() {
                Ok(b) => b,
                Err(e) => {
                    Metrics::inc(&self.metrics.downlink_dropped);
                    warn!("account.down: encode.failed err=\"{e}\"");
                    continue;
                }
            };
            match h.push(&bytes).await {
                Ok(()) => Metrics::inc(&self.metrics.downlink_sent),
                Err(e) => {
                    Metrics::inc(&self.metrics.downlink_dropped);
                    warn!("account.down: push.failed err=\"{e}\"");
                    let mut g = self.handle.lock();
                    if g.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &h)) {
                        *g = None;
                        info!("account.down: dispatch.detached");
                    }
                }
            }
        }
    }

    /// Send an order status (accepted or rejected) to the originating session, echoing the
    /// `client_ref` of the new-order request.
    #[allow(clippy::too_many_arguments)]
    pub fn order_status(
        &self,
        session_id: u64,
        fa: FullAccount,
        order_id: u64,
        client_order_id: &str,
        client_ref: u32,
        status: OrdStatus,
        code: Option<RejectCode>,
        text: impl Into<String>,
    ) {
        self.order_status_to(
            Target::Session(session_id),
            fa,
            order_id,
            client_order_id,
            client_ref,
            status,
            code,
            text,
        );
    }

    /// Send an order status to `target`: a session, with the `client_ref` of the request it
    /// answers, or every session of the account ([`Target::Account`]), with `client_ref` zero so
    /// that no session matches it to a request of its own.
    #[allow(clippy::too_many_arguments)]
    pub fn order_status_to(
        &self,
        target: Target,
        fa: FullAccount,
        order_id: u64,
        client_order_id: &str,
        client_ref: u32,
        status: OrdStatus,
        code: Option<RejectCode>,
        text: impl Into<String>,
    ) {
        self.post(LinkDown {
            target,
            body: DownBody::OrderStatus(OrderStatus {
                full_account: fa,
                order_id,
                client_order_id: client_order_id.to_string(),
                client_ref,
                ord_status: status,
                reject_code: code.map_or(0, RejectCode::as_u16),
                ts_us: now_us(),
                text: text.into(),
            }),
        });
    }

    /// Send a rejection to the originating session for cancel, replace, query, and similar
    /// requests, echoing the request's `client_ref`.
    pub fn reject(
        &self,
        session_id: u64,
        code: RejectCode,
        ref_msg: MsgType,
        client_ref: u32,
        text: impl Into<String>,
    ) {
        self.post(LinkDown {
            target: Target::Session(session_id),
            body: DownBody::Reject(Reject::new(code, ref_msg, client_ref, text)),
        });
    }

    /// Send a query response.
    pub fn query_response(&self, session_id: u64, resp: QueryResponse) {
        self.post(LinkDown {
            target: Target::Session(session_id),
            body: DownBody::QueryResponse(resp),
        });
    }

    /// Send a notice (`Target::Account` for one account or `Target::All` globally).
    pub fn notify(&self, target: Target, kind: NotificationKind, market: Option<Market>, text: impl Into<String>) {
        self.post(LinkDown {
            target,
            body: DownBody::Notification(Notification {
                kind: kind as u16,
                market,
                ts_ms: now_ms(),
                text: text.into(),
            }),
        });
    }

    /// Send notification kind 6 (the account's risk plan changed) to every session of the
    /// account.
    pub fn risk_changed(&self, fa: FullAccount, changed: &RiskChanged) {
        self.post(LinkDown {
            target: Target::Account(fa),
            body: DownBody::Notification(changed.notification(now_ms())),
        });
    }

    /// Send notification kind 7 (tasks of the account changed in the applied `trading` view) to
    /// every session of the account.
    pub fn task_changed(&self, fa: FullAccount, changed: &TaskChanged) {
        self.post(LinkDown {
            target: Target::Account(fa),
            body: DownBody::Notification(changed.notification(now_ms())),
        });
    }

    /// Send a K4 handshake response.
    pub fn hello_ack(&self, boot_id: u64) {
        self.post(LinkDown {
            target: Target::All,
            body: DownBody::HelloAck(Hello {
                boot_id,
                protocol_version: kunlun_common::wire::link::LINK_PROTOCOL_VERSION,
            }),
        });
    }

    /// Send a K4 heartbeat response.
    pub fn heartbeat_ack(&self, ts_ms: u64) {
        self.post(LinkDown {
            target: Target::All,
            body: DownBody::HeartbeatAck(ts_ms),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn without_dispatch_messages_are_dropped() {
        let metrics = Arc::new(Metrics::default());
        let (down, rx) = Downlink::new(4, metrics.clone());
        assert!(!down.is_connected());
        let runner = tokio::spawn(down.clone().run(rx));
        down.heartbeat_ack(1);
        down.reject(1, RejectCode::OrderNotFound, MsgType::Cancel, 3, "x");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(Metrics::get(&metrics.downlink_dropped), 2);
        assert_eq!(Metrics::get(&metrics.downlink_sent), 0);
        runner.abort();
    }

    #[test]
    fn full_queue_drops_and_counts() {
        let metrics = Arc::new(Metrics::default());
        let (down, _rx) = Downlink::new(1, metrics.clone());
        down.heartbeat_ack(1);
        down.heartbeat_ack(2);
        assert_eq!(Metrics::get(&metrics.downlink_dropped), 1);
    }
}
