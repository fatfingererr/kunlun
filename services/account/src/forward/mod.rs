//! K5 forwarding: route risk-approved orders to the order service.
//!
//! ```text
//! Shard worker -> RiskCleared -> forwarding queue -> forwarding task -> RouteTable -> OrderFleet (K5) -> order.
//! Success sends `OrderStatus New` over the K4 downlink. Failure closes the order and sends
//! `OrderStatus Rejected` or `Reject`.
//! ```
//!
//! - One forwarding task consumes a FIFO queue, preserving order for each account.
//! - New orders resolve from the start of the route chain; cancels and replaces use the original order's sticky route.
//! - If the market cannot be inferred, route matching uses `on_unknown_market` while the order
//!   service receives the order with automatic market selection.
//! - [`DroppedForwardNotifier`] handles peer rejects and channel drops by rejecting the order and restoring buying power.

pub mod fleet;
pub mod monitor;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_routing::{self, EndpointId, LifecycleKey, OrderClass, RouteTable, UnknownMarketPolicy};
use kunlun_common::redundant_channel::RejectNotifier;
use kunlun_common::risk::RiskChanged;
use kunlun_common::risk_management::{AccountKey, Change, ReleaseReason};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderReplace, OrderRequest};

pub use fleet::{OrderFleet, ORDER_FORWARD_LABEL};
pub use monitor::{spawn_link_monitor, LinkFlags, LinkHysteresis};

use crate::gate::IntakeGate;
use crate::metrics::Metrics;
use crate::notify::{reject_code_from_text, OrderNotices};
use crate::order_cache::{OrderCache, RequestKind};
use crate::risk::{RiskCleared, ShardSink};

/// Forwarding queue item.
pub enum ForwardItem {
    /// Risk-approved order.
    Cleared(Box<RiskCleared>),
    /// Drain barrier: acknowledge when processing reaches this item.
    Barrier(oneshot::Sender<()>),
}

/// Sender for the forwarding queue.
pub struct Forwarder {
    tx: mpsc::Sender<ForwardItem>,
}

impl Forwarder {
    /// Create the queue and pass its receiver to [`ForwardTask::run`].
    pub fn new(capacity: usize) -> (Arc<Self>, mpsc::Receiver<ForwardItem>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (Arc::new(Self { tx }), rx)
    }

    /// Enqueue from a shard thread, blocking for backpressure when full; return the item if closed.
    pub fn submit_blocking(&self, cleared: RiskCleared) -> Result<(), Box<RiskCleared>> {
        self.tx
            .blocking_send(ForwardItem::Cleared(Box::new(cleared)))
            .map_err(|e| match e.0 {
                ForwardItem::Cleared(c) => c,
                ForwardItem::Barrier(_) => unreachable!("only orders are enqueued here"),
            })
    }

    /// Enqueue from an asynchronous context.
    pub async fn submit(&self, cleared: RiskCleared) -> Result<(), Box<RiskCleared>> {
        self.tx
            .send(ForwardItem::Cleared(Box::new(cleared)))
            .await
            .map_err(|e| match e.0 {
                ForwardItem::Cleared(c) => c,
                ForwardItem::Barrier(_) => unreachable!("only orders are enqueued here"),
            })
    }

    /// Wait until preceding items are processed; return `false` on timeout.
    pub async fn barrier(&self, timeout: Duration) -> bool {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(ForwardItem::Barrier(tx)).await.is_err() {
            return false;
        }
        matches!(tokio::time::timeout(timeout, rx).await, Ok(Ok(())))
    }
}

/// Forwarding task.
pub struct ForwardTask {
    /// Route table.
    pub table: Arc<RouteTable>,
    /// K5 connections.
    pub fleet: Arc<OrderFleet>,
    /// Endpoint connectivity flags.
    pub links: Arc<LinkFlags>,
    /// Order cache.
    pub cache: Arc<OrderCache>,
    /// Finalization notifier.
    pub notices: Arc<OrderNotices>,
    /// Market inference.
    pub gate: Arc<IntakeGate>,
    /// Counters.
    pub metrics: Arc<Metrics>,
}

impl ForwardTask {
    /// Main loop.
    pub async fn run(self, mut rx: mpsc::Receiver<ForwardItem>) {
        while let Some(item) = rx.recv().await {
            match item {
                ForwardItem::Barrier(ack) => {
                    let _ = ack.send(());
                }
                ForwardItem::Cleared(cleared) => self.forward(*cleared).await,
            }
        }
        info!("account.fwd: task.stop");
    }

    fn link_up(&self) -> impl Fn(EndpointId) -> bool + '_ {
        move |ep| self.table.slot_of(ep).is_some_and(|s| self.links.is_up(s.0))
    }

    fn route_market(&self, explicit: Option<Market>, symbol: &str) -> Result<Market, order_routing::RejectReason> {
        match self.gate.resolve_market(explicit, symbol) {
            Some(m) => Ok(m),
            None => match self.table.on_unknown_market {
                UnknownMarketPolicy::Assume(m) => Ok(m),
                UnknownMarketPolicy::Reject => Err(order_routing::RejectReason::UnknownMarket),
            },
        }
    }

    async fn forward(&self, cleared: RiskCleared) {
        match cleared.into_change() {
            Change::Order { order, .. } => self.forward_new(&order).await,
            Change::CancelOrder { cancel, session_id, .. } => {
                let client_ref = self.cache.request_origin(cancel.order_id).1;
                let req = OrderRequest::Cancel((*cancel).clone());
                self.forward_lifecycle(
                    RequestKind::Cancel,
                    (session_id, client_ref),
                    &cancel.full_account,
                    cancel.orig_order_id,
                    &cancel.client_order_id,
                    req,
                )
                .await;
            }
            Change::ReplaceOrder {
                replace, session_id, ..
            } => {
                let client_ref = self.cache.request_origin(replace.order_id).1;
                let req = OrderRequest::Replace((*replace).clone());
                self.forward_lifecycle(
                    RequestKind::Replace,
                    (session_id, client_ref),
                    &replace.full_account,
                    replace.orig_order_id,
                    &replace.client_order_id,
                    req,
                )
                .await;
            }
            other => warn!("account.fwd: unexpected.change oid={:?}", other.order_id()),
        }
    }

    async fn forward_new(&self, order: &OrderNew) {
        let fa = order.full_account;
        let decision = self.route_market(order.market, &order.symbol).and_then(|m| {
            self.table
                .resolve_for_new_order(&fa.to_string(), OrderClass::Basic, m, &self.link_up())
        });
        let decision = match decision {
            Ok(d) => d,
            Err(reason) => {
                Metrics::inc(&self.metrics.forward_failed);
                let code = route_reject_code(reason);
                self.notices.reject_order(
                    &fa,
                    order.order_id,
                    code,
                    &format!("route: {reason:?}"),
                    Some(ReleaseReason::ForwardFailed),
                );
                return;
            }
        };
        if decision.is_fallback() {
            warn!(
                "account.fwd: route.fallback oid={} primary={} endpoint={} hops={}",
                order.order_id, decision.primary.0, decision.endpoint.0, decision.hops
            );
        }
        let payload = match OrderRequest::New(order.clone()).encode() {
            Ok(p) => p,
            Err(e) => {
                Metrics::inc(&self.metrics.forward_failed);
                self.notices.reject_order(
                    &fa,
                    order.order_id,
                    RejectCode::Internal,
                    &format!("encode: {e}"),
                    Some(ReleaseReason::ForwardFailed),
                );
                return;
            }
        };
        let slot = self.table.slot_of(decision.endpoint).map_or(usize::MAX, |s| s.0);
        match self.fleet.send(slot, &fa, Bytes::from(payload)).await {
            Ok(()) => self.notices.order_forwarded(&fa, order.order_id, decision.endpoint.0),
            Err(e) => {
                Metrics::inc(&self.metrics.forward_failed);
                warn!("account.fwd: send.failed oid={} err=\"{e}\"", order.order_id);
                self.notices.reject_order(
                    &fa,
                    order.order_id,
                    RejectCode::DownstreamUnavailable,
                    "order link unavailable",
                    Some(ReleaseReason::ForwardFailed),
                );
            }
        }
    }

    /// Forward a cancel or replace; `origin` is the request's `(session_id, client_ref)`.
    async fn forward_lifecycle(
        &self,
        kind: RequestKind,
        origin: (u64, u32),
        fa: &FullAccount,
        orig_order_id: u64,
        client_order_id: &str,
        req: OrderRequest,
    ) {
        let (session_id, client_ref) = origin;
        let reject = |code: RejectCode, text: &str| {
            Metrics::inc(&self.metrics.forward_failed);
            self.notices.reject_request(
                session_id,
                client_ref,
                kind,
                fa,
                client_order_id,
                orig_order_id,
                code,
                text,
                true,
            );
        };
        let Some(orig) = self.cache.get(fa, orig_order_id) else {
            reject(RejectCode::OrderNotFound, "original order not found");
            return;
        };
        let fa_str = fa.to_string();
        let key = self
            .route_market(orig.market, &orig.symbol)
            .ok()
            .map(|market| LifecycleKey {
                full_account: &fa_str,
                class: OrderClass::Basic,
                market,
            });
        let decision = match self
            .table
            .resolve_for_lifecycle(EndpointId(orig.route_endpoint), key, &self.link_up())
        {
            Ok(d) => d,
            Err(reason) => {
                reject(route_reject_code(reason), &format!("route: {reason:?}"));
                return;
            }
        };
        let payload = match req.encode() {
            Ok(p) => p,
            Err(e) => {
                reject(RejectCode::Internal, &format!("encode: {e}"));
                return;
            }
        };
        let slot = self.table.slot_of(decision.endpoint).map_or(usize::MAX, |s| s.0);
        match self.fleet.send(slot, fa, Bytes::from(payload)).await {
            Ok(()) => Metrics::inc(&self.metrics.forwarded),
            Err(e) => {
                warn!("account.fwd: lifecycle.send.failed kind={kind:?} oid={orig_order_id} err=\"{e}\"");
                reject(RejectCode::DownstreamUnavailable, "order link unavailable");
            }
        }
    }
}

/// Rejection code corresponding to a routing failure.
pub fn route_reject_code(reason: order_routing::RejectReason) -> RejectCode {
    match reason {
        order_routing::RejectReason::UnknownMarket => RejectCode::UnknownMarket,
        order_routing::RejectReason::NoRoute | order_routing::RejectReason::LinkDown => {
            RejectCode::DownstreamUnavailable
        }
        order_routing::RejectReason::UnknownEndpoint => RejectCode::OrderNotFound,
    }
}

/// Sink for shard decisions: approved orders enter the forwarding queue; rejected orders go to the notifier.
pub struct ForwardSink {
    forwarder: Arc<Forwarder>,
    notices: Arc<OrderNotices>,
}

impl ForwardSink {
    /// Create the sink.
    pub fn new(forwarder: Arc<Forwarder>, notices: Arc<OrderNotices>) -> Arc<Self> {
        Arc::new(Self { forwarder, notices })
    }
}

impl ShardSink for ForwardSink {
    fn cleared(&self, cleared: RiskCleared) {
        if let Err(back) = self.forwarder.submit_blocking(cleared) {
            self.rejected(
                (*back).into_change(),
                RejectCode::ServiceNotReady,
                "forward queue closed".to_string(),
            );
        }
    }

    fn rejected(&self, change: Change, code: RejectCode, message: String) {
        match change {
            Change::Order { order, .. } => {
                self.notices
                    .reject_order(&order.full_account, order.order_id, code, &message, None);
            }
            Change::CancelOrder { cancel, session_id, .. } => {
                let client_ref = self.notices.request_client_ref(cancel.order_id);
                self.notices.reject_request(
                    session_id,
                    client_ref,
                    RequestKind::Cancel,
                    &cancel.full_account,
                    &cancel.client_order_id,
                    cancel.orig_order_id,
                    code,
                    &message,
                    false,
                );
            }
            Change::ReplaceOrder {
                replace, session_id, ..
            } => {
                let client_ref = self.notices.request_client_ref(replace.order_id);
                self.notices.reject_request(
                    session_id,
                    client_ref,
                    RequestKind::Replace,
                    &replace.full_account,
                    &replace.client_order_id,
                    replace.orig_order_id,
                    code,
                    &message,
                    false,
                );
            }
            other => warn!("account.fwd: reject.unexpected.change oid={:?}", other.order_id()),
        }
    }

    fn queue_checked(&self, order_id: u64, verdict: Result<(), (RejectCode, String)>) {
        self.notices.queue().complete_check(order_id, verdict);
    }

    fn risk_changed(&self, account: &AccountKey, changed: RiskChanged) {
        match FullAccount::try_from(account) {
            Ok(fa) => self.notices.downlink().risk_changed(fa, &changed),
            Err(e) => warn!("account.fwd: risk.changed.unaddressed acct={account} err=\"{e}\""),
        }
    }
}

/// Finalize downstream rejects and channel drops by decoding the order, rejecting it, and restoring buying power without resending.
pub struct DroppedForwardNotifier {
    cache: Arc<OrderCache>,
    notices: Arc<OrderNotices>,
    metrics: Arc<Metrics>,
}

impl DroppedForwardNotifier {
    /// Create the notifier.
    pub fn new(cache: Arc<OrderCache>, notices: Arc<OrderNotices>, metrics: Arc<Metrics>) -> Arc<Self> {
        Arc::new(Self {
            cache,
            notices,
            metrics,
        })
    }

    /// Finalize from a K5 payload.
    pub fn settle(&self, payload: &[u8], code: RejectCode, text: &str, release: ReleaseReason) {
        let req = match OrderRequest::decode(payload) {
            Ok(r) => r,
            Err(e) => {
                warn!(
                    "account.fwd: dropped.payload.undecodable err=\"{e}\" len={}",
                    payload.len()
                );
                return;
            }
        };
        match req {
            OrderRequest::New(n) => {
                self.notices
                    .reject_order(&n.full_account, n.order_id, code, text, Some(release));
            }
            OrderRequest::Cancel(OrderCancel {
                order_id,
                orig_order_id,
                full_account,
                client_order_id,
                ..
            }) => {
                let (session, client_ref) = self.cache.request_origin(order_id);
                self.notices.reject_request(
                    session,
                    client_ref,
                    RequestKind::Cancel,
                    &full_account,
                    &client_order_id,
                    orig_order_id,
                    code,
                    text,
                    false,
                );
            }
            OrderRequest::Replace(OrderReplace {
                order_id,
                orig_order_id,
                full_account,
                client_order_id,
                ..
            }) => {
                let (session, client_ref) = self.cache.request_origin(order_id);
                self.notices.reject_request(
                    session,
                    client_ref,
                    RequestKind::Replace,
                    &full_account,
                    &client_order_id,
                    orig_order_id,
                    code,
                    text,
                    true,
                );
            }
        }
    }
}

#[async_trait]
impl RejectNotifier for DroppedForwardNotifier {
    async fn on_reject(&self, seq: u64, payload: Option<Bytes>, reason: String) {
        Metrics::inc(&self.metrics.downstream_rejects);
        let Some(payload) = payload else {
            warn!("account.fwd: peer.reject.unresolved seq={seq} reason=\"{reason}\"");
            return;
        };
        warn!("account.fwd: peer.reject seq={seq} reason=\"{reason}\"");
        let code = reject_code_from_text(&reason, RejectCode::ForwardDropped);
        self.settle(&payload, code, &reason, ReleaseReason::PeerReject);
    }

    async fn on_dropped(&self, seq: u64, payload: Bytes, reason: &str) {
        Metrics::inc(&self.metrics.downstream_dropped);
        warn!("account.fwd: channel.dropped seq={seq} reason={reason}");
        self.settle(
            &payload,
            RejectCode::ForwardDropped,
            reason,
            ReleaseReason::from_drop_reason(reason),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::{fa, sample};
    use kunlun_common::order_types::OrdStatus;

    #[tokio::test]
    async fn dropped_new_order_is_rejected_once() {
        let metrics = Arc::new(Metrics::default());
        let cache = Arc::new(OrderCache::new(Arc::new(crate::wal::WalHandle::disabled(
            "order",
            crate::wal::ORDER_WAL_MAGIC,
        ))));
        let (down, _rx) = crate::link::Downlink::new(16, metrics.clone());
        let (dispatcher, _shards) =
            crate::risk::build_shards(&kunlun_common::customer::FileClientRepository::default(), 1, 4);
        let notices = OrderNotices::new(
            cache.clone(),
            down,
            dispatcher,
            metrics.clone(),
            Arc::new(kunlun_common::audit::NoopAuditSink),
            Arc::new(crate::queue::OffHoursQueue::disabled()),
        );
        let notifier = DroppedForwardNotifier::new(cache.clone(), notices, metrics.clone());
        let rec = sample(5, "Nrcrr9idbTdz");
        cache.insert_new(rec.clone());
        let req = OrderRequest::New(OrderNew {
            order_id: 5,
            full_account: fa(1),
            client_order_id: "Nrcrr9idbTdz".into(),
            market: rec.market,
            symbol: rec.symbol.clone(),
            side: rec.side,
            ord_type: rec.ord_type,
            tif: rec.tif,
            price: rec.price,
            qty: rec.qty,
        });
        let payload = Bytes::from(req.encode().unwrap());
        notifier
            .on_reject(1, Some(payload.clone()), "K5003 unknown_symbol".into())
            .await;
        notifier.on_dropped(1, payload, "outbox_retention_expired").await;
        let rec = cache.get(&fa(1), 5).unwrap();
        assert_eq!(rec.ord_status, OrdStatus::Rejected);
        assert_eq!(rec.reject_code, RejectCode::UnknownSymbol.as_u16());
        assert_eq!(Metrics::get(&metrics.orders_rejected), 1);
        assert_eq!(Metrics::get(&metrics.downstream_rejects), 1);
        assert_eq!(Metrics::get(&metrics.downstream_dropped), 1);
        notifier.on_reject(2, None, "x".into()).await;
    }

    #[test]
    fn route_reasons_map_to_codes() {
        assert_eq!(
            route_reject_code(order_routing::RejectReason::LinkDown),
            RejectCode::DownstreamUnavailable
        );
        assert_eq!(
            route_reject_code(order_routing::RejectReason::UnknownMarket),
            RejectCode::UnknownMarket
        );
    }
}
