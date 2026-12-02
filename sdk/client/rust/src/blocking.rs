//! Synchronous facade for callers without an async runtime, such as GUI event loops.
//!
//! [`BlockingClient`] owns a single-worker tokio runtime thread that runs the connection.
//! Send methods are synchronous and never block (they only queue a frame); queries and target
//! changes return their request ID and deliver the assembled answer as [`Event::QueryResult`],
//! market-data requests return theirs and are answered with [`Event::SubscribeResult`], bar
//! requests return theirs and are answered with [`Event::BarsResult`]. Events arrive on a
//! `std::sync::mpsc::Receiver`, and an optional waker is called after each event is queued, for
//! example to request a repaint. [`BlockingClient::bars_all`] and the instrument master methods
//! ([`BlockingClient::instruments_head`], [`BlockingClient::instruments_page`],
//! [`BlockingClient::instruments_all`]) block until they are done: call them from a worker thread
//! in GUI code.
//!
//! Connecting blocks the calling thread until the first login finishes; it must not be called
//! from inside an async runtime.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::wire::client::{MarketItem, QueryKind};
use kunlun_common::wire::ReplaceChange;

use crate::bars::{BarsCollection, BarsPage, BarsRequest};
use crate::client::{Client, Events, NewOrderRequest, TargetRequest};
use crate::config::ConnectOptions;
use crate::error::ClientError;
use crate::event::{ConnState, Event};
use crate::fills::{FillHistory, FillsPage, FillsRequest};
use crate::instruments::{InstrumentSet, InstrumentsPage, InstrumentsRequest};
use crate::supervisor::{self, Dial};
use crate::tls::TlsDialer;

/// Called after each event is queued on the receiver.
pub type EventWaker = Arc<dyn Fn() + Send + Sync + 'static>;

/// Time allowed for the connection to close when the client is dropped.
const DROP_GRACE: Duration = Duration::from_secs(1);

/// Synchronous client with its own runtime thread.
pub struct BlockingClient {
    client: Client,
    runtime: Option<tokio::runtime::Runtime>,
}

impl std::fmt::Debug for BlockingClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockingClient").field("client", &self.client).finish()
    }
}

impl BlockingClient {
    /// Connects and logs in; returns the client and its event receiver.
    pub fn connect(opts: ConnectOptions) -> Result<(BlockingClient, mpsc::Receiver<Event>), ClientError> {
        Self::connect_with_waker(opts, None)
    }

    /// Like [`BlockingClient::connect`], calling `waker` after each event is queued.
    pub fn connect_with_waker(
        opts: ConnectOptions,
        waker: Option<EventWaker>,
    ) -> Result<(BlockingClient, mpsc::Receiver<Event>), ClientError> {
        opts.validate()?;
        let dialer = TlsDialer::new(&opts)?;
        Self::connect_with_dialer(opts, dialer, waker)
    }

    pub(crate) fn connect_with_dialer<D: Dial>(
        opts: ConnectOptions,
        dialer: D,
        waker: Option<EventWaker>,
    ) -> Result<(BlockingClient, mpsc::Receiver<Event>), ClientError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("kunlun-client")
            .enable_all()
            .build()?;
        let (client, events) = runtime.block_on(supervisor::start(opts, dialer))?;
        let (tx, rx) = mpsc::channel();
        runtime.spawn(forward(events, tx, waker));
        Ok((
            BlockingClient {
                client,
                runtime: Some(runtime),
            },
            rx,
        ))
    }

    /// The async handle, for callers that also run async code.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Logged-in account.
    pub fn account(&self) -> FullAccount {
        self.client.account()
    }

    /// Session ID of the current connection; `None` while not logged in.
    pub fn session_id(&self) -> Option<u64> {
        self.client.session_id()
    }

    /// The gateway address the current connection logged in to; `None` while not logged in
    /// (see [`Client::connected_addr`]).
    pub fn connected_addr(&self) -> Option<crate::TargetInfo> {
        self.client.connected_addr()
    }

    /// Current connection state.
    pub fn state(&self) -> ConnState {
        self.client.state()
    }

    /// Highest `reply_seq` received so far.
    pub fn max_reply_seq(&self) -> Option<u64> {
        self.client.max_reply_seq()
    }

    /// Round-trip time of the most recently answered heartbeat.
    pub fn last_rtt(&self) -> Option<Duration> {
        self.client.last_rtt()
    }

    /// Validates and queues a new order; returns its `client_ref` (see [`Client::new_order`]).
    pub fn new_order(&self, req: NewOrderRequest) -> Result<u32, ClientError> {
        self.client.new_order(req)
    }

    /// Queues a cancel of the order `order_id`; returns the request's `client_ref`.
    pub fn cancel(&self, order_id: u64) -> Result<u32, ClientError> {
        self.client.cancel(order_id)
    }

    /// Queues a replace of the order `order_id`; returns the request's `client_ref`.
    pub fn replace(&self, order_id: u64, change: ReplaceChange) -> Result<u32, ClientError> {
        self.client.replace(order_id, change)
    }

    /// Sends a query; returns its request ID. The answer arrives as [`Event::QueryResult`].
    pub fn query(&self, kind: QueryKind) -> Result<u32, ClientError> {
        self.client.submit_query(kind)
    }

    /// Validates and sends a target change; returns its request ID. The answer arrives as
    /// [`Event::QueryResult`] of kind `Targets` (see [`Client::set_target`]).
    pub fn submit_target(&self, req: TargetRequest) -> Result<u32, ClientError> {
        self.client.submit_target(req)
    }

    /// Adds `items` to the desired market-data set and subscribes them; returns the request ID
    /// (see [`Client::subscribe_market`]).
    pub fn subscribe_market(&self, items: &[MarketItem]) -> Result<u32, ClientError> {
        self.client.subscribe_market(items)
    }

    /// Removes `items` from the desired set and unsubscribes them; returns the request ID.
    pub fn unsubscribe_market(&self, items: &[MarketItem]) -> Result<u32, ClientError> {
        self.client.unsubscribe_market(items)
    }

    /// Empties the desired set and unsubscribes every symbol; returns the request ID.
    pub fn unsubscribe_market_all(&self) -> Result<u32, ClientError> {
        self.client.unsubscribe_market_all()
    }

    /// Makes `items` the whole desired set and subscription; returns the request ID.
    pub fn replace_market_subscriptions(&self, items: &[MarketItem]) -> Result<u32, ClientError> {
        self.client.replace_market_subscriptions(items)
    }

    /// The desired market-data set (see [`Client::market_subscriptions`]).
    pub fn market_subscriptions(&self) -> Vec<MarketItem> {
        self.client.market_subscriptions()
    }

    /// The connection's subscriptions as the gateway last confirmed them.
    pub fn market_active(&self) -> Vec<MarketItem> {
        self.client.market_active()
    }

    /// Asks for one page of bars; returns the request ID. The page arrives as
    /// [`Event::BarsResult`] (see [`Client::bars`]).
    pub fn bars(&self, req: &BarsRequest) -> Result<u32, ClientError> {
        self.client.submit_bars(req)
    }

    /// Reads the range of `req` page by page and returns every bar (see [`Client::bars_all`]);
    /// blocks the calling thread until done, so a GUI calls it from a worker thread and stops it
    /// with `cancel`. Must not be called from inside an async runtime.
    pub fn bars_all(
        &self,
        req: &BarsRequest,
        max_pages: usize,
        cancel: Option<&AtomicBool>,
        on_page: impl FnMut(&BarsPage),
    ) -> Result<BarsCollection, ClientError> {
        match &self.runtime {
            Some(rt) => rt.block_on(self.client.bars_all(req, max_pages, cancel, on_page)),
            None => Err(ClientError::Closed),
        }
    }

    /// Asks for one page of the instrument master and waits for it (see
    /// [`Client::instruments_page`]); blocks the calling thread. Must not be called from inside
    /// an async runtime.
    pub fn instruments_page(&self, req: &InstrumentsRequest) -> Result<InstrumentsPage, ClientError> {
        match &self.runtime {
            Some(rt) => rt.block_on(self.client.instruments_page(req)),
            None => Err(ClientError::Closed),
        }
    }

    /// The head of the instrument master of `market` (see [`Client::instruments_head`]); blocks
    /// the calling thread. Must not be called from inside an async runtime.
    pub fn instruments_head(&self, market: Market) -> Result<InstrumentsPage, ClientError> {
        match &self.runtime {
            Some(rt) => rt.block_on(self.client.instruments_head(market)),
            None => Err(ClientError::Closed),
        }
    }

    /// Reads the instrument master of `market` for `trading_day` (0: the newest ready day) page by
    /// page (see [`Client::instruments_all`]); blocks the calling thread until done, so a GUI calls
    /// it from a worker thread and stops it with `cancel`. Must not be called from inside an async
    /// runtime.
    pub fn instruments_all(
        &self,
        market: Market,
        trading_day: u32,
        max_pages: usize,
        cancel: Option<&AtomicBool>,
        on_page: impl FnMut(&InstrumentsPage),
    ) -> Result<InstrumentSet, ClientError> {
        match &self.runtime {
            Some(rt) => rt.block_on(
                self.client
                    .instruments_all(market, trading_day, max_pages, cancel, on_page),
            ),
            None => Err(ClientError::Closed),
        }
    }

    /// Asks for one page of the logged-in account's fill history and waits for it (see
    /// [`Client::fills_page`]); blocks the calling thread. Must not be called from inside an async
    /// runtime.
    pub fn fills_page(&self, req: &FillsRequest) -> Result<FillsPage, ClientError> {
        match &self.runtime {
            Some(rt) => rt.block_on(self.client.fills_page(req)),
            None => Err(ClientError::Closed),
        }
    }

    /// Reads the logged-in account's A-share fills in `symbol` with `from_us <= time < to_us`
    /// page by page (see [`Client::fills_all`]); blocks the calling thread until done, so a GUI
    /// calls it from a worker thread. Must not be called from inside an async runtime.
    pub fn fills_all(
        &self,
        symbol: &str,
        from_us: i64,
        to_us: i64,
        max_pages: usize,
    ) -> Result<FillHistory, ClientError> {
        match &self.runtime {
            Some(rt) => rt.block_on(self.client.fills_all(symbol, from_us, to_us, max_pages)),
            None => Err(ClientError::Closed),
        }
    }

    /// Queues a heartbeat; the round-trip time shows up in [`BlockingClient::last_rtt`].
    pub fn ping(&self) -> Result<(), ClientError> {
        self.client.send_heartbeat()
    }

    /// Closes the connection and waits until the client has stopped. Must not be called from
    /// inside an async runtime.
    pub fn close(&self) {
        if let Some(rt) = &self.runtime {
            rt.block_on(self.client.close());
        }
    }
}

impl Drop for BlockingClient {
    fn drop(&mut self) {
        self.client.close_now();
        if let Some(rt) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                // Blocking is not allowed inside a runtime: let the runtime wind down on its own.
                rt.shutdown_background();
            } else {
                let client = self.client.clone();
                rt.block_on(async move {
                    let _ = tokio::time::timeout(DROP_GRACE, client.close()).await;
                });
                rt.shutdown_timeout(DROP_GRACE);
            }
        }
    }
}

async fn forward(mut events: Events, tx: mpsc::Sender<Event>, waker: Option<EventWaker>) {
    while let Some(ev) = events.recv().await {
        if tx.send(ev).is_err() {
            break;
        }
        if let Some(w) = &waker {
            w();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use kunlun_common::market::Market;
    use kunlun_common::market::Price;
    use kunlun_common::order_types::{OrdStatus, Side};
    use kunlun_common::wire::client::{
        BarItem, BarsResponse, Downstream, MsgType, OrderStatus, QueryBody, QueryResponse, Reject, SubscribeResponse,
        Upstream,
    };

    use super::*;
    use crate::config::TrustAnchor;
    use crate::tests::test_dialer;

    const WAIT: Duration = Duration::from_secs(5);

    fn px() -> Price {
        Price::new(170_000, 2).unwrap()
    }

    #[test]
    fn sends_without_blocking_and_delivers_events_with_the_waker() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let (dialer, conns) = test_dialer();
        let mut server = conns.next();
        let (seen_tx, seen_rx) = mpsc::channel::<u32>();
        server_rt.spawn(async move {
            server.accept_login(42).await;
            while let Some(up) = server.recv_or_end().await {
                match up {
                    Upstream::NewOrder(o) => {
                        let _ = seen_tx.send(o.client_ref);
                        server
                            .send(Downstream::OrderStatus(OrderStatus {
                                full_account: o.full_account,
                                order_id: 1,
                                client_order_id: "Nrcrr9idbTdz".into(),
                                client_ref: o.client_ref,
                                ord_status: OrdStatus::New,
                                reject_code: 0,
                                ts_us: 1,
                                text: String::new(),
                            }))
                            .await;
                    }
                    Upstream::Query(q) => {
                        server
                            .send(Downstream::QueryResponse(QueryResponse {
                                request_id: q.request_id,
                                is_last: true,
                                status: 0,
                                body: QueryBody::Empty,
                            }))
                            .await;
                    }
                    Upstream::TargetSet(t) => {
                        let _ = seen_tx.send(t.request_id);
                        let row = crate::tests::target_row(&t.symbol, t.side, 1);
                        server
                            .send(Downstream::QueryResponse(QueryResponse {
                                request_id: t.request_id,
                                is_last: true,
                                status: 0,
                                body: QueryBody::Targets(vec![row]),
                            }))
                            .await;
                    }
                    Upstream::Cancel(c) => {
                        let _ = seen_tx.send(c.client_ref);
                        server
                            .send(Downstream::Reject(Reject::new(
                                kunlun_common::error::RejectCode::OrderNotFound,
                                MsgType::Cancel,
                                c.client_ref,
                                "original order not found",
                            )))
                            .await;
                    }
                    Upstream::MarketSubscribe(m) => {
                        let _ = seen_tx.send(m.request_id);
                        server
                            .send(Downstream::SubscribeResponse(SubscribeResponse {
                                request_id: m.request_id,
                                status: 0,
                                active: m.items,
                                rejected: vec![],
                            }))
                            .await;
                    }
                    Upstream::BarsRequest(b) => {
                        // Two pages of one bar each.
                        let bar = BarItem {
                            bar_end_us: b.from_us + 300_000_000 * (1 + i64::from(b.cursor_us != 0)),
                            open: px(),
                            high: px(),
                            low: px(),
                            close: px(),
                            volume: 1,
                            is_final: true,
                        };
                        let more = b.cursor_us == 0;
                        server
                            .send(Downstream::BarsResponse(BarsResponse {
                                request_id: b.request_id,
                                result: 0,
                                next_cursor_us: bar.bar_end_us,
                                bars: vec![bar],
                                has_more: more,
                            }))
                            .await;
                    }
                    _ => {}
                }
            }
        });

        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let waker: EventWaker = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let opts = ConnectOptions::new("test:1", TrustAnchor::InsecureDev, "A0010000001".parse().unwrap(), "pw");
        let (client, events) = BlockingClient::connect_with_dialer(opts, dialer, Some(waker)).unwrap();
        assert!(matches!(
            events.recv_timeout(WAIT).unwrap(),
            Event::LoggedIn { session_id: 42, .. }
        ));
        assert_eq!(client.state(), ConnState::LoggedIn);
        assert_eq!(client.connected_addr(), Some(crate::tests::target(0)));

        let r = client
            .new_order(NewOrderRequest::market_order(Market::Fx, "EURUSD", Side::Buy, 1_000))
            .unwrap();
        assert_eq!(seen_rx.recv_timeout(WAIT).unwrap(), r);
        assert!(
            matches!(events.recv_timeout(WAIT).unwrap(), Event::OrderStatus(s) if s.client_ref == r && s.client_order_id == "Nrcrr9idbTdz")
        );

        let id = client.query(QueryKind::Orders).unwrap();
        assert!(
            matches!(events.recv_timeout(WAIT).unwrap(), Event::QueryResult { request_id, result: Ok(_) } if request_id == id)
        );
        assert_ne!(id, r, "orders and queries share one counter");

        // A target change is answered like a query of kind Targets, with the row.
        let t = client
            .submit_target(TargetRequest::set(Market::CnA, "600519", Side::Buy, 300_000_000, 0))
            .unwrap();
        assert_eq!(seen_rx.recv_timeout(WAIT).unwrap(), t);
        match events.recv_timeout(WAIT).unwrap() {
            Event::QueryResult {
                request_id,
                result: Ok(res),
            } => {
                assert_eq!(
                    (request_id, res.kind, res.status, res.targets.len()),
                    (t, QueryKind::Targets, 0, 1)
                );
                assert_eq!((res.targets[0].side, res.targets[0].rev), (Some(Side::Buy), 1));
            }
            other => panic!("expected the target answer, got {other:?}"),
        }

        let c = client.cancel(77).unwrap();
        assert_eq!(seen_rx.recv_timeout(WAIT).unwrap(), c);
        assert!(matches!(events.recv_timeout(WAIT).unwrap(), Event::Reject(rej) if rej.client_ref == c));

        let item = MarketItem::new(Market::CnA, "600519");
        let m = client.subscribe_market(std::slice::from_ref(&item)).unwrap();
        assert_eq!(seen_rx.recv_timeout(WAIT).unwrap(), m);
        assert!(
            matches!(events.recv_timeout(WAIT).unwrap(), Event::SubscribeResult(r) if r.request_id == m && r.status == 0)
        );
        assert_eq!(
            (client.market_subscriptions(), client.market_active()),
            (vec![item.clone()], vec![item])
        );
        assert!(wakes.load(Ordering::SeqCst) >= 5);

        // One page as an event; a whole range blocking this thread.
        let from = 1_793_583_000_000_000;
        let req = BarsRequest::cna_5m("600519", from, from + 1_800_000_000);
        let id = client.bars(&req).unwrap();
        match events.recv_timeout(WAIT).unwrap() {
            Event::BarsResult {
                request_id,
                result: Ok(page),
            } => assert_eq!((request_id, page.bars.len(), page.has_more), (id, 1, true)),
            other => panic!("{other:?}"),
        }
        let mut seen = 0;
        let all = client.bars_all(&req, 10, None, |_| seen += 1).unwrap();
        assert_eq!(
            (all.bars.len(), all.pages, seen, all.end),
            (2, 2, 2, crate::bars::BarsEnd::Complete)
        );

        client.close();
        assert_eq!(client.state(), ConnState::Closed);
        let mut closed = false;
        while let Ok(ev) = events.recv_timeout(WAIT) {
            if matches!(ev, Event::Closed { error: None }) {
                closed = true;
                break;
            }
        }
        assert!(closed);
        drop(client);
        drop(server_rt);
    }
}
