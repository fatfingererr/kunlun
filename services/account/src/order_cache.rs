//! Order cache: keeps the current day's orders and cancel/replace requests grouped by account, restored from the WAL on restart.
//!
//! # Invariants
//!
//! - **Write to the cache before entering the shard**: a new order is written to the cache and the WAL
//!   before it is sent to a shard, so any later rejection, forward failure, or report can find it.
//! - **Orders are found by `order_id` within their account**: the ClOrdID of every order and
//!   request is assigned by account ([`crate::clordid`]) and unique within the trading day, so the
//!   cache keeps no ClOrdID index. ClOrdIDs are restored from the WAL, never regenerated.
//! - **`client_ref` is not persisted**: the correlation number of the request that created an
//!   order or request is kept in memory for the replies to that session and is zero after a restart.
//! - **State only moves forward**: a terminal state is never overwritten by a non-terminal report; cumulative filled quantity never decreases.
//! - **Average fill price follows the reports**: an applied report that carries FIX tag 6 sets the
//!   order's average price; `STATE` records carry it, so a replay rebuilds it. Records without the
//!   field load with no average price.
//!
//! # WAL records (cache_id = 1)
//!
//! | op | content |
//! |---|---|
//! | 1 `NEW` | complete order (JSON); a later `NEW` of the same order replaces it |
//! | 2 `STATE` | order state change (JSON) |
//! | 3 `REQUEST` | cancel/replace request (JSON) |
//! | 4 `RANGE` | allocated order ID range (JSON) |

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use tracing::warn;

use kunlun_common::account_id::FullAccount;
use kunlun_common::cache_wal::{CacheId, DecodedRecord, WalOp};
use kunlun_common::engine::{ExecReport, ExecType};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::risk_management::CachedOriginal;
use kunlun_common::wire::client::OrderSnapshot;

use crate::util::now_us;
use crate::wal::WalHandle;

/// WAL cache_id.
pub const CACHE_ID_ORDERS: CacheId = CacheId(1);
/// New order.
pub const OP_NEW: WalOp = WalOp(1);
/// State change.
pub const OP_STATE: WalOp = WalOp(2);
/// Cancel/replace request.
pub const OP_REQUEST: WalOp = WalOp(3);
/// ID range.
pub const OP_RANGE: WalOp = WalOp(4);

/// A single order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRecord {
    /// Order ID (allocated from a system ID range)
    pub order_id: u64,
    /// Account
    pub full_account: FullAccount,
    /// ClOrdID assigned by account (`N` prefix)
    pub client_order_id: String,
    /// `client_ref` of the new-order request, echoed in this order's `OrderStatus` replies; not persisted
    #[serde(skip)]
    pub client_ref: u32,
    /// Order market; `None` means the order service decides
    pub market: Option<Market>,
    /// Symbol
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Order type
    pub ord_type: OrdType,
    /// Time in force
    pub tif: TimeInForce,
    /// Order price (0 for market orders)
    pub price: Price,
    /// Order quantity (new quantity after a successful replace)
    pub qty: u64,
    /// Cumulative filled quantity
    pub cum_qty: u64,
    /// Remaining quantity
    pub leaves_qty: u64,
    /// Average fill price (FIX tag 6) of the latest applied report that carried one; `None`
    /// before the first fill
    #[serde(default)]
    pub avg_px: Option<Price>,
    /// Order status
    pub ord_status: OrdStatus,
    /// Source session (rejection notices are sent back on this session)
    pub session_id: u64,
    /// Whether the order's notices address the whole account with `client_ref` zero rather
    /// than the source session; set on orders the off-hours queue takes. Records without the
    /// field load as `false`
    #[serde(default)]
    pub account_wide: bool,
    /// Route affinity (`EndpointId`; 0 means not yet forwarded)
    pub route_endpoint: u32,
    /// Reject code (0 means none)
    pub reject_code: u16,
    /// Creation time (Unix microseconds)
    pub created_us: u64,
    /// Last update time (Unix microseconds)
    pub updated_us: u64,
}

impl OrderRecord {
    /// Whether the order is in a terminal state.
    pub fn is_terminal(&self) -> bool {
        self.ord_status.is_terminal()
    }

    /// Original order information needed to compute the credit delta on a replace report.
    pub fn cached_original(&self) -> CachedOriginal {
        let price = if self.ord_type == OrdType::Limit {
            Some(self.price)
        } else {
            None
        };
        CachedOriginal {
            price,
            quantity: self.qty,
        }
    }

    /// Snapshot for query responses; when the market is undetermined it is inferred from the symbol shape, falling back to FX.
    pub fn snapshot(&self) -> OrderSnapshot {
        let market = self
            .market
            .or_else(|| kunlun_common::market::classify_symbol(&self.symbol).market())
            .unwrap_or(Market::Fx);
        OrderSnapshot {
            order_id: self.order_id,
            client_order_id: self.client_order_id.clone(),
            market,
            symbol: self.symbol.clone(),
            side: self.side,
            ord_type: self.ord_type,
            tif: self.tif,
            price: self.price,
            qty: self.qty,
            cum_qty: self.cum_qty,
            leaves_qty: self.leaves_qty,
            ord_status: self.ord_status,
            updated_us: self.updated_us,
            avg_px: self.avg_px,
        }
    }
}

/// Order state change (WAL `STATE` record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OrderState {
    order_id: u64,
    full_account: FullAccount,
    ord_status: OrdStatus,
    qty: u64,
    price: Price,
    cum_qty: u64,
    leaves_qty: u64,
    #[serde(default)]
    avg_px: Option<Price>,
    route_endpoint: u32,
    reject_code: u16,
    updated_us: u64,
}

impl OrderState {
    fn of(r: &OrderRecord) -> Self {
        Self {
            order_id: r.order_id,
            full_account: r.full_account,
            ord_status: r.ord_status,
            qty: r.qty,
            price: r.price,
            cum_qty: r.cum_qty,
            leaves_qty: r.leaves_qty,
            avg_px: r.avg_px,
            route_endpoint: r.route_endpoint,
            reject_code: r.reject_code,
            updated_us: r.updated_us,
        }
    }

    fn apply_to(&self, r: &mut OrderRecord) {
        r.ord_status = self.ord_status;
        r.qty = self.qty;
        r.price = self.price;
        r.cum_qty = self.cum_qty;
        r.leaves_qty = self.leaves_qty;
        if self.avg_px.is_some() {
            r.avg_px = self.avg_px;
        }
        r.route_endpoint = self.route_endpoint;
        r.reject_code = self.reject_code;
        r.updated_us = self.updated_us;
    }
}

/// Cancel or replace request type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestKind {
    /// Cancel.
    Cancel,
    /// Replace.
    Replace,
}

/// Cancel or replace request with its own order ID as the order service's idempotency key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestRecord {
    /// Request ID.
    pub request_id: u64,
    /// Request type.
    pub kind: RequestKind,
    /// Original order ID.
    pub orig_order_id: u64,
    /// Account ID.
    pub full_account: FullAccount,
    /// ClOrdID assigned by account to the request (`C` or `R` prefix).
    pub client_order_id: String,
    /// `client_ref` of the request, echoed in its `Reject`; not persisted.
    #[serde(skip)]
    pub client_ref: u32,
    /// Originating session.
    pub session_id: u64,
    /// Creation time in Unix microseconds.
    pub created_us: u64,
}

/// ID-range record (WAL `RANGE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeRecord {
    /// Inclusive start.
    pub start: u64,
    /// Exclusive end.
    pub end: u64,
}

/// Result of applying an execution report to the order cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportEffect {
    /// Applied, with the previous order for replace buying-power adjustments and the new state.
    Applied {
        /// Before application.
        original: CachedOriginal,
        /// After application.
        updated: Box<OrderRecord>,
    },
    /// Report would regress order state, such as a nonterminal report after terminal state; record without applying.
    Stale {
        /// Current original order.
        original: CachedOriginal,
    },
    /// Order was not found in the cache.
    Orphan,
}

#[derive(Debug, Default)]
struct AccountOrders {
    orders: HashMap<u64, OrderRecord>,
}

/// Recovery statistics.
#[derive(Debug, Default, Clone)]
pub struct RestoreStat {
    /// Order count.
    pub orders: usize,
    /// Cancel and replace request count.
    pub requests: usize,
    /// State change count.
    pub states: usize,
    /// ID ranges in acquisition order.
    pub ranges: Vec<RangeRecord>,
    /// Highest order or request ID seen in the WAL.
    pub max_issued_id: u64,
    /// Records skipped because they could not be parsed.
    pub skipped: usize,
}

/// Order cache.
pub struct OrderCache {
    accounts: DashMap<u64, AccountOrders>,
    requests: DashMap<u64, RequestRecord>,
    wal: Arc<WalHandle>,
}

impl OrderCache {
    /// Create a cache.
    pub fn new(wal: Arc<WalHandle>) -> Self {
        Self {
            accounts: DashMap::new(),
            requests: DashMap::new(),
            wal,
        }
    }

    /// WAL handle.
    pub fn wal(&self) -> &Arc<WalHandle> {
        &self.wal
    }

    fn append<T: Serialize>(&self, op: WalOp, value: &T) {
        match serde_json::to_vec(value) {
            Ok(bytes) => {
                self.wal.append(CACHE_ID_ORDERS, op, &bytes);
            }
            Err(e) => warn!("account.ocache: wal.encode.failed err=\"{e}\""),
        }
    }

    /// Write an ID-range record as an order ID checkpoint.
    pub fn record_range(&self, start: u64, end: u64) {
        self.append(OP_RANGE, &RangeRecord { start, end });
    }

    /// Insert an order (its `order_id` comes from the allocator and is new).
    pub fn insert_new(&self, rec: OrderRecord) {
        let mut acct = self.accounts.entry(rec.full_account.pack_u64()).or_default();
        self.append(OP_NEW, &rec);
        acct.orders.insert(rec.order_id, rec);
    }

    /// Insert an order kept outside this trading day's WAL, such as an off-hours queue entry
    /// restored over a restart, unless its account already holds it; an inserted order is
    /// written to the current WAL as `NEW`. Return whether it was inserted.
    pub fn insert_restored(&self, rec: OrderRecord) -> bool {
        let mut acct = self.accounts.entry(rec.full_account.pack_u64()).or_default();
        if acct.orders.contains_key(&rec.order_id) {
            return false;
        }
        self.append(OP_NEW, &rec);
        acct.orders.insert(rec.order_id, rec);
        true
    }

    /// Give an order another ClOrdID, as the off-hours queue does at a release on another
    /// service trading day; the whole order is written again as `NEW`, which replaces the
    /// earlier record on replay. Return the order.
    pub fn replace_clordid(&self, fa: &FullAccount, order_id: u64, client_order_id: &str) -> Option<OrderRecord> {
        let mut acct = self.accounts.get_mut(&fa.pack_u64())?;
        let rec = acct.orders.get_mut(&order_id)?;
        rec.client_order_id = client_order_id.to_string();
        rec.updated_us = now_us();
        self.append(OP_NEW, rec);
        Some(rec.clone())
    }

    /// Insert a cancel or replace request (its `request_id` comes from the allocator and is new).
    pub fn insert_request(&self, req: RequestRecord) {
        self.append(OP_REQUEST, &req);
        self.requests.insert(req.request_id, req);
    }

    /// Look up a cancel or replace request.
    pub fn request(&self, request_id: u64) -> Option<RequestRecord> {
        self.requests.get(&request_id).map(|r| r.clone())
    }

    /// Session and `client_ref` of a cancel or replace request; zeros when unknown.
    pub fn request_origin(&self, request_id: u64) -> (u64, u32) {
        self.requests
            .get(&request_id)
            .map_or((0, 0), |r| (r.session_id, r.client_ref))
    }

    /// Look up an order.
    pub fn get(&self, fa: &FullAccount, order_id: u64) -> Option<OrderRecord> {
        self.accounts
            .get(&fa.pack_u64())
            .and_then(|a| a.orders.get(&order_id).cloned())
    }

    /// Operate on an order while holding its account lock; write WAL and update time when `f` returns `true`.
    ///
    /// Use this path when state checks and notice delivery must be atomic against other threads,
    /// such as concurrent forwarding success and downstream rejection. Deliver within the closure.
    pub fn with_order<R, F>(&self, fa: &FullAccount, order_id: u64, f: F) -> Option<R>
    where
        F: FnOnce(&mut OrderRecord) -> (bool, R),
    {
        let mut acct = self.accounts.get_mut(&fa.pack_u64())?;
        let rec = acct.orders.get_mut(&order_id)?;
        let (changed, out) = f(rec);
        if changed {
            rec.updated_us = now_us();
            self.append(OP_STATE, &OrderState::of(rec));
        }
        Some(out)
    }

    /// Modify an order, writing WAL and updating time when `f` returns `true`; return the modified order.
    pub fn update<F>(&self, fa: &FullAccount, order_id: u64, f: F) -> Option<OrderRecord>
    where
        F: FnOnce(&mut OrderRecord) -> bool,
    {
        self.with_order(fa, order_id, |rec| {
            let changed = f(rec);
            (changed, rec.clone())
        })
    }

    /// On forwarding success, record the sticky route and mark pending acknowledgment as accepted.
    pub fn mark_forwarded(&self, fa: &FullAccount, order_id: u64, endpoint: u32) -> Option<OrderRecord> {
        self.update(fa, order_id, |r| {
            r.route_endpoint = endpoint;
            if r.ord_status == OrdStatus::PendingNew {
                r.ord_status = OrdStatus::New;
            }
            true
        })
    }

    /// Reject an open order; return `None` without changes if it is already terminal.
    pub fn mark_rejected(&self, fa: &FullAccount, order_id: u64, code: u16) -> Option<OrderRecord> {
        let mut changed = false;
        let rec = self.update(fa, order_id, |r| {
            if r.is_terminal() {
                return false;
            }
            r.ord_status = OrdStatus::Rejected;
            r.leaves_qty = 0;
            r.reject_code = code;
            changed = true;
            true
        })?;
        changed.then_some(rec)
    }

    /// Apply an execution report.
    pub fn apply_exec_report(&self, er: &ExecReport) -> ReportEffect {
        let Some(mut acct) = self.accounts.get_mut(&er.full_account.pack_u64()) else {
            return ReportEffect::Orphan;
        };
        let Some(rec) = acct.orders.get_mut(&er.order_id) else {
            return ReportEffect::Orphan;
        };
        let original = rec.cached_original();
        if !transition(rec, er) {
            return ReportEffect::Stale { original };
        }
        rec.updated_us = now_us();
        self.append(OP_STATE, &OrderState::of(rec));
        ReportEffect::Applied {
            original,
            updated: Box::new(rec.clone()),
        }
    }

    /// All orders for an account, sorted by order ID.
    pub fn orders_of(&self, fa: &FullAccount) -> Vec<OrderRecord> {
        let mut v: Vec<OrderRecord> = self
            .accounts
            .get(&fa.pack_u64())
            .map(|a| a.orders.values().cloned().collect())
            .unwrap_or_default();
        v.sort_by_key(|r| r.order_id);
        v
    }

    /// Every order of every account, sorted by account and order ID.
    pub fn all_orders(&self) -> Vec<OrderRecord> {
        let mut v: Vec<OrderRecord> = self
            .accounts
            .iter()
            .flat_map(|a| a.orders.values().cloned().collect::<Vec<_>>())
            .collect();
        v.sort_by_key(|r| (r.full_account, r.order_id));
        v
    }

    /// Total order count.
    pub fn len(&self) -> usize {
        self.accounts.iter().map(|a| a.orders.len()).sum()
    }

    /// Whether the cache contains no orders.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of accounts with orders.
    pub fn account_count(&self) -> usize {
        self.accounts.len()
    }

    /// Number of open orders.
    pub fn open_count(&self) -> usize {
        self.accounts
            .iter()
            .map(|a| a.orders.values().filter(|r| !r.is_terminal()).count())
            .sum()
    }

    /// At trading-day rollover, remove closed orders and all requests, and write open orders into the new WAL.
    ///
    /// The WAL handle must already point to the new file. Return the number of carried orders.
    pub fn carry_over_open_orders(&self) -> usize {
        self.requests.clear();
        let mut carried = 0;
        for mut acct in self.accounts.iter_mut() {
            acct.orders.retain(|_, r| !r.is_terminal());
            for rec in acct.orders.values() {
                self.append(OP_NEW, rec);
                carried += 1;
            }
        }
        self.accounts.retain(|_, a| !a.orders.is_empty());
        carried
    }

    /// Restore from WAL records.
    pub fn restore(&self, records: &[DecodedRecord]) -> RestoreStat {
        let mut stat = RestoreStat::default();
        for r in records {
            if r.cache_id != CACHE_ID_ORDERS {
                stat.skipped += 1;
                continue;
            }
            let ok = match r.op {
                OP_NEW => serde_json::from_slice::<OrderRecord>(&r.payload).ok().map(|rec| {
                    stat.max_issued_id = stat.max_issued_id.max(rec.order_id);
                    stat.orders += 1;
                    self.accounts
                        .entry(rec.full_account.pack_u64())
                        .or_default()
                        .orders
                        .insert(rec.order_id, rec);
                }),
                OP_STATE => serde_json::from_slice::<OrderState>(&r.payload).ok().map(|st| {
                    stat.states += 1;
                    if let Some(mut acct) = self.accounts.get_mut(&st.full_account.pack_u64()) {
                        if let Some(rec) = acct.orders.get_mut(&st.order_id) {
                            st.apply_to(rec);
                        }
                    }
                }),
                OP_REQUEST => serde_json::from_slice::<RequestRecord>(&r.payload).ok().map(|req| {
                    stat.max_issued_id = stat.max_issued_id.max(req.request_id);
                    stat.requests += 1;
                    self.requests.insert(req.request_id, req);
                }),
                OP_RANGE => serde_json::from_slice::<RangeRecord>(&r.payload).ok().map(|range| {
                    stat.ranges.push(range);
                }),
                _ => None,
            };
            if ok.is_none() {
                stat.skipped += 1;
            }
        }
        stat
    }
}

/// Apply an execution report's state transition; return `false` when it would regress state.
///
/// - After terminal state, accept only other terminal reports, such as a resent fill; treat others as stale.
/// - Cumulative filled quantity never decreases; use the report's leaves quantity, order quantity, and price.
/// - An applied report that carries an average fill price (FIX tag 6) sets the order's; one without
///   it keeps the last known.
/// - Pending types, Restated, and TradeCancel are outside this dialect; record them without changing state.
pub fn transition(rec: &mut OrderRecord, er: &ExecReport) -> bool {
    if rec.is_terminal() && !er.ord_status.is_terminal() {
        return false;
    }
    if er.cum_qty < rec.cum_qty {
        return false;
    }
    match er.exec_type {
        ExecType::New => {
            if matches!(rec.ord_status, OrdStatus::PendingNew | OrdStatus::New) {
                rec.ord_status = OrdStatus::New;
            }
            rec.leaves_qty = er.leaves_qty;
        }
        ExecType::Trade | ExecType::Replaced => {
            rec.ord_status = er.ord_status;
            rec.cum_qty = er.cum_qty;
            rec.leaves_qty = er.leaves_qty;
            if er.exec_type == ExecType::Replaced {
                rec.qty = er.order_qty;
                if let Some(px) = er.price {
                    rec.price = px;
                }
            }
        }
        ExecType::Rejected | ExecType::Canceled | ExecType::Expired | ExecType::DoneForDay => {
            rec.ord_status = er.ord_status;
            rec.cum_qty = er.cum_qty;
            rec.leaves_qty = 0;
        }
        ExecType::PendingNew
        | ExecType::PendingCancel
        | ExecType::PendingReplace
        | ExecType::Restated
        | ExecType::TradeCancel => {
            return false;
        }
    }
    if er.avg_px.is_some() {
        rec.avg_px = er.avg_px;
    }
    true
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wal::{replay, ORDER_WAL_FILE, ORDER_WAL_MAGIC};

    pub(crate) fn fa(n: u32) -> FullAccount {
        FullAccount::from_fund_number("A001", n).unwrap()
    }

    pub(crate) fn sample(order_id: u64, cl: &str) -> OrderRecord {
        OrderRecord {
            order_id,
            full_account: fa(1),
            client_order_id: cl.to_string(),
            client_ref: 0,
            market: Some(Market::Fx),
            symbol: "EURUSD".to_string(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(108_345, 5).unwrap(),
            qty: 10_000,
            cum_qty: 0,
            leaves_qty: 10_000,
            avg_px: None,
            ord_status: OrdStatus::PendingNew,
            session_id: 7,
            account_wide: false,
            route_endpoint: 0,
            reject_code: 0,
            created_us: 1,
            updated_us: 1,
        }
    }

    pub(crate) fn report(
        rec: &OrderRecord,
        exec_type: ExecType,
        ord_status: OrdStatus,
        cum: u64,
        leaves: u64,
    ) -> ExecReport {
        ExecReport {
            exec_id: "F202601050000000001".to_string(),
            order_id: rec.order_id,
            full_account: rec.full_account,
            client_order_id: rec.client_order_id.clone(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: rec.symbol.clone(),
            side: rec.side,
            ord_type: rec.ord_type,
            tif: rec.tif,
            exec_type,
            ord_status,
            order_qty: rec.qty,
            price: Some(rec.price),
            last_qty: 0,
            last_px: None,
            cum_qty: cum,
            leaves_qty: leaves,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 0,
        }
    }

    fn mem_cache() -> OrderCache {
        OrderCache::new(Arc::new(WalHandle::disabled("order", ORDER_WAL_MAGIC)))
    }

    #[test]
    fn orders_are_found_by_order_id_within_their_account() {
        let c = mem_cache();
        c.insert_new(sample(10, "Nrcrr9idbTdz"));
        assert_eq!(c.get(&fa(1), 10).unwrap().client_order_id, "Nrcrr9idbTdz");
        assert!(c.get(&fa(1), 11).is_none());
        assert!(c.get(&fa(2), 10).is_none(), "another account's order is not visible");
        let mut other = sample(4, "N2");
        other.full_account = fa(2);
        c.insert_new(other);
        c.insert_new(sample(2, "N3"));
        let all: Vec<(FullAccount, u64)> = c.all_orders().iter().map(|r| (r.full_account, r.order_id)).collect();
        assert_eq!(all, vec![(fa(1), 2), (fa(1), 10), (fa(2), 4)]);
    }

    #[test]
    fn requests_keep_their_origin_in_memory_only() {
        let c = mem_cache();
        c.insert_request(RequestRecord {
            request_id: 3,
            kind: RequestKind::Cancel,
            orig_order_id: 1,
            full_account: fa(1),
            client_order_id: "Cpt4A1mSvhQB".to_string(),
            client_ref: 41,
            session_id: 7,
            created_us: 0,
        });
        assert_eq!(c.request_origin(3), (7, 41));
        assert_eq!(c.request_origin(4), (0, 0));
        let json = serde_json::to_string(&c.request(3).unwrap()).unwrap();
        assert!(!json.contains("client_ref"), "{json}");
        let mut rec = sample(1, "Nrcrr9idbTdz");
        rec.client_ref = 9;
        let json = serde_json::to_string(&rec).unwrap();
        assert!(!json.contains("client_ref"), "{json}");
        assert_eq!(serde_json::from_str::<OrderRecord>(&json).unwrap().client_ref, 0);
    }

    #[test]
    fn transitions_follow_report_and_never_regress() {
        let mut rec = sample(1, "c1");
        let r = report(&rec, ExecType::New, OrdStatus::New, 0, 10_000);
        assert!(transition(&mut rec, &r));
        assert_eq!(rec.ord_status, OrdStatus::New);
        let r = report(&rec, ExecType::Trade, OrdStatus::PartiallyFilled, 4_000, 6_000);
        assert!(transition(&mut rec, &r));
        assert_eq!(
            (rec.cum_qty, rec.leaves_qty, rec.ord_status),
            (4_000, 6_000, OrdStatus::PartiallyFilled)
        );
        // Cumulative filled quantity cannot decrease.
        let r = report(&rec, ExecType::Trade, OrdStatus::PartiallyFilled, 3_000, 7_000);
        assert!(!transition(&mut rec, &r));
        let r = report(&rec, ExecType::Trade, OrdStatus::Filled, 10_000, 0);
        assert!(transition(&mut rec, &r));
        assert!(rec.is_terminal());
        // Do not apply a nonterminal report after terminal state.
        let r = report(&rec, ExecType::New, OrdStatus::New, 10_000, 0);
        assert!(!transition(&mut rec, &r));
        assert_eq!(rec.ord_status, OrdStatus::Filled);
    }

    #[test]
    fn replace_updates_qty_and_price() {
        let mut rec = sample(1, "c1");
        let mut r = report(&rec, ExecType::Replaced, OrdStatus::New, 0, 5_000);
        r.order_qty = 5_000;
        r.price = Some(Price::new(108_400, 5).unwrap());
        assert!(transition(&mut rec, &r));
        assert_eq!(rec.qty, 5_000);
        assert_eq!(rec.price, Price::new(108_400, 5).unwrap());
    }

    #[test]
    fn the_average_price_follows_reports_that_carry_one() {
        let c = mem_cache();
        c.insert_new(sample(1, "c1"));
        let rec = c.get(&fa(1), 1).unwrap();
        assert_eq!(rec.snapshot().avg_px, None, "no average before the first fill");
        let mut fill = report(&rec, ExecType::Trade, OrdStatus::PartiallyFilled, 4_000, 6_000);
        fill.avg_px = Some(Price::new(108_340, 5).unwrap());
        c.apply_exec_report(&fill);
        let mut fill = report(&rec, ExecType::Trade, OrdStatus::PartiallyFilled, 6_000, 4_000);
        fill.avg_px = Some(Price::new(1_083_425, 6).unwrap());
        c.apply_exec_report(&fill);
        // A cancel without tag 6 keeps the average of the fills.
        c.apply_exec_report(&report(&rec, ExecType::Canceled, OrdStatus::Canceled, 6_000, 0));
        let snap = c.get(&fa(1), 1).unwrap().snapshot();
        assert_eq!(
            (snap.ord_status, snap.cum_qty, snap.avg_px),
            (OrdStatus::Canceled, 6_000, Some(Price::new(1_083_425, 6).unwrap()))
        );
        // A stale report changes nothing, its average included.
        let mut stale = report(&rec, ExecType::Trade, OrdStatus::PartiallyFilled, 4_000, 6_000);
        stale.avg_px = Some(Price::new(108_340, 5).unwrap());
        assert!(matches!(c.apply_exec_report(&stale), ReportEffect::Stale { .. }));
        assert_eq!(
            c.get(&fa(1), 1).unwrap().avg_px,
            Some(Price::new(1_083_425, 6).unwrap())
        );
    }

    #[test]
    fn mark_rejected_skips_terminal_orders() {
        let c = mem_cache();
        c.insert_new(sample(1, "c1"));
        assert!(c.mark_rejected(&fa(1), 1, 6005).is_some());
        assert!(c.mark_rejected(&fa(1), 1, 6005).is_none());
        assert_eq!(c.get(&fa(1), 1).unwrap().ord_status, OrdStatus::Rejected);
    }

    #[test]
    fn wal_round_trip_restores_orders_requests_and_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ORDER_WAL_FILE);
        let wal = Arc::new(WalHandle::new("order", ORDER_WAL_MAGIC, Some(path.clone()), 20_260_105));
        let c = OrderCache::new(wal.clone());
        c.record_range(1_000, 2_000);
        c.insert_new(sample(1_000, "Nrcrr9idbTdz"));
        c.mark_forwarded(&fa(1), 1_000, 42).unwrap();
        let rec = c.get(&fa(1), 1_000).unwrap();
        let mut fill = report(&rec, ExecType::Trade, OrdStatus::PartiallyFilled, 2_500, 7_500);
        fill.avg_px = Some(Price::new(108_340, 5).unwrap());
        c.apply_exec_report(&fill);
        c.insert_request(RequestRecord {
            request_id: 1_001,
            kind: RequestKind::Cancel,
            orig_order_id: 1_000,
            full_account: fa(1),
            client_order_id: "Cpt4A1mSvhQB".to_string(),
            client_ref: 5,
            session_id: 7,
            created_us: 0,
        });
        wal.fsync_if_dirty();
        drop(c);
        drop(wal);

        let restored = mem_cache();
        let stat = restored.restore(&replay(&path, ORDER_WAL_MAGIC, 20_260_105).unwrap());
        assert_eq!(stat.orders, 1);
        assert_eq!(stat.requests, 1);
        assert_eq!(
            stat.ranges,
            vec![RangeRecord {
                start: 1_000,
                end: 2_000
            }]
        );
        assert_eq!(stat.max_issued_id, 1_001);
        let rec = restored.get(&fa(1), 1_000).unwrap();
        assert_eq!(rec.ord_status, OrdStatus::PartiallyFilled);
        assert_eq!((rec.cum_qty, rec.leaves_qty, rec.route_endpoint), (2_500, 7_500, 42));
        assert_eq!(
            rec.avg_px,
            Some(Price::new(108_340, 5).unwrap()),
            "the replayed fill rebuilds the average price"
        );
        assert_eq!(rec.client_order_id, "Nrcrr9idbTdz", "ClOrdIDs come back from the WAL");
        let req = restored.request(1_001).unwrap();
        assert_eq!(
            (req.orig_order_id, req.client_order_id.as_str(), req.client_ref),
            (1_000, "Cpt4A1mSvhQB", 0)
        );
    }

    /// Drops the `avg_px` key from a record's JSON, as written by a build without the field.
    fn without_avg_px<T: Serialize>(value: &T) -> Vec<u8> {
        let mut json = serde_json::to_value(value).unwrap();
        assert!(json.as_object_mut().unwrap().remove("avg_px").is_some());
        serde_json::to_vec(&json).unwrap()
    }

    #[test]
    fn records_without_an_average_price_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ORDER_WAL_FILE);
        let wal = Arc::new(WalHandle::new("order", ORDER_WAL_MAGIC, Some(path.clone()), 20_260_105));
        let mut rec = sample(1_000, "Nrcrr9idbTdz");
        wal.append(CACHE_ID_ORDERS, OP_NEW, &without_avg_px(&rec));
        rec.ord_status = OrdStatus::PartiallyFilled;
        rec.cum_qty = 2_500;
        rec.leaves_qty = 7_500;
        wal.append(CACHE_ID_ORDERS, OP_STATE, &without_avg_px(&OrderState::of(&rec)));
        wal.fsync_if_dirty();
        drop(wal);

        let restored = mem_cache();
        let stat = restored.restore(&replay(&path, ORDER_WAL_MAGIC, 20_260_105).unwrap());
        assert_eq!((stat.orders, stat.states, stat.skipped), (1, 1, 0));
        let back = restored.get(&fa(1), 1_000).unwrap();
        assert_eq!(
            (back.ord_status, back.cum_qty, back.avg_px),
            (OrdStatus::PartiallyFilled, 2_500, None)
        );
        assert_eq!(back.snapshot().avg_px, None);
        // A later fill sets the average as usual.
        let mut fill = report(&back, ExecType::Trade, OrdStatus::Filled, 10_000, 0);
        fill.avg_px = Some(Price::new(108_340, 5).unwrap());
        restored.apply_exec_report(&fill);
        assert_eq!(
            restored.get(&fa(1), 1_000).unwrap().avg_px,
            Some(Price::new(108_340, 5).unwrap())
        );
    }

    #[test]
    fn account_wide_is_persisted_and_defaults_to_false() {
        let mut rec = sample(1_000, "Nrcrr9idbTdz");
        rec.account_wide = true;
        let json = serde_json::to_value(&rec).unwrap();
        assert_eq!(json["account_wide"], true);
        assert!(serde_json::from_value::<OrderRecord>(json).unwrap().account_wide);
        let mut json = serde_json::to_value(sample(1_000, "Nrcrr9idbTdz")).unwrap();
        assert!(json.as_object_mut().unwrap().remove("account_wide").is_some());
        assert!(
            !serde_json::from_value::<OrderRecord>(json).unwrap().account_wide,
            "records without the field"
        );
    }

    #[test]
    fn insert_restored_writes_missing_orders_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ORDER_WAL_FILE);
        let wal = Arc::new(WalHandle::new("order", ORDER_WAL_MAGIC, Some(path.clone()), 20_260_106));
        let c = OrderCache::new(wal.clone());
        let mut rec = sample(1_000, "Nrcrr9idbTdz");
        rec.account_wide = true;
        assert!(c.insert_restored(rec.clone()));
        let mut changed = rec.clone();
        changed.qty = 1;
        assert!(
            !c.insert_restored(changed),
            "an order the account holds is left as it is"
        );
        assert_eq!(c.get(&fa(1), 1_000).unwrap(), rec);
        wal.fsync_if_dirty();
        drop(c);
        drop(wal);
        let restored = mem_cache();
        let stat = restored.restore(&replay(&path, ORDER_WAL_MAGIC, 20_260_106).unwrap());
        assert_eq!(stat.orders, 1);
        assert_eq!(restored.get(&fa(1), 1_000).unwrap(), rec);
    }

    #[test]
    fn a_replaced_clordid_survives_a_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ORDER_WAL_FILE);
        let wal = Arc::new(WalHandle::new("order", ORDER_WAL_MAGIC, Some(path.clone()), 20_260_106));
        let c = OrderCache::new(wal.clone());
        c.insert_new(sample(1_000, "Nold00000000"));
        c.mark_forwarded(&fa(1), 1_000, 3).unwrap();
        assert_eq!(
            c.replace_clordid(&fa(1), 1_000, "Nnew00000000")
                .unwrap()
                .client_order_id,
            "Nnew00000000"
        );
        assert!(c.replace_clordid(&fa(1), 1_001, "Nx").is_none());
        wal.fsync_if_dirty();
        drop(c);
        drop(wal);
        let restored = mem_cache();
        restored.restore(&replay(&path, ORDER_WAL_MAGIC, 20_260_106).unwrap());
        let rec = restored.get(&fa(1), 1_000).unwrap();
        assert_eq!(
            (rec.client_order_id.as_str(), rec.route_endpoint, rec.ord_status),
            ("Nnew00000000", 3, OrdStatus::New)
        );
    }

    #[test]
    fn carry_over_keeps_only_open_orders() {
        let c = mem_cache();
        c.insert_new(sample(1, "c1"));
        c.insert_new(sample(2, "c2"));
        c.mark_rejected(&fa(1), 2, 6005);
        assert_eq!(c.carry_over_open_orders(), 1);
        assert!(c.get(&fa(1), 1).is_some());
        assert!(c.get(&fa(1), 2).is_none());
    }
}
