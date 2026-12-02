//! New order intake: static gate checks -> off-hours queue decision -> direct path or queue.
//!
//! - **Direct**: dispatch checks (halt, downstream, risk readiness) -> assign order id and
//!   ClOrdID -> write cache (before entering the shard) -> route to shard by account.
//! - **Queue**: the market's operational halt (a halted market takes no order; a schedule halt
//!   of system does not count) -> order type (day limit orders, and day market orders when the
//!   market accepts them) -> trading units -> queue limits -> assign order id and the ClOrdID
//!   of the release day -> risk pre-check on the account's shard with the account's other
//!   queued orders (`check_queued`, reserving nothing) -> store `QUEUED` (synced) -> write cache
//!   as `PendingNew` -> `OrderStatus PendingNew` with
//!   `queued release_at=<RFC 3339> day=<YYYYMMDD>` to the session. The order reaches no
//!   downstream until its release, which needs no order link at this point.
//! - **Beyond the horizon**: `OrderStatus Rejected` with 5009.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::json;

use kunlun_common::clordid::ClOrdIdKind;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::{OrdStatus, OrdType, TimeInForce};
use kunlun_common::risk_management::Change;
use kunlun_common::wire::client::NewOrder;
use kunlun_common::wire::order::OrderNew;
use tracing::{debug, info, warn};

use super::OrderIntake;
use crate::metrics::Metrics;
use crate::order_cache::OrderRecord;
use crate::queue::{queued_text, unix_us, CheckVerdict, Decision, QueueError, QueuedRecord, ReleaseSlot};
use crate::util::now_us;

/// Time the intake waits for the shard's verdict on the risk pre-check of a queued order.
const QUEUE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// `text` of the 5009 rejection of an order type the queue does not take.
pub const NOT_QUEUEABLE_TEXT: &str = "market closed: only day limit orders are queued";
/// `text` of the 5009 rejection of an order whose release lies beyond `max_wait_days`.
pub const BEYOND_HORIZON_TEXT: &str = "market closed: next release beyond queue horizon";

impl OrderIntake {
    /// Accepts a new order; on rejection replies `OrderStatus Rejected` downlink over K4, echoing `client_ref`.
    pub async fn new_order(&self, session_id: u64, order: NewOrder, raw: &[u8]) {
        let fa = order.full_account;
        let market = match self.gate.check_static(session_id, &order, raw) {
            Ok(m) => m,
            Err(rej) => {
                self.notices
                    .reject_unassigned(session_id, fa, order.client_ref, rej.code, &rej.text);
                return;
            }
        };
        match self.queue.decide(market) {
            (Decision::Direct, _) => self.new_order_direct(session_id, order, market).await,
            (Decision::Queue(slot), now) => self.new_order_queued(session_id, order, slot, now).await,
            (Decision::BeyondHorizon, _) => {
                Metrics::inc(&self.metrics.queue_type_rejected);
                self.notices.reject_unassigned(
                    session_id,
                    fa,
                    order.client_ref,
                    RejectCode::MarketHalted,
                    BEYOND_HORIZON_TEXT,
                );
            }
        }
    }

    async fn new_order_direct(&self, session_id: u64, order: NewOrder, market: Option<Market>) {
        let fa = order.full_account;
        if let Err(rej) = self.gate.check_dispatchable(market) {
            self.notices
                .reject_unassigned(session_id, fa, order.client_ref, rej.code, &rej.text);
            return;
        }
        let order_id = match self.ids.next(self.id_wait).await {
            Ok(id) => id,
            Err(e) => {
                warn!("account.intake: order.id.unavailable acct={fa} err=\"{e}\"");
                self.notices.reject_unassigned(
                    session_id,
                    fa,
                    order.client_ref,
                    RejectCode::ServiceNotReady,
                    "order id unavailable",
                );
                return;
            }
        };
        let client_order_id = self.clordids.assign(ClOrdIdKind::New, order_id);
        let rec = record(
            &order,
            order_id,
            client_order_id.clone(),
            market,
            session_id,
            false,
            now_us(),
        );
        self.cache.insert_new(rec);
        Metrics::inc(&self.metrics.orders_accepted);
        debug!(
            "account.intake: order.accepted acct={fa} oid={order_id} clordid={client_order_id} ref={} sym={} qty={}",
            order.client_ref, order.symbol, order.qty
        );
        let change = Change::from_new_order(OrderNew::from_client(order_id, client_order_id, &order), session_id);
        if self.dispatcher.route_single(change).is_err() {
            self.notices.reject_order(
                &fa,
                order_id,
                RejectCode::ServiceNotReady,
                "account not mapped to a shard",
                None,
            );
        }
    }

    async fn new_order_queued(&self, session_id: u64, order: NewOrder, slot: ReleaseSlot, now: DateTime<Utc>) {
        let fa = order.full_account;
        let market = slot.market;
        let refuse = |code: RejectCode, text: &str| {
            self.notices
                .reject_unassigned(session_id, fa, order.client_ref, code, text)
        };
        if let Err(rej) = self.gate.check_market_open(Some(market)) {
            refuse(rej.code, &rej.text);
            return;
        }
        let accepts_market = self
            .queue
            .schedule()
            .get(market)
            .is_some_and(|s| s.accepts_market_orders());
        let queueable = order.tif == TimeInForce::Day && (order.ord_type == OrdType::Limit || accepts_market);
        if !queueable {
            Metrics::inc(&self.metrics.queue_type_rejected);
            refuse(RejectCode::MarketHalted, NOT_QUEUEABLE_TEXT);
            return;
        }
        if let Err(rej) = self.gate.check_units(
            market,
            &order.symbol,
            order.side,
            order.ord_type,
            &order.price,
            order.qty,
        ) {
            refuse(rej.code, &rej.text);
            return;
        }
        if let Err(full) = self.queue.check_room(&fa) {
            Metrics::inc(&self.metrics.queue_full_rejected);
            refuse(RejectCode::RateLimited, &full.to_string());
            return;
        }
        let order_id = match self.ids.next(self.id_wait).await {
            Ok(id) => id,
            Err(e) => {
                warn!("account.intake: order.id.unavailable acct={fa} err=\"{e}\"");
                refuse(RejectCode::ServiceNotReady, "order id unavailable");
                return;
            }
        };
        // A queued order joins the tail of an interval already releasing: its release is its arrival.
        let release_at = slot.release_at.max(now);
        let clordid_day = self.queue.clordid_day(release_at);
        let client_order_id = self.clordids.assign_for_day(ClOrdIdKind::New, order_id, clordid_day);
        let mut checked = OrderNew::from_client(order_id, client_order_id.clone(), &order);
        checked.market = Some(market);
        if let Err((code, text)) = self.check_queued_risk(checked, None).await {
            info!(
                "account.queue: order.risk.refused acct={fa} oid={order_id} code={} text=\"{text}\"",
                code.as_u16()
            );
            refuse(code, &text);
            return;
        }
        let rec = record(
            &order,
            order_id,
            client_order_id.clone(),
            Some(market),
            session_id,
            true,
            now_us(),
        );
        let release_text = self
            .queue
            .schedule()
            .get(market)
            .map_or_else(|| release_at.to_rfc3339(), |s| s.local_text(release_at));
        let day = slot.day_key();
        let text = queued_text(&release_text, day);
        let queued = QueuedRecord {
            order: rec.clone(),
            seq: 0,
            arrival_us: unix_us(now),
            release_at_us: unix_us(release_at),
            target_day: day,
            clordid_day,
            key_fp: self.clordids.key_fp(),
        };
        let notices = &self.notices;
        let admitted = self.queue.admit(queued, |q| {
            notices.order_queued(
                rec,
                &text,
                json!({ "market": market.as_str(), "release_at": release_text, "day": day, "seq": q.seq }),
            );
        });
        match admitted {
            Ok((seq, ())) => {
                info!(
                    "account.queue: order.queued acct={fa} oid={order_id} clordid={client_order_id} mkt={market} sym={} side={:?} qty={} px={} release.at={release_text} day={day} seq={seq} depth={}",
                    order.symbol,
                    order.side,
                    order.qty,
                    order.price,
                    self.queue.depth(market)
                );
            }
            Err(QueueError::Full(e)) => {
                Metrics::inc(&self.metrics.queue_full_rejected);
                refuse(RejectCode::RateLimited, &e);
            }
            Err(e) => {
                warn!("account.queue: order.queue.failed acct={fa} oid={order_id} err=\"{e}\"");
                refuse(RejectCode::ServiceNotReady, "off-hours queue unavailable");
            }
        }
    }

    /// Risk pre-check of `order` as the queue would hold it, on its account's shard, with the
    /// account's other queued orders (without the order `except`, the one being amended).
    pub(crate) async fn check_queued_risk(&self, order: OrderNew, except: Option<u64>) -> CheckVerdict {
        let (fa, order_id) = (order.full_account, order.order_id);
        let exposure = self.queue.exposure(&fa, except);
        let verdict = self.queue.expect_check(order_id);
        if self
            .dispatcher
            .route_single(Change::queue_check(order, exposure))
            .is_err()
        {
            self.queue.forget_check(order_id);
            return Err((RejectCode::ServiceNotReady, "account not mapped to a shard".to_string()));
        }
        match tokio::time::timeout(QUEUE_CHECK_TIMEOUT, verdict).await {
            Ok(Ok(v)) => v,
            _ => {
                self.queue.forget_check(order_id);
                warn!(
                    "account.queue: risk.check.unanswered acct={fa} oid={order_id} wait.ms={}",
                    QUEUE_CHECK_TIMEOUT.as_millis()
                );
                Err((RejectCode::ServiceNotReady, "risk check unavailable".to_string()))
            }
        }
    }
}

/// Order record of a new order: `PendingNew`, not yet forwarded.
fn record(
    order: &NewOrder,
    order_id: u64,
    client_order_id: String,
    market: Option<Market>,
    session_id: u64,
    account_wide: bool,
    now: u64,
) -> OrderRecord {
    OrderRecord {
        order_id,
        full_account: order.full_account,
        client_order_id,
        client_ref: order.client_ref,
        market,
        symbol: order.symbol.clone(),
        side: order.side,
        ord_type: order.ord_type,
        tif: order.tif,
        price: order.price,
        qty: order.qty,
        cum_qty: 0,
        leaves_qty: order.qty,
        avg_px: None,
        ord_status: OrdStatus::PendingNew,
        session_id,
        account_wide,
        route_endpoint: 0,
        reject_code: 0,
        created_us: now,
        updated_us: now,
    }
}
