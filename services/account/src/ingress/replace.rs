//! Replace intake: look up the original order by `order_id` -> gate and replace-content checks -> assign request id and ClOrdID -> write cache -> enter shard.
//!
//! Whether a market supports replace is decided by order (it replies 35=9 when unsupported); account only checks the sanity of the new price and quantity.
//!
//! An order the off-hours queue holds is answered inside account, by the market's
//! `replace` policy:
//!
//! | Policy | Waiting in the queue |
//! |---|---|
//! | `follow_market`, market without replace (A-shares) | `Reject` 5008 `replace not supported in this market; cancel and resubmit`, as after the open |
//! | `reject` | `Reject` 5008 `queued orders cannot be amended; cancel and resubmit` |
//! | `allow`, or `follow_market` in a market with replace | Amended in place |
//!
//! While its release is in progress the answer is `Reject` 6000
//! `order is being released; retry`; retried after the release, the request takes the path
//! above to order.
//!
//! An amendment in place passes the operational halt, the replace-content checks, the trading
//! units of the market, and the risk pre-check (`check_queued`) with the account's other queued
//! orders; then the store gets `AMENDED` (synced), the order cache the new price or quantity,
//! and every session of the account `OrderStatus PendingNew` with
//! `queued release_at=<RFC 3339> day=<YYYYMMDD> replaced` and `client_ref` zero. A new price
//! or a larger quantity takes a later arrival sequence number (the tail of its release, or of
//! the release in progress); a smaller quantity keeps the order's place. No request ID, no
//! ClOrdID, and no order service.

use kunlun_common::clordid::ClOrdIdKind;
use kunlun_common::error::RejectCode;
use kunlun_common::risk_management::Change;
use kunlun_common::wire::client::Replace;
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::order::{OrderNew, OrderReplace};
use serde_json::json;
use tracing::{info, warn};

use super::cancel::{Queued, BEING_RELEASED_TEXT};
use super::OrderIntake;
use crate::config::ReplacePolicy;
use crate::metrics::Metrics;
use crate::order_cache::{OrderRecord, RequestKind, RequestRecord};
use crate::queue::store::AmendedRecord;
use crate::queue::{from_unix_us, queued_text, unix_us, QueueError, QueueRecord, REPLACED_SUFFIX};
use crate::util::now_us;

impl OrderIntake {
    /// Accepts a replace; on rejection replies `Reject` downlink over K4, echoing `client_ref`.
    pub async fn replace(&self, session_id: u64, replace: Replace) {
        let fa = replace.full_account;
        let client_ref = replace.client_ref;
        let reject = |code: RejectCode, text: &str, orig: u64, cl: &str| {
            self.notices.reject_request(
                session_id,
                client_ref,
                RequestKind::Replace,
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
        let Some(orig) = self.cache.get(&fa, replace.order_id) else {
            reject(RejectCode::OrderNotFound, "original order not found", 0, "");
            return;
        };
        match self.queued(&orig) {
            Queued::Waiting => {
                if let Err((code, text)) = self.amend_queued(&orig, replace.change).await {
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
        if let Err(rej) = self
            .gate
            .check_lifecycle(&fa, &orig)
            .and_then(|_| self.gate.check_replace_change(&orig, &replace.change))
        {
            reject(rej.code, &rej.text, orig.order_id, "");
            return;
        }
        let request_id = match self.ids.next(self.id_wait).await {
            Ok(id) => id,
            Err(e) => {
                warn!("account.intake: replace.id.unavailable acct={fa} err=\"{e}\"");
                reject(RejectCode::ServiceNotReady, "order id unavailable", orig.order_id, "");
                return;
            }
        };
        let cl = self.clordids.assign(ClOrdIdKind::Replace, request_id);
        self.cache.insert_request(RequestRecord {
            request_id,
            kind: RequestKind::Replace,
            orig_order_id: orig.order_id,
            full_account: fa,
            client_order_id: cl.clone(),
            client_ref,
            session_id,
            created_us: now_us(),
        });
        let msg = OrderReplace {
            order_id: request_id,
            orig_order_id: orig.order_id,
            full_account: fa,
            client_order_id: cl.clone(),
            orig_client_order_id: orig.client_order_id.clone(),
            change: replace.change,
        };
        if self
            .dispatcher
            .route_single(Change::from_replace(msg, session_id))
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
        Metrics::inc(&self.metrics.replaces_accepted);
    }

    /// `text` of the 5008 rejection of a replace of a queued order its market's policy does not
    /// amend; `None` when the policy amends it in place.
    fn queued_replace_refusal(&self, orig: &OrderRecord) -> Option<&'static str> {
        let schedules = self.queue.schedule();
        let schedule = orig.market.and_then(|m| schedules.get(m));
        match schedule.map(|s| (s.replace_policy(), s.replace_supported())) {
            Some((ReplacePolicy::Allow, _) | (ReplacePolicy::FollowMarket, true)) => None,
            Some((ReplacePolicy::FollowMarket, false)) => {
                Some("replace not supported in this market; cancel and resubmit")
            }
            _ => Some("queued orders cannot be amended; cancel and resubmit"),
        }
    }

    /// Amend an order waiting in the queue in place; the error is the rejection of the request.
    async fn amend_queued(&self, orig: &OrderRecord, change: ReplaceChange) -> Result<(), (RejectCode, String)> {
        if let Some(text) = self.queued_replace_refusal(orig) {
            return Err((RejectCode::ReplaceNotSupported, text.to_string()));
        }
        let refused = |rej: crate::gate::GateReject| (rej.code, rej.text);
        self.gate.check_market_open(orig.market).map_err(refused)?;
        self.gate.check_replace_change(orig, &change).map_err(refused)?;
        let (price, qty) = match change {
            ReplaceChange::Price(p) => (p, orig.qty),
            ReplaceChange::Qty(q) => (orig.price, q),
        };
        if let Some(m) = orig.market {
            self.gate
                .check_units(m, &orig.symbol, orig.side, orig.ord_type, &price, qty)
                .map_err(refused)?;
        }
        let (fa, order_id) = (orig.full_account, orig.order_id);
        let checked = OrderNew {
            order_id,
            full_account: fa,
            client_order_id: orig.client_order_id.clone(),
            market: orig.market,
            symbol: orig.symbol.clone(),
            side: orig.side,
            ord_type: orig.ord_type,
            tif: orig.tif,
            price,
            qty,
        };
        self.check_queued_risk(checked, Some(order_id)).await?;
        let being_released = || (RejectCode::ServiceNotReady, BEING_RELEASED_TEXT.to_string());
        let entry = self.queue.entry(order_id).ok_or_else(being_released)?;
        let now = self.queue.now();
        let price_changed = !price.eq_value(&orig.price);
        // A new price or a larger quantity loses the order's place; a smaller one keeps it.
        let to_tail = price_changed || qty > orig.qty;
        let seq = if to_tail { self.queue.alloc_seq() } else { None };
        let release_at_us = to_tail
            .then(|| entry.queued.release_at_us.max(unix_us(now)))
            .filter(|at| *at != entry.queued.release_at_us);
        let rec = QueueRecord::Amended(AmendedRecord {
            order_id,
            price: price_changed.then_some(price),
            qty: (qty != orig.qty).then_some(qty),
            seq,
            release_at_us,
            target_day: None,
            updated_us: unix_us(now),
        });
        let release_at = from_unix_us(release_at_us.unwrap_or(entry.queued.release_at_us));
        let schedules = self.queue.schedule();
        let release_text = orig
            .market
            .and_then(|m| schedules.get(m))
            .map_or_else(|| release_at.to_rfc3339(), |s| s.local_text(release_at));
        let text = format!(
            "{}{REPLACED_SUFFIX}",
            queued_text(&release_text, entry.queued.target_day)
        );
        let detail = json!({ "price": price, "qty": qty, "seq": seq.unwrap_or(entry.queued.seq), "release_at": release_text, "to_tail": to_tail });
        let (cache, notices) = (&self.cache, &self.notices);
        let apply = || {
            let amended = cache.update(&fa, order_id, |r| {
                r.price = price;
                r.qty = qty;
                r.leaves_qty = qty.saturating_sub(r.cum_qty);
                true
            });
            if let Some(r) = amended {
                notices.queue_amended(&r, &text, detail);
            }
        };
        match self.queue.record_then(rec, apply) {
            Ok(_) => {
                Metrics::inc(&self.metrics.queue_amended);
                Metrics::inc(&self.metrics.replaces_accepted);
                info!("account.queue: order.amended.in.queue acct={fa} oid={order_id} px={price} qty={qty} tail={to_tail} release.at={release_text}");
                Ok(())
            }
            Err(QueueError::Book(_)) => Err(being_released()),
            Err(e) => {
                warn!("account.queue: amend.failed acct={fa} oid={order_id} err=\"{e}\"");
                Err((RejectCode::ServiceNotReady, "off-hours queue unavailable".to_string()))
            }
        }
    }
}
