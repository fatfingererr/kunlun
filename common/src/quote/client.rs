//! [`SubscriptionClient`]: the subscriber side of the quote service, shared by kunlun-order (K19,
//! subscriber `order-cna`), kunlun-position (K18, `position`), kunlun-gateway (K22, `gateway`)
//! and kunlun-account (K30, `account`). Each service only decides which symbols it needs, which
//! optional features it wants, and what to do with the events.
//!
//! ```text
//! consumer ──set_desired(whole set)──► driver task ──[0x15] sync / add / remove──► quote service
//!                                        ▲    ◄──────── QuoteControlAck (reply bytes)
//!          push handler ── bounded queue ┘
//! quote service ──[0x16] QuoteEventBatch (server push)──► push handler
//! driver task ──SubscriptionEvent (in order, each bar revision once)──► consumer
//! ```
//!
//! # Desired set and mirror
//!
//! - The consumer owns the **desired set**: every symbol it needs now, computed from its own
//!   durable state (order: symbols with resting orders; position: its poll list; gateway: symbols
//!   with at least one client connection). It hands over the whole set whenever it changes
//!   ([`SubscriptionClient::set_desired`]), each symbol with an optional catch-up start (for
//!   example the earliest acceptance time of its orders). Nothing is sent before the consumer
//!   declares its set the first time, so a consumer still rebuilding its state never sends an
//!   empty `sync` by accident; declaring an empty set (the gateway at startup) is a real `sync`
//!   of nothing.
//! - The **mirror** is the subscriber's set as the quote service last reported it (`active` of
//!   every answer, authoritative). While in step, the driver sends `add` for desired symbols
//!   missing from the mirror and `remove` for mirrored symbols no longer desired. Symbols the
//!   service refused (unknown, over a limit) are not asked for again until the next `sync`.
//! - `sync` sends the whole desired set (at most [`MAX_QUOTE_SYMBOLS`]); the service unsubscribes
//!   everything outside it. It is sent when a link to the service comes up, when the server epoch
//!   changes, when a push sequence gap is seen, when a catch-up was truncated, after a failed
//!   request (retried from 500 ms, doubling up to `resync_ms`), and every `resync_ms` to reconcile.
//!
//! # Order, gaps and catch-up
//!
//! - Push batches are delivered strictly in `push_seq` order. A batch beyond the expected number
//!   is held back and a `sync` is sent at once.
//! - Each `sync` item carries `since_us`: the end of the last **complete** bar delivered for the
//!   symbol (so a forming bar that completed during the gap comes again), else the consumer's
//!   catch-up start.
//! - On the `sync` answer the driver delivers, in this order: the answer itself
//!   ([`SubscriptionEvent::Ack`], with the current snapshots), its catch-up events, then the held
//!   batches numbered below the answer's `next_push_seq`; numbering resumes at `next_push_seq`.
//!   A `session_closed` notice held behind a gap therefore reaches the consumer after the bars
//!   the gap hid.
//! - The service sends its pushes apart from its answers, so a batch numbered below a `sync`
//!   answer's `next_push_seq` can arrive after the answer. Its bars came with the catch-up (and
//!   are dropped as delivered); its other events, which the answer does not carry, are delivered
//!   then, its calendars only when the answer carried none. Any other batch numbered below the
//!   expected one is dropped.
//! - Each bar revision is delivered at most once: a bar whose `rev` is not newer than one already
//!   delivered for the same `(symbol, bar_end_us)` is dropped. Bars of symbols that are no longer
//!   desired and events of unknown markets are dropped.
//!
//! # Calendar
//!
//! A client started with [`SubscriptionClient::start_with_features`] and the feature
//! [`FEATURE_CALENDAR`] declares it in every control request; [`SubscriptionClient::start`]
//! declares nothing.
//!
//! - The quote service answers such a session with its current trading calendar (`calendar` of
//!   the answer). The driver delivers it as a [`MarketEvent::Calendar`] at the head of the
//!   [`SubscriptionEvent::Events`] that directly follows the [`SubscriptionEvent::Ack`], before the
//!   catch-up, so a consumer that just connected has the calendar before anything else.
//! - Pushed `calendar` events are delivered in stream order like any other event. A held batch
//!   numbered below a `sync` answer's `next_push_seq` was pushed before the answer, so when the
//!   answer carries a calendar, the calendars of such batches are not delivered after it.
//! - A calendar is delivered only when its `sha256` differs from the last one delivered by this
//!   client (the first one always is), so a `sync` answer repeating the calendar delivers nothing
//!   new.
//! - A calendar that fails [`CalendarSnapshot::validate`] is dropped and logged; a client that did
//!   not declare the feature drops every calendar.
//!
//! # Instrument master
//!
//! A client that declares [`FEATURE_INSTRUMENTS`] receives each published version of the
//! instrument master as a [`MarketEvent::Instruments`] in stream order; a client that did not
//! declare it drops them.
//!
//! # Link state
//!
//! The channel reconnects on its own (backoff per `[redundant_channel]`). The first request
//! waits up to two seconds for the channel's first connection, so a start does not begin with a
//! failure. A control request that fails or times out (`request_timeout_ms`, which also exposes
//! half-open connections) reports [`SubscriptionEvent::Link`] down; the next answered request
//! reports it up. Failures before the service was ever reached are logged at info (the service
//! may simply start later), later ones at warn. A refused request (for example a subscriber name
//! missing from the allowlist) is reported as [`SubscriptionEvent::Refused`] and retried at the
//! reconciliation pace.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use super::cna::CNA_MARKET;
use super::sub::{
    ControlFailure, ControlOp, MarketEvent, MarketSchedule, QuoteControl, QuoteControlAck, QuoteEventBatch, Rejected,
    SubItem, FEATURE_CALENDAR, FEATURE_INSTRUMENTS,
};
use super::{QuoteSnapshot, QuoteSymbol, MAX_QUOTE_SYMBOLS};
use crate::market::trading_calendar::CalendarSnapshot;
use crate::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig, ServerPushHandler};
use crate::transport_tcp::TcpTransport;
use crate::uds_mux_protocol::{ChannelId, STATUS_OK};

/// Pushed payloads waiting for the driver; when full, a payload is dropped and the resulting gap
/// is repaired by a `sync`.
const PUSH_QUEUE: usize = 1_024;
/// Batches held back behind a gap; beyond this the oldest are dropped (the `sync` repairs them).
const MAX_HELD: usize = 4_096;
/// Bar revisions remembered per symbol to deliver each one once.
const SEEN_PER_SYMBOL: usize = 128;
/// First retry delay after a failed control request.
const RETRY_MIN: Duration = Duration::from_millis(500);
/// How long the first request waits for the channel's first connection: the reconnect loops
/// start together with the driver, so a consumer declaring its set at once would otherwise send
/// before any slot is up.
const FIRST_LINK_WAIT: Duration = Duration::from_secs(2);

/// The consumer's desired set: every symbol it needs, with an optional catch-up start (UTC unix
/// microseconds, exclusive) used the first time the symbol is subscribed.
pub type DesiredSet = BTreeMap<QuoteSymbol, Option<i64>>;

/// Settings of a [`SubscriptionClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionSettings {
    /// Subscriber name on the quote service's allowlist.
    pub subscriber: String,
    /// Address of the quote service (`host:port`).
    pub addr: String,
    /// Interval (milliseconds) of the reconciling `sync`; also the longest retry delay.
    pub resync_ms: u64,
    /// Timeout (milliseconds) of one control request.
    pub request_timeout_ms: u64,
    /// Capacity of the event channel to the consumer.
    pub event_capacity: usize,
}

impl SubscriptionSettings {
    /// Settings for `subscriber` at `addr` with a 60 s reconciliation, a 3 s request timeout and
    /// room for 1,024 events.
    pub fn new(subscriber: impl Into<String>, addr: impl Into<String>) -> Self {
        Self {
            subscriber: subscriber.into(),
            addr: addr.into(),
            resync_ms: 60_000,
            request_timeout_ms: 3_000,
            event_capacity: 1_024,
        }
    }
}

/// What the client tells its consumer, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionEvent {
    /// The quote service answered a `sync`, `add` or `remove`.
    Ack(AckReport),
    /// Market events in delivery order (catch-up and pushes alike).
    Events(Vec<MarketEvent>),
    /// The link to the quote service went down or came back.
    Link {
        /// Whether requests are answered.
        up: bool,
        /// Why it went down; empty when up.
        reason: String,
    },
    /// The quote service refused a whole request.
    Refused(ControlFailure),
}

/// One answer of the quote service, without its catch-up events (delivered separately).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckReport {
    /// Operation answered.
    pub op: ControlOp,
    /// Start counter of the quote service.
    pub server_epoch: u64,
    /// Whether the epoch differs from the previous answer (the service restarted).
    pub epoch_changed: bool,
    /// The subscriber's complete set at the service.
    pub active: Vec<QuoteSymbol>,
    /// Symbols the `sync` unsubscribed.
    pub removed: Vec<QuoteSymbol>,
    /// Symbols the service does not know.
    pub unknown: Vec<QuoteSymbol>,
    /// Refused items.
    pub rejected: Vec<Rejected>,
    /// Current values of the requested symbols.
    pub snapshots: Vec<QuoteSnapshot>,
    /// Schedule of every market.
    pub schedules: Vec<MarketSchedule>,
}

/// Counters and state of a [`SubscriptionClient`], for admin views and logs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientStatus {
    /// Whether the last request was answered.
    pub link_up: bool,
    /// Whether the mirror is current (a `sync` succeeded and nothing forces another).
    pub synced: bool,
    /// Start counter of the quote service, once known.
    pub server_epoch: Option<u64>,
    /// `push_seq` expected next, once known.
    pub next_push_seq: Option<u64>,
    /// Size of the desired set.
    pub desired: usize,
    /// Size of the mirror.
    pub active: usize,
    /// Batches held back behind a gap.
    pub held: usize,
    /// Successful `sync` requests.
    pub syncs: u64,
    /// Push sequence gaps seen.
    pub gaps: u64,
    /// Pushes dropped because the driver's queue was full.
    pub dropped_pushes: u64,
    /// Last failure.
    pub last_error: Option<String>,
}

/// Why a request of the client failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// No answer: no link, a timeout, or a transport refusal.
    #[error("quote service unavailable: {0}")]
    Unavailable(String),
    /// The quote service refused the request.
    #[error("quote service refused the request: E{:04} {}", .0.code, .0.text)]
    Refused(ControlFailure),
    /// The answer could not be used.
    #[error("invalid answer from the quote service: {0}")]
    Invalid(String),
}

/// Control requests over the channel, shared by the handle and the driver.
struct Requester {
    subscriber: String,
    instance: u64,
    /// Declared in every request.
    features: Vec<String>,
    timeout: Duration,
    channel: Arc<RedundantChannel<TcpTransport>>,
    request_ids: AtomicU64,
}

impl Requester {
    async fn request(&self, op: ControlOp, items: Vec<SubItem>) -> Result<QuoteControlAck, ClientError> {
        let request_id = self.request_ids.fetch_add(1, Ordering::Relaxed);
        let req = QuoteControl {
            request_id,
            subscriber: self.subscriber.clone(),
            instance: self.instance,
            op,
            items,
            features: self.features.clone(),
        };
        let payload = req
            .encode()
            .map_err(|e| ClientError::Invalid(format!("cannot encode the request: {e}")))?;
        let reply = self
            .channel
            .send_request(Bytes::from(payload), self.timeout)
            .await
            .map_err(|e| ClientError::Unavailable(e.to_string()))?;
        let ack = QuoteControlAck::decode(&reply).map_err(|e| ClientError::Invalid(e.to_string()))?;
        if ack.request_id != request_id {
            return Err(ClientError::Invalid(format!(
                "the answer to request {request_id} carries request_id {}",
                ack.request_id
            )));
        }
        match ack.error {
            Some(f) => Err(ClientError::Refused(f)),
            None => Ok(ack),
        }
    }
}

/// Handle of a running subscription client; clones share it. The driver task ends when every
/// handle is dropped or the consumer drops its event receiver.
#[derive(Clone)]
pub struct SubscriptionClient {
    requester: Arc<Requester>,
    desired_tx: Arc<watch::Sender<Option<DesiredSet>>>,
    resync_tx: mpsc::Sender<()>,
    status_rx: watch::Receiver<ClientStatus>,
}

impl SubscriptionClient {
    /// Open the channel to `settings.addr` (acknowledgments are always cumulative: the quote
    /// service answers every request with `commit_with_reply`), start its reconnect loops and the
    /// driver task, and return the handle, the consumer's event receiver and the tasks. The
    /// desired set starts empty and no feature is declared. Must run inside a Tokio runtime.
    pub fn start(
        settings: SubscriptionSettings,
        channel_config: RedundantConfig,
    ) -> (Self, mpsc::Receiver<SubscriptionEvent>, Vec<JoinHandle<()>>) {
        Self::start_with_features(settings, Vec::new(), channel_config)
    }

    /// [`SubscriptionClient::start`] declaring `features` (for example
    /// [`FEATURE_CALENDAR`]) in every control request.
    pub fn start_with_features(
        settings: SubscriptionSettings,
        features: Vec<String>,
        mut channel_config: RedundantConfig,
    ) -> (Self, mpsc::Receiver<SubscriptionEvent>, Vec<JoinHandle<()>>) {
        channel_config.ack_model = AckModel::Cumulative;
        let slots = channel_config.slot_count.max(1);
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(settings.addr.clone())),
            channel_config,
            None,
            None,
        );
        let (push_tx, push_rx) = mpsc::channel(PUSH_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        channel.set_server_push_handler(Arc::new(PushQueue {
            tx: push_tx,
            dropped: dropped.clone(),
        }));
        let link_rx = channel.subscribe_link_up();
        let mut tasks: Vec<JoinHandle<()>> = (0..slots)
            .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
            .collect();
        let instance = loop {
            let v = rand::random::<u64>();
            if v != 0 {
                break v;
            }
        };
        let wants_calendar = features.iter().any(|f| f == FEATURE_CALENDAR);
        let wants_instruments = features.iter().any(|f| f == FEATURE_INSTRUMENTS);
        info!(
            "quote.client: started subscriber={} addr=\"{}\" instance={instance} slots={slots} resync.ms={} timeout.ms={} features=\"{}\"",
            settings.subscriber,
            settings.addr,
            settings.resync_ms,
            settings.request_timeout_ms,
            features.join(",")
        );
        let requester = Arc::new(Requester {
            subscriber: settings.subscriber.clone(),
            instance,
            features,
            timeout: Duration::from_millis(settings.request_timeout_ms.max(1)),
            channel,
            request_ids: AtomicU64::new(1),
        });
        let (desired_tx, desired_rx) = watch::channel(None::<DesiredSet>);
        let (resync_tx, resync_rx) = mpsc::channel(4);
        let (events_tx, events_rx) = mpsc::channel(settings.event_capacity.max(1));
        let (status_tx, status_rx) = watch::channel(ClientStatus::default());
        let resync_every = Duration::from_millis(settings.resync_ms.max(1));
        let driver = Driver {
            requester: requester.clone(),
            events: events_tx,
            status: status_tx,
            dropped,
            resync_every,
            wants_calendar,
            wants_instruments,
            calendar_sha256: None,
            declared: false,
            desired: DesiredSet::new(),
            mirror: BTreeSet::new(),
            refused: BTreeSet::new(),
            epoch: None,
            expected: None,
            held: BTreeMap::new(),
            late: None,
            cursors: BTreeMap::new(),
            seen: BTreeMap::new(),
            need_sync: true,
            synced: false,
            link_up: None,
            last_error: None,
            retry: RETRY_MIN,
            next_attempt: Instant::now(),
            last_sync: Instant::now(),
            first_link_until: Some(Instant::now() + FIRST_LINK_WAIT),
            answered: false,
            syncs: 0,
            gaps: 0,
        };
        tasks.push(tokio::spawn(driver.run(desired_rx, push_rx, link_rx, resync_rx)));
        let client = Self {
            requester,
            desired_tx: Arc::new(desired_tx),
            resync_tx,
            status_rx,
        };
        (client, events_rx, tasks)
    }

    /// Subscriber name.
    pub fn subscriber(&self) -> &str {
        &self.requester.subscriber
    }

    /// Random number of this start (the session's `instance`).
    pub fn instance(&self) -> u64 {
        self.requester.instance
    }

    /// Replace the desired set; the driver subscribes and unsubscribes the difference. The first
    /// call (even with an empty set) lets the driver start talking to the quote service.
    pub fn set_desired(&self, desired: DesiredSet) {
        self.desired_tx.send_if_modified(|cur| {
            if cur.as_ref() == Some(&desired) {
                false
            } else {
                *cur = Some(desired);
                true
            }
        });
    }

    /// The current desired set (empty until declared).
    pub fn desired(&self) -> DesiredSet {
        self.desired_tx.borrow().clone().unwrap_or_default()
    }

    /// Ask for a `sync` now (for example after the consumer rebuilt its state).
    pub fn resync(&self) {
        let _ = self.resync_tx.try_send(());
    }

    /// Current counters and state.
    pub fn status(&self) -> ClientStatus {
        self.status_rx.borrow().clone()
    }

    /// The subscriber's set at the quote service (`list`; changes nothing).
    pub async fn list(&self) -> Result<Vec<QuoteSymbol>, ClientError> {
        Ok(self.requester.request(ControlOp::List, Vec::new()).await?.active)
    }
}

/// Server push handler: hands the payload to the driver without blocking the channel's reader.
struct PushQueue {
    tx: mpsc::Sender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
}

impl ServerPushHandler for PushQueue {
    fn handle(&self, _seq: u64, status: u8, payload: Vec<u8>) {
        if status != STATUS_OK {
            return;
        }
        if self.tx.try_send(payload).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Revisions delivered for one symbol.
#[derive(Debug, Default)]
struct Seen {
    revs: BTreeMap<i64, u32>,
    /// Bars ending at or before this time were forgotten; such bars are not delivered again.
    forgotten_up_to: Option<i64>,
}

/// Push numbers `from..until` of one server epoch: below a `sync` answer's `next_push_seq`, their
/// batches had not arrived when the answer was applied.
#[derive(Debug, Clone, Copy)]
struct Late {
    epoch: u64,
    from: u64,
    until: u64,
    /// Whether that answer carried a trading calendar (the calendars of these batches are older).
    answered_calendar: bool,
}

struct Driver {
    requester: Arc<Requester>,
    events: mpsc::Sender<SubscriptionEvent>,
    status: watch::Sender<ClientStatus>,
    dropped: Arc<AtomicU64>,
    resync_every: Duration,
    /// Whether [`FEATURE_CALENDAR`] is declared.
    wants_calendar: bool,
    /// Whether [`FEATURE_INSTRUMENTS`] is declared.
    wants_instruments: bool,
    /// `sha256` of the last calendar delivered.
    calendar_sha256: Option<String>,
    declared: bool,
    desired: DesiredSet,
    mirror: BTreeSet<QuoteSymbol>,
    refused: BTreeSet<QuoteSymbol>,
    epoch: Option<u64>,
    expected: Option<u64>,
    held: BTreeMap<(u64, u64), QuoteEventBatch>,
    /// Numbers the last `sync` answer covered before their batches arrived.
    late: Option<Late>,
    cursors: BTreeMap<QuoteSymbol, i64>,
    seen: BTreeMap<QuoteSymbol, Seen>,
    need_sync: bool,
    synced: bool,
    link_up: Option<bool>,
    last_error: Option<String>,
    retry: Duration,
    next_attempt: Instant,
    last_sync: Instant,
    /// Until when the first request waits for the channel's first connection.
    first_link_until: Option<Instant>,
    /// Whether the quote service answered at least once.
    answered: bool,
    syncs: u64,
    gaps: u64,
}

impl Driver {
    async fn run(
        mut self,
        mut desired_rx: watch::Receiver<Option<DesiredSet>>,
        mut push_rx: mpsc::Receiver<Vec<u8>>,
        mut link_rx: watch::Receiver<u64>,
        mut resync_rx: mpsc::Receiver<()>,
    ) {
        loop {
            if !self.step().await {
                break;
            }
            self.publish_status();
            let deadline = self.deadline();
            let open = tokio::select! {
                r = desired_rx.changed() => {
                    match r {
                        Ok(()) => {
                            if let Some(next) = desired_rx.borrow_and_update().clone() {
                                self.on_desired(next);
                            }
                            true
                        }
                        Err(_) => false,
                    }
                }
                p = push_rx.recv() => {
                    match p {
                        Some(bytes) => self.on_push(&bytes).await,
                        None => false,
                    }
                }
                r = link_rx.changed() => {
                    if r.is_ok() {
                        link_rx.borrow_and_update();
                        debug!("quote.client: link.up subscriber={}", self.requester.subscriber);
                        self.sync_now();
                        self.retry = RETRY_MIN;
                    }
                    r.is_ok()
                }
                r = resync_rx.recv() => {
                    if r.is_some() {
                        self.sync_now();
                    }
                    r.is_some()
                }
                () = tokio::time::sleep_until(deadline) => true,
            };
            if !open {
                break;
            }
        }
        debug!("quote.client: driver.stopped subscriber={}", self.requester.subscriber);
    }

    /// When the driver wakes up by itself: never before the consumer declared its set (it waits
    /// for that), at the retry time while a `sync` is due (but not before the wait for the first
    /// connection is over; a connection wakes it earlier), else at the next reconciliation.
    fn deadline(&self) -> Instant {
        if !self.declared {
            Instant::now() + self.resync_every
        } else if self.need_sync {
            match self.first_link_wait() {
                Some(until) => self.next_attempt.max(until),
                None => self.next_attempt,
            }
        } else {
            self.last_sync + self.resync_every
        }
    }

    /// End of the wait for the channel's first connection, while it lasts.
    fn first_link_wait(&self) -> Option<Instant> {
        self.first_link_until.filter(|_| !self.requester.channel.ever_up())
    }

    /// Send whatever request is due; `false` when the consumer is gone.
    async fn step(&mut self) -> bool {
        if !self.declared {
            return true;
        }
        let now = Instant::now();
        if !self.need_sync && now >= self.last_sync + self.resync_every {
            self.need_sync = true;
            self.next_attempt = now;
        }
        if self.need_sync {
            if self.first_link_wait().is_some_and(|until| now < until) {
                return true;
            }
            self.first_link_until = None;
            if now >= self.next_attempt {
                return self.sync().await;
            }
            return true;
        }
        self.apply_difference().await
    }

    fn sync_now(&mut self) {
        self.need_sync = true;
        self.next_attempt = Instant::now();
    }

    fn sync_items(&self) -> Vec<SubItem> {
        if self.desired.len() > MAX_QUOTE_SYMBOLS {
            warn!(
                "quote.client: sync.truncated subscriber={} desired={} max={MAX_QUOTE_SYMBOLS}",
                self.requester.subscriber,
                self.desired.len()
            );
        }
        self.desired
            .iter()
            .take(MAX_QUOTE_SYMBOLS)
            .map(|(s, hint)| SubItem::new(s, self.cursors.get(s).copied().or(*hint)))
            .collect()
    }

    async fn sync(&mut self) -> bool {
        let items = self.sync_items();
        let n = items.len();
        match self.requester.request(ControlOp::Sync, items).await {
            Ok(ack) => {
                info!(
                    "quote.client: sync.ok subscriber={} epoch={} items={n} active={} removed={} unknown={} rejected={} catch_up={} next_push_seq={}",
                    self.requester.subscriber,
                    ack.server_epoch,
                    ack.active.len(),
                    ack.removed.len(),
                    ack.unknown.len(),
                    ack.rejected.len(),
                    ack.catch_up.len(),
                    ack.next_push_seq
                );
                self.on_sync_ack(ack).await
            }
            Err(e) => self.on_failure(ControlOp::Sync, e).await,
        }
    }

    async fn on_sync_ack(&mut self, mut ack: QuoteControlAck) -> bool {
        let now = Instant::now();
        self.syncs += 1;
        self.synced = true;
        self.need_sync = ack.truncated;
        self.retry = RETRY_MIN;
        self.last_sync = now;
        self.next_attempt = now;
        self.last_error = None;
        if !self.report_link(true, String::new()).await {
            return false;
        }
        // The first number of this epoch not delivered yet: batches from there up to the answer's
        // number may still be on their way.
        let due_from = self
            .late
            .filter(|l| l.epoch == ack.server_epoch)
            .map(|l| l.from)
            .or(self.expected.filter(|_| self.epoch == Some(ack.server_epoch)));
        let epoch_changed = self.epoch.is_some_and(|e| e != ack.server_epoch);
        self.epoch = Some(ack.server_epoch);
        self.mirror = ack.active.iter().cloned().collect();
        self.refused = ack
            .unknown
            .iter()
            .cloned()
            .chain(ack.rejected.iter().map(Rejected::symbol))
            .collect();
        let mut out = Vec::new();
        let answered_calendar = ack.calendar.is_some();
        if let Some(calendar) = ack.calendar.take() {
            self.accept_calendar(calendar, &mut out);
        }
        self.accept_events(ack.catch_up.clone(), &mut out);
        // Held batches: those numbered below next_push_seq were sent before the answer; the
        // others continue the stream. A calendar sent before the answer is not newer than the
        // answer's own, so it is not delivered after it.
        let held = std::mem::take(&mut self.held);
        let mut late_from = due_from;
        for ((epoch, seq), mut batch) in held {
            if epoch != ack.server_epoch {
                continue;
            }
            if seq < ack.next_push_seq {
                if answered_calendar {
                    batch.events.retain(|e| !matches!(e, MarketEvent::Calendar { .. }));
                }
                self.accept_events(batch.events, &mut out);
                // Batches arrive in order: none numbered below a held one comes later.
                late_from = late_from.map(|f| f.max(seq + 1));
            } else {
                self.held.insert((epoch, seq), batch);
            }
        }
        self.expected = Some(ack.next_push_seq);
        self.late = late_from.filter(|f| *f < ack.next_push_seq).map(|from| Late {
            epoch: ack.server_epoch,
            from,
            until: ack.next_push_seq,
            answered_calendar,
        });
        if !self
            .emit(SubscriptionEvent::Ack(report(ControlOp::Sync, ack, epoch_changed)))
            .await
        {
            return false;
        }
        if !out.is_empty() && !self.emit(SubscriptionEvent::Events(out)).await {
            return false;
        }
        if !self.drain_held().await {
            return false;
        }
        if !self.held.is_empty() {
            self.gaps += 1;
            self.sync_now();
        }
        true
    }

    async fn apply_difference(&mut self) -> bool {
        let removes: Vec<SubItem> = self
            .mirror
            .iter()
            .filter(|s| !self.desired.contains_key(*s))
            .map(|s| SubItem::new(s, None))
            .collect();
        let adds: Vec<SubItem> = self
            .desired
            .iter()
            .filter(|(s, _)| !self.mirror.contains(*s) && !self.refused.contains(*s))
            .map(|(s, hint)| SubItem::new(s, *hint))
            .collect();
        for chunk in removes.chunks(MAX_QUOTE_SYMBOLS) {
            if !self.change(ControlOp::Remove, chunk.to_vec()).await {
                return false;
            }
            if self.need_sync {
                return true;
            }
        }
        for chunk in adds.chunks(MAX_QUOTE_SYMBOLS) {
            if !self.change(ControlOp::Add, chunk.to_vec()).await {
                return false;
            }
            if self.need_sync {
                return true;
            }
        }
        true
    }

    async fn change(&mut self, op: ControlOp, items: Vec<SubItem>) -> bool {
        let asked: Vec<QuoteSymbol> = items.iter().map(SubItem::symbol).collect();
        match self.requester.request(op, items).await {
            Ok(mut ack) => {
                info!(
                    "quote.client: {}.ok subscriber={} items={} active={} unknown={} rejected={} catch_up={}",
                    op.as_str(),
                    self.requester.subscriber,
                    asked.len(),
                    ack.active.len(),
                    ack.unknown.len(),
                    ack.rejected.len(),
                    ack.catch_up.len()
                );
                if !self.report_link(true, String::new()).await {
                    return false;
                }
                let epoch_changed = self.epoch.is_some_and(|e| e != ack.server_epoch);
                if epoch_changed {
                    self.sync_now();
                }
                self.mirror = ack.active.iter().cloned().collect();
                if op == ControlOp::Add {
                    // An asked symbol the answer does not list as active waits for the next sync.
                    for s in asked.into_iter().filter(|s| !self.mirror.contains(s)) {
                        self.refused.insert(s);
                    }
                }
                let mut out = Vec::new();
                if let Some(calendar) = ack.calendar.take() {
                    self.accept_calendar(calendar, &mut out);
                }
                self.accept_events(ack.catch_up.clone(), &mut out);
                if !self.emit(SubscriptionEvent::Ack(report(op, ack, epoch_changed))).await {
                    return false;
                }
                out.is_empty() || self.emit(SubscriptionEvent::Events(out)).await
            }
            Err(e) => self.on_failure(op, e).await,
        }
    }

    async fn on_failure(&mut self, op: ControlOp, e: ClientError) -> bool {
        let now = Instant::now();
        self.synced = false;
        self.need_sync = true;
        self.next_attempt = now + self.retry;
        self.last_sync = now;
        let text = e.to_string();
        if self.last_error.as_deref() != Some(text.as_str()) {
            if self.answered || self.requester.channel.ever_up() || matches!(e, ClientError::Refused(_)) {
                warn!(
                    "quote.client: {}.failed subscriber={} retry.ms={} err=\"{text}\"",
                    op.as_str(),
                    self.requester.subscriber,
                    self.retry.as_millis()
                );
            } else {
                info!(
                    "quote.client: {}.waiting subscriber={} retry.ms={} err=\"{text}\" hint=\"the quote service has not been reached yet; retried until it answers\"",
                    op.as_str(),
                    self.requester.subscriber,
                    self.retry.as_millis()
                );
            }
        }
        self.last_error = Some(text.clone());
        self.retry = (self.retry * 2).min(self.resync_every.max(RETRY_MIN));
        match e {
            ClientError::Refused(f) => {
                self.report_link(true, String::new()).await && self.emit(SubscriptionEvent::Refused(f)).await
            }
            _ => self.report_link(false, text).await,
        }
    }

    fn on_desired(&mut self, next: DesiredSet) {
        let gone: Vec<QuoteSymbol> = self
            .desired
            .keys()
            .filter(|s| !next.contains_key(*s))
            .cloned()
            .collect();
        for s in gone {
            self.cursors.remove(&s);
            self.seen.remove(&s);
            self.refused.remove(&s);
        }
        self.desired = next;
        self.declared = true;
    }

    /// One pushed payload; `false` when the consumer is gone.
    async fn on_push(&mut self, bytes: &[u8]) -> bool {
        let batch = match QuoteEventBatch::decode(bytes) {
            Ok(b) => b,
            Err(e) => {
                debug!(
                    "quote.client: push.undecodable subscriber={} err=\"{e}\"",
                    self.requester.subscriber
                );
                return true;
            }
        };
        let key = (batch.server_epoch, batch.push_seq);
        match (self.epoch, self.expected) {
            (Some(epoch), Some(expected)) if batch.server_epoch == epoch => {
                if batch.push_seq < expected {
                    return self.on_late(batch).await;
                }
                if batch.push_seq > expected {
                    self.hold(key, batch);
                    if !self.need_sync {
                        self.gaps += 1;
                        debug!(
                            "quote.client: push.gap subscriber={} expected={expected} got={}",
                            self.requester.subscriber, key.1
                        );
                        self.sync_now();
                    }
                    return true;
                }
                self.expected = Some(expected + 1);
                let mut out = Vec::new();
                self.accept_events(batch.events, &mut out);
                if !out.is_empty() && !self.emit(SubscriptionEvent::Events(out)).await {
                    return false;
                }
                self.drain_held().await
            }
            (Some(epoch), _) if batch.server_epoch < epoch => true,
            (Some(_), _) => {
                // A newer start of the service: its numbering is unknown until the next sync.
                self.held.retain(|(e, _), _| *e == batch.server_epoch);
                self.hold(key, batch);
                self.sync_now();
                true
            }
            (None, _) => {
                self.hold(key, batch);
                true
            }
        }
    }

    /// A batch numbered below the expected number: delivered when the last `sync` answer covered
    /// its number before it arrived (its bars came with the catch-up and are dropped as delivered;
    /// its notices are not in the answer), else a straggler and dropped. `false` when the consumer
    /// is gone.
    async fn on_late(&mut self, batch: QuoteEventBatch) -> bool {
        let Some(late) = self
            .late
            .filter(|l| l.epoch == batch.server_epoch && (l.from..l.until).contains(&batch.push_seq))
        else {
            return true;
        };
        self.late = Some(Late {
            from: batch.push_seq + 1,
            ..late
        })
        .filter(|l| l.from < l.until);
        debug!(
            "quote.client: push.late subscriber={} push_seq={} events={}",
            self.requester.subscriber,
            batch.push_seq,
            batch.events.len()
        );
        let mut events = batch.events;
        if late.answered_calendar {
            events.retain(|e| !matches!(e, MarketEvent::Calendar { .. }));
        }
        let mut out = Vec::new();
        self.accept_events(events, &mut out);
        out.is_empty() || self.emit(SubscriptionEvent::Events(out)).await
    }

    fn hold(&mut self, key: (u64, u64), batch: QuoteEventBatch) {
        self.held.insert(key, batch);
        while self.held.len() > MAX_HELD {
            self.held.pop_first();
        }
    }

    /// Deliver held batches that continue the stream; `false` when the consumer is gone.
    async fn drain_held(&mut self) -> bool {
        let (Some(epoch), Some(mut expected)) = (self.epoch, self.expected) else {
            return true;
        };
        let mut out = Vec::new();
        while let Some(batch) = self.held.remove(&(epoch, expected)) {
            self.accept_events(batch.events, &mut out);
            expected += 1;
        }
        self.held.retain(|(e, s), _| *e == epoch && *s >= expected);
        self.expected = Some(expected);
        out.is_empty() || self.emit(SubscriptionEvent::Events(out)).await
    }

    /// Keep the events the consumer should see: desired symbols only, each bar revision once, each
    /// calendar once and only when declared; advance the cursors.
    fn accept_events(&mut self, events: Vec<MarketEvent>, out: &mut Vec<MarketEvent>) {
        for ev in events {
            match ev {
                MarketEvent::Cna(mut u) => {
                    let sym = QuoteSymbol {
                        market: CNA_MARKET,
                        symbol: u.symbol.clone(),
                    };
                    if !self.desired.contains_key(&sym) {
                        continue;
                    }
                    let seen = self.seen.entry(sym.clone()).or_default();
                    u.bars.retain(|b| {
                        if seen.forgotten_up_to.is_some_and(|t| b.bar_end_us <= t) {
                            return false;
                        }
                        if seen.revs.get(&b.bar_end_us).is_some_and(|r| *r >= b.rev) {
                            return false;
                        }
                        seen.revs.insert(b.bar_end_us, b.rev);
                        true
                    });
                    while seen.revs.len() > SEEN_PER_SYMBOL {
                        if let Some((t, _)) = seen.revs.pop_first() {
                            seen.forgotten_up_to = Some(seen.forgotten_up_to.map_or(t, |f| f.max(t)));
                        }
                    }
                    if let Some(last_final) = u.bars.iter().filter(|b| b.is_final).map(|b| b.bar_end_us).max() {
                        let c = self.cursors.entry(sym).or_insert(last_final);
                        *c = (*c).max(last_final);
                    }
                    if !u.bars.is_empty() {
                        out.push(MarketEvent::Cna(u));
                    }
                }
                MarketEvent::Notice { .. } => out.push(ev),
                MarketEvent::Calendar { calendar } => self.accept_calendar(calendar, out),
                MarketEvent::Instruments { .. } if self.wants_instruments => out.push(ev),
                MarketEvent::Instruments { .. } | MarketEvent::Unknown => {}
            }
        }
    }

    /// Deliver a trading calendar when the feature is declared, the calendar is valid, and its
    /// `sha256` differs from the last one delivered.
    fn accept_calendar(&mut self, calendar: CalendarSnapshot, out: &mut Vec<MarketEvent>) {
        if !self.wants_calendar {
            debug!(
                "quote.client: calendar.ignored subscriber={} rsn=\"not declared\"",
                self.requester.subscriber
            );
            return;
        }
        if self.calendar_sha256.as_deref() == Some(calendar.sha256.as_str()) {
            return;
        }
        if let Err(e) = calendar.validate() {
            warn!(
                "quote.client: calendar.invalid subscriber={} version={} err=\"{}\"",
                self.requester.subscriber,
                calendar.version,
                e.replace('"', "'")
            );
            return;
        }
        info!(
            "quote.client: calendar.received subscriber={} version={} sha256={} years={:?} holidays={} provisional={}",
            self.requester.subscriber,
            calendar.version,
            calendar.sha256,
            calendar.years,
            calendar.holidays.len(),
            calendar.provisional.len()
        );
        self.calendar_sha256 = Some(calendar.sha256.clone());
        out.push(MarketEvent::Calendar { calendar });
    }

    /// Report the link state when it changes; `false` when the consumer is gone.
    async fn report_link(&mut self, up: bool, reason: String) -> bool {
        self.answered |= up;
        if self.link_up == Some(up) {
            return true;
        }
        self.link_up = Some(up);
        if up {
            info!("quote.client: link.ready subscriber={}", self.requester.subscriber);
        }
        self.emit(SubscriptionEvent::Link { up, reason }).await
    }

    async fn emit(&self, ev: SubscriptionEvent) -> bool {
        self.events.send(ev).await.is_ok()
    }

    fn publish_status(&self) {
        let st = ClientStatus {
            link_up: self.link_up == Some(true),
            synced: self.synced && !self.need_sync,
            server_epoch: self.epoch,
            next_push_seq: self.expected,
            desired: self.desired.len(),
            active: self.mirror.len(),
            held: self.held.len(),
            syncs: self.syncs,
            gaps: self.gaps,
            dropped_pushes: self.dropped.load(Ordering::Relaxed),
            last_error: self.last_error.clone(),
        };
        self.status.send_if_modified(|cur| {
            if *cur == st {
                false
            } else {
                *cur = st;
                true
            }
        });
    }
}

fn report(op: ControlOp, ack: QuoteControlAck, epoch_changed: bool) -> AckReport {
    AckReport {
        op,
        server_epoch: ack.server_epoch,
        epoch_changed,
        active: ack.active,
        removed: ack.removed,
        unknown: ack.unknown,
        rejected: ack.rejected,
        snapshots: ack.snapshots,
        schedules: ack.schedules,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quote::cna::{CnaBar, CnaBarUpdate};
    use crate::quote::sub::{Notice, QuoteRefusal};
    use crate::redundant_channel_config::RedundantChannelTomlRoot;
    use crate::redundant_tcp_server::{InboundPayload, RedundantTcpServer, SessionPushHandle};
    use crate::uds_mux_protocol::SHARD_ID_NONE;
    use std::sync::Mutex;

    /// 2026-11-02 09:35 Shanghai.
    const T0935: i64 = 1_793_583_300_000_000;
    const P: i64 = 300_000_000;
    const WAIT: Duration = Duration::from_secs(10);

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn sym(s: &str) -> QuoteSymbol {
        QuoteSymbol {
            market: 2,
            symbol: s.into(),
        }
    }

    fn bar(end: i64, rev: u32, is_final: bool) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: "10.00".into(),
            high: "10.10".into(),
            low: "9.90".into(),
            close: "10.05".into(),
            volume: 1_000,
            is_final,
            rev,
        }
    }

    fn cna(symbol: &str, bars: Vec<CnaBar>) -> MarketEvent {
        MarketEvent::Cna(CnaBarUpdate {
            symbol: symbol.into(),
            period_s: 300,
            trading_day: 20261102,
            bars,
            fetched_us: 1,
            source: "file".into(),
            fresh_until_us: 2,
        })
    }

    fn desired(items: &[(&str, Option<i64>)]) -> DesiredSet {
        items.iter().map(|(s, h)| (sym(s), *h)).collect()
    }

    fn day(y: i32, m: u32, d: u32) -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn calendar(version: u64, holidays: &[chrono::NaiveDate]) -> CalendarSnapshot {
        CalendarSnapshot {
            market: "cna".into(),
            version,
            sha256: crate::market::trading_calendar::sha256_of(holidays, &[]),
            years: vec![2026],
            holidays: holidays.to_vec(),
            provisional: vec![],
            overrides: vec![],
            as_of_us: 1,
        }
    }

    fn channel_config() -> RedundantConfig {
        let mut resolved = RedundantChannelTomlRoot::default().resolve("order_quote");
        resolved.slot_count = 1;
        resolved.to_runtime("order   ", SHARD_ID_NONE)
    }

    fn settings(port: u16, timeout_ms: u64) -> SubscriptionSettings {
        SubscriptionSettings {
            request_timeout_ms: timeout_ms,
            ..SubscriptionSettings::new("order-cna", format!("127.0.0.1:{port}"))
        }
    }

    /// Stand-in quote service: keeps each subscriber's set, answers control requests, serves
    /// catch-up from its bars, and pushes numbered batches to the last session.
    #[derive(Default)]
    struct FakeState {
        epoch: u64,
        next_seq: u64,
        controls: Vec<QuoteControl>,
        /// JSON of every control request as received.
        payloads: Vec<String>,
        sets: BTreeMap<String, BTreeSet<QuoteSymbol>>,
        bars: BTreeMap<String, Vec<CnaBar>>,
        push: Option<Arc<SessionPushHandle>>,
        mute: bool,
        allowed: Option<String>,
        /// Put in every answer, declared or not, so the client's own filter is exercised.
        calendar: Option<CalendarSnapshot>,
    }

    struct FakeQuote {
        state: Arc<Mutex<FakeState>>,
        _server: RedundantTcpServer,
    }

    impl FakeQuote {
        async fn start(port: u16) -> Self {
            let state = Arc::new(Mutex::new(FakeState {
                epoch: 1,
                next_seq: 1,
                ..FakeState::default()
            }));
            let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
            let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ")
                .await
                .unwrap();
            let st = state.clone();
            tokio::spawn(async move {
                while let Some(p) = rx.recv().await {
                    let req = QuoteControl::decode(&p.payload).unwrap();
                    let ack = {
                        let mut s = st.lock().unwrap();
                        s.controls.push(req.clone());
                        s.payloads.push(String::from_utf8_lossy(&p.payload[1..]).into_owned());
                        if s.mute {
                            None
                        } else {
                            s.push = Some(p.push_handle.clone());
                            Some(Self::answer(&mut s, &req))
                        }
                    };
                    match ack {
                        Some(ack) => {
                            let _ = p
                                .committer
                                .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap())
                                .await;
                        }
                        None => {
                            let _ = p.committer.commit(p.seq).await;
                        }
                    }
                }
            });
            Self { state, _server: server }
        }

        fn answer(s: &mut FakeState, req: &QuoteControl) -> QuoteControlAck {
            let mut ack = QuoteControlAck {
                request_id: req.request_id,
                server_epoch: s.epoch,
                next_push_seq: s.next_seq,
                ..QuoteControlAck::default()
            };
            if s.allowed.as_ref().is_some_and(|a| *a != req.subscriber) {
                ack.error = Some(ControlFailure::new(
                    QuoteRefusal::SubscriberNotAllowed,
                    "not on the allowlist",
                ));
                return ack;
            }
            ack.calendar = s.calendar.clone();
            let set = s.sets.entry(req.subscriber.clone()).or_default();
            let asked: BTreeSet<QuoteSymbol> = req.items.iter().map(SubItem::symbol).collect();
            match req.op {
                ControlOp::Sync => {
                    ack.removed = set.difference(&asked).cloned().collect();
                    *set = asked;
                }
                ControlOp::Add => set.extend(asked),
                ControlOp::Remove => set.retain(|x| !asked.contains(x)),
                ControlOp::List => {}
            }
            ack.active = set.iter().cloned().collect();
            if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
                for it in &req.items {
                    let bars = s.bars.get(&it.symbol).cloned().unwrap_or_default();
                    let pick: Vec<CnaBar> = match it.since_us {
                        Some(since) => bars.into_iter().filter(|b| b.bar_end_us > since).collect(),
                        None => bars.last().cloned().into_iter().collect(),
                    };
                    if !pick.is_empty() {
                        ack.catch_up.push(cna(&it.symbol, pick));
                    }
                }
            }
            ack
        }

        fn set(&self, f: impl FnOnce(&mut FakeState)) {
            f(&mut self.state.lock().unwrap());
        }

        fn controls(&self) -> Vec<QuoteControl> {
            self.state.lock().unwrap().controls.clone()
        }

        fn payloads(&self) -> Vec<String> {
            self.state.lock().unwrap().payloads.clone()
        }

        /// Store a bar for catch-up.
        fn add_bar(&self, symbol: &str, b: CnaBar) {
            let mut s = self.state.lock().unwrap();
            let bars = s.bars.entry(symbol.into()).or_default();
            bars.retain(|x| x.bar_end_us != b.bar_end_us);
            bars.push(b);
            bars.sort_by_key(|x| x.bar_end_us);
        }

        /// Number a batch without pushing it (as a service whose push queue is behind its answers).
        fn number(&self, events: Vec<MarketEvent>) -> QuoteEventBatch {
            let mut s = self.state.lock().unwrap();
            let batch = QuoteEventBatch {
                server_epoch: s.epoch,
                push_seq: s.next_seq,
                events,
            };
            s.next_seq += 1;
            batch
        }

        /// Push a batch numbered earlier.
        async fn send(&self, batch: &QuoteEventBatch) {
            let handle = self.state.lock().unwrap().push.clone().unwrap();
            handle.push(&batch.encode().unwrap()).await.unwrap();
        }

        /// Push a batch (or, with `lose`, number it and drop it); returns its push_seq.
        async fn push(&self, events: Vec<MarketEvent>, lose: bool) -> u64 {
            let (handle, batch) = {
                let mut s = self.state.lock().unwrap();
                let batch = QuoteEventBatch {
                    server_epoch: s.epoch,
                    push_seq: s.next_seq,
                    events,
                };
                s.next_seq += 1;
                (s.push.clone().unwrap(), batch)
            };
            if !lose {
                handle.push(&batch.encode().unwrap()).await.unwrap();
            }
            batch.push_seq
        }
    }

    async fn next(rx: &mut mpsc::Receiver<SubscriptionEvent>) -> SubscriptionEvent {
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("no event in time")
            .expect("client stopped")
    }

    /// The next event that is not a link report.
    async fn next_non_link(rx: &mut mpsc::Receiver<SubscriptionEvent>) -> SubscriptionEvent {
        loop {
            match next(rx).await {
                SubscriptionEvent::Link { .. } => {}
                other => {
                    return other;
                }
            }
        }
    }

    fn ack_of(ev: SubscriptionEvent) -> AckReport {
        match ev {
            SubscriptionEvent::Ack(a) => a,
            other => panic!("expected an answer, got {other:?}"),
        }
    }

    fn events_of(ev: SubscriptionEvent) -> Vec<MarketEvent> {
        match ev {
            SubscriptionEvent::Events(e) => e,
            other => panic!("expected events, got {other:?}"),
        }
    }

    fn bar_keys(events: &[MarketEvent]) -> Vec<(String, i64, u32)> {
        events
            .iter()
            .flat_map(|e| match e {
                MarketEvent::Cna(u) => u
                    .bars
                    .iter()
                    .map(|b| (u.symbol.clone(), b.bar_end_us, b.rev))
                    .collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect()
    }

    fn stop(tasks: Vec<JoinHandle<()>>) {
        for t in tasks {
            t.abort();
        }
    }

    #[tokio::test]
    async fn wake_up_times() {
        let (events, _rx) = mpsc::channel(1);
        let (status, _srx) = watch::channel(ClientStatus::default());
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new("127.0.0.1:1".to_string())),
            channel_config(),
            None,
            None,
        );
        let requester = Arc::new(Requester {
            subscriber: "order-cna".into(),
            instance: 1,
            features: vec![],
            timeout: Duration::from_secs(1),
            channel,
            request_ids: AtomicU64::new(1),
        });
        let now = Instant::now();
        let mut d = Driver {
            requester,
            events,
            status,
            dropped: Arc::new(AtomicU64::new(0)),
            resync_every: Duration::from_secs(60),
            wants_calendar: false,
            wants_instruments: false,
            calendar_sha256: None,
            declared: false,
            desired: DesiredSet::new(),
            mirror: BTreeSet::new(),
            refused: BTreeSet::new(),
            epoch: None,
            expected: None,
            held: BTreeMap::new(),
            late: None,
            cursors: BTreeMap::new(),
            seen: BTreeMap::new(),
            need_sync: true,
            synced: false,
            link_up: None,
            last_error: None,
            retry: RETRY_MIN,
            next_attempt: now,
            last_sync: now,
            first_link_until: Some(now + FIRST_LINK_WAIT),
            answered: false,
            syncs: 0,
            gaps: 0,
        };
        assert!(
            d.deadline() >= now + Duration::from_secs(59),
            "an undeclared driver does not wake up for a sync"
        );
        d.declared = true;
        assert_eq!(
            d.deadline(),
            now + FIRST_LINK_WAIT,
            "the first sync waits for the first connection"
        );
        assert!(d.step().await);
        assert!(
            d.need_sync && d.last_error.is_none(),
            "nothing is sent while waiting for the first connection"
        );
        d.first_link_until = None;
        assert_eq!(d.deadline(), now, "a due sync wakes it at once");
        d.need_sync = false;
        assert_eq!(d.deadline(), now + Duration::from_secs(60), "then the reconciliation");
    }

    #[tokio::test]
    async fn syncs_when_the_link_comes_up_then_follows_the_desired_set() {
        let port = free_port();
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 1_000), channel_config());
        client.set_desired(desired(&[("600519", Some(T0935 - P))]));
        // No service yet: the first sync fails and the link is reported down.
        match next(&mut rx).await {
            SubscriptionEvent::Link { up: false, reason } => assert!(!reason.is_empty()),
            other => panic!("expected link down, got {other:?}"),
        }
        assert!(matches!(client.list().await, Err(ClientError::Unavailable(_))));
        let quote = FakeQuote::start(port).await;
        quote.add_bar("600519", bar(T0935, 1, true));
        assert_eq!(
            next(&mut rx).await,
            SubscriptionEvent::Link {
                up: true,
                reason: String::new()
            }
        );
        let a = ack_of(next(&mut rx).await);
        assert_eq!(
            (a.op, a.server_epoch, a.epoch_changed, a.active.clone()),
            (ControlOp::Sync, 1, false, vec![sym("600519")])
        );
        // The catch-up from the consumer's start.
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935, 1)]
        );
        let sync = &quote.controls()[0];
        assert_eq!(
            (sync.op, sync.subscriber.as_str(), sync.instance),
            (ControlOp::Sync, "order-cna", client.instance())
        );
        assert_eq!(sync.items, vec![SubItem::new(&sym("600519"), Some(T0935 - P))]);
        // Only the difference is sent afterwards.
        client.set_desired(desired(&[("600519", None), ("000001", None)]));
        let a = ack_of(next_non_link(&mut rx).await);
        assert_eq!(
            (a.op, a.active.clone()),
            (ControlOp::Add, vec![sym("000001"), sym("600519")])
        );
        client.set_desired(desired(&[("000001", None)]));
        let a = ack_of(next_non_link(&mut rx).await);
        assert_eq!((a.op, a.active.clone()), (ControlOp::Remove, vec![sym("000001")]));
        let ops: Vec<(ControlOp, Vec<String>)> = quote
            .controls()
            .iter()
            .map(|c| (c.op, c.items.iter().map(|i| i.symbol.clone()).collect()))
            .collect();
        assert_eq!(
            ops[1..].to_vec(),
            vec![
                (ControlOp::Add, vec!["000001".to_string()]),
                (ControlOp::Remove, vec!["600519".to_string()])
            ]
        );
        assert_eq!(client.list().await.unwrap(), vec![sym("000001")]);
        let st = client.status();
        assert!(st.link_up && st.synced, "{st:?}");
        assert_eq!((st.desired, st.active, st.syncs, st.server_epoch), (1, 1, 1, Some(1)));
        stop(tasks);
    }

    #[tokio::test]
    async fn delivers_pushes_in_order_and_repairs_a_gap_with_catch_up() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 2_000), channel_config());
        // Nothing is sent before the consumer declares its set.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert!(quote.controls().is_empty());
        assert!(rx.try_recv().is_err());
        client.set_desired(desired(&[("600519", None)]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        // In order: a forming bar, the same revision again (dropped), then the final revision.
        quote.push(vec![cna("600519", vec![bar(T0935, 1, false)])], false).await;
        quote.push(vec![cna("600519", vec![bar(T0935, 1, false)])], false).await;
        quote.push(vec![cna("600519", vec![bar(T0935, 2, true)])], false).await;
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935, 1)]
        );
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935, 2)]
        );
        // A bar of a symbol nobody wants is dropped.
        quote.push(vec![cna("000001", vec![bar(T0935, 1, true)])], false).await;
        // The 09:40 bar is lost; the close notice that follows is held until the gap is filled.
        quote.add_bar("600519", bar(T0935, 2, true));
        quote.add_bar("600519", bar(T0935 + P, 1, true));
        quote
            .push(vec![cna("600519", vec![bar(T0935 + P, 1, true)])], true)
            .await;
        let closed = MarketEvent::notice(Notice::SessionClosed {
            market: 2,
            trading_day: 20261102,
        });
        quote.push(vec![closed.clone()], false).await;
        let a = ack_of(next_non_link(&mut rx).await);
        assert_eq!(a.op, ControlOp::Sync);
        let evs = events_of(next(&mut rx).await);
        assert_eq!(
            bar_keys(&evs),
            vec![("600519".to_string(), T0935 + P, 1)],
            "only the bar after the cursor"
        );
        assert_eq!(evs.last(), Some(&closed), "the notice follows the bars the gap hid");
        let syncs: Vec<QuoteControl> = quote
            .controls()
            .into_iter()
            .filter(|c| c.op == ControlOp::Sync)
            .collect();
        assert_eq!(syncs.len(), 2);
        assert_eq!(
            syncs[1].items[0].since_us,
            Some(T0935),
            "the cursor is the last complete bar delivered"
        );
        // Numbering resumes after the answer.
        quote
            .push(vec![cna("600519", vec![bar(T0935 + 2 * P, 1, true)])], false)
            .await;
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935 + 2 * P, 1)]
        );
        let st = client.status();
        assert_eq!((st.gaps, st.held, st.syncs), (1, 0, 2), "{st:?}");
        stop(tasks);
    }

    #[tokio::test]
    async fn a_batch_numbered_before_an_answer_and_pushed_after_it_is_delivered() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 2_000), channel_config());
        client.set_desired(desired(&[("600519", None)]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        quote.push(vec![cna("600519", vec![bar(T0935, 1, true)])], false).await;
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935, 1)]
        );
        // The service numbers a bar (kept for the catch-up) and a notice, answers a sync, and
        // pushes both only after the answer.
        quote.add_bar("600519", bar(T0935 + P, 1, true));
        let bars = quote.number(vec![cna("600519", vec![bar(T0935 + P, 1, true)])]);
        let degraded = MarketEvent::notice(Notice::SourceDegraded {
            market: 2,
            reason: "HTTP 456".into(),
            until_us: 0,
        });
        let notice = quote.number(vec![degraded.clone()]);
        client.resync();
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935 + P, 1)],
            "the bar comes with the catch-up"
        );
        quote.send(&bars).await;
        quote.send(&notice).await;
        // The bar was delivered with the catch-up; the notice was not in the answer.
        assert_eq!(events_of(next(&mut rx).await), vec![degraded]);
        // A batch arriving again is a straggler; the numbering continues after the answer.
        quote.send(&notice).await;
        quote
            .push(vec![cna("600519", vec![bar(T0935 + 2 * P, 1, true)])], false)
            .await;
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935 + 2 * P, 1)]
        );
        let st = client.status();
        assert_eq!((st.gaps, st.held, st.syncs), (0, 0, 2), "{st:?}");
        stop(tasks);
    }

    #[tokio::test]
    async fn a_new_server_epoch_forces_a_sync() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 2_000), channel_config());
        client.set_desired(desired(&[("600519", None)]));
        assert!(!ack_of(next_non_link(&mut rx).await).epoch_changed);
        // The service restarted (new epoch, numbering from 1) and pushes before the subscriber syncs.
        quote.set(|s| {
            s.epoch = 2;
            s.next_seq = 1;
        });
        quote.push(vec![cna("600519", vec![bar(T0935, 1, true)])], false).await;
        let a = ack_of(next_non_link(&mut rx).await);
        assert_eq!((a.op, a.server_epoch, a.epoch_changed), (ControlOp::Sync, 2, true));
        // The held batch of the new epoch was numbered before the answer, so it is delivered.
        assert_eq!(
            bar_keys(&events_of(next(&mut rx).await)),
            vec![("600519".to_string(), T0935, 1)]
        );
        // A straggler of the old epoch is ignored; the new numbering continues.
        quote.set(|s| s.epoch = 1);
        quote
            .push(vec![cna("600519", vec![bar(T0935 + P, 1, true)])], false)
            .await;
        quote.set(|s| s.epoch = 2);
        quote
            .push(vec![cna("600519", vec![bar(T0935 + 2 * P, 1, true)])], false)
            .await;
        // The straggler took seq 2 of the new numbering; the next batch is seq 3: a gap, so a sync.
        let a = ack_of(next_non_link(&mut rx).await);
        assert_eq!((a.op, a.epoch_changed), (ControlOp::Sync, false));
        stop(tasks);
    }

    #[tokio::test]
    async fn a_declared_calendar_comes_first_after_the_answer_and_once_per_content() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let first = calendar(1, &[day(2026, 10, 7)]);
        quote.set(|s| s.calendar = Some(first.clone()));
        quote.add_bar("600519", bar(T0935, 1, true));
        let (client, mut rx, tasks) = SubscriptionClient::start_with_features(
            settings(port, 2_000),
            vec![FEATURE_CALENDAR.into()],
            channel_config(),
        );
        // The link is up before the set is declared, so one sync answers the declaration.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        client.set_desired(desired(&[("600519", Some(T0935 - P))]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        let evs = events_of(next(&mut rx).await);
        assert_eq!(
            evs[0],
            MarketEvent::calendar(first.clone()),
            "the calendar comes before the catch-up"
        );
        assert_eq!(bar_keys(&evs[1..]), vec![("600519".to_string(), T0935, 1)]);
        // The answer to an add repeats the same calendar: nothing new is delivered.
        client.set_desired(desired(&[("600519", None), ("000001", None)]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Add);
        // A pushed new calendar is delivered in stream order.
        let second = calendar(2, &[day(2026, 10, 7), day(2027, 1, 1)]);
        quote
            .push(
                vec![
                    MarketEvent::calendar(second.clone()),
                    cna("600519", vec![bar(T0935 + P, 1, true)]),
                ],
                false,
            )
            .await;
        let evs = events_of(next(&mut rx).await);
        assert_eq!(evs[0], MarketEvent::calendar(second.clone()));
        assert_eq!(bar_keys(&evs[1..]), vec![("600519".to_string(), T0935 + P, 1)]);
        // The same content again and a calendar that fails its checks are dropped.
        let broken = CalendarSnapshot {
            sha256: "sha256:00".into(),
            ..calendar(3, &[day(2027, 2, 8)])
        };
        quote
            .push(
                vec![
                    MarketEvent::calendar(second.clone()),
                    MarketEvent::calendar(broken),
                    cna("600519", vec![bar(T0935 + 2 * P, 1, true)]),
                ],
                false,
            )
            .await;
        let evs = events_of(next(&mut rx).await);
        assert_eq!(evs.len(), 1, "{evs:?}");
        assert_eq!(bar_keys(&evs), vec![("600519".to_string(), T0935 + 2 * P, 1)]);
        // A sync answer carrying the calendar already delivered delivers nothing new either.
        quote.set(|s| s.calendar = Some(second.clone()));
        client.resync();
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        quote
            .push(vec![cna("600519", vec![bar(T0935 + 3 * P, 1, true)])], false)
            .await;
        let evs = events_of(next(&mut rx).await);
        assert_eq!(bar_keys(&evs), vec![("600519".to_string(), T0935 + 3 * P, 1)]);
        assert_eq!(evs.len(), 1, "{evs:?}");
        // Every request declared the feature.
        let controls = quote.controls();
        assert_eq!(
            controls.iter().map(|c| c.op).collect::<Vec<_>>(),
            vec![ControlOp::Sync, ControlOp::Add, ControlOp::Sync]
        );
        assert!(
            controls
                .iter()
                .all(|c| c.features == vec![FEATURE_CALENDAR.to_string()]),
            "{controls:?}"
        );
        assert!(
            quote
                .payloads()
                .iter()
                .all(|p| p.ends_with(r#","features":["calendar"]}"#)),
            "{:?}",
            quote.payloads()
        );
        stop(tasks);
    }

    #[tokio::test]
    async fn a_calendar_held_behind_a_gap_does_not_follow_the_answers_calendar() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let first = calendar(1, &[day(2026, 10, 7)]);
        quote.set(|s| s.calendar = Some(first.clone()));
        let (client, mut rx, tasks) = SubscriptionClient::start_with_features(
            settings(port, 2_000),
            vec![FEATURE_CALENDAR.into()],
            channel_config(),
        );
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        client.set_desired(desired(&[("600519", None)]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        assert_eq!(events_of(next(&mut rx).await), vec![MarketEvent::calendar(first)]);
        // Batch 1 is lost; batch 2 (an older calendar and a bar) is held; the sync answer carries
        // the newest calendar, so the held calendar is not delivered after it.
        let older = calendar(2, &[day(2026, 10, 7), day(2026, 10, 8)]);
        let newest = calendar(3, &[day(2026, 10, 7), day(2027, 1, 1)]);
        quote.set(|s| s.calendar = Some(newest.clone()));
        quote
            .push(vec![cna("600519", vec![bar(T0935 - P, 1, true)])], true)
            .await;
        quote
            .push(
                vec![MarketEvent::calendar(older), cna("600519", vec![bar(T0935, 1, true)])],
                false,
            )
            .await;
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        let evs = events_of(next(&mut rx).await);
        assert_eq!(evs[0], MarketEvent::calendar(newest), "{evs:?}");
        assert_eq!(
            bar_keys(&evs[1..]),
            vec![("600519".to_string(), T0935, 1)],
            "the rest of the held batch is delivered"
        );
        stop(tasks);
    }

    #[tokio::test]
    async fn an_undeclared_client_sends_no_features_and_drops_calendars() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        quote.set(|s| s.calendar = Some(calendar(1, &[day(2026, 10, 7)])));
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 2_000), channel_config());
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        client.set_desired(desired(&[("600519", None)]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        quote
            .push(
                vec![
                    MarketEvent::calendar(calendar(2, &[day(2027, 1, 1)])),
                    cna("600519", vec![bar(T0935, 1, true)]),
                ],
                false,
            )
            .await;
        let evs = events_of(next(&mut rx).await);
        assert_eq!(
            evs.len(),
            1,
            "neither the answer's nor the pushed calendar is delivered: {evs:?}"
        );
        assert_eq!(bar_keys(&evs), vec![("600519".to_string(), T0935, 1)]);
        assert!(quote.controls().iter().all(|c| c.features.is_empty()));
        assert!(
            quote.payloads().iter().all(|p| !p.contains("features")),
            "{:?}",
            quote.payloads()
        );
        stop(tasks);
    }

    fn instruments_head(rev: u32) -> crate::instrument::InstrumentsHead {
        crate::instrument::InstrumentsHead {
            market: CNA_MARKET,
            trading_day: 20261102,
            rev,
            phase: crate::instrument::InstrumentPhase::Preopen,
            rows: 5300,
            published_us: T0935,
            limit_computed: 5300,
            mismatch: 0,
        }
    }

    #[tokio::test]
    async fn instrument_versions_reach_only_a_declaring_client() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let (client, mut rx, tasks) = SubscriptionClient::start_with_features(
            settings(port, 2_000),
            vec![FEATURE_INSTRUMENTS.into()],
            channel_config(),
        );
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        client.set_desired(DesiredSet::new());
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        assert!(quote.controls().iter().all(|c| c.features == [FEATURE_INSTRUMENTS]));
        quote
            .push(vec![MarketEvent::instruments(instruments_head(1))], false)
            .await;
        quote
            .push(vec![MarketEvent::instruments(instruments_head(2))], false)
            .await;
        assert_eq!(
            events_of(next(&mut rx).await),
            vec![MarketEvent::instruments(instruments_head(1))]
        );
        assert_eq!(
            events_of(next(&mut rx).await),
            vec![MarketEvent::instruments(instruments_head(2))],
            "every version, in stream order"
        );
        stop(tasks);

        // Without the feature the versions are dropped.
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 2_000), channel_config());
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        client.set_desired(desired(&[("600519", None)]));
        assert_eq!(ack_of(next_non_link(&mut rx).await).op, ControlOp::Sync);
        quote
            .push(
                vec![
                    MarketEvent::instruments(instruments_head(1)),
                    cna("600519", vec![bar(T0935, 1, true)]),
                ],
                false,
            )
            .await;
        let evs = events_of(next(&mut rx).await);
        assert_eq!(bar_keys(&evs), vec![("600519".to_string(), T0935, 1)]);
        assert_eq!(evs.len(), 1, "{evs:?}");
        stop(tasks);
    }

    #[tokio::test]
    async fn refusals_and_silence_are_reported() {
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        quote.set(|s| s.allowed = Some("position".into()));
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 500), channel_config());
        client.set_desired(desired(&[("600519", None)]));
        match next_non_link(&mut rx).await {
            SubscriptionEvent::Refused(f) => assert_eq!(
                QuoteRefusal::from_code(f.code),
                Some(QuoteRefusal::SubscriberNotAllowed)
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(matches!(client.list().await, Err(ClientError::Refused(_))));
        assert!(!client.status().synced);
        stop(tasks);

        // A service that never answers: the request times out and the link is reported down.
        let port = free_port();
        let quote = FakeQuote::start(port).await;
        quote.set(|s| s.mute = true);
        let (client, mut rx, tasks) = SubscriptionClient::start(settings(port, 300), channel_config());
        client.set_desired(desired(&[("600519", None)]));
        assert!(matches!(next(&mut rx).await, SubscriptionEvent::Link { up: false, .. }));
        let deadline = Instant::now() + WAIT;
        loop {
            let st = client.status();
            if st.last_error.as_deref().is_some_and(|e| e.contains("timeout")) {
                assert!(!st.link_up && !st.synced, "{st:?}");
                break;
            }
            assert!(Instant::now() < deadline, "no timeout reported: {st:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(quote.controls().iter().all(|c| c.op == ControlOp::Sync));
        stop(tasks);
    }
}
