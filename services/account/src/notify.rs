//! Finalization of order intake and rejection: update the order cache, notify the client over the K4 downlink, and release risk quota when needed.
//!
//! All five rejection paths — gate, risk management, forward failure, downstream reject, and channel drop — converge here to ensure:
//!
//! - every new order that received an id is closed out in the cache (`Rejected`), and the client always receives `OrderStatus Rejected`;
//! - a closed-out order is never rejected or notified twice;
//! - when a "forwarded" acceptance notice and a "downstream reject" race, the decision and the delivery happen under the same account lock,
//!   so the order the client sees stays consistent with the cache state.
//!
//! Orders of the off-hours queue (`account_wide`) get their queued status on the session that
//! sent them and every later status on all sessions of the account with `client_ref` zero
//! ([`reply_target`]). Their acceptance and rejection at release also close the queue entry:
//! a rejection while the entry is `Releasing` carries the text `release: <reason>`.

use std::sync::Arc;

use serde_json::json;
use tracing::{debug, info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::audit::{kind as audit_kind, AuditEvent, AuditSink};
use kunlun_common::error::RejectCode;
use kunlun_common::order_types::OrdStatus;
use kunlun_common::risk_management::{AccountKey, Change, Dispatcher, ReleaseReason};
use kunlun_common::wire::client::MsgType;
use kunlun_common::wire::link::Target;

use crate::link::Downlink;
use crate::metrics::Metrics;
use crate::order_cache::{OrderCache, OrderRecord, RequestKind};
use crate::queue::store::ClosedRecord;
use crate::queue::{
    expired_text, unix_us, EntryState, OffHoursQueue, QueueAdminError, QueueEntry, QueueError, QueueRecord,
    EXPIRED_BY_OPERATOR, RELEASE_REJECT_PREFIX,
};

/// Service name for audit events, also the `service` of the batches sent to kunlun-data.
pub(crate) const AUDIT_SERVICE: &str = "account";

/// Where the statuses of an order go: the source session with the request's `client_ref`, or,
/// for an order of the off-hours queue, every session of the account with `client_ref` zero.
pub fn reply_target(r: &OrderRecord) -> (Target, u32) {
    if r.account_wide {
        (Target::Account(r.full_account), 0)
    } else {
        (Target::Session(r.session_id), r.client_ref)
    }
}

/// Convergence point for order notifications.
pub struct OrderNotices {
    cache: Arc<OrderCache>,
    downlink: Arc<Downlink>,
    dispatcher: Arc<Dispatcher>,
    metrics: Arc<Metrics>,
    audit: Arc<dyn AuditSink>,
    queue: Arc<OffHoursQueue>,
}

impl OrderNotices {
    /// Creates a new instance.
    pub fn new(
        cache: Arc<OrderCache>,
        downlink: Arc<Downlink>,
        dispatcher: Arc<Dispatcher>,
        metrics: Arc<Metrics>,
        audit: Arc<dyn AuditSink>,
        queue: Arc<OffHoursQueue>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cache,
            downlink,
            dispatcher,
            metrics,
            audit,
            queue,
        })
    }

    /// Audit sink.
    pub fn audit(&self) -> &Arc<dyn AuditSink> {
        &self.audit
    }

    /// Downlink egress.
    pub fn downlink(&self) -> &Arc<Downlink> {
        &self.downlink
    }

    /// Off-hours queue.
    pub fn queue(&self) -> &Arc<OffHoursQueue> {
        &self.queue
    }

    /// `client_ref` of a recorded cancel or replace request; zero when unknown.
    pub fn request_client_ref(&self, request_id: u64) -> u32 {
        self.cache.request_origin(request_id).1
    }

    /// The new order has been sent to order: record the route stickiness and reply `OrderStatus New` (except orders account already rejected itself).
    ///
    /// For an order of the off-hours queue this closes its `Releasing` entry as released.
    pub fn order_forwarded(&self, fa: &FullAccount, order_id: u64, endpoint: u32) {
        let downlink = &self.downlink;
        let acked = self.cache.with_order(fa, order_id, |r| {
            r.route_endpoint = endpoint;
            if r.ord_status == OrdStatus::PendingNew {
                r.ord_status = OrdStatus::New;
            }
            if r.ord_status == OrdStatus::Rejected {
                return (true, None);
            }
            let (target, client_ref) = reply_target(r);
            downlink.order_status_to(
                target,
                r.full_account,
                r.order_id,
                &r.client_order_id,
                client_ref,
                OrdStatus::New,
                None,
                "accepted",
            );
            (true, Some(r.account_wide))
        });
        match acked {
            Some(Some(account_wide)) => {
                Metrics::inc(&self.metrics.forwarded);
                let released = account_wide && self.queue.on_forwarded(order_id, endpoint);
                let mut event = AuditEvent::now(AUDIT_SERVICE, audit_kind::ORDER_ACCEPTED)
                    .account(*fa)
                    .order(order_id);
                if released {
                    Metrics::inc(&self.metrics.queue_released);
                    debug!("account.queue: order.released acct={fa} oid={order_id} endpoint={endpoint}");
                    event = event.detail(json!({ "stage": "release" }));
                }
                self.audit.record(event);
            }
            Some(None) => debug!("account.notify: forwarded.after.reject oid={order_id}"),
            None => warn!("account.notify: forwarded.order.missing acct={fa} oid={order_id}"),
        }
    }

    /// An id-assigned new order was rejected: close it out and notify the client; when `release` is set, also send a quota release to the shard.
    ///
    /// Does nothing for an already closed-out order (returns `false`).
    ///
    /// An order of the off-hours queue rejected during its release gets the text
    /// `release: <text>`, and its entry is closed as rejected.
    pub fn reject_order(
        &self,
        fa: &FullAccount,
        order_id: u64,
        code: RejectCode,
        text: &str,
        release: Option<ReleaseReason>,
    ) -> bool {
        let downlink = &self.downlink;
        let in_release = self.queue.state_of(order_id) == Some(EntryState::Releasing);
        let text = if in_release {
            format!("{RELEASE_REJECT_PREFIX}{text}")
        } else {
            text.to_string()
        };
        let text = text.as_str();
        let rejected = self
            .cache
            .with_order(fa, order_id, |r| {
                if r.is_terminal() {
                    return (false, false);
                }
                r.ord_status = OrdStatus::Rejected;
                r.leaves_qty = 0;
                r.reject_code = code.as_u16();
                let (target, client_ref) = reply_target(r);
                downlink.order_status_to(
                    target,
                    r.full_account,
                    r.order_id,
                    &r.client_order_id,
                    client_ref,
                    OrdStatus::Rejected,
                    Some(code),
                    text,
                );
                (true, true)
            })
            .unwrap_or(false);
        if in_release && self.queue.on_rejected(order_id, code.as_u16(), text) {
            Metrics::inc(&self.metrics.queue_release_rejected);
        }
        if !rejected {
            debug!(
                "account.notify: reject.skipped acct={fa} oid={order_id} code={}",
                code.as_u16()
            );
            return false;
        }
        Metrics::inc(&self.metrics.orders_rejected);
        info!(
            "account.notify: order.rejected acct={fa} oid={order_id} code={} text=\"{text}\"",
            code.as_u16()
        );
        let detail = if in_release {
            json!({ "code": code.as_u16(), "text": text, "stage": "release" })
        } else {
            json!({ "code": code.as_u16(), "text": text })
        };
        self.audit.record(
            AuditEvent::now(AUDIT_SERVICE, audit_kind::ORDER_REJECTED)
                .account(*fa)
                .order(order_id)
                .detail(detail),
        );
        if let Some(reason) = release {
            let change = Change::ReleaseQuota {
                account_key: AccountKey::from(fa),
                order_id,
                reason,
            };
            if self.dispatcher.route_single(change).is_err() {
                debug!("account.notify: release.unrouted acct={fa} oid={order_id}");
            }
        }
        true
    }

    /// An order the off-hours queue took: write it to the order cache and answer the session
    /// that sent it with `OrderStatus PendingNew` (`'A'`), `text`, and the request's
    /// `client_ref`. Run while the queue holds the entry, so its release cannot overtake it.
    pub fn order_queued(&self, rec: OrderRecord, text: &str, detail: serde_json::Value) {
        let (fa, order_id, session) = (rec.full_account, rec.order_id, rec.session_id);
        self.downlink.order_status(
            session,
            fa,
            order_id,
            &rec.client_order_id,
            rec.client_ref,
            OrdStatus::PendingNew,
            None,
            text,
        );
        self.cache.insert_new(rec);
        Metrics::inc(&self.metrics.queue_accepted);
        self.audit.record(
            AuditEvent::now(AUDIT_SERVICE, audit_kind::ORDER_QUEUED)
                .account(fa)
                .session(session)
                .order(order_id)
                .detail(detail),
        );
    }

    /// A queued order ended in the queue (`Canceled` or `Expired`): close it in the order cache
    /// and send the status with `text` to every session of the account. Return `false` without
    /// a notice when the order is missing or already closed.
    pub fn queue_closed(
        &self,
        fa: &FullAccount,
        order_id: u64,
        status: OrdStatus,
        text: &str,
        kind: &'static str,
    ) -> bool {
        let downlink = &self.downlink;
        let closed = self
            .cache
            .with_order(fa, order_id, |r| {
                if r.is_terminal() {
                    return (false, false);
                }
                r.ord_status = status;
                r.leaves_qty = 0;
                let (target, client_ref) = reply_target(r);
                downlink.order_status_to(
                    target,
                    r.full_account,
                    r.order_id,
                    &r.client_order_id,
                    client_ref,
                    status,
                    None,
                    text,
                );
                (true, true)
            })
            .unwrap_or(false);
        if closed {
            self.audit.record(
                AuditEvent::now(AUDIT_SERVICE, kind)
                    .account(*fa)
                    .order(order_id)
                    .detail(json!({ "text": text })),
            );
        }
        closed
    }

    /// End a waiting queue entry with `rec` (`CANCELED` or `EXPIRED`): store it, close the order
    /// in the order cache with `status` and send that status with `text` to every session of
    /// the account ([`OrderNotices::queue_closed`]), then tell the account's risk engine
    /// ([`Change::QueueWithdrawn`]).
    pub fn close_queued(
        &self,
        fa: &FullAccount,
        rec: QueueRecord,
        status: OrdStatus,
        text: &str,
        kind: &'static str,
    ) -> Result<(), QueueError> {
        let order_id = rec.order_id().unwrap_or(0);
        self.queue
            .record_then(rec, || self.queue_closed(fa, order_id, status, text, kind))?;
        let reason = if status == OrdStatus::Canceled {
            "canceled"
        } else {
            "expired"
        };
        let change = Change::QueueWithdrawn {
            account_key: AccountKey::from(fa),
            order_id,
            reason: reason.to_string(),
        };
        if self.dispatcher.route_single(change).is_err() {
            debug!("account.notify: withdraw.unrouted acct={fa} oid={order_id}");
        }
        Ok(())
    }

    /// Expire an order waiting in the queue for an operator (`/admin/queue/expire`): `EXPIRED`
    /// with reason `operator`, the order closed as `Expired`, and
    /// `expired in queue: operator` to every session of the account. Return its entry as it
    /// was.
    pub fn expire_queued(&self, order_id: u64) -> Result<QueueEntry, QueueAdminError> {
        if !self.queue.is_enabled() {
            return Err(QueueAdminError::Disabled);
        }
        let entry = self.queue.entry(order_id).ok_or(QueueAdminError::NotFound(order_id))?;
        let being_released = || QueueAdminError::Conflict(format!("order {order_id} is being released"));
        if entry.state != EntryState::Queued {
            return Err(being_released());
        }
        let fa = entry.full_account();
        let rec = QueueRecord::Expired(ClosedRecord {
            order_id,
            reason: EXPIRED_BY_OPERATOR.to_string(),
            at_us: unix_us(self.queue.now()),
        });
        match self.close_queued(
            &fa,
            rec,
            OrdStatus::Expired,
            &expired_text(EXPIRED_BY_OPERATOR),
            audit_kind::ORDER_QUEUE_EXPIRED,
        ) {
            Ok(()) => {
                Metrics::inc(&self.metrics.queue_expired);
                info!(
                    "account.queue: order.expired.in.queue acct={fa} oid={order_id} rsn={EXPIRED_BY_OPERATOR} state={}",
                    entry.state
                );
                Ok(entry)
            }
            Err(QueueError::Book(_)) => Err(being_released()),
            Err(QueueError::Disabled) => Err(QueueAdminError::Disabled),
            Err(e) => Err(QueueAdminError::Failed(e.to_string())),
        }
    }

    /// A queued order was amended in place: send its queued status with `text` to every session
    /// of the account and audit the change.
    pub fn queue_amended(&self, rec: &OrderRecord, text: &str, detail: serde_json::Value) {
        self.order_status_notice(rec, text);
        self.audit.record(
            AuditEvent::now(AUDIT_SERVICE, audit_kind::ORDER_QUEUE_AMENDED)
                .account(rec.full_account)
                .order(rec.order_id)
                .detail(detail),
        );
    }

    /// Send the current status of an order with `text` to where its statuses go.
    pub fn order_status_notice(&self, rec: &OrderRecord, text: &str) {
        let (target, client_ref) = reply_target(rec);
        self.downlink.order_status_to(
            target,
            rec.full_account,
            rec.order_id,
            &rec.client_order_id,
            client_ref,
            rec.ord_status,
            None,
            text,
        );
    }

    /// A new order rejected before id assignment (gate): only notify the client. The status
    /// carries no order ID and no ClOrdID, only the request's `client_ref`.
    pub fn reject_unassigned(&self, session_id: u64, fa: FullAccount, client_ref: u32, code: RejectCode, text: &str) {
        Metrics::inc(&self.metrics.orders_rejected);
        debug!(
            "account.notify: order.gate.rejected acct={fa} ref={client_ref} code={} text=\"{text}\"",
            code.as_u16()
        );
        self.downlink
            .order_status(session_id, fa, 0, "", client_ref, OrdStatus::Rejected, Some(code), text);
        self.audit.record(
            AuditEvent::now(AUDIT_SERVICE, audit_kind::ORDER_REJECTED)
                .account(fa)
                .session(session_id)
                .detail(json!({ "code": code.as_u16(), "text": text, "client_ref": client_ref })),
        );
    }

    /// A cancel/replace request was rejected: notify the client with `Reject` (echoing
    /// `client_ref`); for a replace, also send a quota restore to the shard.
    ///
    /// `client_order_id` is the request's ClOrdID, empty when the request was rejected before
    /// one was assigned; it only goes to the log.
    #[allow(clippy::too_many_arguments)]
    pub fn reject_request(
        &self,
        session_id: u64,
        client_ref: u32,
        kind: RequestKind,
        fa: &FullAccount,
        client_order_id: &str,
        orig_order_id: u64,
        code: RejectCode,
        text: &str,
        restore: bool,
    ) {
        Metrics::inc(&self.metrics.lifecycle_rejected);
        let ref_msg = match kind {
            RequestKind::Cancel => MsgType::Cancel,
            RequestKind::Replace => MsgType::Replace,
        };
        info!(
            "account.notify: request.rejected kind={kind:?} acct={fa} ref={client_ref} clordid={client_order_id} code={} text=\"{text}\"",
            code.as_u16()
        );
        self.downlink.reject(session_id, code, ref_msg, client_ref, text);
        if restore && kind == RequestKind::Replace && orig_order_id != 0 {
            let change = Change::ReplaceQuotaRestore {
                account_key: AccountKey::from(fa),
                orig_order_id,
                reason: text.to_string(),
            };
            if self.dispatcher.route_single(change).is_err() {
                debug!("account.notify: restore.unrouted acct={fa} oid={orig_order_id}");
            }
        }
    }
}

/// Extracts a reject code from a downstream reject reason: used when the text starts with `K` (or `E`) followed by four digits, otherwise `fallback` is used.
pub fn reject_code_from_text(text: &str, fallback: RejectCode) -> RejectCode {
    let t = text.trim_start();
    let digits = t.strip_prefix('K').or_else(|| t.strip_prefix('E')).unwrap_or("");
    digits
        .get(..4)
        .filter(|d| d.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|d| d.parse::<u16>().ok())
        .and_then(RejectCode::from_u16)
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order_cache::tests::{fa, sample};
    use crate::wal::{WalHandle, ORDER_WAL_MAGIC};
    use kunlun_common::audit::NoopAuditSink;

    pub(crate) fn notices() -> (Arc<OrderNotices>, Arc<OrderCache>, Arc<Metrics>) {
        let metrics = Arc::new(Metrics::default());
        let cache = Arc::new(OrderCache::new(Arc::new(WalHandle::disabled("order", ORDER_WAL_MAGIC))));
        let (down, _rx) = Downlink::new(16, metrics.clone());
        let (dispatcher, _shards) =
            crate::risk::build_shards(&kunlun_common::customer::FileClientRepository::default(), 1, 4);
        (
            OrderNotices::new(
                cache.clone(),
                down,
                dispatcher,
                metrics.clone(),
                Arc::new(NoopAuditSink),
                Arc::new(OffHoursQueue::disabled()),
            ),
            cache,
            metrics,
        )
    }

    #[test]
    fn reject_is_idempotent() {
        let (n, cache, metrics) = notices();
        cache.insert_new(sample(1, "c1"));
        assert!(n.reject_order(&fa(1), 1, RejectCode::ForwardDropped, "x", Some(ReleaseReason::Dropped)));
        assert!(!n.reject_order(&fa(1), 1, RejectCode::ForwardDropped, "x", None));
        assert_eq!(Metrics::get(&metrics.orders_rejected), 1);
        let rec = cache.get(&fa(1), 1).unwrap();
        assert_eq!((rec.ord_status, rec.reject_code), (OrdStatus::Rejected, 6005));
    }

    #[test]
    fn forwarded_after_reject_does_not_ack() {
        let (n, cache, metrics) = notices();
        cache.insert_new(sample(1, "c1"));
        n.reject_order(&fa(1), 1, RejectCode::ForwardDropped, "x", None);
        n.order_forwarded(&fa(1), 1, 99);
        assert_eq!(Metrics::get(&metrics.forwarded), 0);
        assert_eq!(cache.get(&fa(1), 1).unwrap().route_endpoint, 99);
        cache.insert_new(sample(2, "c2"));
        n.order_forwarded(&fa(1), 2, 99);
        assert_eq!(Metrics::get(&metrics.forwarded), 1);
        assert_eq!(cache.get(&fa(1), 2).unwrap().ord_status, OrdStatus::New);
    }

    #[test]
    fn replies_echo_the_client_ref_of_the_request() {
        use kunlun_common::wire::link::{DownBody, Target};
        let metrics = Arc::new(Metrics::default());
        let cache = Arc::new(OrderCache::new(Arc::new(WalHandle::disabled("order", ORDER_WAL_MAGIC))));
        let (down, mut rx) = Downlink::new(16, metrics.clone());
        let (dispatcher, _shards) =
            crate::risk::build_shards(&kunlun_common::customer::FileClientRepository::default(), 1, 4);
        let n = OrderNotices::new(
            cache.clone(),
            down,
            dispatcher,
            metrics,
            Arc::new(NoopAuditSink),
            Arc::new(OffHoursQueue::disabled()),
        );
        let mut rec = sample(1, "Nrcrr9idbTdz");
        rec.client_ref = 41;
        cache.insert_new(rec);

        n.order_forwarded(&fa(1), 1, 9);
        let msg = rx.try_recv().unwrap();
        assert_eq!(msg.target, Target::Session(7));
        let DownBody::OrderStatus(s) = msg.body else {
            panic!("expected an order status");
        };
        assert_eq!(
            (s.order_id, s.client_order_id.as_str(), s.client_ref, s.ord_status),
            (1, "Nrcrr9idbTdz", 41, OrdStatus::New)
        );

        n.reject_unassigned(8, fa(1), 42, RejectCode::InvalidQuantity, "qty");
        let DownBody::OrderStatus(s) = rx.try_recv().unwrap().body else {
            panic!("expected an order status");
        };
        assert_eq!(
            (s.order_id, s.client_order_id.as_str(), s.client_ref, s.ord_status),
            (0, "", 42, OrdStatus::Rejected)
        );

        n.reject_request(
            8,
            43,
            RequestKind::Cancel,
            &fa(1),
            "",
            1,
            RejectCode::OrderAlreadyClosed,
            "closed",
            false,
        );
        let DownBody::Reject(r) = rx.try_recv().unwrap().body else {
            panic!("expected a reject");
        };
        assert_eq!(
            (r.client_ref, r.ref_msg_type, r.code),
            (43, MsgType::Cancel.as_u8(), RejectCode::OrderAlreadyClosed.as_u16())
        );
    }

    #[test]
    fn reject_code_parsing() {
        assert_eq!(
            reject_code_from_text("K5003 unknown_symbol", RejectCode::Internal),
            RejectCode::UnknownSymbol
        );
        assert_eq!(
            reject_code_from_text("E6003 down", RejectCode::Internal),
            RejectCode::DownstreamUnavailable
        );
        assert_eq!(
            reject_code_from_text("K9999 nope", RejectCode::ForwardDropped),
            RejectCode::ForwardDropped
        );
        assert_eq!(
            reject_code_from_text("engine down", RejectCode::ForwardDropped),
            RejectCode::ForwardDropped
        );
    }
}
