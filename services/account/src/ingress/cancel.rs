//! Cancel intake: look up the original order by `order_id` -> gate -> assign request id and ClOrdID -> write cache -> enter shard.
//!
//! An order the off-hours queue holds is canceled inside account:
//!
//! | Queue entry | Handling |
//! |---|---|
//! | `Queued` | Store `CANCELED` (synced), close the order as `Canceled`, and send `OrderStatus Canceled` (`'4'`, `canceled in queue`) to every session of the account; the risk engine hears of it (`release_queued`). No request ID, no ClOrdID, no risk check, and no order service |
//! | `Releasing` | `Reject` 6000 (`order is being released; retry`): retried once the release is done, the cancel takes the path below |
//! | None | The path below |

use kunlun_common::audit::kind as audit_kind;
use kunlun_common::clordid::ClOrdIdKind;
use kunlun_common::error::RejectCode;
use kunlun_common::order_types::OrdStatus;
use kunlun_common::risk_management::Change;
use kunlun_common::wire::client::Cancel;
use kunlun_common::wire::order::OrderCancel;
use tracing::{info, warn};

use super::OrderIntake;
use crate::metrics::Metrics;
use crate::order_cache::{OrderRecord, RequestKind, RequestRecord};
use crate::queue::store::ClosedRecord;
use crate::queue::{unix_us, EntryState, QueueError, QueueRecord, CANCELED_TEXT};
use crate::util::now_us;

/// `text` of the 6000 rejection of a request for an order whose release is in progress.
pub const BEING_RELEASED_TEXT: &str = "order is being released; retry";

/// How the queue handles a cancel or replace of an order.
pub(crate) enum Queued {
    /// The order waits in the queue.
    Waiting,
    /// The order's release is in progress.
    Releasing,
    /// The queue does not hold the order.
    No,
}

impl OrderIntake {
    /// Whether the off-hours queue holds `orig`.
    pub(crate) fn queued(&self, orig: &OrderRecord) -> Queued {
        if !orig.account_wide || orig.route_endpoint != 0 || orig.is_terminal() {
            return Queued::No;
        }
        match self.queue.state_of(orig.order_id) {
            Some(EntryState::Queued) => Queued::Waiting,
            Some(EntryState::Releasing) => Queued::Releasing,
            _ => Queued::No,
        }
    }

    /// Accepts a cancel; on rejection replies `Reject` downlink over K4, echoing `client_ref`.
    pub async fn cancel(&self, session_id: u64, cancel: Cancel) {
        let fa = cancel.full_account;
        let client_ref = cancel.client_ref;
        let reject = |code: RejectCode, text: &str, orig: u64, cl: &str| {
            self.notices.reject_request(
                session_id,
                client_ref,
                RequestKind::Cancel,
                &fa,
                cl,
                orig,
                code,
                text,
                false,
            );
        };
        if let Err(rej) = self.gate.check_account(&fa) {
            reject(rej.code, &rej.text, 0, "");
            return;
        }
        let Some(orig) = self.cache.get(&fa, cancel.order_id) else {
            reject(RejectCode::OrderNotFound, "original order not found", 0, "");
            return;
        };
        match self.queued(&orig) {
            Queued::Waiting => {
                if let Err((code, text)) = self.cancel_queued(&orig) {
                    reject(code, &text, orig.order_id, "");
                }
                return;
            }
            Queued::Releasing => {
                reject(RejectCode::ServiceNotReady, BEING_RELEASED_TEXT, orig.order_id, "");
                return;
            }
            Queued::No => {}
        }
        if let Err(rej) = self.gate.check_lifecycle(&fa, &orig) {
            reject(rej.code, &rej.text, orig.order_id, "");
            return;
        }
        let request_id = match self.ids.next(self.id_wait).await {
            Ok(id) => id,
            Err(e) => {
                warn!("account.intake: cancel.id.unavailable acct={fa} err=\"{e}\"");
                reject(RejectCode::ServiceNotReady, "order id unavailable", orig.order_id, "");
                return;
            }
        };
        let cl = self.clordids.assign(ClOrdIdKind::Cancel, request_id);
        self.cache.insert_request(RequestRecord {
            request_id,
            kind: RequestKind::Cancel,
            orig_order_id: orig.order_id,
            full_account: fa,
            client_order_id: cl.clone(),
            client_ref,
            session_id,
            created_us: now_us(),
        });
        let msg = OrderCancel {
            order_id: request_id,
            orig_order_id: orig.order_id,
            full_account: fa,
            client_order_id: cl.clone(),
            orig_client_order_id: orig.client_order_id.clone(),
        };
        if self
            .dispatcher
            .route_single(Change::from_cancel(msg, session_id))
            .is_err()
        {
            reject(
                RejectCode::ServiceNotReady,
                "account not mapped to a shard",
                orig.order_id,
                &cl,
            );
            return;
        }
        Metrics::inc(&self.metrics.cancels_accepted);
    }

    /// Cancel an order waiting in the queue; the error is the rejection of the request.
    fn cancel_queued(&self, orig: &OrderRecord) -> Result<(), (RejectCode, String)> {
        let (fa, order_id) = (orig.full_account, orig.order_id);
        let rec = QueueRecord::Canceled(ClosedRecord {
            order_id,
            reason: "client".to_string(),
            at_us: unix_us(self.queue.now()),
        });
        match self.notices.close_queued(
            &fa,
            rec,
            OrdStatus::Canceled,
            CANCELED_TEXT,
            audit_kind::ORDER_QUEUE_CANCELED,
        ) {
            Ok(_) => {
                Metrics::inc(&self.metrics.queue_canceled);
                Metrics::inc(&self.metrics.cancels_accepted);
                info!(
                    "account.queue: order.canceled.in.queue acct={fa} oid={order_id} depth={}",
                    orig.market.map_or(0, |m| self.queue.depth(m))
                );
                Ok(())
            }
            Err(QueueError::Book(_)) => Err((RejectCode::ServiceNotReady, BEING_RELEASED_TEXT.to_string())),
            Err(e) => {
                warn!("account.queue: cancel.failed acct={fa} oid={order_id} err=\"{e}\"");
                Err((RejectCode::ServiceNotReady, "off-hours queue unavailable".to_string()))
            }
        }
    }
}
