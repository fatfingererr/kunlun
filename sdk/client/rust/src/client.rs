//! The client handle, its event stream, and the state shared with the connection tasks.
//!
//! [`Client`] is cheap to clone and safe to use from any task. Sending (new order, cancel,
//! replace) validates locally, encodes, and queues the frame for the current connection;
//! the call returns as soon as the frame is queued, with the request's `client_ref`.
//! Outcomes arrive as [`Event`]s: [`Event::OrderStatus`] and [`Event::Reject`] carry the same
//! `client_ref`, and the order status also carries the ClOrdID (FIX tag 11) the server assigned.
//! Clients never choose a ClOrdID; cancels and replaces name the original order by its
//! `order_id`. While the client is not logged in, sends fail with [`ClientError::Closed`] and
//! nothing is buffered for later: an order is never sent without the caller knowing.
//!
//! When every clone of a client is dropped, the connection is closed and the event stream
//! ends with [`Event::Closed`].
//!
//! # Market data
//!
//! Market-data subscriptions belong to the connection; the gateway ends them when the connection
//! closes. The client therefore keeps the **desired set** (every symbol subscribed and not
//! unsubscribed since) apart from the set the gateway last confirmed, and sends the whole desired
//! set after every new login (a reconnect included), right after the backfill query and before any
//! user traffic. Each request gets exactly one [`Event::SubscribeResult`]: the gateway's answer,
//! or, when the request is rejected, the reject code. Values arrive as [`Event::MarketData`]
//! (only for symbols of the desired set) and notices as [`Event::MarketNotice`].
//!
//! A [`Event::Reject`] that answers a pending query, target change, market-data request, bar
//! request, or instrument request also ends it at once: a query or a target change then completes
//! with the reject code as its status, a bar or instrument request with `unavailable` and the
//! reject code.
//!
//! # Targets
//!
//! [`Client::set_target`] sets or clears the trading target of one symbol and waits for the
//! answer; [`Client::submit_target`] sends without waiting (the answer arrives as
//! [`Event::QueryResult`]). A target change takes its request ID from the same counter as
//! queries and is answered like a query of kind [`QueryKind::Targets`]: one row, or a status
//! without a row.
//!
//! # Bar pages
//!
//! [`Client::bars`] asks for one page and waits for it; [`Client::submit_bars`] asks without
//! waiting (the page arrives as [`Event::BarsResult`]); [`Client::bars_all`] reads a whole range
//! page by page (see [`crate::bars`]). Nothing is kept between pages: the next page is asked for
//! with the last page's cursor, and not asking any more is the cancellation.
//!
//! # Instrument master
//!
//! [`Client::instruments_page`] asks for one page of the daily A-share instrument master and
//! waits for it, [`Client::instruments_head`] for the first row only (the newest ready day, its
//! revision and the state of today), [`Client::instruments_all`] reads a whole day (see
//! [`crate::instruments`]).
//!
//! # Fill history
//!
//! [`Client::fills_page`] asks for one page of the logged-in account's A-share fills in one
//! symbol and waits for it, [`Client::fills_all`] reads a whole time range (see
//! [`crate::fills`]).

use std::collections::{BTreeSet, HashMap};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures::Stream;
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::fills::FillsResult;
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::data_query::BarsResult;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::wire::client::{
    BarsRequest as WireBarsRequest, Cancel, Downstream, FillsRequest as WireFillsRequest,
    InstrumentsRequest as WireInstrumentsRequest, LoginResponse, MarketItem, MarketSubscribe, MarketUnsubscribe,
    MsgType, NewOrder, NotificationKind, Query, QueryKind, QueryResponse, RawFrame, Reject, Replace, SubscribeResponse,
    TargetAction as WireTargetAction, TargetSet, Upstream, MAX_MARKET_ITEMS,
};
use kunlun_common::wire::{ReplaceChange, WireError};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::{debug, info, warn};

use crate::bars::{BarsCollection, BarsEnd, BarsPage, BarsRequest, BARS_RATE_RETRIES, BARS_RATE_RETRY_DELAY};
use crate::config::{ClientBuilder, ConnectOptions};
use crate::dedup::ReportDedup;
use crate::error::ClientError;
use crate::event::{ConnState, DisconnectReason, Event, ExecEvent, ExecSource};
use crate::fills::{FillHistory, FillsEnd, FillsPage, FillsRequest, FILLS_RATE_RETRIES, FILLS_RATE_RETRY_DELAY};
use crate::ids::RefGen;
use crate::instruments::{
    InstrumentSet, InstrumentsEnd, InstrumentsPage, InstrumentsRequest, INSTRUMENTS_RATE_RETRIES,
    INSTRUMENTS_RATE_RETRY_DELAY, INSTRUMENTS_RESTARTS,
};
use crate::query::{PartOutcome, QueryAssembler, QueryResult, Waiter};
use crate::session::Outbound;
use crate::supervisor;
use crate::tls::{TargetInfo, TlsDialer};

/// A new order to send.
///
/// Build it with [`NewOrderRequest::limit`] or [`NewOrderRequest::market_order`] and adjust
/// with the `with_*` methods. Time in force defaults to DAY. The server assigns the ClOrdID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOrderRequest {
    /// Market; `None` lets the server detect it from the symbol
    pub market: Option<Market>,
    /// Symbol, for example `EURUSD` or `600519`
    pub symbol: String,
    /// Side
    pub side: Side,
    /// Order type
    pub ord_type: OrdType,
    /// Time in force
    pub tif: TimeInForce,
    /// Limit price; `(0, 0)` for market orders
    pub price: Price,
    /// Quantity (base units for FX, shares for A-shares)
    pub qty: u64,
}

impl NewOrderRequest {
    /// Limit order, DAY.
    pub fn limit(
        market: impl Into<Option<Market>>,
        symbol: impl Into<String>,
        side: Side,
        price: Price,
        qty: u64,
    ) -> Self {
        Self {
            market: market.into(),
            symbol: symbol.into(),
            side,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price,
            qty,
        }
    }

    /// Market order, DAY.
    pub fn market_order(market: impl Into<Option<Market>>, symbol: impl Into<String>, side: Side, qty: u64) -> Self {
        Self {
            market: market.into(),
            symbol: symbol.into(),
            side,
            ord_type: OrdType::Market,
            tif: TimeInForce::Day,
            price: Price::ZERO,
            qty,
        }
    }

    /// Sets the time in force.
    pub fn with_tif(mut self, tif: TimeInForce) -> Self {
        self.tif = tif;
        self
    }
}

/// What a target change does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetAction {
    /// Set the target: trade `amount_minor` on `side` on the target day.
    Set {
        /// Side of the target
        side: Side,
        /// Target traded amount in minor units of the symbol's currency (fen for CNY); above 0
        amount_minor: u64,
    },
    /// Clear the target.
    Clear,
}

/// A change of the trading target of one symbol of the account.
///
/// Build it with [`TargetRequest::set`] or [`TargetRequest::clear`]. `base_rev` names the
/// version the change is based on: the `rev` of the symbol's row in the latest
/// [`QueryKind::Targets`] answer, 0 for a symbol without a row. A change whose `base_rev` is no
/// longer the current version is refused with status 5013 (`target_conflict`), and the answer
/// carries the current row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetRequest {
    /// Market; targets exist for A-shares ([`Market::CnA`]) only
    pub market: Market,
    /// Symbol, for example `600519`
    pub symbol: String,
    /// Set or clear
    pub action: TargetAction,
    /// Version the change is based on
    pub base_rev: u32,
    /// Optional note, at most [`MAX_TARGET_NOTE_LEN`](crate::MAX_TARGET_NOTE_LEN) bytes of UTF-8
    pub note: String,
}

impl TargetRequest {
    /// Sets the target of `symbol` to `side` and `amount_minor`, without a note.
    pub fn set(market: Market, symbol: impl Into<String>, side: Side, amount_minor: u64, base_rev: u32) -> Self {
        Self {
            market,
            symbol: symbol.into(),
            action: TargetAction::Set { side, amount_minor },
            base_rev,
            note: String::new(),
        }
    }

    /// Clears the target of `symbol`, without a note.
    pub fn clear(market: Market, symbol: impl Into<String>, base_rev: u32) -> Self {
        Self {
            market,
            symbol: symbol.into(),
            action: TargetAction::Clear,
            base_rev,
            note: String::new(),
        }
    }

    /// Sets the note.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    /// The `TargetSet` message of this change for `full_account` and `request_id`.
    fn to_wire(&self, full_account: FullAccount, request_id: u32) -> TargetSet {
        let (action, side, amount_minor) = match self.action {
            TargetAction::Set { side, amount_minor } => (WireTargetAction::Set, Some(side), amount_minor),
            TargetAction::Clear => (WireTargetAction::Clear, None, 0),
        };
        TargetSet {
            full_account,
            request_id,
            market: self.market,
            symbol: self.symbol.clone(),
            action,
            side,
            amount_minor,
            base_rev: self.base_rev,
            note: self.note.clone(),
        }
    }
}

/// Stream of [`Event`]s for one client.
///
/// The queue is unbounded so that a slow consumer never stalls heartbeat handling; consume it
/// promptly. The stream ends after [`Event::Closed`].
#[derive(Debug)]
pub struct Events {
    rx: mpsc::UnboundedReceiver<Event>,
}

impl Events {
    pub(crate) fn from_receiver(rx: mpsc::UnboundedReceiver<Event>) -> Self {
        Self { rx }
    }

    /// Next event; `None` once the client has stopped and every event was consumed.
    pub async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await
    }

    /// Next event if one is queued.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

impl Stream for Events {
    type Item = Event;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Event>> {
        self.rx.poll_recv(cx)
    }
}

/// Handle to a logged-in (or reconnecting) gateway connection.
#[derive(Clone)]
pub struct Client {
    shared: Arc<Shared>,
    _guard: Arc<DropGuard>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("account", &self.shared.opts.account)
            .field("state", &self.state())
            .field("session_id", &self.session_id())
            .finish()
    }
}

impl Client {
    /// Starts building connection options for the gateway at `addr` (`host:port`).
    pub fn builder(addr: impl Into<String>) -> ClientBuilder {
        ClientBuilder::new(addr)
    }

    /// Connects over TCP + TLS, logs in, and returns the handle with its event stream.
    ///
    /// The first event is [`Event::LoggedIn`]. A failure of this first login is returned as
    /// an error; automatic reconnect only covers connections lost afterwards.
    pub async fn connect(opts: ConnectOptions) -> Result<(Client, Events), ClientError> {
        opts.validate()?;
        let dialer = TlsDialer::new(&opts)?;
        supervisor::start(opts, dialer).await
    }

    pub(crate) fn from_shared(shared: Arc<Shared>) -> Self {
        let guard = Arc::new(shared.cancel.clone().drop_guard());
        Self { shared, _guard: guard }
    }

    /// Logged-in account.
    pub fn account(&self) -> FullAccount {
        self.shared.opts.account
    }

    /// Session ID of the current connection; `None` while not logged in.
    pub fn session_id(&self) -> Option<u64> {
        self.shared.link().as_ref().map(|l| l.session_id)
    }

    /// The gateway address the current connection logged in to: the primary address (target 0)
    /// or one of its backup ports (target 1, 2, …, in the order of
    /// [`ConnectOptions::backup_ports`]); `None` while not logged in.
    pub fn connected_addr(&self) -> Option<TargetInfo> {
        self.shared.link().as_ref().map(|l| l.target.clone())
    }

    /// Current connection state.
    pub fn state(&self) -> ConnState {
        *lock(&self.shared.state)
    }

    /// Highest `reply_seq` received so far (live or backfill).
    pub fn max_reply_seq(&self) -> Option<u64> {
        self.shared.dedup.max_reply_seq()
    }

    /// Round-trip time of the most recently answered heartbeat.
    pub fn last_rtt(&self) -> Option<Duration> {
        *lock(&self.shared.last_rtt)
    }

    /// The most recent accepted login response (session ID, server time, and the server's
    /// English text). It is set before the matching [`Event::LoggedIn`] is delivered and kept
    /// after a disconnect.
    pub fn last_login(&self) -> Option<LoginResponse> {
        lock(&self.shared.last_login).clone()
    }

    /// Validates and queues a new order; returns its `client_ref`.
    ///
    /// The answer is an [`Event::OrderStatus`] with the same `client_ref`: `New` with the
    /// `order_id` and the server-assigned ClOrdID, or `Rejected`.
    pub fn new_order(&self, req: NewOrderRequest) -> Result<u32, ClientError> {
        let client_ref = self.shared.refs.next();
        let order = NewOrder {
            full_account: self.account(),
            client_ref,
            market: req.market,
            symbol: req.symbol,
            side: req.side,
            ord_type: req.ord_type,
            tif: req.tif,
            price: req.price,
            qty: req.qty,
        };
        order.validate()?;
        self.shared.send_frame(Upstream::NewOrder(order).to_frame()?)?;
        Ok(client_ref)
    }

    /// Queues a cancel of the order `order_id`; returns the request's `client_ref`.
    ///
    /// A refusal arrives as [`Event::Reject`] with the same `client_ref`; the outcome of an
    /// accepted cancel arrives as execution reports (tag 11 is the cancel's server-assigned
    /// ClOrdID, tag 41 the original order's).
    pub fn cancel(&self, order_id: u64) -> Result<u32, ClientError> {
        let client_ref = self.shared.refs.next();
        let msg = Upstream::Cancel(Cancel {
            full_account: self.account(),
            client_ref,
            order_id,
        });
        self.shared.send_frame(msg.to_frame()?)?;
        Ok(client_ref)
    }

    /// Queues a replace (new price or new total quantity) of the order `order_id`; returns the
    /// request's `client_ref`. Answers arrive as for [`Client::cancel`].
    pub fn replace(&self, order_id: u64, change: ReplaceChange) -> Result<u32, ClientError> {
        validate_change(&change)?;
        let client_ref = self.shared.refs.next();
        let msg = Upstream::Replace(Replace {
            full_account: self.account(),
            client_ref,
            order_id,
            change,
        });
        self.shared.send_frame(msg.to_frame()?)?;
        Ok(client_ref)
    }

    /// Sends a query and waits for the complete answer (all parts assembled).
    ///
    /// Orders and reports (kinds 1–4) fill [`QueryResult::orders`] or [`QueryResult::replies`];
    /// positions, account PnL, order PnL, targets, and cash (kinds 5–9, answered by the position
    /// service with the figures at the time of the query) fill [`QueryResult::positions`],
    /// [`QueryResult::pnl`], [`QueryResult::order_pnls`], [`QueryResult::targets`], or
    /// [`QueryResult::cash`]; the risk plan and the tasks (kinds 10 and 11, answered by the
    /// account service) fill [`QueryResult::risk_plan`] and [`QueryResult::tasks`].
    ///
    /// Fails with [`ClientError::Timeout`] after the request timeout and with
    /// [`ClientError::Closed`] if the connection ends first. A server-side error is reported
    /// in [`QueryResult::status`], not as an `Err`: for example `6003` while the position service
    /// is unavailable, or `5006` for an order the account does not have today.
    pub async fn query(&self, kind: QueryKind) -> Result<QueryResult, ClientError> {
        let (tx, rx) = oneshot::channel();
        let request_id = self.shared.send_query(kind, Waiter::Reply(tx))?;
        self.answer_of(request_id, rx, "query response").await
    }

    /// Sends a query without waiting; returns its request ID. The assembled answer arrives
    /// as [`Event::QueryResult`].
    pub fn submit_query(&self, kind: QueryKind) -> Result<u32, ClientError> {
        self.shared.send_query(kind, Waiter::Event)
    }

    /// Reads the account's risk plan (query kind 10) and waits for the answer: with status 0,
    /// [`QueryResult::risk_plan`] holds the risk day, the limit pools and the inventory levels;
    /// status `4004` means the server does not serve risk control (see [`crate::risk`]).
    pub async fn risk_plan(&self) -> Result<QueryResult, ClientError> {
        self.query(QueryKind::RiskPlan).await
    }

    /// Reads the account's tasks (query kind 11) and waits for the answer: with status 0,
    /// [`QueryResult::tasks`] holds the header of the `trading` view they come from and one entry
    /// per task; status `4004` means the server does not serve tasks (see [`crate::task`]).
    pub async fn tasks(&self) -> Result<QueryResult, ClientError> {
        self.query(QueryKind::Tasks).await
    }

    /// Sets or clears the trading target of one symbol and waits for the answer.
    ///
    /// kunlun-position keeps the target and answers once the change is stored. The answer is a
    /// [`QueryResult`] of kind [`QueryKind::Targets`]:
    ///
    /// - status 0 with one row in [`QueryResult::targets`]: the target after the change (also
    ///   when the same change with the same `base_rev` was applied before, as for a resend);
    /// - status 5013 (`target_conflict`) with one row: `base_rev` is not the current version and
    ///   the row is the current target; nothing was changed;
    /// - a status without a row: 5014 (`target_rejected`: the market, the amount or the number of
    ///   targets is beyond the server's limits), 4004 (targets are not served), 6000, 6001, or
    ///   6003 (the position service is busy or unavailable), 2206 (account mismatch).
    ///
    /// A malformed change (symbol format, a zero amount, a note longer than
    /// [`MAX_TARGET_NOTE_LEN`](crate::MAX_TARGET_NOTE_LEN) bytes) fails with
    /// [`ClientError::Wire`] and is not sent. Fails with [`ClientError::Timeout`] after the request
    /// timeout and with [`ClientError::Closed`] while not logged in or when the connection ends
    /// first; the change may have been applied then, so read the targets before trying again.
    pub async fn set_target(&self, req: TargetRequest) -> Result<QueryResult, ClientError> {
        let (tx, rx) = oneshot::channel();
        let request_id = self.shared.send_target(&req, Waiter::Reply(tx))?;
        self.answer_of(request_id, rx, "target response").await
    }

    /// Sends a target change without waiting; returns its request ID. The answer arrives as
    /// [`Event::QueryResult`] (see [`Client::set_target`]).
    pub fn submit_target(&self, req: TargetRequest) -> Result<u32, ClientError> {
        self.shared.send_target(&req, Waiter::Event)
    }

    /// Waits for the answer of the registered request `request_id`; forgets the request after
    /// the request timeout (`what` names the awaited answer).
    async fn answer_of(
        &self,
        request_id: u32,
        rx: oneshot::Receiver<Result<QueryResult, ClientError>>,
        what: &'static str,
    ) -> Result<QueryResult, ClientError> {
        match tokio::time::timeout(self.shared.opts.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => {
                lock(&self.shared.queries).remove(request_id);
                Err(ClientError::Timeout(what))
            }
        }
    }

    /// Adds `items` to the desired market-data set and subscribes them; returns the request ID.
    ///
    /// The answer arrives as [`Event::SubscribeResult`] with the same `request_id`; the current
    /// value of each accepted symbol follows as [`Event::MarketData`]. At most
    /// [`MAX_MARKET_ITEMS`] items per call. While the client is not logged in the call fails with
    /// [`ClientError::Closed`], but the desired set is still changed and is sent after the next
    /// login. Invalid items (a malformed symbol, too many) fail with [`ClientError::Wire`] and
    /// change nothing.
    pub fn subscribe_market(&self, items: &[MarketItem]) -> Result<u32, ClientError> {
        self.shared.market_request(MarketChange::Add(items.to_vec()))
    }

    /// Removes `items` from the desired set and unsubscribes them; returns the request ID. The
    /// answer arrives as [`Event::SubscribeResult`]; a symbol the connection did not have is
    /// listed there as `not_subscribed`. Sending follows [`Client::subscribe_market`].
    pub fn unsubscribe_market(&self, items: &[MarketItem]) -> Result<u32, ClientError> {
        self.shared.market_request(MarketChange::Remove(items.to_vec()))
    }

    /// Empties the desired set and unsubscribes every symbol of the connection; returns the
    /// request ID. Sending follows [`Client::subscribe_market`].
    pub fn unsubscribe_market_all(&self) -> Result<u32, ClientError> {
        self.shared.market_request(MarketChange::RemoveAll)
    }

    /// Makes `items` the whole desired set and the connection's whole subscription (symbols not
    /// listed are unsubscribed); returns the request ID. Sending follows
    /// [`Client::subscribe_market`].
    pub fn replace_market_subscriptions(&self, items: &[MarketItem]) -> Result<u32, ClientError> {
        self.shared.market_request(MarketChange::Replace(items.to_vec()))
    }

    /// The desired market-data set, sorted: what this client asked for, whether or not the
    /// gateway accepted it.
    pub fn market_subscriptions(&self) -> Vec<MarketItem> {
        lock(&self.shared.market).desired.iter().cloned().collect()
    }

    /// The connection's subscriptions as the gateway last confirmed them (empty right after a
    /// login, until the answer to the re-subscription arrives).
    pub fn market_active(&self) -> Vec<MarketItem> {
        lock(&self.shared.market).active.iter().cloned().collect()
    }

    /// Asks for one page of bars and waits for it.
    ///
    /// The page's [`BarsPage::result`] says why there are no bars when there are none
    /// (`unknown_symbol`, `unsupported_period`, `invalid_range`, `unavailable`, `rate_limited`;
    /// an empty `ok` page is a range without bars). A request the gateway rejects ends at once
    /// with `unavailable` and the reject code. Fails with [`ClientError::Timeout`] after the
    /// request timeout, [`ClientError::Closed`] while not logged in or when the connection ends
    /// first, and [`ClientError::Wire`] for a malformed symbol.
    pub async fn bars(&self, req: &BarsRequest) -> Result<BarsPage, ClientError> {
        let (tx, rx) = oneshot::channel();
        let request_id = self.shared.send_bars(req, BarsWaiter::Reply(tx))?;
        match tokio::time::timeout(self.shared.opts.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => {
                lock(&self.shared.bars).remove(&request_id);
                Err(ClientError::Timeout("bars response"))
            }
        }
    }

    /// Asks for one page of bars without waiting; returns the request ID. The page arrives as
    /// [`Event::BarsResult`].
    pub fn submit_bars(&self, req: &BarsRequest) -> Result<u32, ClientError> {
        self.shared.send_bars(req, BarsWaiter::Event)
    }

    /// Reads the range of `req` from its cursor on, page by page, and returns every bar.
    ///
    /// Before each page `cancel` (when given) is checked; `on_page` sees every page received.
    /// Reading stops at the end of the range ([`BarsEnd::Complete`]), at a page that is not `ok`
    /// ([`BarsEnd::Failed`], with its result and reject code), when cancelled
    /// ([`BarsEnd::Cancelled`]), or after `max_pages` pages ([`BarsEnd::PageLimit`];
    /// [`crate::bars::DEFAULT_MAX_BAR_PAGES`] is a sensible bound). The collection's
    /// `next_cursor_us` continues an unfinished read. A `rate_limited` page is asked for again
    /// after [`BARS_RATE_RETRY_DELAY`], up to [`BARS_RATE_RETRIES`] times in a row. Errors of
    /// [`Client::bars`] end the reading with that error.
    pub async fn bars_all(
        &self,
        req: &BarsRequest,
        max_pages: usize,
        cancel: Option<&AtomicBool>,
        mut on_page: impl FnMut(&BarsPage),
    ) -> Result<BarsCollection, ClientError> {
        let mut next = req.clone();
        let mut out = BarsCollection::new(req.cursor_us);
        let mut limited = 0;
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                out.end = BarsEnd::Cancelled;
                return Ok(out);
            }
            if out.pages >= max_pages.max(1) {
                out.end = BarsEnd::PageLimit;
                return Ok(out);
            }
            let page = self.bars(&next).await?;
            if page.result == BarsResult::RateLimited.as_u8() && page.reject_code == 0 && limited < BARS_RATE_RETRIES {
                limited += 1;
                tokio::time::sleep(BARS_RATE_RETRY_DELAY).await;
                continue;
            }
            limited = 0;
            out.pages += 1;
            on_page(&page);
            if !page.is_ok() {
                out.end = BarsEnd::Failed;
                out.result = page.result;
                out.reject_code = page.reject_code;
                return Ok(out);
            }
            out.next_cursor_us = page.next_cursor_us;
            out.bars.extend(page.bars);
            if !page.has_more {
                out.end = BarsEnd::Complete;
                return Ok(out);
            }
            next.cursor_us = out.next_cursor_us;
        }
    }

    /// Asks for one page of the instrument master and waits for it.
    ///
    /// The page's [`InstrumentsPage::result`] says why there are no rows when there are none
    /// (`not_found`: no ready day matches; `changed`: the day has another revision than
    /// `req.rev`, start again from the first page; `invalid`, `unavailable`, `rate_limited`). A
    /// request the gateway rejects ends at once with `unavailable` and the reject code (4004: the
    /// server does not provide the instrument master, [`InstrumentsPage::not_served`]). Fails
    /// with [`ClientError::Timeout`] after the request timeout, [`ClientError::Closed`] while not
    /// logged in or when the connection ends first, and [`ClientError::Wire`] for a malformed
    /// cursor.
    pub async fn instruments_page(&self, req: &InstrumentsRequest) -> Result<InstrumentsPage, ClientError> {
        let (tx, rx) = oneshot::channel();
        let request_id = self.shared.send_instruments(req, tx)?;
        match tokio::time::timeout(self.shared.opts.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => {
                lock(&self.shared.instruments).remove(&request_id);
                Err(ClientError::Timeout("instruments response"))
            }
        }
    }

    /// The head of the instrument master of `market`: the first page of its newest ready day with
    /// one row. Its `trading_day`, `rev`, `phase`, `total` and `published_us` name the version to
    /// read, `latest_day` and `latest_status` how today stands ([`crate::today_status`]); a
    /// `not_found` page has no ready day yet but still says how the newest day stands.
    pub async fn instruments_head(&self, market: Market) -> Result<InstrumentsPage, ClientError> {
        self.instruments_page(&InstrumentsRequest {
            market,
            limit: 1,
            ..InstrumentsRequest::cna()
        })
        .await
    }

    /// Reads the instrument master of `market` for `trading_day` (`YYYYMMDD`; 0 for the newest
    /// ready day) page by page and returns every row.
    ///
    /// Every page after the first is held to the first page's day and revision. A page answered
    /// `changed` (a new revision was published meanwhile), or a reading whose row count differs
    /// from the revision's `total`, starts again from the first page, [`INSTRUMENTS_RESTARTS`]
    /// time(s); a `rate_limited` page is asked for again after [`INSTRUMENTS_RATE_RETRY_DELAY`],
    /// up to [`INSTRUMENTS_RATE_RETRIES`] times in a row. Before each page `cancel` (when given) is
    /// checked; `on_page` sees every page received. Reading stops when every row was read
    /// ([`InstrumentsEnd::Complete`]), at a page that is not `ok` ([`InstrumentsEnd::Failed`], with
    /// its result and reject code in the set), when cancelled ([`InstrumentsEnd::Cancelled`]), or
    /// after `max_pages` pages ([`InstrumentsEnd::PageLimit`];
    /// [`crate::instruments::DEFAULT_MAX_INSTRUMENT_PAGES`] is a sensible bound). Errors of
    /// [`Client::instruments_page`] end the reading with that error.
    pub async fn instruments_all(
        &self,
        market: Market,
        trading_day: u32,
        max_pages: usize,
        cancel: Option<&AtomicBool>,
        mut on_page: impl FnMut(&InstrumentsPage),
    ) -> Result<InstrumentSet, ClientError> {
        let first = InstrumentsRequest {
            market,
            trading_day,
            ..InstrumentsRequest::cna()
        };
        let mut next = first.clone();
        let mut out = InstrumentSet::new(market);
        let mut limited = 0;
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                out.end = InstrumentsEnd::Cancelled;
                out.index();
                return Ok(out);
            }
            if out.pages >= max_pages.max(1) {
                out.end = InstrumentsEnd::PageLimit;
                out.index();
                return Ok(out);
            }
            let page = self.instruments_page(&next).await?;
            if page.result == InstrumentsResult::RateLimited.as_u8()
                && page.reject_code == 0
                && limited < INSTRUMENTS_RATE_RETRIES
            {
                limited += 1;
                tokio::time::sleep(INSTRUMENTS_RATE_RETRY_DELAY).await;
                continue;
            }
            limited = 0;
            out.pages += 1;
            on_page(&page);
            let changed = page.result == InstrumentsResult::Changed.as_u8() && page.reject_code == 0;
            if changed && out.restarts < INSTRUMENTS_RESTARTS {
                debug!(
                    "client.instruments: changed day={} rev={}; reading again from the first page",
                    page.trading_day, page.rev
                );
                out.restarts += 1;
                out.clear_rows();
                next = first.clone();
                continue;
            }
            if next == first {
                out.take_head(&page);
            } else {
                out.latest_day = page.latest_day;
                out.latest_status = page.latest_status();
            }
            if !page.is_ok() {
                out.end = InstrumentsEnd::Failed;
                out.result = page.result;
                out.reject_code = page.reject_code;
                out.index();
                return Ok(out);
            }
            out.items.extend(page.items);
            if !page.has_more {
                if out.items.len() != out.total as usize && out.restarts < INSTRUMENTS_RESTARTS {
                    debug!(
                        "client.instruments: rows={} total={}; reading again from the first page",
                        out.items.len(),
                        out.total
                    );
                    out.restarts += 1;
                    out.clear_rows();
                    next = first.clone();
                    continue;
                }
                out.end = InstrumentsEnd::Complete;
                out.index();
                return Ok(out);
            }
            next = InstrumentsRequest {
                trading_day: page.trading_day,
                rev: page.rev,
                cursor: page.next_cursor,
                ..first.clone()
            };
        }
    }

    /// Asks for one page of the logged-in account's fill history and waits for it.
    ///
    /// The page's [`FillsPage::result`] says why there are no fills when there are none
    /// (`invalid`: not an A-share code, a malformed range or cursor; `unavailable`,
    /// `rate_limited`). A request the gateway rejects ends at once with `unavailable` and the reject
    /// code (4004: the server does not provide the fill history, [`FillsPage::not_served`]). Fails
    /// with [`ClientError::Timeout`] after the request timeout, [`ClientError::Closed`] while not
    /// logged in or when the connection ends first, and [`ClientError::Wire`] for a malformed
    /// symbol or cursor.
    pub async fn fills_page(&self, req: &FillsRequest) -> Result<FillsPage, ClientError> {
        let (tx, rx) = oneshot::channel();
        let request_id = self.shared.send_fills(req, tx)?;
        match tokio::time::timeout(self.shared.opts.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => {
                lock(&self.shared.fills).remove(&request_id);
                Err(ClientError::Timeout("fills response"))
            }
        }
    }

    /// Reads the logged-in account's A-share fills in `symbol` with `from_us <= time < to_us`
    /// (UTC microseconds) page by page, oldest first.
    ///
    /// A `rate_limited` page is asked for again after [`FILLS_RATE_RETRY_DELAY`], up to
    /// [`FILLS_RATE_RETRIES`] times in a row. Reading stops when every fill was read
    /// ([`FillsEnd::Complete`]), at a page that is not `ok` ([`FillsEnd::Failed`], with its result
    /// and reject code in the history), or after `max_pages` pages ([`FillsEnd::PageLimit`];
    /// [`crate::fills::DEFAULT_MAX_FILL_PAGES`] is a sensible bound). Errors of
    /// [`Client::fills_page`] end the reading with that error.
    pub async fn fills_all(
        &self,
        symbol: &str,
        from_us: i64,
        to_us: i64,
        max_pages: usize,
    ) -> Result<FillHistory, ClientError> {
        let mut next = FillsRequest::cna(symbol, from_us, to_us);
        let mut out = FillHistory::default();
        let mut limited = 0;
        loop {
            if out.pages >= max_pages.max(1) {
                out.end = FillsEnd::PageLimit;
                return Ok(out);
            }
            let page = self.fills_page(&next).await?;
            if page.result == FillsResult::RateLimited.as_u8() && page.reject_code == 0 && limited < FILLS_RATE_RETRIES
            {
                limited += 1;
                tokio::time::sleep(FILLS_RATE_RETRY_DELAY).await;
                continue;
            }
            limited = 0;
            out.pages += 1;
            if !page.is_ok() {
                out.end = FillsEnd::Failed;
                out.result = page.result;
                out.reject_code = page.reject_code;
                return Ok(out);
            }
            out.items.extend(page.items);
            if !page.has_more {
                out.end = FillsEnd::Complete;
                return Ok(out);
            }
            next.cursor = page.next_cursor;
        }
    }

    /// Sends a heartbeat and waits for the answer; returns the round-trip time.
    pub async fn ping(&self) -> Result<Duration, ClientError> {
        let (tx, rx) = oneshot::channel();
        self.shared.send(Outbound::Ping(tx))?;
        match tokio::time::timeout(self.shared.opts.request_timeout, rx).await {
            Ok(Ok(rtt)) => Ok(rtt),
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => Err(ClientError::Timeout("heartbeat response")),
        }
    }

    /// Queues a heartbeat without waiting; the round-trip time shows up in
    /// [`Client::last_rtt`] once answered.
    pub fn send_heartbeat(&self) -> Result<(), ClientError> {
        let (tx, _rx) = oneshot::channel();
        self.shared.send(Outbound::Ping(tx))
    }

    /// Closes the connection (there is no logout message; closing the socket ends the
    /// session) and waits until the client has stopped. Frames already queued are written
    /// first. Further sends fail with [`ClientError::Closed`].
    pub async fn close(&self) {
        self.shared.cancel.cancel();
        let mut stopped = self.shared.stopped.subscribe();
        let _ = stopped.wait_for(|s| *s).await;
    }

    /// Asks the client to stop without waiting.
    pub fn close_now(&self) {
        self.shared.cancel.cancel();
    }
}

fn validate_change(change: &ReplaceChange) -> Result<(), WireError> {
    match change {
        ReplaceChange::Price(p) if !p.is_positive() => Err(WireError::InvalidField {
            field: "new_price",
            reason: "must be greater than 0".into(),
        }),
        ReplaceChange::Qty(0) => Err(WireError::InvalidField {
            field: "new_qty",
            reason: "must be greater than 0".into(),
        }),
        _ => Ok(()),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A change of the desired market-data set, and the request that carries it.
#[derive(Debug, Clone)]
enum MarketChange {
    Add(Vec<MarketItem>),
    Remove(Vec<MarketItem>),
    RemoveAll,
    Replace(Vec<MarketItem>),
}

/// Who waits for a bar page.
pub(crate) enum BarsWaiter {
    /// [`Client::bars`]
    Reply(oneshot::Sender<Result<BarsPage, ClientError>>),
    /// [`Client::submit_bars`]: delivered as [`Event::BarsResult`]
    Event,
}

/// A bar request sent and not answered yet.
pub(crate) struct PendingBars {
    waiter: BarsWaiter,
    cursor_us: i64,
}

/// An instrument request sent and not answered yet.
pub(crate) struct PendingInstruments {
    reply: oneshot::Sender<Result<InstrumentsPage, ClientError>>,
    market: u8,
    cursor: String,
}

/// A fill history request sent and not answered yet.
pub(crate) struct PendingFills {
    reply: oneshot::Sender<Result<FillsPage, ClientError>>,
    cursor: String,
}

/// Market-data subscriptions of the client.
#[derive(Debug, Default)]
pub(crate) struct MarketBook {
    /// Every symbol the user subscribed and did not unsubscribe since.
    desired: BTreeSet<MarketItem>,
    /// The connection's set as the gateway last answered.
    active: BTreeSet<MarketItem>,
    /// Market-data requests sent on the current connection and not answered yet.
    pending: BTreeSet<u32>,
}

fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// What a downstream frame means for the connection loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inbound {
    /// A heartbeat answer
    Heartbeat,
    /// The server announced a shutdown
    ShutdownNotice,
    /// Anything else (already turned into an event)
    Other,
}

/// The connection currently able to send.
pub(crate) struct Link {
    session_id: u64,
    /// The gateway address the connection logged in to
    target: TargetInfo,
    out: mpsc::UnboundedSender<Outbound>,
}

/// State shared by the client handles and the connection tasks.
pub(crate) struct Shared {
    pub(crate) opts: ConnectOptions,
    pub(crate) cancel: CancellationToken,
    events: Mutex<Option<mpsc::UnboundedSender<Event>>>,
    link: Mutex<Option<Link>>,
    state: Mutex<ConnState>,
    refs: RefGen,
    dedup: ReportDedup,
    queries: Mutex<QueryAssembler>,
    market: Mutex<MarketBook>,
    /// Bar requests waiting for their page, by request ID
    bars: Mutex<HashMap<u32, PendingBars>>,
    /// Instrument requests waiting for their page, by request ID
    instruments: Mutex<HashMap<u32, PendingInstruments>>,
    fills: Mutex<HashMap<u32, PendingFills>>,
    /// Lowest starting point of backfills that were interrupted by a disconnect
    backfill_floor: Mutex<Option<u64>>,
    last_rtt: Mutex<Option<Duration>>,
    last_login: Mutex<Option<LoginResponse>>,
    stopped: watch::Sender<bool>,
}

impl Shared {
    pub(crate) fn new(opts: ConnectOptions, events: mpsc::UnboundedSender<Event>) -> Self {
        let keep_days = opts.dedup_keep_days;
        Self {
            opts,
            cancel: CancellationToken::new(),
            events: Mutex::new(Some(events)),
            link: Mutex::new(None),
            state: Mutex::new(ConnState::Connecting),
            refs: RefGen::new(),
            dedup: ReportDedup::new(keep_days),
            queries: Mutex::new(QueryAssembler::default()),
            market: Mutex::new(MarketBook::default()),
            bars: Mutex::new(HashMap::new()),
            instruments: Mutex::new(HashMap::new()),
            fills: Mutex::new(HashMap::new()),
            backfill_floor: Mutex::new(None),
            last_rtt: Mutex::new(None),
            last_login: Mutex::new(None),
            stopped: watch::channel(false).0,
        }
    }

    fn link(&self) -> MutexGuard<'_, Option<Link>> {
        lock(&self.link)
    }

    pub(crate) fn emit(&self, ev: Event) {
        if let Some(tx) = lock(&self.events).as_ref() {
            let _ = tx.send(ev);
        }
    }

    pub(crate) fn send(&self, item: Outbound) -> Result<(), ClientError> {
        match self.link().as_ref() {
            Some(l) => l.out.send(item).map_err(|_| ClientError::Closed),
            None => Err(ClientError::Closed),
        }
    }

    fn send_frame(&self, frame: Vec<u8>) -> Result<(), ClientError> {
        self.send(Outbound::Frame(frame))
    }

    /// Registers and sends a query; returns its request ID.
    fn send_query(&self, kind: QueryKind, waiter: Waiter) -> Result<u32, ClientError> {
        let request_id = self.refs.next();
        let frame = Upstream::Query(Query {
            full_account: self.opts.account,
            request_id,
            kind,
        })
        .to_frame()?;
        self.register_and_send(request_id, kind, waiter, frame)
    }

    /// Validates, registers, and sends a target change; returns its request ID. Its answer is
    /// assembled like that of a query of kind [`QueryKind::Targets`].
    fn send_target(&self, req: &TargetRequest, waiter: Waiter) -> Result<u32, ClientError> {
        let request_id = self.refs.next();
        let msg = req.to_wire(self.opts.account, request_id);
        msg.validate()?;
        let frame = Upstream::TargetSet(msg).to_frame()?;
        self.register_and_send(request_id, QueryKind::Targets, waiter, frame)
    }

    /// Registers the request before sending it, so an immediate answer is never missed, and
    /// forgets it again when the send fails.
    fn register_and_send(
        &self,
        request_id: u32,
        kind: QueryKind,
        waiter: Waiter,
        frame: Vec<u8>,
    ) -> Result<u32, ClientError> {
        lock(&self.queries).register(request_id, kind, waiter);
        if let Err(e) = self.send_frame(frame) {
            lock(&self.queries).remove(request_id);
            return Err(e);
        }
        Ok(request_id)
    }

    /// Registers and sends a bar request; returns its request ID.
    fn send_bars(&self, req: &BarsRequest, waiter: BarsWaiter) -> Result<u32, ClientError> {
        let request_id = self.refs.next();
        let msg = WireBarsRequest {
            full_account: self.opts.account,
            request_id,
            market: req.market,
            symbol: req.symbol.clone(),
            period_s: req.period_s,
            from_us: req.from_us,
            to_us: req.to_us,
            cursor_us: req.cursor_us,
            limit: req.limit,
            include_forming: req.include_forming,
        };
        let frame = Upstream::BarsRequest(msg).to_frame()?;
        lock(&self.bars).insert(
            request_id,
            PendingBars {
                waiter,
                cursor_us: req.cursor_us,
            },
        );
        if let Err(e) = self.send_frame(frame) {
            lock(&self.bars).remove(&request_id);
            return Err(e);
        }
        Ok(request_id)
    }

    /// Registers and sends an instrument request; returns its request ID.
    fn send_instruments(
        &self,
        req: &InstrumentsRequest,
        reply: oneshot::Sender<Result<InstrumentsPage, ClientError>>,
    ) -> Result<u32, ClientError> {
        let request_id = self.refs.next();
        let msg = WireInstrumentsRequest {
            full_account: self.opts.account,
            request_id,
            market: req.market,
            trading_day: req.trading_day,
            rev: req.rev,
            cursor: req.cursor.clone(),
            limit: req.limit,
        };
        msg.validate()?;
        let frame = Upstream::InstrumentsRequest(msg).to_frame()?;
        lock(&self.instruments).insert(
            request_id,
            PendingInstruments {
                reply,
                market: req.market.as_u8(),
                cursor: req.cursor.clone(),
            },
        );
        if let Err(e) = self.send_frame(frame) {
            lock(&self.instruments).remove(&request_id);
            return Err(e);
        }
        Ok(request_id)
    }

    /// Registers and sends a fill history request; returns its request ID.
    fn send_fills(
        &self,
        req: &FillsRequest,
        reply: oneshot::Sender<Result<FillsPage, ClientError>>,
    ) -> Result<u32, ClientError> {
        let request_id = self.refs.next();
        let msg = WireFillsRequest {
            full_account: self.opts.account,
            request_id,
            market: req.market,
            symbol: req.symbol.clone(),
            from_us: req.from_us,
            to_us: req.to_us,
            cursor: req.cursor.clone(),
            limit: req.limit,
        };
        msg.validate()?;
        let frame = Upstream::FillsRequest(msg).to_frame()?;
        lock(&self.fills).insert(
            request_id,
            PendingFills {
                reply,
                cursor: req.cursor.clone(),
            },
        );
        if let Err(e) = self.send_frame(frame) {
            lock(&self.fills).remove(&request_id);
            return Err(e);
        }
        Ok(request_id)
    }

    /// Hands a page to whoever waits for it.
    fn deliver_bars(&self, waiter: BarsWaiter, page: BarsPage) {
        match waiter {
            BarsWaiter::Reply(tx) => {
                let _ = tx.send(Ok(page));
            }
            BarsWaiter::Event => self.emit(Event::BarsResult {
                request_id: page.request_id,
                result: Ok(page),
            }),
        }
    }

    /// Applies `change` to the desired set and sends its request; returns the request ID.
    fn market_request(&self, change: MarketChange) -> Result<u32, ClientError> {
        let request_id = self.refs.next();
        let account = self.opts.account;
        let msg = match &change {
            MarketChange::Add(items) => Upstream::MarketSubscribe(MarketSubscribe {
                full_account: account,
                request_id,
                replace: false,
                items: items.clone(),
            }),
            MarketChange::Replace(items) => Upstream::MarketSubscribe(MarketSubscribe {
                full_account: account,
                request_id,
                replace: true,
                items: items.clone(),
            }),
            MarketChange::Remove(items) => Upstream::MarketUnsubscribe(MarketUnsubscribe {
                full_account: account,
                request_id,
                all: false,
                items: items.clone(),
            }),
            MarketChange::RemoveAll => Upstream::MarketUnsubscribe(MarketUnsubscribe {
                full_account: account,
                request_id,
                all: true,
                items: Vec::new(),
            }),
        };
        let frame = msg.to_frame()?;
        {
            let mut m = lock(&self.market);
            match change {
                MarketChange::Add(items) => m.desired.extend(items),
                MarketChange::Replace(items) => {
                    m.desired = items.into_iter().collect();
                }
                MarketChange::Remove(items) => m.desired.retain(|i| !items.contains(i)),
                MarketChange::RemoveAll => m.desired.clear(),
            }
            m.pending.insert(request_id);
        }
        if let Err(e) = self.send_frame(frame) {
            lock(&self.market).pending.remove(&request_id);
            return Err(e);
        }
        Ok(request_id)
    }

    /// Queues the whole desired set on a new connection's queue (the connection has no
    /// subscription yet): a replacing subscribe of the first [`MAX_MARKET_ITEMS`] symbols, then
    /// subscribes of the rest. The caller holds the book until the connection is installed, so a
    /// change made meanwhile is either in this set or sent on the new connection.
    fn start_resubscribe(&self, m: &mut MarketBook, out: &mpsc::UnboundedSender<Outbound>) {
        m.active.clear();
        m.pending.clear();
        let desired: Vec<MarketItem> = m.desired.iter().cloned().collect();
        for (i, chunk) in desired.chunks(MAX_MARKET_ITEMS).enumerate() {
            let request_id = self.refs.next();
            let msg = Upstream::MarketSubscribe(MarketSubscribe {
                full_account: self.opts.account,
                request_id,
                replace: i == 0,
                items: chunk.to_vec(),
            });
            match msg.to_frame() {
                Ok(frame) => {
                    if out.send(Outbound::Frame(frame)).is_ok() {
                        m.pending.insert(request_id);
                    }
                }
                Err(e) => warn!("client.market: resubscribe.invalid err=\"{e}\""),
            }
        }
        if !desired.is_empty() {
            info!(
                "client.market: resubscribe account={} symbols={}",
                self.opts.account,
                desired.len()
            );
        }
    }

    pub(crate) fn set_rtt(&self, rtt: Duration) {
        *lock(&self.last_rtt) = Some(rtt);
    }

    /// Installs a freshly logged-in connection to `target` and announces it; returns the
    /// receiving end of its send queue. After a reconnect the backfill query is queued first,
    /// then the desired market-data set.
    pub(crate) fn begin_session(
        &self,
        login: &LoginResponse,
        reconnect: bool,
        target: TargetInfo,
    ) -> mpsc::UnboundedReceiver<Outbound> {
        let (tx, rx) = mpsc::unbounded_channel();
        if reconnect && self.opts.backfill {
            self.start_backfill(&tx);
        }
        let (addr, index) = (target.addr.clone(), target.index);
        {
            let mut m = lock(&self.market);
            self.start_resubscribe(&mut m, &tx);
            *self.link() = Some(Link {
                session_id: login.session_id,
                target,
                out: tx,
            });
        }
        *lock(&self.last_login) = Some(login.clone());
        *lock(&self.state) = ConnState::LoggedIn;
        info!(
            "client.session: logged_in account={} session_id={} reconnect={reconnect} addr=\"{addr}\" target={index}",
            self.opts.account, login.session_id
        );
        self.emit(Event::LoggedIn {
            session_id: login.session_id,
            server_time_ms: login.server_time_ms,
            reconnect,
        });
        rx
    }

    /// Where the next backfill starts: the highest `reply_seq` seen, lowered to the start of
    /// any backfill that was cut off, so an interrupted backfill is never skipped.
    fn backfill_anchor(&self) -> u64 {
        let floor = lock(&self.backfill_floor).take();
        let max = self.dedup.max_reply_seq();
        match (floor, max) {
            (Some(f), Some(m)) => f.min(m),
            (Some(f), None) => f,
            (None, Some(m)) => m,
            (None, None) => 0,
        }
    }

    /// Queues the backfill query on a new connection's queue, ahead of any user traffic.
    fn start_backfill(&self, out: &mpsc::UnboundedSender<Outbound>) {
        let since = self.backfill_anchor();
        let request_id = self.refs.next();
        let kind = QueryKind::RepliesSinceSeq(since);
        let queued = Upstream::Query(Query {
            full_account: self.opts.account,
            request_id,
            kind,
        })
        .to_frame()
        .map_err(ClientError::from)
        .and_then(|frame| {
            lock(&self.queries).register(request_id, kind, Waiter::Backfill { since, replayed: 0 });
            out.send(Outbound::Frame(frame)).map_err(|_| ClientError::Closed)
        });
        match queued {
            Ok(()) => debug!("client.backfill: start since_reply_seq={since} request_id={request_id}"),
            Err(e) => {
                lock(&self.queries).remove(request_id);
                lower_floor(&mut lock(&self.backfill_floor), since);
                warn!("client.backfill: send.failed since_reply_seq={since} err=\"{e}\"");
            }
        }
    }

    /// Uninstalls the ended connection, fails its pending queries, and announces it.
    pub(crate) fn end_session(&self, reason: DisconnectReason) {
        *self.link() = None;
        {
            // Requests in flight get no answer; the whole desired set is sent after the next login.
            let mut m = lock(&self.market);
            m.active.clear();
            m.pending.clear();
        }
        let retrying =
            self.opts.reconnect.is_some() && reason != DisconnectReason::ClientClosed && !self.cancel.is_cancelled();
        *lock(&self.state) = if retrying {
            ConnState::Reconnecting
        } else {
            ConnState::Closed
        };
        let pending_bars: Vec<(u32, PendingBars)> = lock(&self.bars).drain().collect();
        for (request_id, p) in pending_bars {
            match p.waiter {
                BarsWaiter::Reply(tx) => {
                    let _ = tx.send(Err(ClientError::Closed));
                }
                BarsWaiter::Event => self.emit(Event::BarsResult {
                    request_id,
                    result: Err(ClientError::Closed),
                }),
            }
        }
        let pending_instruments: Vec<PendingInstruments> = lock(&self.instruments).drain().map(|(_, p)| p).collect();
        for p in pending_instruments {
            let _ = p.reply.send(Err(ClientError::Closed));
        }
        let pending_fills: Vec<PendingFills> = lock(&self.fills).drain().map(|(_, p)| p).collect();
        for p in pending_fills {
            let _ = p.reply.send(Err(ClientError::Closed));
        }
        let waiters = lock(&self.queries).drain();
        for (request_id, waiter) in waiters {
            match waiter {
                Waiter::Reply(tx) => {
                    let _ = tx.send(Err(ClientError::Closed));
                }
                Waiter::Event => self.emit(Event::QueryResult {
                    request_id,
                    result: Err(ClientError::Closed),
                }),
                Waiter::Backfill { since, .. } => lower_floor(&mut lock(&self.backfill_floor), since),
            }
        }
        warn!(
            "client.session: disconnected account={} reason={reason:?}",
            self.opts.account
        );
        self.emit(Event::Disconnected { reason });
    }

    /// Stops for good: final event, end of the event stream.
    pub(crate) fn finish(&self, error: Option<ClientError>) {
        *self.link() = None;
        *lock(&self.state) = ConnState::Closed;
        match &error {
            Some(e) => warn!("client.session: closed account={} err=\"{e}\"", self.opts.account),
            None => info!("client.session: closed account={}", self.opts.account),
        }
        self.emit(Event::Closed { error });
        self.mark_stopped();
    }

    /// Ends the event stream and releases [`Client::close`] waiters. Also runs when the
    /// connection task is dropped without finishing (runtime shutdown), so nobody waits forever.
    pub(crate) fn mark_stopped(&self) {
        *self.link() = None;
        *lock(&self.state) = ConnState::Closed;
        lock(&self.events).take();
        self.stopped.send_replace(true);
    }

    /// Handles one downstream frame of a logged-in connection.
    pub(crate) fn on_frame(&self, raw: RawFrame) -> Inbound {
        let msg = match Downstream::from_raw(&raw) {
            Ok(m) => m,
            Err(e) => {
                debug!(
                    "client.session: frame.undecodable msg_type=0x{:02X} err=\"{e}\"",
                    raw.msg_type
                );
                self.emit(Event::UndecodableFrame {
                    msg_type: raw.msg_type,
                    error: e.to_string(),
                });
                return Inbound::Other;
            }
        };
        match msg {
            Downstream::Heartbeat(_) => {
                return Inbound::Heartbeat;
            }
            Downstream::ExecReport(er) => {
                self.on_exec(er.reply_seq, Some(er.full_account), er.fix, ExecSource::Live);
            }
            Downstream::OrderStatus(s) => self.emit(Event::OrderStatus(s)),
            Downstream::QueryResponse(q) => self.on_query_part(q),
            Downstream::Reject(r) => {
                self.emit(Event::Reject(r.clone()));
                self.on_reject(&r);
            }
            Downstream::Notification(n) => {
                let shutdown = NotificationKind::from_u16(n.kind) == Some(NotificationKind::ServiceShutdown);
                self.emit(Event::Notification(n));
                if shutdown {
                    return Inbound::ShutdownNotice;
                }
            }
            Downstream::LoginResponse(r) => {
                debug!("client.session: login_response.unexpected session_id={}", r.session_id);
            }
            Downstream::SubscribeResponse(r) => {
                {
                    let mut m = lock(&self.market);
                    m.pending.remove(&r.request_id);
                    if r.status == 0 {
                        m.active = r.active.iter().cloned().collect();
                    }
                }
                self.emit(Event::SubscribeResult(r));
            }
            Downstream::MarketData(d) => {
                let wanted = lock(&self.market)
                    .desired
                    .contains(&MarketItem::new(d.market, d.symbol.clone()));
                if wanted {
                    self.emit(Event::MarketData(d));
                } else {
                    debug!("client.market: data.unsubscribed sym={}", d.symbol);
                }
            }
            Downstream::MarketNotice(n) => self.emit(Event::MarketNotice(n)),
            Downstream::BarsResponse(r) => {
                let pending = lock(&self.bars).remove(&r.request_id);
                match pending {
                    Some(p) => self.deliver_bars(p.waiter, BarsPage::from_response(r)),
                    None => debug!("client.bars: response.unmatched request_id={}", r.request_id),
                }
            }
            Downstream::InstrumentsResponse(r) => {
                let pending = lock(&self.instruments).remove(&r.request_id);
                match pending {
                    Some(p) => {
                        let _ = p.reply.send(Ok(InstrumentsPage::from_response(r)));
                    }
                    None => debug!("client.instruments: response.unmatched request_id={}", r.request_id),
                }
            }
            Downstream::FillsResponse(r) => {
                let pending = lock(&self.fills).remove(&r.request_id);
                match pending {
                    Some(p) => {
                        let _ = p.reply.send(Ok(FillsPage::from_response(r)));
                    }
                    None => debug!("client.fills: response.unmatched request_id={}", r.request_id),
                }
            }
        }
        Inbound::Other
    }

    /// Ends the pending request a Reject answers: a query or a target change completes with the
    /// reject code as its status, a market-data request gets its [`Event::SubscribeResult`] with
    /// that code, a bar or instrument request its page with `unavailable` and that code. A Reject with
    /// `client_ref` 0 (a malformed message) names no request and ends nothing.
    fn on_reject(&self, r: &Reject) {
        if r.client_ref == 0 {
            return;
        }
        if r.ref_msg_type == MsgType::Query.as_u8() || r.ref_msg_type == MsgType::TargetSet.as_u8() {
            let ended = lock(&self.queries).reject(r.client_ref, r.code);
            match ended {
                Some((Waiter::Reply(tx), result)) => {
                    let _ = tx.send(Ok(result));
                }
                Some((Waiter::Event, result)) => self.emit(Event::QueryResult {
                    request_id: result.request_id,
                    result: Ok(result),
                }),
                Some((Waiter::Backfill { since, .. }, _)) => {
                    lower_floor(&mut lock(&self.backfill_floor), since);
                    warn!(
                        "client.backfill: rejected since_reply_seq={since} code={} text=\"{}\"",
                        r.code, r.text
                    );
                }
                None => {}
            }
        } else if r.ref_msg_type == MsgType::MarketSubscribe.as_u8()
            || r.ref_msg_type == MsgType::MarketUnsubscribe.as_u8()
        {
            let active = {
                let mut m = lock(&self.market);
                if !m.pending.remove(&r.client_ref) {
                    return;
                }
                m.active.iter().cloned().collect()
            };
            self.emit(Event::SubscribeResult(SubscribeResponse {
                request_id: r.client_ref,
                status: r.code,
                active,
                rejected: Vec::new(),
            }));
        } else if r.ref_msg_type == MsgType::BarsRequest.as_u8() {
            let pending = lock(&self.bars).remove(&r.client_ref);
            if let Some(p) = pending {
                self.deliver_bars(p.waiter, BarsPage::rejected(r.client_ref, r.code, p.cursor_us));
            }
        } else if r.ref_msg_type == MsgType::InstrumentsRequest.as_u8() {
            let pending = lock(&self.instruments).remove(&r.client_ref);
            if let Some(p) = pending {
                let _ = p
                    .reply
                    .send(Ok(InstrumentsPage::rejected(r.client_ref, p.market, r.code, &p.cursor)));
            }
        } else if r.ref_msg_type == MsgType::FillsRequest.as_u8() {
            let pending = lock(&self.fills).remove(&r.client_ref);
            if let Some(p) = pending {
                let _ = p.reply.send(Ok(FillsPage::rejected(r.client_ref, r.code, &p.cursor)));
            }
        }
    }

    /// Decodes, deduplicates, and delivers one report; returns whether it was new.
    fn on_exec(&self, reply_seq: u64, frame_account: Option<FullAccount>, fix: Bytes, source: ExecSource) -> bool {
        self.dedup.observe_seq(reply_seq);
        let c = match self.dedup.classify(&fix) {
            Ok(c) => c,
            Err(e) => {
                self.emit(Event::UndecodableFrame {
                    msg_type: kunlun_common::wire::client::MsgType::ExecReport.as_u8(),
                    error: format!("reply_seq {reply_seq}: invalid FIX report: {e}"),
                });
                return false;
            }
        };
        let fresh = !c.duplicate;
        if !c.deliver(self.opts.dedup) {
            debug!(
                "client.dedup: dropped reply_seq={reply_seq} key={} day={} poss_dup={} source={source:?}",
                c.meta.dedup_key, c.trading_day, c.meta.poss_dup
            );
            return false;
        }
        let ev = ExecEvent {
            reply_seq,
            full_account: frame_account.unwrap_or(c.meta.full_account),
            poss_resend: c.meta.poss_dup,
            duplicate: c.duplicate,
            meta: c.meta,
            report: c.report,
            trading_day: c.trading_day,
            source,
            raw: fix,
            recv_ts_us: now_us(),
        };
        self.emit(Event::Exec(Box::new(ev)));
        fresh
    }

    fn on_query_part(&self, part: QueryResponse) {
        let outcome = lock(&self.queries).on_part(part);
        match outcome {
            PartOutcome::Unknown => debug!("client.query: response.unmatched"),
            PartOutcome::Incomplete => {}
            PartOutcome::Complete(waiter, result) => match waiter {
                Waiter::Reply(tx) => {
                    let _ = tx.send(Ok(*result));
                }
                Waiter::Event => self.emit(Event::QueryResult {
                    request_id: result.request_id,
                    result: Ok(*result),
                }),
                Waiter::Backfill { .. } => {}
            },
            PartOutcome::Backfill {
                request_id,
                records,
                status,
                finished,
            } => {
                if status != 0 {
                    warn!("client.backfill: status={status} request_id={request_id}");
                }
                let mut fresh = 0usize;
                for r in records {
                    if self.on_exec(r.reply_seq, None, r.fix, ExecSource::Backfill) {
                        fresh += 1;
                    }
                }
                match finished {
                    Some((since, before)) => {
                        let replayed = before + fresh;
                        info!("client.backfill: done since_reply_seq={since} replayed={replayed}");
                        self.emit(Event::BackfillDone {
                            since_reply_seq: since,
                            replayed,
                        });
                    }
                    None => lock(&self.queries).add_replayed(request_id, fresh),
                }
            }
        }
    }
}

fn lower_floor(floor: &mut Option<u64>, since: u64) {
    *floor = Some(floor.map_or(since, |f| f.min(since)));
}
