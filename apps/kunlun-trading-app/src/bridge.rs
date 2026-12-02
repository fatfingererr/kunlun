//! Connection to the SDK's blocking client.
//!
//! The first login blocks until the server answers, so it runs on its own thread
//! ([`PendingLogin`]); the window polls for the result each frame and is woken when it
//! arrives. A logged-in [`Session`] wraps the `BlockingClient`: sends return at once, and
//! events are drained from its channel by the window, which is repainted by the waker after
//! each event. Reading a range of bars blocks until every page is in, so it runs on its own
//! thread too ([`PendingBars`]), sharing the client with the session, and so does reading the
//! instrument master ([`PendingInstruments`]), and so does reading the fill history of a symbol
//! ([`PendingFills`]). Closing a session waits for the connection to wind
//! down, so that happens on a background thread as well; the window never blocks on the network.
//!
//! The GUI flags duplicate reports instead of dropping them, reconnects automatically, and
//! backfills after a reconnect; the SDK subscribes the market-data symbols again after a
//! reconnect. Market-data symbols are subscribed and unsubscribed several at a time, one
//! request each, all of them A-shares.
//!
//! A login dials the address of the connection settings and then the same host on each backup
//! port of the settings while one cannot be connected to, and verifies the server certificate with
//! the CA certificate the settings name; the SDK keeps reconnecting from the address of the last
//! accepted login. The session's address stays the settings' (the primary) address, whichever of
//! them it is connected to.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use kunlun_client::{
    BarsCollection, BarsRequest, BlockingClient, Client, ClientError, ConnState, DedupMode, Event, EventWaker,
    FillHistory, FullAccount, Market, MarketItem, NewOrderRequest, QueryKind, ReplaceChange, TargetInfo, TargetRequest,
    TrustAnchor, DEFAULT_MAX_FILL_PAGES, DEFAULT_MAX_INSTRUMENT_PAGES,
};

use crate::model::instruments::InstrumentFetch;

/// A login: the connection settings with the account and password of the login form.
#[derive(Clone)]
pub struct LoginRequest {
    /// Gateway `host:port`; its host is the name the certificate is verified against
    pub addr: String,
    /// Backup ports of the gateway on the host of `addr`, tried in order while `addr` cannot be
    /// connected to; empty for none
    pub backup_ports: Vec<u16>,
    /// Certificate verification: the CA certificate file of the settings
    pub trust: TrustAnchor,
    /// Account
    pub account: FullAccount,
    /// Password (kept only until the login thread has sent it)
    pub password: String,
}

impl LoginRequest {
    fn connect(self, waker: EventWaker) -> Result<(BlockingClient, Receiver<Event>), ClientError> {
        let builder = Client::builder(self.addr)
            .backup_ports(self.backup_ports)
            .trust(self.trust)
            .account(self.account)
            .password(self.password)
            .dedup(DedupMode::Flag);
        BlockingClient::connect_with_waker(builder.build()?, Some(waker))
    }
}

/// A login running on its own thread.
pub struct PendingLogin {
    rx: Receiver<Result<Session, ClientError>>,
}

impl PendingLogin {
    /// Starts logging in; `waker` is called when the result is ready and after every event.
    ///
    /// If this handle is dropped before the login finishes, the thread closes the new
    /// session itself.
    pub fn start(req: LoginRequest, waker: EventWaker) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let addr = req.addr.clone();
        let backup_ports = req.backup_ports.clone();
        let trust = req.trust.clone();
        std::thread::Builder::new().name("kunlun-login".into()).spawn(move || {
            let result = req.connect(waker.clone()).map(|(client, events)| {
                let last_target = client.connected_addr();
                Session {
                    client: Some(Arc::new(client)),
                    events,
                    addr,
                    backup_ports,
                    last_target,
                    trust,
                }
            });
            if let Err(mpsc::SendError(Ok(session))) = tx.send(result) {
                drop(session);
            }
            waker();
        })?;
        Ok(Self { rx })
    }

    /// The result, once the login has finished.
    pub fn poll(&self) -> Option<Result<Session, ClientError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ClientError::Closed)),
        }
    }
}

/// A logged-in (or reconnecting) connection.
pub struct Session {
    /// Shared with bar loads running on their own threads
    client: Option<Arc<BlockingClient>>,
    events: Receiver<Event>,
    /// Gateway address of the login (the primary address), whichever target the session is
    /// connected to
    pub addr: String,
    /// Backup ports of the login, on the host of `addr`
    pub backup_ports: Vec<u16>,
    /// The target of the last accepted login, kept while reconnecting
    last_target: Option<TargetInfo>,
    /// How the gateway certificate was verified; update connections verify it the same way
    pub trust: TrustAnchor,
}

impl Session {
    fn client(&self) -> Result<&Arc<BlockingClient>, ClientError> {
        self.client.as_ref().ok_or(ClientError::Closed)
    }

    /// The target the session is logged in to; while reconnecting, the one of the last accepted
    /// login, which the SDK tries first.
    pub fn target(&self) -> Option<TargetInfo> {
        self.client
            .as_ref()
            .and_then(|c| c.connected_addr())
            .or_else(|| self.last_target.clone())
    }

    /// Takes the target of a login just accepted (on `Event::LoggedIn`).
    pub fn note_login(&mut self) {
        if let Some(t) = self.client.as_ref().and_then(|c| c.connected_addr()) {
            self.last_target = Some(t);
        }
    }

    /// The address an update connection dials first and the ports it tries after it, on the same
    /// host ([`dial_order`] of this session's address, backup ports and [`Session::target`]).
    pub fn update_targets(&self) -> (String, Vec<u16>) {
        dial_order(&self.addr, &self.backup_ports, self.target().as_ref())
    }

    /// Next queued event, if any.
    pub fn next_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Account of the session.
    pub fn account(&self) -> Option<FullAccount> {
        self.client.as_ref().map(|c| c.account())
    }

    /// Current session ID; `None` while reconnecting. The window does not show it.
    #[cfg(test)]
    pub fn session_id(&self) -> Option<u64> {
        self.client.as_ref().and_then(|c| c.session_id())
    }

    /// Connection state.
    pub fn state(&self) -> ConnState {
        self.client.as_ref().map_or(ConnState::Closed, |c| c.state())
    }

    /// Last heartbeat round trip.
    pub fn last_rtt(&self) -> Option<Duration> {
        self.client.as_ref().and_then(|c| c.last_rtt())
    }

    /// Queues a new order; returns its `client_ref`.
    pub fn new_order(&self, req: NewOrderRequest) -> Result<u32, ClientError> {
        self.client()?.new_order(req)
    }

    /// Queues a cancel of the order `order_id`; returns the cancel's `client_ref`.
    pub fn cancel(&self, order_id: u64) -> Result<u32, ClientError> {
        self.client()?.cancel(order_id)
    }

    /// Queues a replace of the order `order_id`; returns the replace's `client_ref`.
    pub fn replace(&self, order_id: u64, change: ReplaceChange) -> Result<u32, ClientError> {
        self.client()?.replace(order_id, change)
    }

    /// Asks for the day's orders; returns the request ID of the query.
    pub fn query_orders(&self) -> Result<u32, ClientError> {
        self.client()?.query(QueryKind::Orders)
    }

    /// Asks for the order `order_id`; returns the request ID of the query.
    pub fn query_order(&self, order_id: u64) -> Result<u32, ClientError> {
        self.client()?.query(QueryKind::Order(order_id))
    }

    /// Asks for `kind` (positions, targets, cash, …); returns the request ID of the query. The
    /// answer arrives as `Event::QueryResult`.
    pub fn query(&self, kind: QueryKind) -> Result<u32, ClientError> {
        self.client()?.query(kind)
    }

    /// Validates and sends a target change; returns its request ID. The answer arrives as
    /// `Event::QueryResult` of kind `Targets`.
    pub fn submit_target(&self, req: TargetRequest) -> Result<u32, ClientError> {
        self.client()?.submit_target(req)
    }

    /// Adds the A-share `symbols` to the SDK's desired market-data set and subscribes them in
    /// one request; returns the request ID. While reconnecting the call fails with `Closed` but
    /// the desired set changes all the same and is sent after the next login.
    pub fn subscribe_symbols(&self, symbols: &[String]) -> Result<u32, ClientError> {
        self.client()?.subscribe_market(&cna_items(symbols))
    }

    /// Removes the A-share `symbols` from the desired set and unsubscribes them in one request;
    /// returns the request ID (sending as for [`Session::subscribe_symbols`]).
    pub fn unsubscribe_symbols(&self, symbols: &[String]) -> Result<u32, ClientError> {
        self.client()?.unsubscribe_market(&cna_items(symbols))
    }

    /// Starts reading the range of `req` (at most `max_pages` pages) on its own thread.
    pub fn load_bars(&self, req: BarsRequest, max_pages: usize, waker: EventWaker) -> Result<PendingBars, ClientError> {
        let client = Arc::clone(self.client()?);
        PendingBars::start(client, req, max_pages, waker).map_err(ClientError::from)
    }

    /// Starts reading the instrument master on its own thread; `held` is the `(trading_day, rev)`
    /// of the master the window holds, which is not read again.
    pub fn load_instruments(
        &self,
        held: Option<(u32, u32)>,
        waker: EventWaker,
    ) -> Result<PendingInstruments, ClientError> {
        let client = Arc::clone(self.client()?);
        PendingInstruments::start(client, held, waker).map_err(ClientError::from)
    }

    /// Starts reading the account's fills in the A-share `symbol` with `from_us <= time < to_us`
    /// on its own thread.
    pub fn load_fills(
        &self,
        symbol: &str,
        (from_us, to_us): (i64, i64),
        waker: EventWaker,
    ) -> Result<PendingFills, ClientError> {
        let client = Arc::clone(self.client()?);
        PendingFills::start(client, symbol.to_string(), (from_us, to_us), waker).map_err(ClientError::from)
    }

    /// Closes the connection on a background thread. A bar load still running ends with
    /// `Closed` and releases the client after it.
    pub fn close_in_background(mut self) {
        if let Some(client) = self.client.take() {
            client.client().close_now();
            let spawned = std::thread::Builder::new()
                .name("kunlun-close".into())
                .spawn(move || drop(client));
            if let Err(e) = spawned {
                tracing::warn!("gui.bridge: close.thread.failed err=\"{e}\"");
            }
        }
    }

    /// Closes the connection and waits for it (used when the window exits).
    pub fn close_now(mut self) {
        if let Some(client) = self.client.take() {
            client.close();
        }
    }
}

/// A range of bars being read on its own thread with the SDK's `bars_all`.
///
/// Dropping the handle cancels the load: no further page is asked for, and the result of the
/// page in flight is discarded.
pub struct PendingBars {
    rx: Receiver<Result<BarsCollection, ClientError>>,
    cancel: Arc<AtomicBool>,
}

impl PendingBars {
    /// Starts the load; `waker` is called when the result is ready.
    fn start(
        client: Arc<BlockingClient>,
        req: BarsRequest,
        max_pages: usize,
        waker: EventWaker,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        std::thread::Builder::new().name("kunlun-bars".into()).spawn(move || {
            let result = client.bars_all(&req, max_pages, Some(&flag), |_| {});
            // The client may be the last handle once the session has closed; release it here.
            drop(client);
            if tx.send(result).is_ok() {
                waker();
            }
        })?;
        Ok(Self { rx, cancel })
    }

    /// The result, once the load has finished.
    pub fn poll(&self) -> Option<Result<BarsCollection, ClientError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ClientError::Closed)),
        }
    }
}

impl Drop for PendingBars {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

/// The fill history of one symbol over one range being read on its own thread with the SDK's
/// `fills_all`. Dropping the handle discards the result.
pub struct PendingFills {
    rx: Receiver<Result<FillHistory, ClientError>>,
    /// The symbol read
    pub symbol: String,
    /// The range read
    pub range: (i64, i64),
}

impl PendingFills {
    /// Starts the reading; `waker` is called when the result is ready.
    fn start(
        client: Arc<BlockingClient>,
        symbol: String,
        range: (i64, i64),
        waker: EventWaker,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let sym = symbol.clone();
        std::thread::Builder::new().name("kunlun-fills".into()).spawn(move || {
            let result = client.fills_all(&sym, range.0, range.1, DEFAULT_MAX_FILL_PAGES);
            // The client may be the last handle once the session has closed; release it here.
            drop(client);
            if tx.send(result).is_ok() {
                waker();
            }
        })?;
        Ok(Self { rx, symbol, range })
    }

    /// The result, once the reading has finished.
    pub fn poll(&self) -> Option<Result<FillHistory, ClientError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ClientError::Closed)),
        }
    }
}

/// The A-share instrument master being read on its own thread: the head first, then the whole
/// master with the SDK's `instruments_all` when the head names a day or revision other than the
/// one held.
///
/// Dropping the handle cancels the reading: no further page is asked for, and the result is
/// discarded.
pub struct PendingInstruments {
    rx: Receiver<Result<InstrumentFetch, ClientError>>,
    cancel: Arc<AtomicBool>,
}

impl PendingInstruments {
    /// Starts the reading; `waker` is called when the result is ready.
    fn start(client: Arc<BlockingClient>, held: Option<(u32, u32)>, waker: EventWaker) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        std::thread::Builder::new()
            .name("kunlun-instruments".into())
            .spawn(move || {
                let result = read_instruments(&client, held, &flag);
                // The client may be the last handle once the session has closed; release it here.
                drop(client);
                if tx.send(result).is_ok() {
                    waker();
                }
            })?;
        Ok(Self { rx, cancel })
    }

    /// The result, once the reading has finished.
    pub fn poll(&self) -> Option<Result<InstrumentFetch, ClientError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(ClientError::Closed)),
        }
    }
}

impl Drop for PendingInstruments {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

/// The head of the A-share master, and the whole master when the head names a version other than
/// `held`.
fn read_instruments(
    client: &BlockingClient,
    held: Option<(u32, u32)>,
    cancel: &AtomicBool,
) -> Result<InstrumentFetch, ClientError> {
    let head = client.instruments_head(Market::CnA)?;
    let newer = head.is_ok() && head.trading_day != 0 && held != Some((head.trading_day, head.rev));
    let set = if newer && !cancel.load(Ordering::Acquire) {
        Some(client.instruments_all(Market::CnA, 0, DEFAULT_MAX_INSTRUMENT_PAGES, Some(cancel), |_| {})?)
    } else {
        None
    };
    Ok(InstrumentFetch { head, set })
}

/// The address to dial first and the ports to try after it, all on the host of `primary`:
/// `first` (one of the targets of `primary` and `backup_ports`), then the port of `primary` and the
/// other backup ports in their configured order. Without `first`, when `first` is the primary
/// address, or when a port cannot be read from the addresses, `primary` and `backup_ports` as
/// they are.
pub fn dial_order(primary: &str, backup_ports: &[u16], first: Option<&TargetInfo>) -> (String, Vec<u16>) {
    let as_configured = || (primary.trim().to_string(), backup_ports.to_vec());
    let Some(first) = first.filter(|t| t.index > 0) else {
        return as_configured();
    };
    let (Some(primary_port), Some(first_port)) = (port_of(primary), port_of(&first.addr)) else {
        return as_configured();
    };
    let mut ports = Vec::with_capacity(backup_ports.len());
    for p in std::iter::once(primary_port).chain(backup_ports.iter().copied()) {
        if p != first_port && !ports.contains(&p) {
            ports.push(p);
        }
    }
    (first.addr.clone(), ports)
}

/// The port of `host:port` (an IPv6 host in brackets).
fn port_of(addr: &str) -> Option<u16> {
    addr.trim().rsplit_once(':').and_then(|(_, port)| port.parse().ok())
}

/// The market-data items of A-share `symbols`.
fn cna_items(symbols: &[String]) -> Vec<MarketItem> {
    symbols
        .iter()
        .map(|s| MarketItem::new(Market::CnA, s.as_str()))
        .collect()
}

/// A waker that repaints `ctx`.
pub fn repaint_waker(ctx: &egui::Context) -> EventWaker {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(index: usize, addr: &str) -> TargetInfo {
        TargetInfo {
            index,
            addr: addr.into(),
        }
    }

    #[test]
    fn the_target_logged_in_to_comes_first_then_the_other_ports_in_order() {
        let backups = [8889, 8890];
        let order = |first: Option<TargetInfo>| dial_order("gw.example.com:8888", &backups, first.as_ref());
        assert_eq!(order(None), ("gw.example.com:8888".to_string(), vec![8889, 8890]));
        assert_eq!(
            order(Some(target(0, "gw.example.com:8888"))),
            ("gw.example.com:8888".to_string(), vec![8889, 8890])
        );
        assert_eq!(
            order(Some(target(1, "gw.example.com:8889"))),
            ("gw.example.com:8889".to_string(), vec![8888, 8890])
        );
        assert_eq!(
            order(Some(target(2, "gw.example.com:8890"))),
            ("gw.example.com:8890".to_string(), vec![8888, 8889])
        );
        // IPv6 keeps its brackets; a backup port equal to the primary's appears once.
        assert_eq!(
            dial_order("[::1]:8888", &[9001, 8888, 9002], Some(&target(2, "[::1]:9002"))),
            ("[::1]:9002".to_string(), vec![8888, 9001])
        );
        assert_eq!(
            dial_order(" 10.0.0.1:8889 ", &[8889, 8890], Some(&target(1, "10.0.0.1:8890"))),
            ("10.0.0.1:8890".to_string(), vec![8889])
        );
        // Four backup ports stay within the SDK's limit of four.
        let (addr, ports) = dial_order("h:1", &[2, 3, 4, 5], Some(&target(4, "h:5")));
        assert_eq!((addr.as_str(), ports.as_slice()), ("h:5", [1, 2, 3, 4].as_slice()));
        kunlun_client::check_backup_ports(&ports).unwrap();
        // Without backup ports nothing changes.
        assert_eq!(dial_order("h:8888", &[], None), ("h:8888".to_string(), vec![]));
    }
}
