//! The order list: a day snapshot from `Query Orders`, updated incrementally by execution
//! reports, order status messages, rejects, and the requests sent from this window.
//!
//! The server assigns every `order_id` and every ClOrdID (FIX tag 11); a request sent from
//! this window is known only by the `client_ref` the SDK returned for it. Correlation works
//! as follows:
//!
//! - a new order sent from here is a pending row keyed by its `client_ref`; the
//!   `OrderStatus` echoing that `client_ref` attaches the `order_id` and the ClOrdID;
//! - a cancel or replace sent from here is remembered as `client_ref` → target `order_id`,
//!   so a `Reject` echoing that `client_ref` is attributed to the order it targeted;
//! - reports and snapshot entries are matched by `order_id` (tag 37), with the order's
//!   ClOrdID (tag 41, else tag 11) as a fallback.
//!
//! Orders the account service keeps in its off-hours queue answer the new order with a
//! `PendingNew` status naming when they are sent ([`QueuedInfo`]); the row keeps it. Every later
//! status of such an order goes to every session of the account with `client_ref` 0 and is
//! matched by `order_id`, then ClOrdID, never by `client_ref`. Such a status for an order the
//! list does not have yet creates its row, and the book asks for the order with
//! `Query Order` ([`OrderBook::take_order_queries`]); so does the status of an amendment in the
//! queue, which names no price or quantity. A snapshot showing `PendingNew` marks the order as
//! waiting in the queue too, without the time.
//!
//! Ordering guarantees are weak: `OrderStatus` and `ExecReport` travel different server
//! paths, so a `150=0` report can arrive before the order's `OrderStatus`, and a snapshot
//! can be older than a report that overtook it. The book therefore
//!
//! - creates a row for a report or snapshot entry of an unknown `order_id`, and merges it
//!   with the pending row once the `OrderStatus` names both;
//! - treats execution reports as authoritative: once one has been applied, an
//!   `OrderStatus` (the account service's acknowledgement) does not change the status;
//! - skips a snapshot entry that is older than the last report applied (Tag 60 has
//!   millisecond precision) or shows fewer fills than already known;
//! - never moves a closed order back to an open status;
//! - ignores duplicate reports for state (they are still listed in the report log).

use std::collections::HashMap;

use kunlun_client::common::wire::client::MsgType;
use kunlun_client::{
    DecodedReport, ExecEvent, ExecType, Market, NewOrderRequest, OrdStatus, OrdType, OrderSnapshot, OrderStatus, Price,
    QueuedInfo, Reject, Side, TimeInForce,
};

use super::input::symbol_hint;
use super::notices::code_in_fix_text;

/// The most recent rejection seen for an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectNote {
    /// Reject code (`RejectCode` value) when the rejection carried one
    pub code: Option<u16>,
    /// Server text (English)
    pub text: String,
}

/// What the summary line of an order names (side, symbol, quantities and limit price), copied
/// from its row so that it can outlive the row's later changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBrief {
    /// Market, when known
    pub market: Option<Market>,
    /// Symbol
    pub symbol: String,
    /// The symbol's short name from the instrument master, when the window holds one that lists it
    pub name: Option<String>,
    /// Side
    pub side: Option<Side>,
    /// Limit price; `None` for market orders or when unknown
    pub price: Option<Price>,
    /// Order quantity
    pub qty: u64,
    /// Filled quantity
    pub cum_qty: u64,
}

/// One order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderRow {
    /// kunlun order ID; `None` until the server assigned one
    pub order_id: Option<u64>,
    /// Server-assigned ClOrdID of the order's new order; empty until known
    pub client_order_id: String,
    /// `client_ref` of the new order when it was sent from this window
    pub client_ref: Option<u32>,
    /// Market, when known
    pub market: Option<Market>,
    /// Symbol
    pub symbol: String,
    /// Side
    pub side: Option<Side>,
    /// Order type
    pub ord_type: Option<OrdType>,
    /// Time in force
    pub tif: Option<TimeInForce>,
    /// Limit price; `None` for market orders or when unknown
    pub price: Option<Price>,
    /// Order quantity
    pub qty: u64,
    /// Filled quantity
    pub cum_qty: u64,
    /// Open quantity
    pub leaves_qty: u64,
    /// Average fill price
    pub avg_px: Option<Price>,
    /// Status
    pub status: OrdStatus,
    /// Last change (unix microseconds)
    pub updated_us: u64,
    /// Last rejection of the order or of a request against it
    pub last_reject: Option<RejectNote>,
    /// When a cancel was last sent from this window (unix microseconds)
    pub cancel_sent_us: Option<u64>,
    /// Whether the server reported the order as `PendingNew`: it waits in the account
    /// service's off-hours queue
    pub held: bool,
    /// When the queued order is sent, from its latest queued status
    pub release: Option<QueuedInfo>,
    /// Transact time of the newest execution report applied
    exec_us: u64,
    /// Whether any execution report has been applied
    has_exec: bool,
    /// Insertion order
    seq: u64,
}

impl OrderRow {
    pub(crate) fn new(seq: u64) -> Self {
        Self {
            order_id: None,
            client_order_id: String::new(),
            client_ref: None,
            market: None,
            symbol: String::new(),
            side: None,
            ord_type: None,
            tif: None,
            price: None,
            qty: 0,
            cum_qty: 0,
            leaves_qty: 0,
            avg_px: None,
            status: OrdStatus::PendingNew,
            updated_us: 0,
            last_reject: None,
            cancel_sent_us: None,
            held: false,
            release: None,
            exec_us: 0,
            has_exec: false,
            seq,
        }
    }

    /// Whether the order can still be cancelled or replaced.
    pub fn is_open(&self) -> bool {
        !self.status.is_terminal()
    }

    /// Whether the order waits in the account service's off-hours queue.
    pub fn is_queued(&self) -> bool {
        self.status == OrdStatus::PendingNew && self.held
    }

    /// A copy of what the order's summary line names; the row knows no name, the window adds it.
    pub fn brief(&self) -> OrderBrief {
        OrderBrief {
            market: self.market,
            symbol: self.symbol.clone(),
            name: None,
            side: self.side,
            price: self.price,
            qty: self.qty,
            cum_qty: self.cum_qty,
        }
    }

    /// Applies `status` observed at `ts_us` unless it is stale or would reopen the order.
    fn set_status(&mut self, status: OrdStatus, ts_us: u64) -> bool {
        if ts_us < self.exec_us || (self.status.is_terminal() && !status.is_terminal()) {
            return false;
        }
        self.status = status;
        self.updated_us = self.updated_us.max(ts_us);
        if status.is_terminal() {
            self.cancel_sent_us = None;
        }
        true
    }
}

/// Which of the listed orders the order list shows: one side, one symbol, one market, and those a
/// keyword matches. `None` and an empty keyword let every order through; the closed orders are
/// a choice of their own ([`OrderBook::rows_by_time`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrderFilter {
    /// Only this side
    pub side: Option<Side>,
    /// Only this symbol
    pub symbol: Option<String>,
    /// Only this market
    pub market: Option<Market>,
    /// Words to find in the texts the list shows of an order ([`OrderFilter::keyword_matches`])
    pub keyword: String,
}

impl OrderFilter {
    /// Whether the side, symbol and market of `row` pass; an order without a side or a market
    /// passes only when that choice is `None`.
    pub fn admits(&self, row: &OrderRow) -> bool {
        self.side.is_none_or(|s| row.side == Some(s))
            && self.symbol.as_deref().is_none_or(|s| s == row.symbol)
            && self.market.is_none_or(|m| row.market == Some(m))
    }

    /// Whether the keyword matches an order the list shows as `cells`, the texts of its columns:
    /// every word of it (separated by spaces) is part of one of them, whatever the case. An empty
    /// keyword matches every order.
    pub fn keyword_matches<S: AsRef<str>>(&self, cells: &[S]) -> bool {
        let words: Vec<String> = self.keyword.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return true;
        }
        let cells: Vec<String> = cells.iter().map(|c| c.as_ref().to_lowercase()).collect();
        words.iter().all(|w| cells.iter().any(|c| c.contains(w.as_str())))
    }
}

/// All orders of the session.
#[derive(Debug, Default)]
pub struct OrderBook {
    rows: Vec<OrderRow>,
    by_order_id: HashMap<u64, usize>,
    /// The order's own ClOrdID → row
    by_client_order_id: HashMap<String, usize>,
    /// New order `client_ref` → row
    by_client_ref: HashMap<u32, usize>,
    /// Cancel or replace `client_ref` → target `order_id`
    requests: HashMap<u32, u64>,
    /// Orders to ask for with `Query Order`, oldest first
    queries: Vec<u64>,
    next_seq: u64,
}

impl OrderBook {
    /// Removes every order.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Number of orders, finished ones included.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Number of orders that are not finished yet.
    pub fn open_count(&self) -> usize {
        self.rows.iter().filter(|r| r.is_open()).count()
    }

    /// Orders, newest first; closed orders only when `include_closed`.
    pub fn rows(&self, include_closed: bool) -> Vec<&OrderRow> {
        let mut v: Vec<&OrderRow> = self.rows.iter().filter(|r| include_closed || r.is_open()).collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.seq));
        v
    }

    /// Orders as the order list shows them: by their last change ([`OrderRow::updated_us`]),
    /// newest first, orders changed at the same time newest listed first; closed orders only when
    /// `include_closed`. An order moves up whenever a report, a status or a snapshot changes it.
    pub fn rows_by_time(&self, include_closed: bool) -> Vec<&OrderRow> {
        let mut v = self.rows(include_closed);
        // `rows` lists the newest first, so a stable sort keeps that order among equal times.
        v.sort_by_key(|a| std::cmp::Reverse(a.updated_us));
        v
    }

    /// The symbols of the orders [`OrderBook::rows`] lists for `include_closed`, sorted, each once:
    /// the choice of the order list's symbol filter ([`OrderFilter::symbol`]).
    pub fn symbols(&self, include_closed: bool) -> Vec<&str> {
        let mut v: Vec<&str> = self
            .rows
            .iter()
            .filter(|r| (include_closed || r.is_open()) && !r.symbol.is_empty())
            .map(|r| r.symbol.as_str())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Looks an order up by `order_id`.
    pub fn find(&self, order_id: u64) -> Option<&OrderRow> {
        self.by_order_id.get(&order_id).map(|&i| &self.rows[i])
    }

    /// Looks up the order sent from this window with this `client_ref`.
    pub fn find_by_client_ref(&self, client_ref: u32) -> Option<&OrderRow> {
        self.by_client_ref.get(&client_ref).map(|&i| &self.rows[i])
    }

    /// Looks an order up by the ClOrdID of its new order.
    pub fn find_by_client_order_id(&self, client_order_id: &str) -> Option<&OrderRow> {
        self.by_client_order_id.get(client_order_id).map(|&i| &self.rows[i])
    }

    /// The order the request sent from this window with this `client_ref` concerns: the new
    /// order it sent, or the order a cancel or replace targeted.
    pub fn find_by_request(&self, client_ref: u32) -> Option<&OrderRow> {
        let target = || self.requests.get(&client_ref).and_then(|id| self.by_order_id.get(id));
        self.by_client_ref
            .get(&client_ref)
            .or_else(target)
            .map(|&i| &self.rows[i])
    }

    /// The listed order a message names: the one with this ClOrdID, otherwise the one with this
    /// `order_id`, otherwise the order of the request with this `client_ref`
    /// ([`OrderBook::find_by_request`]). A row without a symbol does not count, as it has
    /// nothing to describe yet.
    pub fn find_for_message(
        &self,
        client_order_id: Option<&str>,
        order_id: Option<u64>,
        client_ref: Option<u32>,
    ) -> Option<&OrderRow> {
        let described = |r: &&OrderRow| !r.symbol.is_empty();
        client_order_id
            .and_then(|cl| self.find_by_client_order_id(cl))
            .filter(described)
            .or_else(|| order_id.and_then(|id| self.find(id)).filter(described))
            .or_else(|| client_ref.and_then(|r| self.find_by_request(r)).filter(described))
    }

    fn index_row(&mut self, i: usize) {
        let row = &self.rows[i];
        if let Some(id) = row.order_id {
            self.by_order_id.insert(id, i);
        }
        if let Some(r) = row.client_ref {
            self.by_client_ref.insert(r, i);
        }
        if !row.client_order_id.is_empty() {
            self.by_client_order_id.entry(row.client_order_id.clone()).or_insert(i);
        }
    }

    fn insert(&mut self, row: OrderRow) -> usize {
        let i = self.rows.len();
        self.rows.push(row);
        self.index_row(i);
        i
    }

    fn new_row(&mut self) -> OrderRow {
        self.next_seq += 1;
        OrderRow::new(self.next_seq)
    }

    fn bind_order_id(&mut self, i: usize, order_id: u64) {
        if order_id != 0 && self.rows[i].order_id.is_none() {
            self.rows[i].order_id = Some(order_id);
            self.by_order_id.insert(order_id, i);
        }
    }

    /// Records the order's ClOrdID. Status messages and snapshots carry the order's own
    /// ClOrdID and always set it; a report only fills it in while it is unknown.
    fn set_client_order_id(&mut self, i: usize, client_order_id: &str, authoritative: bool) {
        if client_order_id.is_empty() || (!authoritative && !self.rows[i].client_order_id.is_empty()) {
            return;
        }
        if self.rows[i].client_order_id != client_order_id {
            self.rows[i].client_order_id = client_order_id.to_string();
            self.by_client_order_id.entry(client_order_id.to_string()).or_insert(i);
        }
    }

    /// Finds an order by `order_id`, then by each ClOrdID; binds the `order_id` when found by
    /// ClOrdID. A row found by ClOrdID that already belongs to another `order_id` is skipped.
    fn locate(&mut self, order_id: u64, client_order_ids: &[&str]) -> Option<usize> {
        let by_id = (order_id != 0)
            .then(|| self.by_order_id.get(&order_id).copied())
            .flatten();
        let found = by_id.or_else(|| {
            client_order_ids
                .iter()
                .filter(|cl| !cl.is_empty())
                .filter_map(|cl| self.by_client_order_id.get(*cl).copied())
                .find(|&i| order_id == 0 || self.rows[i].order_id.is_none_or(|id| id == order_id))
        })?;
        self.bind_order_id(found, order_id);
        Some(found)
    }

    /// Merges the pending row `pending` into `known`, the row a report or snapshot created for
    /// the same order: the merged row keeps the reported state, the `client_ref`, and the
    /// earlier place in the list. Returns the index of the merged row.
    fn merge(&mut self, known: usize, pending: usize) -> usize {
        let p = self.rows.remove(pending);
        let k = if known > pending { known - 1 } else { known };
        let row = &mut self.rows[k];
        row.client_ref = p.client_ref;
        row.seq = row.seq.min(p.seq);
        row.updated_us = row.updated_us.max(p.updated_us);
        if row.last_reject.is_none() {
            row.last_reject = p.last_reject;
        }
        if row.release.is_none() {
            row.release = p.release;
        }
        row.held |= p.held;
        if row.symbol.is_empty() {
            row.market = p.market;
            row.symbol = p.symbol;
            row.side = p.side;
            row.ord_type = p.ord_type;
            row.tif = p.tif;
            row.price = p.price;
            row.qty = p.qty;
            row.leaves_qty = p.leaves_qty;
        }
        self.by_order_id.clear();
        self.by_client_order_id.clear();
        self.by_client_ref.clear();
        for i in 0..self.rows.len() {
            self.index_row(i);
        }
        k
    }

    /// Records a new order sent from this window, before the server has answered. A request
    /// without a market (the server detects it from the symbol) gets the market its symbol
    /// implies, so an order that waits in the off-hours queue, which no report describes before
    /// it is sent, shows it too.
    pub fn on_order_sent(&mut self, client_ref: u32, req: &NewOrderRequest, now_us: u64) {
        if self.by_client_ref.contains_key(&client_ref) {
            return;
        }
        let mut row = self.new_row();
        row.client_ref = Some(client_ref);
        row.market = req.market.or_else(|| symbol_hint(&req.symbol).market());
        row.symbol = req.symbol.clone();
        row.side = Some(req.side);
        row.ord_type = Some(req.ord_type);
        row.tif = Some(req.tif);
        row.price = (req.ord_type == OrdType::Limit).then_some(req.price);
        row.qty = req.qty;
        row.leaves_qty = req.qty;
        row.updated_us = now_us;
        self.insert(row);
    }

    /// Records a cancel or replace of `order_id` sent from this window.
    pub fn on_request_sent(&mut self, client_ref: u32, order_id: u64, is_cancel: bool, now_us: u64) {
        if is_cancel {
            if let Some(&i) = self.by_order_id.get(&order_id) {
                self.rows[i].cancel_sent_us = Some(now_us);
            }
        }
        self.requests.insert(client_ref, order_id);
    }

    /// Merges a `Query Orders` answer; rows that reports already moved past keep their state,
    /// average fill price included.
    pub fn apply_snapshot(&mut self, orders: &[OrderSnapshot]) {
        for s in orders {
            let i = match self.locate(s.order_id, &[&s.client_order_id]) {
                Some(i) => i,
                None => {
                    let mut row = self.new_row();
                    row.order_id = Some(s.order_id);
                    self.insert(row)
                }
            };
            self.set_client_order_id(i, &s.client_order_id, true);
            let row = &mut self.rows[i];
            let stale = row.has_exec && (s.updated_us < row.exec_us || s.cum_qty < row.cum_qty);
            if row.symbol.is_empty() || !stale {
                row.market = Some(s.market);
                row.symbol = s.symbol.clone();
                row.side = Some(s.side);
                row.ord_type = Some(s.ord_type);
                row.tif = Some(s.tif);
                row.price = (s.ord_type == OrdType::Limit).then_some(s.price);
                row.qty = s.qty;
            }
            if !stale && row.set_status(s.ord_status, s.updated_us) {
                row.held |= s.ord_status == OrdStatus::PendingNew;
                row.cum_qty = s.cum_qty;
                row.leaves_qty = s.leaves_qty;
                if s.avg_px.is_some() {
                    row.avg_px = s.avg_px;
                }
            }
        }
    }

    /// Applies an order status message; returns the affected row.
    ///
    /// A status echoing the `client_ref` of a new order sent from here attaches the
    /// `order_id` and ClOrdID to that pending row. A status that names no order and answers
    /// no request of this window is ignored. A status for every session of the account
    /// (`client_ref` 0) asks for its order with `Query Order` when the row has nothing to show
    /// yet or the status follows an amendment in the queue.
    pub fn apply_status(&mut self, s: &OrderStatus) -> Option<usize> {
        // A status answering a cancel or replace sent from here concerns the order it
        // targeted; it records a rejection but leaves the order's status alone.
        let target = self
            .requests
            .get(&s.client_ref)
            .and_then(|id| self.by_order_id.get(id))
            .copied();
        if let Some(i) = target {
            if s.reject_code != 0 {
                let row = &mut self.rows[i];
                row.last_reject = Some(RejectNote {
                    code: Some(s.reject_code),
                    text: s.text.clone(),
                });
                row.cancel_sent_us = None;
            }
            return Some(i);
        }
        let sent = self.by_client_ref.get(&s.client_ref).copied();
        let known = self.locate(s.order_id, &[&s.client_order_id]);
        let i = match (sent, known) {
            (Some(p), Some(k)) if p != k => self.merge(k, p),
            (Some(i), _) | (None, Some(i)) => i,
            (None, None) => {
                if s.order_id == 0 && s.client_order_id.is_empty() {
                    return None;
                }
                let mut row = self.new_row();
                row.order_id = (s.order_id != 0).then_some(s.order_id);
                self.insert(row)
            }
        };
        self.bind_order_id(i, s.order_id);
        self.set_client_order_id(i, &s.client_order_id, true);
        let queued = QueuedInfo::parse(s);
        let row = &mut self.rows[i];
        if s.reject_code != 0 {
            row.last_reject = Some(RejectNote {
                code: Some(s.reject_code),
                text: s.text.clone(),
            });
        }
        if !row.has_exec && row.set_status(s.ord_status, s.ts_us) && queued.is_some() {
            row.held = true;
            row.release = queued;
        }
        let wanted = s.client_ref == 0 && (row.symbol.is_empty() || queued.is_some_and(|q| q.replaced));
        if let Some(order_id) = row.order_id.filter(|_| wanted) {
            self.want_order(order_id);
        }
        Some(i)
    }

    fn want_order(&mut self, order_id: u64) {
        if !self.queries.contains(&order_id) {
            self.queries.push(order_id);
        }
    }

    /// Takes the orders to ask for with `Query Order`, oldest first, each once.
    pub fn take_order_queries(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.queries)
    }

    /// Applies an execution report or cancel reject; returns the affected row.
    ///
    /// Duplicates only locate the row. An execution report for an unknown order creates
    /// the row; a cancel reject for an unknown order is ignored.
    pub fn apply_exec(&mut self, ev: &ExecEvent) -> Option<usize> {
        match &ev.report {
            DecodedReport::Exec(er) => {
                let orig = er.orig_client_order_id.as_deref().unwrap_or("");
                let found = self.locate(er.order_id, &[orig, &er.client_order_id]);
                if ev.duplicate {
                    return found;
                }
                let i = match found {
                    Some(i) => i,
                    None => {
                        let mut row = self.new_row();
                        row.order_id = (er.order_id != 0).then_some(er.order_id);
                        self.insert(row)
                    }
                };
                // Tag 41 names the original order on cancel and replace reports; otherwise
                // tag 11 is the order's own ClOrdID.
                self.set_client_order_id(
                    i,
                    if orig.is_empty() {
                        er.client_order_id.as_str()
                    } else {
                        orig
                    },
                    false,
                );
                let ts = u64::try_from(er.transact_time_us).unwrap_or(0);
                let row = &mut self.rows[i];
                if ts < row.exec_us || (row.status.is_terminal() && !er.ord_status.is_terminal()) {
                    return Some(i);
                }
                row.exec_us = ts;
                row.has_exec = true;
                row.market = Some(er.market);
                row.symbol = er.symbol.clone();
                row.side = Some(er.side);
                row.ord_type = Some(er.ord_type);
                row.tif = Some(er.tif);
                row.price = er.price.or(row.price.filter(|_| er.ord_type == OrdType::Limit));
                row.qty = er.order_qty;
                row.cum_qty = er.cum_qty;
                row.leaves_qty = er.leaves_qty;
                if er.avg_px.is_some() {
                    row.avg_px = er.avg_px;
                }
                if er.exec_type == ExecType::Rejected {
                    let text = er.text.clone().unwrap_or_default();
                    row.last_reject = Some(RejectNote {
                        code: code_in_fix_text(&text),
                        text,
                    });
                }
                if matches!(er.exec_type, ExecType::Canceled | ExecType::Replaced) {
                    row.cancel_sent_us = None;
                }
                row.set_status(er.ord_status, ts);
                Some(i)
            }
            DecodedReport::CancelReject(cr) => {
                let i = self.locate(cr.order_id, &[&cr.orig_client_order_id])?;
                if ev.duplicate {
                    return Some(i);
                }
                let ts = u64::try_from(cr.transact_time_us).unwrap_or(0);
                let row = &mut self.rows[i];
                row.last_reject = Some(RejectNote {
                    code: code_in_fix_text(&cr.text),
                    text: cr.text.clone(),
                });
                row.cancel_sent_us = None;
                row.set_status(cr.ord_status, ts);
                Some(i)
            }
        }
    }

    /// Attaches a `Reject` to the order it concerns, found through its `client_ref`; returns
    /// that row.
    ///
    /// A rejected cancel or replace is attached to the order it targeted. A rejected new
    /// order is its pending row and, if the server never numbered it, is marked rejected.
    pub fn apply_reject(&mut self, r: &Reject) -> Option<usize> {
        if r.client_ref == 0 {
            return None;
        }
        if let Some(order_id) = self.requests.get(&r.client_ref) {
            let i = *self.by_order_id.get(order_id)?;
            let row = &mut self.rows[i];
            row.last_reject = Some(RejectNote {
                code: Some(r.code),
                text: r.text.clone(),
            });
            if r.ref_msg_type == MsgType::Cancel.as_u8() {
                row.cancel_sent_us = None;
            }
            return Some(i);
        }
        let i = *self.by_client_ref.get(&r.client_ref)?;
        let row = &mut self.rows[i];
        row.last_reject = Some(RejectNote {
            code: Some(r.code),
            text: r.text.clone(),
        });
        if r.ref_msg_type == MsgType::NewOrder.as_u8() && row.order_id.is_none() && row.status == OrdStatus::PendingNew
        {
            row.status = OrdStatus::Rejected;
        }
        Some(i)
    }

    /// Row by index, as returned by the `apply_*` methods.
    pub fn row(&self, i: usize) -> Option<&OrderRow> {
        self.rows.get(i)
    }

    /// Time until the earliest "cancel sent" mark younger than `grace_us` expires.
    pub fn cancel_mark_remaining(&self, now_us: u64, grace_us: u64) -> Option<u64> {
        self.rows
            .iter()
            .filter_map(|r| r.cancel_sent_us)
            .map(|sent| (sent + grace_us).saturating_sub(now_us))
            .filter(|remaining| *remaining > 0)
            .min()
    }
}
