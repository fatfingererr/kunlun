//! Order index: `order_id` -> execution venue, account, original order snapshot, and latest state.
//!
//! Purposes:
//! - New-order idempotency: `order_id` is the unique key for the trading day; retransmissions
//!   are ignored outright.
//! - Cancel/replace: look up the market and engine via `orig_order_id`; orders already in a
//!   terminal state are answered by order itself with 35=9.
//! - Backfilling report fields: when an A-share report lacks the exchange, fill Tag 207 from
//!   the execution venue stored in the index.
//! - Cancel/replace idempotency: detect retransmissions by the request's own `order_id`.
//!
//! State is updated from two sources: intake acceptance (insertions) and the report pipeline
//! ([`OrderIndex::apply`]); on startup it is restored by replaying the journal.

use std::collections::HashMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::engine::{EngineOutput, ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::market::{Market, Price, Venue};
use kunlun_common::wire::order::OrderNew;
use parking_lot::RwLock;

/// Index entry for one order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderEntry {
    /// Order ID
    pub order_id: u64,
    /// Execution venue
    pub venue: Venue,
    /// Account
    pub full_account: FullAccount,
    /// Client order ID of the original order
    pub orig_client_order_id: String,
    /// Client order ID of the most recent request (new order or replace)
    pub client_order_id: String,
    /// Symbol
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Order type
    pub ord_type: OrdType,
    /// Time in force
    pub tif: TimeInForce,
    /// Current order price
    pub price: Price,
    /// Current order quantity
    pub qty: u64,
    /// Cumulative filled quantity
    pub cum_qty: u64,
    /// Remaining quantity
    pub leaves_qty: u64,
    /// Status
    pub ord_status: OrdStatus,
    /// Acceptance time (Unix microseconds)
    pub accepted_us: i64,
}

impl OrderEntry {
    fn from_new(n: &OrderNew, venue: Venue, accepted_us: i64) -> Self {
        Self {
            order_id: n.order_id,
            venue,
            full_account: n.full_account,
            orig_client_order_id: n.client_order_id.clone(),
            client_order_id: n.client_order_id.clone(),
            symbol: n.symbol.clone(),
            side: n.side,
            ord_type: n.ord_type,
            tif: n.tif,
            price: n.price,
            qty: n.qty,
            cum_qty: 0,
            leaves_qty: n.qty,
            ord_status: OrdStatus::PendingNew,
            accepted_us,
        }
    }

    /// Market.
    pub fn market(&self) -> Market {
        self.venue.market
    }
}

#[derive(Debug, Default)]
struct Inner {
    orders: HashMap<u64, OrderEntry>,
    requests: HashMap<u64, Market>,
}

/// Order index (read-heavy, write-light; guarded by a read-write lock).
#[derive(Debug, Default)]
pub struct OrderIndex {
    inner: RwLock<Inner>,
}

impl OrderIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a new order; returns `false` if `order_id` already exists (retransmission).
    pub fn try_insert_new(&self, n: &OrderNew, venue: Venue, accepted_us: i64) -> bool {
        let mut g = self.inner.write();
        if g.orders.contains_key(&n.order_id) {
            return false;
        }
        g.orders.insert(n.order_id, OrderEntry::from_new(n, venue, accepted_us));
        true
    }

    /// Remove an entry (rollback when acceptance fails).
    pub fn remove(&self, order_id: u64) {
        self.inner.write().orders.remove(&order_id);
    }

    /// Whether this new order is already present.
    pub fn contains(&self, order_id: u64) -> bool {
        self.inner.read().orders.contains_key(&order_id)
    }

    /// Snapshot of one order.
    pub fn get(&self, order_id: u64) -> Option<OrderEntry> {
        self.inner.read().orders.get(&order_id).cloned()
    }

    /// Execution venue of an order.
    pub fn venue_of(&self, order_id: u64) -> Option<Venue> {
        self.inner.read().orders.get(&order_id).map(|e| e.venue)
    }

    /// Register a cancel/replace request ID; returns `false` if already registered
    /// (retransmission).
    pub fn try_mark_request(&self, request_id: u64, market: Market) -> bool {
        let mut g = self.inner.write();
        if g.requests.contains_key(&request_id) || g.orders.contains_key(&request_id) {
            return false;
        }
        g.requests.insert(request_id, market);
        true
    }

    /// Unregister a request (rollback when acceptance fails).
    pub fn unmark_request(&self, request_id: u64) {
        self.inner.write().requests.remove(&request_id);
    }

    /// Update state from engine output.
    pub fn apply(&self, out: &EngineOutput) {
        let EngineOutput::Exec(er) = out else {
            return;
        };
        let mut g = self.inner.write();
        let Some(e) = g.orders.get_mut(&er.order_id) else {
            return;
        };
        e.ord_status = er.ord_status;
        e.cum_qty = er.cum_qty;
        match er.exec_type {
            ExecType::Replaced => {
                e.qty = er.order_qty;
                if let Some(px) = er.price {
                    e.price = px;
                }
                e.client_order_id = er.client_order_id.clone();
                e.leaves_qty = er.leaves_qty;
            }
            ExecType::Canceled | ExecType::Expired | ExecType::Rejected | ExecType::DoneForDay => {
                e.leaves_qty = 0;
            }
            _ => {
                e.leaves_qty = er.leaves_qty;
            }
        }
    }

    /// Number of new orders.
    pub fn len(&self) -> usize {
        self.inner.read().orders.len()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.inner.read().orders.is_empty()
    }

    /// Number of cancel/replace requests.
    pub fn request_count(&self) -> usize {
        self.inner.read().requests.len()
    }

    /// Number of orders still open.
    pub fn open_count(&self) -> usize {
        self.inner
            .read()
            .orders
            .values()
            .filter(|e| !e.ord_status.is_terminal())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::engine::ExecReport;
    use kunlun_common::market::Exchange;

    fn new_order(id: u64) -> OrderNew {
        OrderNew {
            order_id: id,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: format!("CL-{id}"),
            market: None,
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(168800, 2).unwrap(),
            qty: 1000,
        }
    }

    fn report(
        id: u64,
        exec_type: ExecType,
        ord_status: OrdStatus,
        order_qty: u64,
        cum: u64,
        leaves: u64,
    ) -> EngineOutput {
        EngineOutput::Exec(ExecReport {
            exec_id: String::new(),
            order_id: id,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: "RP-9".into(),
            orig_client_order_id: None,
            market: Market::CnA,
            exchange: Some(Exchange::Sse),
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            exec_type,
            ord_status,
            order_qty,
            price: Some(Price::new(168900, 2).unwrap()),
            last_qty: 0,
            last_px: None,
            cum_qty: cum,
            leaves_qty: leaves,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 0,
        })
    }

    #[test]
    fn insert_is_idempotent_and_requests_are_tracked() {
        let idx = OrderIndex::new();
        assert!(idx.try_insert_new(&new_order(1), Venue::cna(Exchange::Sse), 0));
        assert!(!idx.try_insert_new(&new_order(1), Venue::cna(Exchange::Sse), 0));
        assert_eq!(idx.len(), 1);
        assert_eq!(idx.venue_of(1), Some(Venue::cna(Exchange::Sse)));
        assert!(idx.try_mark_request(2, Market::CnA));
        assert!(!idx.try_mark_request(2, Market::CnA));
        assert!(
            !idx.try_mark_request(1, Market::CnA),
            "a collision with a new-order ID is also treated as a duplicate"
        );
        idx.unmark_request(2);
        assert!(idx.try_mark_request(2, Market::CnA));
        assert_eq!(idx.request_count(), 1);
    }

    #[test]
    fn apply_tracks_lifecycle() {
        let idx = OrderIndex::new();
        idx.try_insert_new(&new_order(1), Venue::cna(Exchange::Sse), 0);
        assert_eq!(idx.get(1).unwrap().ord_status, OrdStatus::PendingNew);
        idx.apply(&report(1, ExecType::New, OrdStatus::New, 1000, 0, 1000));
        idx.apply(&report(1, ExecType::Trade, OrdStatus::PartiallyFilled, 1000, 300, 700));
        let e = idx.get(1).unwrap();
        assert_eq!(
            (e.cum_qty, e.leaves_qty, e.ord_status),
            (300, 700, OrdStatus::PartiallyFilled)
        );
        idx.apply(&report(
            1,
            ExecType::Replaced,
            OrdStatus::PartiallyFilled,
            800,
            300,
            500,
        ));
        let e = idx.get(1).unwrap();
        assert_eq!(
            (
                e.qty,
                e.leaves_qty,
                e.client_order_id.as_str(),
                e.orig_client_order_id.as_str()
            ),
            (800, 500, "RP-9", "CL-1")
        );
        assert_eq!(e.price, Price::new(168900, 2).unwrap());
        assert_eq!(idx.open_count(), 1);
        idx.apply(&report(1, ExecType::Canceled, OrdStatus::Canceled, 500, 300, 0));
        let e = idx.get(1).unwrap();
        assert_eq!((e.leaves_qty, e.ord_status), (0, OrdStatus::Canceled));
        assert_eq!(idx.open_count(), 0);
        // A report for an unknown order does not affect the index
        idx.apply(&report(99, ExecType::New, OrdStatus::New, 1, 0, 1));
        assert_eq!(idx.len(), 1);
    }
}
