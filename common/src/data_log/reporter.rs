//! [`DataLogReporter`]: hands business log events and audit records to kunlun-data (K11) without
//! ever blocking the caller.
//!
//! ```text
//! record() / record_audit() ── try_send ──► bounded queue ([data_log] queue_capacity)
//!                                             │ full: the item is dropped and counted
//!                                             ▼
//! background task: buffer ─► seq ─► LogBatch payloads (each ≤ max_send_bytes)
//!                                             │ RedundantChannel "data_log" (outbox, reconnect)
//!                                             ▼
//!                                  kunlun-data ── cumulative ack once the rows are stored
//! ```
//!
//! # Caller side
//!
//! [`DataLogReporter::record`] and [`DataLogReporter::record_audit`] only count the item and
//! `try_send` it into a bounded queue. They never await, lock, or perform I/O, so a slow or
//! stopped kunlun-data cannot delay the caller: when the queue is full the item is dropped and
//! counted, and a sample of the drops is logged.
//!
//! # Background task
//!
//! | Step | Behavior |
//! |---|---|
//! | Batching | A batch is sealed once the buffer has held `buffer_size` items for `delay_timer_ms`, at every `flush_interval_ms`, and on [`DataLogReporter::flush`] |
//! | Numbering | One `boot_id` per reporter and one `seq` counter from 1 shared by events and audit records, assigned when a batch is sealed, so every `(boot_id, seq)` names exactly one item |
//! | Splitting | `max_send_bytes / estimated_event_size_bytes` items per payload, then halved until every payload fits `max_send_bytes`; an item that does not fit on its own is dropped and counted |
//! | Delivery | A payload the channel does not take (no connection, outbox full) stays first in line with its numbers and is offered again when a connection comes up or after a short backoff; kunlun-data stores each `(boot_id, seq)` once, so offering it again is always safe |
//! | Backpressure | While a payload waits, the buffer stops at twice `buffer_size`, the queue fills, and further records are dropped on the caller side |
//! | Logs | Delivery failures go through [`PeerDownThrottle`]; a periodic check reports a deep queue, lost items, and delivery that stays stalled |
//!
//! # Flush and shutdown
//!
//! [`DataLogReporter::flush`] sends everything recorded before the call and waits, at most
//! `flush_timeout_ms`, until kunlun-data has acknowledged it, that is, stored the rows.
//! [`DataLogReporter::shutdown`] flushes the same way, stops the task, and counts whatever is
//! left as abandoned.
//!
//! # Disabled
//!
//! With `[data_log] enabled = false`, [`DataLogReporter::start`] returns a handle that records
//! nothing and opens no connection; every method returns immediately.

use std::collections::VecDeque;
use std::fmt;
use std::future::pending;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, Sleep};
use tracing::{debug, error, info, warn};

use crate::backoff::ExponentialBackoff;
use crate::peer_down_throttle::{LogDecision, PeerDownThrottle};
use crate::redundant_channel::{run_reconnect_loop, RedundantChannel, Transport};
use crate::redundant_channel_config::ResolvedRedundantChannelConfig;
use crate::transport_tcp::TcpTransport;
use crate::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};

use super::config::DataLogConfig;
use super::protocol::{new_boot_id, AuditRecord, LogBatch, LogEvent};

/// Longest wait of one send for room in the channel; past it the payload counts as not taken.
/// Keeps the task responsive to flush requests while kunlun-data is slow to acknowledge.
const SEND_WAIT: Duration = Duration::from_secs(1);
/// First wait before a payload that was not taken is offered again.
const RETRY_INITIAL: Duration = Duration::from_millis(100);
/// Longest wait between offers; a connection coming up triggers an offer at once.
const RETRY_MAX: Duration = Duration::from_secs(1);
/// Poll interval of a flush that waits for a connection or for acknowledgments.
const FLUSH_POLL: Duration = Duration::from_millis(20);
/// Extra time the caller of a flush waits for the task's answer beyond the flush bound.
const REPLY_MARGIN: Duration = Duration::from_millis(500);
/// Drops (or invalid items) between two sampled log lines.
const LOG_EVERY: u64 = 1_000;

/// Whether the `n`-th occurrence (from 1) is logged: the first one and every [`LOG_EVERY`]th.
fn sampled(n: u64) -> bool {
    n == 1 || n.is_multiple_of(LOG_EVERY)
}

// ============================================================
// Counters
// ============================================================

/// Reporter counters, updated with `Relaxed` atomics. The values are for logs, metrics, and
/// tests; two counters read at the same moment may be momentarily out of step.
#[derive(Debug, Default)]
pub struct DataLogStats {
    /// Items passed to the `record` methods.
    pub submitted: AtomicU64,
    /// Items dropped because the queue was full.
    pub dropped_full: AtomicU64,
    /// Items dropped because the reporter had stopped.
    pub dropped_closed: AtomicU64,
    /// Items dropped because they do not fit in `max_send_bytes` on their own.
    pub oversized: AtomicU64,
    /// Items still unsent when the reporter stopped.
    pub abandoned: AtomicU64,
    /// Items that break the item rules; they are still sent, and kunlun-data dead-letters them.
    pub invalid: AtomicU64,
    /// Items handed to the channel.
    pub sent: AtomicU64,
    /// Payloads handed to the channel.
    pub payloads_sent: AtomicU64,
    /// Offers the channel did not take; the payload is offered again.
    pub send_failures: AtomicU64,
}

impl DataLogStats {
    /// All counters at zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read every counter.
    pub fn snapshot(&self) -> StatsSnapshot {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        StatsSnapshot {
            submitted: g(&self.submitted),
            dropped_full: g(&self.dropped_full),
            dropped_closed: g(&self.dropped_closed),
            oversized: g(&self.oversized),
            abandoned: g(&self.abandoned),
            invalid: g(&self.invalid),
            sent: g(&self.sent),
            payloads_sent: g(&self.payloads_sent),
            send_failures: g(&self.send_failures),
        }
    }
}

/// Copy of [`DataLogStats`]; derived values use saturating arithmetic because the counters are
/// read one by one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// See [`DataLogStats::submitted`].
    pub submitted: u64,
    /// See [`DataLogStats::dropped_full`].
    pub dropped_full: u64,
    /// See [`DataLogStats::dropped_closed`].
    pub dropped_closed: u64,
    /// See [`DataLogStats::oversized`].
    pub oversized: u64,
    /// See [`DataLogStats::abandoned`].
    pub abandoned: u64,
    /// See [`DataLogStats::invalid`].
    pub invalid: u64,
    /// See [`DataLogStats::sent`].
    pub sent: u64,
    /// See [`DataLogStats::payloads_sent`].
    pub payloads_sent: u64,
    /// See [`DataLogStats::send_failures`].
    pub send_failures: u64,
}

impl StatsSnapshot {
    /// Items that will never reach kunlun-data: dropped at the queue, too large, or abandoned.
    pub fn lost(&self) -> u64 {
        self.dropped_full
            .saturating_add(self.dropped_closed)
            .saturating_add(self.oversized)
            .saturating_add(self.abandoned)
    }

    /// Items neither handed to the channel nor lost: in the queue, in the buffer, or in a
    /// payload waiting to be taken.
    pub fn pending(&self) -> u64 {
        self.submitted.saturating_sub(self.sent).saturating_sub(self.lost())
    }

    /// Whether every submitted item is accounted for (handed to the channel or lost).
    pub fn is_settled(&self) -> bool {
        self.pending() == 0
    }

    /// Share of submitted items handed to the channel, in percent; 0 when nothing was submitted.
    pub fn sent_percent(&self) -> f64 {
        if self.submitted == 0 {
            0.0
        } else {
            ((self.sent as f64) / (self.submitted as f64)) * 100.0
        }
    }
}

// ============================================================
// Channel seam
// ============================================================

/// Where the task hands its payloads: the `data_log` channel, or a test double.
#[async_trait]
pub(crate) trait Link: Send + Sync + 'static {
    /// Hand one payload over, waiting at most `wait` for room; `Err` means the payload was not
    /// taken and never reaches the wire, so it must be offered again.
    async fn send(&self, payload: Bytes, wait: Duration) -> anyhow::Result<()>;

    /// Payloads taken and not yet acknowledged.
    async fn unacked(&self) -> usize;

    /// Changes whenever a connection comes up.
    fn link_up(&self) -> watch::Receiver<u64>;

    /// Changes whenever the acknowledged position advances.
    fn acked(&self) -> watch::Receiver<u64>;
}

#[async_trait]
impl<T: Transport> Link for RedundantChannel<T> {
    async fn send(&self, payload: Bytes, wait: Duration) -> anyhow::Result<()> {
        // The bounded variant allocates a sequence only after room is confirmed, so giving up
        // leaves no gap on the wire.
        self.send_bounded(payload, wait).await.map(|_| ())
    }

    async fn unacked(&self) -> usize {
        self.outbox_depth().await
    }

    fn link_up(&self) -> watch::Receiver<u64> {
        self.subscribe_link_up()
    }

    fn acked(&self) -> watch::Receiver<u64> {
        self.subscribe_acked()
    }
}

// ============================================================
// Handle
// ============================================================

/// One queued item.
#[derive(Debug)]
enum Item {
    Event(LogEvent),
    Audit(AuditRecord),
}

impl Item {
    fn validate(&self) -> Result<(), String> {
        match self {
            Item::Event(e) => e.validate(),
            Item::Audit(a) => a.validate(),
        }
    }

    /// Short label for logs: the event source or the audit kind.
    fn label(&self) -> &str {
        match self {
            Item::Event(e) => &e.source,
            Item::Audit(a) => &a.kind,
        }
    }
}

/// Answer channel of a flush request.
enum Reply {
    Async(oneshot::Sender<bool>),
    Blocking(std::sync::mpsc::Sender<bool>),
}

impl Reply {
    fn send(self, done: bool) {
        match self {
            Reply::Async(tx) => {
                let _ = tx.send(done);
            }
            Reply::Blocking(tx) => {
                let _ = tx.send(done);
            }
        }
    }
}

/// Requests to the background task.
enum Control {
    /// Send everything recorded so far and wait for acknowledgments until `deadline`.
    Flush { deadline: Instant, reply: Reply },
    /// Flush, then stop the task.
    Stop { deadline: Instant, reply: Reply },
}

/// State shared by every handle of one running reporter.
struct Shared {
    tx: mpsc::Sender<Item>,
    control: mpsc::UnboundedSender<Control>,
    stats: Arc<DataLogStats>,
    boot_id: u64,
    service: String,
    flush_timeout: Duration,
    /// Background task, health checks, and connection loops; aborted when the reporter stops or
    /// the last handle is dropped.
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Shared {
    /// Caller-side path: count, `try_send`, and on failure drop and count. Never waits.
    fn submit(&self, item: Item) {
        self.stats.submitted.fetch_add(1, Ordering::Relaxed);
        match self.tx.try_send(item) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(item)) => {
                let n = self.stats.dropped_full.fetch_add(1, Ordering::Relaxed) + 1;
                if sampled(n) {
                    warn!(
                        "common.data_log: reporter.queue.full.dropped service={} label={:?} dropped={n} hint=\"kunlun-data is down or slower than the record rate\"",
                        self.service,
                        item.label()
                    );
                }
            }
            Err(mpsc::error::TrySendError::Closed(item)) => {
                let n = self.stats.dropped_closed.fetch_add(1, Ordering::Relaxed) + 1;
                if sampled(n) {
                    warn!(
                        "common.data_log: reporter.stopped.dropped service={} label={:?} dropped={n}",
                        self.service,
                        item.label()
                    );
                }
            }
        }
    }

    fn request(&self, stop: bool, reply: Reply) -> bool {
        let deadline = Instant::now() + self.flush_timeout;
        let msg = if stop {
            Control::Stop { deadline, reply }
        } else {
            Control::Flush { deadline, reply }
        };
        self.control.send(msg).is_ok()
    }

    async fn request_async(&self, stop: bool) -> bool {
        let (tx, rx) = oneshot::channel();
        if !self.request(stop, Reply::Async(tx)) {
            return false;
        }
        matches!(
            tokio::time::timeout(self.flush_timeout + REPLY_MARGIN, rx).await,
            Ok(Ok(true))
        )
    }

    fn abort_tasks(&self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            for t in tasks.drain(..) {
                t.abort();
            }
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.abort_tasks();
    }
}

/// Reporter handle; cheap to clone, and every clone feeds the same queue.
///
/// Created by [`DataLogReporter::start`] (inside a Tokio runtime) or
/// [`DataLogReporter::disabled`].
#[derive(Clone)]
pub struct DataLogReporter {
    inner: Option<Arc<Shared>>,
}

impl fmt::Debug for DataLogReporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.inner {
            Some(s) => f
                .debug_struct("DataLogReporter")
                .field("service", &s.service)
                .field("boot_id", &s.boot_id)
                .finish(),
            None => f.write_str("DataLogReporter(disabled)"),
        }
    }
}

impl Default for DataLogReporter {
    fn default() -> Self {
        Self::disabled()
    }
}

impl DataLogReporter {
    /// Reporter that records nothing and opens no connection.
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    /// Start the reporter of `service` (the `service` of every batch, e.g. `account`).
    ///
    /// With `enabled = false` this returns [`Self::disabled`]. Otherwise it opens the `data_log`
    /// channel to `cfg.addr` with `role` as the 8-byte channel role and `channel` as its
    /// settings (see [`super::config::channel_config`]), draws the `boot_id`, and spawns the
    /// background task. kunlun-data does not need to be reachable: items wait in the queue
    /// until it is. Must run inside a Tokio runtime.
    pub fn start(
        cfg: &DataLogConfig,
        service: &str,
        role: &str,
        channel: &ResolvedRedundantChannelConfig,
    ) -> anyhow::Result<Self> {
        cfg.validate().map_err(anyhow::Error::msg)?;
        if !cfg.enabled {
            return Ok(Self::disabled());
        }
        LogBatch::new(1, service)
            .validate()
            .map_err(|e| anyhow::anyhow!("[data_log] service name {service:?} is not usable: {e}"))?;
        let runtime = channel.to_runtime(role, SHARD_ID_NONE);
        anyhow::ensure!(
            runtime.slot_count >= 1,
            "[redundant_channel.overrides.data_log] slot_count must be at least 1"
        );
        anyhow::ensure!(
            cfg.max_send_bytes <= runtime.outbox_high_water_bytes,
            "[data_log] max_send_bytes ({}) must not exceed the data_log outbox_high_water_bytes ({})",
            cfg.max_send_bytes,
            runtime.outbox_high_water_bytes
        );
        let slots = runtime.slot_count;
        let link = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(cfg.addr.clone())),
            runtime,
            None,
            None,
        );
        let loops = (0..slots)
            .map(|i| tokio::spawn(run_reconnect_loop(link.clone(), i)))
            .collect();
        let reporter = Self::spawn(cfg, service, &cfg.addr, link, loops);
        info!(
            "common.data_log: reporter.started service={service} addr={} boot_id={:#018x} queue.cap={} buffer={} payload.items={} max.send.b={}",
            cfg.addr,
            reporter.boot_id().unwrap_or_default(),
            cfg.queue_capacity,
            cfg.buffer_size,
            cfg.items_per_payload(),
            cfg.max_send_bytes
        );
        Ok(reporter)
    }

    /// Start the task on any [`Link`]; `tasks` are owned by the reporter and aborted with it.
    pub(crate) fn spawn<L: Link>(
        cfg: &DataLogConfig,
        service: &str,
        peer: &str,
        link: Arc<L>,
        mut tasks: Vec<JoinHandle<()>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(cfg.queue_capacity.max(1));
        let (control, control_rx) = mpsc::unbounded_channel();
        let stats = Arc::new(DataLogStats::new());
        let boot_id = new_boot_id();
        let task = Task::new(cfg, service, peer, boot_id, rx, control_rx, link, stats.clone());
        tasks.push(tokio::spawn(task.run()));
        if cfg.stats_interval_ms > 0 {
            let watch = StatsWatch {
                stats: stats.clone(),
                service: service.to_string(),
                capacity: cfg.queue_capacity as u64,
                every: Duration::from_millis(cfg.stats_interval_ms),
                warn_after: Duration::from_millis(cfg.warning_delay_ms),
                warn_repeat: Duration::from_millis(cfg.warning_repeat_ms),
            };
            tasks.push(tokio::spawn(watch.run()));
        }
        Self {
            inner: Some(Arc::new(Shared {
                tx,
                control,
                stats,
                boot_id,
                service: service.to_string(),
                flush_timeout: cfg.flush_timeout(),
                tasks: Mutex::new(tasks),
            })),
        }
    }

    /// Whether the reporter runs (`[data_log] enabled = true`).
    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// Identity of this reporter's items in kunlun-data; `None` when disabled.
    pub fn boot_id(&self) -> Option<u64> {
        self.inner.as_ref().map(|s| s.boot_id)
    }

    /// Service name of every batch; `None` when disabled.
    pub fn service(&self) -> Option<&str> {
        self.inner.as_ref().map(|s| s.service.as_str())
    }

    /// Counters; all zero when disabled.
    pub fn stats(&self) -> StatsSnapshot {
        self.inner.as_ref().map(|s| s.stats.snapshot()).unwrap_or_default()
    }

    /// Record a log event. Never blocks: when the queue is full the event is dropped and counted.
    pub fn record(&self, event: LogEvent) {
        if let Some(s) = &self.inner {
            s.submit(Item::Event(event));
        }
    }

    /// Record an audit record. Never blocks: when the queue is full the record is dropped and
    /// counted.
    pub fn record_audit(&self, record: AuditRecord) {
        if let Some(s) = &self.inner {
            s.submit(Item::Audit(record));
        }
    }

    /// Record several log events; each is queued or dropped on its own.
    pub fn record_events(&self, events: impl IntoIterator<Item = LogEvent>) {
        if let Some(s) = &self.inner {
            for e in events {
                s.submit(Item::Event(e));
            }
        }
    }

    /// Send everything recorded before the call and wait, at most `flush_timeout_ms`, until
    /// kunlun-data has acknowledged it. Returns whether everything was acknowledged; always true
    /// when disabled.
    pub async fn flush(&self) -> bool {
        match &self.inner {
            Some(s) => s.request_async(false).await,
            None => true,
        }
    }

    /// [`Self::flush`] for synchronous callers such as [`crate::audit::AuditSink::flush`].
    ///
    /// Outside a runtime and on a multi-thread runtime it waits for the answer (on a runtime
    /// through `block_in_place`). On a current-thread runtime waiting would stall the very task
    /// that does the work, so the flush is only requested and this returns false.
    pub fn flush_blocking(&self) -> bool {
        let Some(s) = &self.inner else {
            return true;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        if !s.request(false, Reply::Blocking(tx)) {
            return false;
        }
        let wait = s.flush_timeout + REPLY_MARGIN;
        match tokio::runtime::Handle::try_current() {
            Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread => {
                debug!(
                    "common.data_log: reporter.flush.requested service={} note=\"current-thread runtime; not waiting\"",
                    s.service
                );
                false
            }
            Ok(_) => tokio::task::block_in_place(|| rx.recv_timeout(wait)).unwrap_or(false),
            Err(_) => rx.recv_timeout(wait).unwrap_or(false),
        }
    }

    /// Flush (bounded by `flush_timeout_ms`), stop the background task and the connection
    /// loops, and count what is left as abandoned. Later records are dropped and counted.
    /// Returns whether everything was acknowledged; always true when disabled.
    pub async fn shutdown(&self) -> bool {
        let Some(s) = &self.inner else {
            return true;
        };
        let done = s.request_async(true).await;
        s.abort_tasks();
        let snap = s.stats.snapshot();
        info!(
            "common.data_log: reporter.stopped service={} flushed={done} submitted={} sent={} lost={} dropped.full={} oversized={} abandoned={} send.failures={}",
            s.service,
            snap.submitted,
            snap.sent,
            snap.lost(),
            snap.dropped_full,
            snap.oversized,
            snap.abandoned,
            snap.send_failures
        );
        done
    }
}

// ============================================================
// Background task
// ============================================================

/// One encoded payload waiting to be taken by the channel.
struct Payload {
    bytes: Bytes,
    items: u64,
    first_seq: u64,
    last_seq: u64,
}

struct Task<L: Link> {
    rx: mpsc::Receiver<Item>,
    control: mpsc::UnboundedReceiver<Control>,
    link: Arc<L>,
    stats: Arc<DataLogStats>,
    boot_id: u64,
    service: String,
    peer: String,
    buffer_size: usize,
    /// Buffer length at which the task stops taking items from the queue.
    buffer_cap: usize,
    delay: Duration,
    flush_interval: Duration,
    max_send_bytes: usize,
    items_per_payload: usize,
    /// Next `seq`; starts at 1.
    next_seq: u64,
    buffer: Vec<Item>,
    /// Sealed payloads in `seq` order; the first one is offered next.
    pending: VecDeque<Payload>,
    throttle: PeerDownThrottle,
    retry: ExponentialBackoff,
}

impl<L: Link> Task<L> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        cfg: &DataLogConfig,
        service: &str,
        peer: &str,
        boot_id: u64,
        rx: mpsc::Receiver<Item>,
        control: mpsc::UnboundedReceiver<Control>,
        link: Arc<L>,
        stats: Arc<DataLogStats>,
    ) -> Self {
        let buffer_size = cfg.buffer_size.max(1);
        Self {
            rx,
            control,
            link,
            stats,
            boot_id,
            service: service.to_string(),
            peer: peer.to_string(),
            buffer_size,
            buffer_cap: buffer_size.saturating_mul(2),
            delay: cfg.delay_timer(),
            flush_interval: cfg.flush_interval(),
            max_send_bytes: cfg.max_send_bytes,
            items_per_payload: cfg.items_per_payload(),
            next_seq: 1,
            buffer: Vec::with_capacity(buffer_size),
            pending: VecDeque::new(),
            throttle: PeerDownThrottle::new(),
            retry: ExponentialBackoff::new(RETRY_INITIAL, RETRY_MAX),
        }
    }

    /// Main loop: control requests, the delay timer, the retry signal, the flush timer, and the
    /// queue, in that priority.
    async fn run(mut self) {
        // The first tick comes one interval after start, so that items arriving right after
        // start are batched like any others.
        let mut tick = tokio::time::interval_at(Instant::now() + self.flush_interval, self.flush_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut link_up = self.link.link_up();
        let mut delay: Option<Pin<Box<Sleep>>> = None;
        // Set while the first pending payload waits to be offered again.
        let mut retry_at: Option<Instant> = None;
        loop {
            let receive = self.buffer.len() < self.buffer_cap;
            tokio::select! {
                biased;
                ctl = self.control.recv() => match ctl {
                    Some(Control::Flush { deadline, reply }) => {
                        let done = self.flush(deadline, &mut link_up).await;
                        reply.send(done);
                        delay = None;
                        retry_at = self.retry_after_failure();
                    }
                    Some(Control::Stop { deadline, reply }) => {
                        let done = self.flush(deadline, &mut link_up).await;
                        self.abandon();
                        reply.send(done);
                        return;
                    }
                    None => {
                        self.abandon();
                        return;
                    }
                },
                () = wait_delay(&mut delay) => {
                    delay = None;
                    retry_at = self.ship().await;
                }
                () = wait_retry(&mut link_up, retry_at) => {
                    retry_at = self.ship().await;
                }
                _ = tick.tick() => {
                    if retry_at.is_none() {
                        retry_at = self.ship().await;
                    }
                }
                item = self.rx.recv(), if receive => match item {
                    Some(item) => {
                        self.push(item);
                        if self.buffer.len() >= self.buffer_size && delay.is_none() && retry_at.is_none() {
                            delay = Some(Box::pin(tokio::time::sleep(self.delay)));
                        }
                    }
                    None => {
                        self.abandon();
                        return;
                    }
                },
            }
        }
    }

    /// Buffer one item; items breaking the item rules are counted (kunlun-data dead-letters them).
    fn push(&mut self, item: Item) {
        if let Err(reason) = item.validate() {
            let n = self.stats.invalid.fetch_add(1, Ordering::Relaxed) + 1;
            if sampled(n) {
                warn!(
                    "common.data_log: reporter.item.invalid service={} label={:?} reason=\"{reason}\" invalid={n} note=\"sent anyway; kunlun-data dead-letters it\"",
                    self.service,
                    item.label()
                );
            }
        }
        self.buffer.push(item);
    }

    /// Offer pending payloads, then seal and offer the buffer. Returns when to offer again if a
    /// payload was not taken.
    async fn ship(&mut self) -> Option<Instant> {
        loop {
            if !self.send_pending(None).await {
                return self.retry_after_failure();
            }
            self.retry.reset_to(RETRY_INITIAL);
            if self.buffer.is_empty() {
                return None;
            }
            self.seal();
        }
    }

    /// Next offer time while a payload waits; advances the backoff.
    fn retry_after_failure(&mut self) -> Option<Instant> {
        if self.pending.is_empty() {
            return None;
        }
        let wait = self.retry.current();
        self.retry.advance();
        Some(Instant::now() + wait)
    }

    /// Number the buffered items and encode them into payloads that fit `max_send_bytes`.
    fn seal(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        let mut items = std::mem::take(&mut self.buffer);
        let total = items.len();
        let mut batch = LogBatch::new(self.boot_id, self.service.clone());
        let mut payloads = 0usize;
        for item in items.drain(..) {
            let seq = self.next_seq;
            self.next_seq += 1;
            match item {
                Item::Event(e) => batch.push_event(seq, e),
                Item::Audit(a) => batch.push_audit(seq, a),
            }
            if batch.len() >= self.items_per_payload {
                let full = std::mem::replace(&mut batch, LogBatch::new(self.boot_id, self.service.clone()));
                payloads += self.enqueue(full);
            }
        }
        if !batch.is_empty() {
            payloads += self.enqueue(batch);
        }
        // Keep the buffer's allocation for the next round.
        self.buffer = items;
        if payloads > 1 {
            debug!(
                "common.data_log: reporter.batch.split service={} items={total} payloads={payloads}",
                self.service
            );
        }
    }

    /// Encode one batch; halve it until each part fits `max_send_bytes`. Returns the number of
    /// payloads queued.
    fn enqueue(&mut self, batch: LogBatch) -> usize {
        let items = batch.len() as u64;
        let (first_seq, last_seq) = seq_range(&batch);
        match batch.encode() {
            Ok(bytes) if bytes.len() <= self.max_send_bytes => {
                self.pending.push_back(Payload {
                    bytes: Bytes::from(bytes),
                    items,
                    first_seq,
                    last_seq,
                });
                1
            }
            _ if items > 1 => {
                let (a, b) = split_batch(batch);
                self.enqueue(a) + self.enqueue(b)
            }
            result => {
                self.stats.oversized.fetch_add(1, Ordering::Relaxed);
                let detail = match result {
                    Ok(bytes) => format!("{} bytes > max_send_bytes {}", bytes.len(), self.max_send_bytes),
                    Err(e) => format!("not serializable: {e}"),
                };
                warn!(
                    "common.data_log: reporter.item.oversized.dropped service={} seq={first_seq} detail=\"{detail}\"",
                    self.service
                );
                0
            }
        }
    }

    /// Offer pending payloads in order until one is not taken. `until` bounds the whole call
    /// (flush); without it each offer waits at most [`SEND_WAIT`]. Returns whether all were taken.
    async fn send_pending(&mut self, until: Option<Instant>) -> bool {
        while let Some(front) = self.pending.front() {
            let wait = match until {
                Some(d) => d.saturating_duration_since(Instant::now()).min(SEND_WAIT),
                None => SEND_WAIT,
            };
            if wait.is_zero() {
                return false;
            }
            let (bytes, items, first_seq, last_seq) =
                (front.bytes.clone(), front.items, front.first_seq, front.last_seq);
            match self.link.send(bytes, wait).await {
                Ok(()) => {
                    self.pending.pop_front();
                    self.stats.sent.fetch_add(items, Ordering::Relaxed);
                    self.stats.payloads_sent.fetch_add(1, Ordering::Relaxed);
                    debug!(
                        "common.data_log: reporter.payload.sent service={} items={items} seq={first_seq}..={last_seq}",
                        self.service
                    );
                    if let Some(r) = self.throttle.on_success() {
                        info!(
                            "common.data_log: reporter.peer.recovered service={} peer={} downtime.ms={} suppressed={}",
                            self.service, self.peer, r.downtime_ms, r.suppressed
                        );
                    }
                }
                Err(e) => {
                    self.stats.send_failures.fetch_add(1, Ordering::Relaxed);
                    match self.throttle.on_failure() {
                        LogDecision::Warn { suppressed_since_last } => {
                            warn!(
                                "common.data_log: reporter.send.failed service={} peer={} items={items} seq={first_seq}..={last_seq} waiting={} suppressed={suppressed_since_last} err=\"{e}\" note=\"kept and offered again\"",
                                self.service,
                                self.peer,
                                self.pending.len()
                            );
                        }
                        LogDecision::Escalate {
                            down_for_ms,
                            suppressed,
                        } => {
                            error!(
                                "common.data_log: reporter.peer.down.persistent service={} peer={} down.for.ms={down_for_ms} suppressed={suppressed} waiting={} err=\"{e}\"",
                                self.service,
                                self.peer,
                                self.pending.len()
                            );
                        }
                        LogDecision::Suppress => {}
                    }
                    return false;
                }
            }
        }
        true
    }

    /// Send everything queued before the request, then wait for acknowledgments, all before
    /// `deadline`. Returns whether nothing is left unsent or unacknowledged.
    async fn flush(&mut self, deadline: Instant, link_up: &mut watch::Receiver<u64>) -> bool {
        for _ in 0..self.rx.len() {
            match self.rx.try_recv() {
                Ok(item) => self.push(item),
                Err(_) => {
                    break;
                }
            }
        }
        loop {
            if self.send_pending(Some(deadline)).await {
                if self.buffer.is_empty() {
                    break;
                }
                self.seal();
                continue;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            tokio::select! {
                _ = link_up.changed() => {}
                _ = tokio::time::sleep(FLUSH_POLL.min(deadline - now)) => {}
            }
        }
        let unsent = self.unsent_items();
        let unacked = if unsent == 0 {
            self.wait_acked(deadline).await
        } else {
            self.link.unacked().await
        };
        if unsent > 0 || unacked > 0 {
            warn!(
                "common.data_log: reporter.flush.incomplete service={} peer={} unsent.items={unsent} unacked.payloads={unacked}",
                self.service,
                self.peer
            );
            return false;
        }
        if self.pending.is_empty() {
            self.retry.reset_to(RETRY_INITIAL);
        }
        true
    }

    /// Wait until every payload taken by the channel is acknowledged or `deadline` passes;
    /// returns how many remain unacknowledged.
    async fn wait_acked(&self, deadline: Instant) -> usize {
        let mut acked = self.link.acked();
        loop {
            let n = self.link.unacked().await;
            let now = Instant::now();
            if n == 0 || now >= deadline {
                return n;
            }
            tokio::select! {
                _ = acked.changed() => {}
                _ = tokio::time::sleep(FLUSH_POLL.min(deadline - now)) => {}
            }
        }
    }

    /// Items in the buffer and in pending payloads.
    fn unsent_items(&self) -> u64 {
        (self.buffer.len() as u64) + self.pending.iter().map(|p| p.items).sum::<u64>()
    }

    /// Stop taking items and count everything not handed to the channel as abandoned.
    fn abandon(&mut self) {
        self.rx.close();
        let mut n = self.unsent_items();
        while self.rx.try_recv().is_ok() {
            n += 1;
        }
        self.buffer.clear();
        self.pending.clear();
        if n > 0 {
            self.stats.abandoned.fetch_add(n, Ordering::Relaxed);
            warn!(
                "common.data_log: reporter.items.abandoned service={} items={n} next.seq={}",
                self.service, self.next_seq
            );
        }
    }
}

/// Resolves when the delay timer fires; never when it is not armed.
async fn wait_delay(delay: &mut Option<Pin<Box<Sleep>>>) {
    match delay {
        Some(timer) => timer.as_mut().await,
        None => pending().await,
    }
}

/// Resolves when a connection comes up or at `at`; never when nothing waits.
async fn wait_retry(link_up: &mut watch::Receiver<u64>, at: Option<Instant>) {
    let Some(at) = at else {
        return pending().await;
    };
    tokio::select! {
        changed = link_up.changed() => {
            if changed.is_err() {
                tokio::time::sleep_until(at).await;
            }
        }
        _ = tokio::time::sleep_until(at) => {}
    }
}

/// Smallest and largest `seq` of a batch.
fn seq_range(batch: &LogBatch) -> (u64, u64) {
    let seqs = batch
        .events
        .iter()
        .map(|e| e.seq)
        .chain(batch.audits.iter().map(|a| a.seq));
    seqs.fold((u64::MAX, 0), |(lo, hi), s| (lo.min(s), hi.max(s)))
}

/// Split a batch of at least two items into two non-empty halves.
fn split_batch(mut batch: LogBatch) -> (LogBatch, LogBatch) {
    let keep = batch.len() / 2;
    let keep_events = batch.events.len().min(keep);
    let keep_audits = keep - keep_events;
    let mut rest = LogBatch::new(batch.boot_id, batch.service.clone());
    rest.events = batch.events.split_off(keep_events);
    rest.audits = batch.audits.split_off(keep_audits);
    (batch, rest)
}

// ============================================================
// Health checks
// ============================================================

/// Delayed warning for stalled delivery: an abnormal state is reported only after it lasts
/// `warn_after`, then at most every `warn_repeat`, so short bursts do not produce warnings.
struct DelayedWarningState {
    /// When the abnormal state was first seen (reset while items are still being submitted).
    first_detected_at: Option<Instant>,
    /// Submitted count at the last check, to tell an active caller from a stalled delivery.
    last_submitted: u64,
    /// Whether a warning has been logged for the current episode.
    warned: bool,
}

impl DelayedWarningState {
    fn new() -> Self {
        Self {
            first_detected_at: None,
            last_submitted: 0,
            warned: false,
        }
    }

    /// Back to normal.
    fn reset(&mut self, submitted: u64) {
        self.first_detected_at = None;
        self.last_submitted = submitted;
        self.warned = false;
    }

    /// Start timing an abnormal state.
    fn mark_first_detected(&mut self, submitted: u64) {
        self.first_detected_at = Some(Instant::now());
        self.last_submitted = submitted;
    }

    /// Items are still being submitted: restart the timer.
    fn update_reference(&mut self, submitted: u64) {
        self.first_detected_at = Some(Instant::now());
        self.last_submitted = submitted;
    }

    /// A warning was logged; the next one waits for the repeat interval.
    fn mark_warned(&mut self) {
        self.warned = true;
        self.first_detected_at = Some(Instant::now());
    }

    /// Time since the abnormal state was first seen.
    fn elapsed(&self) -> Option<Duration> {
        self.first_detected_at.map(|t| t.elapsed())
    }
}

/// Periodic health checks of one reporter's counters.
struct StatsWatch {
    stats: Arc<DataLogStats>,
    service: String,
    capacity: u64,
    every: Duration,
    warn_after: Duration,
    warn_repeat: Duration,
}

impl StatsWatch {
    async fn run(self) {
        let mut tick = tokio::time::interval(self.every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        let mut state = DelayedWarningState::new();
        let mut last = self.stats.snapshot();
        loop {
            tick.tick().await;
            let snap = self.stats.snapshot();
            check_queue_depth(&self.service, &snap, self.capacity);
            report_losses(&self.service, &last, &snap);
            check_stalled(&self.service, &snap, self.warn_after, self.warn_repeat, &mut state);
            last = snap;
        }
    }
}

/// Warn when the pending items fill half of the queue; error at nine tenths.
fn check_queue_depth(service: &str, snap: &StatsSnapshot, capacity: u64) {
    let pending = snap.pending();
    if pending.saturating_mul(10) >= capacity.saturating_mul(9) {
        error!("common.data_log: reporter.queue.critical service={service} pending={pending} capacity={capacity}");
    } else if pending.saturating_mul(2) >= capacity {
        warn!("common.data_log: reporter.queue.high service={service} pending={pending} capacity={capacity}");
    }
}

/// Report items lost since the previous check.
fn report_losses(service: &str, last: &StatsSnapshot, snap: &StatsSnapshot) {
    let delta = snap.lost().saturating_sub(last.lost());
    if delta > 0 {
        warn!(
            "common.data_log: reporter.items.lost service={service} delta={delta} lost={} dropped.full={} dropped.closed={} oversized={} abandoned={}",
            snap.lost(),
            snap.dropped_full,
            snap.dropped_closed,
            snap.oversized,
            snap.abandoned
        );
    }
}

/// Warn when items stay pending while the caller has stopped submitting, that is, delivery is
/// stalled rather than merely busy.
fn check_stalled(
    service: &str,
    snap: &StatsSnapshot,
    warn_after: Duration,
    warn_repeat: Duration,
    state: &mut DelayedWarningState,
) {
    if snap.is_settled() {
        if state.warned {
            info!(
                "common.data_log: reporter.delivery.recovered service={service} submitted={} sent={}",
                snap.submitted, snap.sent
            );
        }
        state.reset(snap.submitted);
        return;
    }
    if state.first_detected_at.is_none() {
        debug!(
            "common.data_log: reporter.delivery.pending service={service} pending={}",
            snap.pending()
        );
        state.mark_first_detected(snap.submitted);
        return;
    }
    if snap.submitted > state.last_submitted {
        state.update_reference(snap.submitted);
        return;
    }
    let elapsed = state.elapsed().unwrap_or_default();
    let threshold = if state.warned { warn_repeat } else { warn_after };
    if elapsed < threshold {
        return;
    }
    warn!(
        "common.data_log: reporter.delivery.stalled service={service} submitted={} sent={} pending={} lost={} sent.pct={:.2} for.ms={}",
        snap.submitted,
        snap.sent,
        snap.pending(),
        snap.lost(),
        snap.sent_percent(),
        elapsed.as_millis()
    );
    state.mark_warned();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{kind, AuditEvent};
    use crate::data_log::LogLevel;
    use crate::redundant_channel_config::RedundantChannelTomlRoot;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    // =========================================================================
    // Test link: records taken payloads, can refuse them, can hold acknowledgments
    // =========================================================================

    struct FakeLink {
        up: AtomicBool,
        hold_acks: AtomicBool,
        taken: Mutex<Vec<Bytes>>,
        unacked: AtomicUsize,
        offers: AtomicU64,
        link_up: watch::Sender<u64>,
        acked: watch::Sender<u64>,
    }

    impl FakeLink {
        fn new(up: bool) -> Arc<Self> {
            Arc::new(Self {
                up: AtomicBool::new(up),
                hold_acks: AtomicBool::new(false),
                taken: Mutex::new(Vec::new()),
                unacked: AtomicUsize::new(0),
                offers: AtomicU64::new(0),
                link_up: watch::channel(0).0,
                acked: watch::channel(0).0,
            })
        }

        fn set_up(&self, up: bool) {
            self.up.store(up, Ordering::SeqCst);
            if up {
                self.link_up.send_modify(|n| {
                    *n += 1;
                });
            }
        }

        fn hold_acks(&self, hold: bool) {
            self.hold_acks.store(hold, Ordering::SeqCst);
            if !hold {
                self.unacked.store(0, Ordering::SeqCst);
                self.acked.send_modify(|n| {
                    *n += 1;
                });
            }
        }

        fn batches(&self) -> Vec<LogBatch> {
            self.taken
                .lock()
                .unwrap()
                .iter()
                .map(|b| LogBatch::decode(b).unwrap())
                .collect()
        }

        fn sizes(&self) -> Vec<usize> {
            self.taken.lock().unwrap().iter().map(|b| b.len()).collect()
        }

        /// `(seq, is_audit)` of every item, in payload order.
        fn items(&self) -> Vec<(u64, bool)> {
            let mut out = Vec::new();
            for b in self.batches() {
                let mut v: Vec<(u64, bool)> = b
                    .events
                    .iter()
                    .map(|e| (e.seq, false))
                    .chain(b.audits.iter().map(|a| (a.seq, true)))
                    .collect();
                v.sort();
                out.extend(v);
            }
            out
        }
    }

    #[async_trait]
    impl Link for FakeLink {
        async fn send(&self, payload: Bytes, _wait: Duration) -> anyhow::Result<()> {
            self.offers.fetch_add(1, Ordering::SeqCst);
            if !self.up.load(Ordering::SeqCst) {
                anyhow::bail!("[data_log] failover: all standby down");
            }
            self.taken.lock().unwrap().push(payload);
            if self.hold_acks.load(Ordering::SeqCst) {
                self.unacked.fetch_add(1, Ordering::SeqCst);
            } else {
                self.acked.send_modify(|n| {
                    *n += 1;
                });
            }
            Ok(())
        }

        async fn unacked(&self) -> usize {
            self.unacked.load(Ordering::SeqCst)
        }

        fn link_up(&self) -> watch::Receiver<u64> {
            self.link_up.subscribe()
        }

        fn acked(&self) -> watch::Receiver<u64> {
            self.acked.subscribe()
        }
    }

    fn cfg() -> DataLogConfig {
        DataLogConfig {
            enabled: true,
            buffer_size: 1_000,
            delay_timer_ms: 10,
            flush_interval_ms: 60_000,
            flush_timeout_ms: 2_000,
            stats_interval_ms: 0,
            ..DataLogConfig::default()
        }
    }

    fn reporter(cfg: &DataLogConfig, link: &Arc<FakeLink>) -> DataLogReporter {
        DataLogReporter::spawn(cfg, "account", "fake", link.clone(), Vec::new())
    }

    fn ev(i: u64) -> LogEvent {
        LogEvent::new(LogLevel::Info, "account_order", format!("order.accepted id={i}")).with_order(i)
    }

    fn audit(i: u64) -> AuditRecord {
        AuditRecord::from(AuditEvent::now("account", kind::ORDER_ACCEPTED).order(i))
    }

    async fn eventually(what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Reporter on a real `data_log` channel to an address where nothing listens.
    fn unreachable_reporter(mut cfg: DataLogConfig) -> DataLogReporter {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        cfg.addr = format!("127.0.0.1:{port}");
        let channel = crate::data_log::config::channel_config(&RedundantChannelTomlRoot::default());
        DataLogReporter::start(&cfg, "account", "account ", &channel).unwrap()
    }

    // =========================================================================
    // Caller-side API and counters
    // =========================================================================

    #[tokio::test]
    async fn new_reporter_starts_with_zero_counters() {
        let r = unreachable_reporter(cfg());
        assert!(r.is_enabled());
        assert_eq!(r.service(), Some("account"));
        assert!(r.boot_id().is_some_and(|b| b >= 1));
        assert_eq!(r.stats(), StatsSnapshot::default());
        assert!(format!("{r:?}").contains("account"));
    }

    #[tokio::test]
    async fn record_counts_submitted() {
        let r = unreachable_reporter(cfg());
        r.record(LogEvent::new(LogLevel::Info, "test_module", "test log message"));
        r.record_audit(audit(1));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(r.stats().submitted, 2);
        assert_eq!(r.stats().lost(), 0);
    }

    #[tokio::test]
    async fn record_events_counts_every_event() {
        let r = unreachable_reporter(cfg());
        r.record_events((0..10).map(ev));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(r.stats().submitted, 10);
    }

    #[tokio::test]
    async fn empty_and_large_text_are_accepted() {
        let link = FakeLink::new(true);
        let r = reporter(&cfg(), &link);
        r.record(LogEvent::new(LogLevel::Info, "test", ""));
        r.record(LogEvent::new(LogLevel::Info, "test", "X".repeat(10_000)));
        assert!(r.flush().await);
        let s = r.stats();
        assert_eq!((s.submitted, s.sent, s.invalid), (2, 2, 0));
        let b = &link.batches()[0];
        assert_eq!(b.events[0].item.text, "");
        assert_eq!(b.events[1].item.text.len(), 10_000);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_records_are_all_counted_and_numbered_once() {
        let link = FakeLink::new(true);
        let r = reporter(&cfg(), &link);
        let mut handles = Vec::new();
        for t in 0..4u64 {
            let r = r.clone();
            handles.push(tokio::spawn(async move {
                for i in 0..25 {
                    r.record(ev(t * 100 + i));
                }
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        assert!(r.flush().await);
        assert_eq!(r.stats().submitted, 100);
        assert_eq!(r.stats().sent, 100);
        let seqs: Vec<u64> = link.items().iter().map(|(s, _)| *s).collect();
        assert_eq!(seqs, (1..=100).collect::<Vec<_>>());
    }

    #[test]
    fn drops_are_logged_first_and_then_every_thousandth() {
        let logged: Vec<u64> = (1..=3_001).filter(|n| sampled(*n)).collect();
        assert_eq!(logged, [1, 1_000, 2_000, 3_000]);
    }

    #[test]
    fn stats_default_and_new_are_zero() {
        let s1 = DataLogStats::new();
        assert_eq!(s1.snapshot(), StatsSnapshot::default());
        let s2 = DataLogStats::default();
        assert_eq!(s2.submitted.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn snapshot_pending_settled_and_rate() {
        let stats = DataLogStats::new();
        let s0 = stats.snapshot();
        assert!(s0.is_settled());
        assert_eq!(s0.sent_percent(), 0.0);

        // submitted 10, sent 7, dropped 1: two still pending.
        stats.submitted.store(10, Ordering::Relaxed);
        stats.sent.store(7, Ordering::Relaxed);
        stats.dropped_full.store(1, Ordering::Relaxed);
        let s1 = stats.snapshot();
        assert!(!s1.is_settled());
        assert_eq!(s1.pending(), 2);
        assert_eq!(s1.lost(), 1);
        let rate = s1.sent_percent();
        assert!(rate > 60.0 && rate < 80.0, "{rate}");

        // Everything accounted for.
        stats.sent.store(8, Ordering::Relaxed);
        stats.abandoned.store(1, Ordering::Relaxed);
        let s2 = stats.snapshot();
        assert!(s2.is_settled());
        assert_eq!(s2.lost(), 2);

        // Counters read out of step never underflow.
        stats.sent.store(50, Ordering::Relaxed);
        assert_eq!(stats.snapshot().pending(), 0);
    }

    #[tokio::test]
    async fn delayed_warning_state_transitions() {
        let mut state = DelayedWarningState::new();
        assert!(state.first_detected_at.is_none());
        assert_eq!(state.last_submitted, 0);
        assert!(!state.warned);
        assert_eq!(state.elapsed(), None);

        state.mark_first_detected(1000);
        assert!(state.first_detected_at.is_some());
        assert_eq!(state.last_submitted, 1000);
        assert!(!state.warned);
        assert!(state.elapsed().is_some());

        state.update_reference(1100);
        assert_eq!(state.last_submitted, 1100);

        state.mark_warned();
        assert!(state.warned);

        state.reset(2000);
        assert!(state.first_detected_at.is_none());
        assert_eq!(state.last_submitted, 2000);
        assert!(!state.warned);
    }

    #[tokio::test]
    async fn stalled_check_warns_only_after_the_delay_and_while_idle() {
        let mut state = DelayedWarningState::new();
        let stuck = StatsSnapshot {
            submitted: 5,
            sent: 2,
            ..StatsSnapshot::default()
        };
        let delay = Duration::from_millis(30);
        check_stalled("account", &stuck, delay, delay, &mut state);
        assert!(state.first_detected_at.is_some() && !state.warned);
        // Still submitting: the timer restarts.
        let busy = StatsSnapshot { submitted: 9, ..stuck };
        tokio::time::sleep(delay).await;
        check_stalled("account", &busy, delay, delay, &mut state);
        assert!(!state.warned);
        assert_eq!(state.last_submitted, 9);
        // Idle and stuck for longer than the delay: warned.
        tokio::time::sleep(delay).await;
        check_stalled("account", &busy, delay, delay, &mut state);
        assert!(state.warned);
        // Settled: back to normal.
        check_stalled(
            "account",
            &StatsSnapshot {
                submitted: 9,
                sent: 9,
                ..StatsSnapshot::default()
            },
            delay,
            delay,
            &mut state,
        );
        assert!(!state.warned && state.first_detected_at.is_none());
        // The depth and loss checks only log; they must accept any values.
        check_queue_depth("account", &busy, 0);
        check_queue_depth("account", &busy, 10);
        check_queue_depth("account", &busy, 1_000);
        report_losses(
            "account",
            &stuck,
            &StatsSnapshot {
                dropped_full: 3,
                ..stuck
            },
        );
    }

    // =========================================================================
    // Disabled reporter
    // =========================================================================

    #[test]
    fn disabled_reporter_is_a_no_op_without_a_runtime() {
        let r = DataLogReporter::disabled();
        assert!(!r.is_enabled());
        assert_eq!(r.boot_id(), None);
        assert_eq!(r.service(), None);
        r.record(ev(1));
        r.record_audit(audit(1));
        r.record_events((0..3).map(ev));
        assert_eq!(r.stats(), StatsSnapshot::default());
        assert!(r.flush_blocking());
        assert_eq!(format!("{r:?}"), "DataLogReporter(disabled)");
        assert!(!DataLogReporter::default().is_enabled());
    }

    #[tokio::test]
    async fn enabled_false_starts_nothing() {
        let channel = crate::data_log::config::channel_config(&RedundantChannelTomlRoot::default());
        // An address that would fail to resolve proves no connection is attempted.
        let cfg = DataLogConfig {
            enabled: false,
            addr: "no-such-host.invalid:1".into(),
            ..DataLogConfig::default()
        };
        let r = DataLogReporter::start(&cfg, "account", "account ", &channel).unwrap();
        assert!(!r.is_enabled());
        r.record(ev(1));
        assert!(r.flush().await);
        assert!(r.shutdown().await);
        assert_eq!(r.stats().submitted, 0);
    }

    #[tokio::test]
    async fn start_rejects_unusable_settings() {
        let channel = crate::data_log::config::channel_config(&RedundantChannelTomlRoot::default());
        let on = DataLogConfig {
            enabled: true,
            ..DataLogConfig::default()
        };
        let err = DataLogReporter::start(&on, "", "account ", &channel).unwrap_err();
        assert!(err.to_string().contains("service name"), "{err}");
        let err = DataLogReporter::start(&on, "acc\nount", "account ", &channel).unwrap_err();
        assert!(err.to_string().contains("service name"), "{err}");
        let mut small = channel.clone();
        small.outbox_high_water_bytes = 1024 * 1024;
        let err = DataLogReporter::start(&on, "account", "account ", &small).unwrap_err();
        assert!(err.to_string().contains("outbox_high_water_bytes"), "{err}");
        let bad = DataLogConfig {
            queue_capacity: 0,
            ..on
        };
        assert!(DataLogReporter::start(&bad, "account", "account ", &channel).is_err());
    }

    // =========================================================================
    // Batching, splitting, numbering
    // =========================================================================

    #[tokio::test]
    async fn buffer_size_arms_the_delay_and_sends_one_batch() {
        let link = FakeLink::new(true);
        let c = DataLogConfig {
            buffer_size: 10,
            delay_timer_ms: 30,
            ..cfg()
        };
        let r = reporter(&c, &link);
        for i in 0..9 {
            r.record(ev(i));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            link.batches().is_empty(),
            "below buffer_size nothing is sent before the flush timer"
        );
        r.record(ev(9));
        eventually("one batch", Duration::from_secs(2), || !link.batches().is_empty()).await;
        let batches = link.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].events.len(), 10);
        assert_eq!(batches[0].service, "account");
        assert_eq!(Some(batches[0].boot_id), r.boot_id());
    }

    #[tokio::test]
    async fn the_flush_timer_sends_a_partial_batch() {
        let link = FakeLink::new(true);
        let c = DataLogConfig {
            flush_interval_ms: 30,
            ..cfg()
        };
        let r = reporter(&c, &link);
        tokio::time::sleep(Duration::from_millis(5)).await;
        r.record(ev(1));
        r.record_audit(audit(2));
        r.record(ev(3));
        eventually("timer flush", Duration::from_secs(2), || r.stats().sent == 3).await;
        assert_eq!(link.items(), [(1, false), (2, true), (3, false)]);
    }

    #[tokio::test]
    async fn items_per_payload_limits_the_payload() {
        let link = FakeLink::new(true);
        // 4096 / 1000 = 4 items per payload.
        let c = DataLogConfig {
            max_send_bytes: 4_096,
            estimated_event_size_bytes: 1_000,
            ..cfg()
        };
        let r = reporter(&c, &link);
        r.record_events((1..=10).map(ev));
        assert!(r.flush().await);
        let counts: Vec<usize> = link.batches().iter().map(|b| b.len()).collect();
        assert_eq!(counts, [4, 4, 2]);
        assert_eq!(r.stats().payloads_sent, 3);
    }

    #[tokio::test]
    async fn large_batches_are_split_to_fit_max_send_bytes() {
        let link = FakeLink::new(true);
        // The estimate lets 4096 items into one payload, so only the size check splits.
        let c = DataLogConfig {
            max_send_bytes: 4_096,
            estimated_event_size_bytes: 1,
            ..cfg()
        };
        let r = reporter(&c, &link);
        for i in 1..=100u64 {
            if i % 10 == 0 {
                r.record_audit(audit(i));
            } else {
                r.record(LogEvent::new(
                    LogLevel::Warn,
                    "account_rm",
                    format!("{i:>4} {}", "y".repeat(300)),
                ));
            }
        }
        assert!(r.flush().await);
        let sizes = link.sizes();
        assert!(sizes.len() > 5, "{sizes:?}");
        assert!(sizes.iter().all(|&s| s <= 4_096), "{sizes:?}");
        let mut seqs: Vec<u64> = link.items().iter().map(|(s, _)| *s).collect();
        seqs.sort();
        assert_eq!(seqs, (1..=100).collect::<Vec<_>>());
        assert_eq!(link.items().iter().filter(|(_, a)| *a).count(), 10);
        assert_eq!(r.stats().sent, 100);
    }

    #[tokio::test]
    async fn an_item_too_large_on_its_own_is_dropped_and_counted() {
        let link = FakeLink::new(true);
        let c = DataLogConfig {
            max_send_bytes: 4_096,
            estimated_event_size_bytes: 1,
            ..cfg()
        };
        let r = reporter(&c, &link);
        r.record(ev(1));
        r.record(LogEvent::new(LogLevel::Info, "big", "z".repeat(10_000)));
        r.record(ev(3));
        assert!(r.flush().await);
        let s = r.stats();
        assert_eq!((s.submitted, s.sent, s.oversized, s.lost()), (3, 2, 1, 1));
        assert!(s.is_settled());
        let seqs: Vec<u64> = link.items().iter().map(|(s, _)| *s).collect();
        assert_eq!(seqs, [1, 3], "the dropped item keeps its number");
    }

    #[tokio::test]
    async fn seq_is_monotonic_across_events_audits_and_batches() {
        let link = FakeLink::new(true);
        let c = DataLogConfig {
            buffer_size: 7,
            delay_timer_ms: 1,
            max_send_bytes: 4_096,
            estimated_event_size_bytes: 1_000,
            ..cfg()
        };
        let r = reporter(&c, &link);
        for i in 1..=200u64 {
            if i % 3 == 0 {
                r.record_audit(audit(i));
            } else {
                r.record(ev(i));
            }
            if i % 50 == 0 {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
        assert!(r.flush().await);
        let items = link.items();
        let seqs: Vec<u64> = items.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            seqs,
            (1..=200).collect::<Vec<_>>(),
            "one counter, strictly increasing across payloads"
        );
        // Kinds stay with their numbers: every third item is an audit record.
        assert!(items.iter().all(|(s, a)| *a == (s % 3 == 0)));
        let batches = link.batches();
        assert!(batches.len() > 1);
        assert!(batches
            .iter()
            .all(|b| Some(b.boot_id) == r.boot_id() && b.service == "account"));
        // Order ids travel with their events.
        let first = batches[0].events.first().unwrap();
        assert_eq!(first.item.order_id, Some(first.seq));
    }

    #[test]
    fn split_batch_keeps_both_halves_non_empty() {
        for (events, audits) in [(2, 0), (0, 2), (1, 1), (3, 1), (1, 4), (5, 5)] {
            let mut b = LogBatch::new(1, "account");
            let mut seq = 0;
            for _ in 0..events {
                seq += 1;
                b.push_event(seq, ev(seq));
            }
            for _ in 0..audits {
                seq += 1;
                b.push_audit(seq, audit(seq));
            }
            let total = b.len();
            let (x, y) = split_batch(b);
            assert!(!x.is_empty() && !y.is_empty(), "{events}+{audits}");
            assert_eq!(x.len() + y.len(), total);
            assert_eq!((y.boot_id, y.service.as_str()), (1, "account"));
        }
        let mut b = LogBatch::new(1, "a");
        b.push_event(9, ev(9));
        b.push_audit(4, audit(4));
        assert_eq!(seq_range(&b), (4, 9));
    }

    // =========================================================================
    // Delivery while kunlun-data is down
    // =========================================================================

    #[tokio::test]
    async fn a_payload_not_taken_is_offered_again_with_the_same_numbers() {
        let link = FakeLink::new(false);
        let c = DataLogConfig {
            flush_interval_ms: 20,
            ..cfg()
        };
        let r = reporter(&c, &link);
        r.record_events((1..=5).map(ev));
        eventually("a few refused offers", Duration::from_secs(5), || {
            link.offers.load(Ordering::SeqCst) >= 3
        })
        .await;
        assert!(link.batches().is_empty());
        assert_eq!(r.stats().send_failures, link.offers.load(Ordering::SeqCst));
        assert_eq!(r.stats().pending(), 5);

        let up_at = Instant::now();
        link.set_up(true);
        eventually("delivery after the link comes up", Duration::from_secs(2), || {
            r.stats().sent == 5
        })
        .await;
        assert!(
            up_at.elapsed() < RETRY_MAX,
            "a link coming up triggers an offer at once ({:?})",
            up_at.elapsed()
        );
        let batches = link.batches();
        assert_eq!(batches.len(), 1, "taken exactly once");
        let seqs: Vec<u64> = link.items().iter().map(|(s, _)| *s).collect();
        assert_eq!(seqs, [1, 2, 3, 4, 5]);
        assert_eq!(r.stats().lost(), 0);
    }

    #[tokio::test]
    async fn a_full_queue_drops_and_counts_and_the_rest_arrives_later() {
        let link = FakeLink::new(false);
        let c = DataLogConfig {
            queue_capacity: 5,
            buffer_size: 2,
            flush_interval_ms: 10,
            ..cfg()
        };
        let r = reporter(&c, &link);
        // Let the task stall on the first payload so the buffer and the queue fill up.
        r.record(ev(0));
        eventually("first refused offer", Duration::from_secs(2), || {
            link.offers.load(Ordering::SeqCst) >= 1
        })
        .await;
        for i in 1..100 {
            r.record(ev(i));
        }
        let s = r.stats();
        assert_eq!(s.submitted, 100);
        assert!(s.dropped_full >= 90, "{s:?}");
        assert!(s.dropped_full <= 99, "{s:?}");

        link.set_up(true);
        assert!(r.flush().await);
        let s = r.stats();
        assert_eq!(s.sent + s.dropped_full, 100, "{s:?}");
        assert!(s.is_settled());
        let seqs: Vec<u64> = link.items().iter().map(|(s, _)| *s).collect();
        assert_eq!(
            seqs,
            (1..=s.sent).collect::<Vec<_>>(),
            "drops happen before numbering, so numbers stay contiguous"
        );
    }

    #[tokio::test]
    async fn invalid_items_are_counted_and_still_sent() {
        let link = FakeLink::new(true);
        let r = reporter(&cfg(), &link);
        r.record(LogEvent::new(LogLevel::Info, "", "no source"));
        let mut bad = audit(2);
        bad.kind = "k".repeat(100);
        r.record_audit(bad);
        r.record(ev(3));
        assert!(r.flush().await);
        let s = r.stats();
        assert_eq!((s.invalid, s.sent), (2, 3));
    }

    // =========================================================================
    // Flush and shutdown
    // =========================================================================

    #[tokio::test]
    async fn flush_waits_for_acknowledgments() {
        let link = FakeLink::new(true);
        link.hold_acks(true);
        let r = reporter(&cfg(), &link);
        r.record_events((1..=3).map(ev));
        let flushing = {
            let r = r.clone();
            tokio::spawn(async move { r.flush().await })
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !flushing.is_finished(),
            "flush returned before kunlun-data acknowledged"
        );
        assert_eq!(link.batches().len(), 1);
        link.hold_acks(false);
        assert!(tokio::time::timeout(Duration::from_secs(2), flushing)
            .await
            .unwrap()
            .unwrap());
    }

    #[tokio::test]
    async fn flush_gives_up_at_its_bound() {
        let link = FakeLink::new(false);
        let c = DataLogConfig {
            flush_timeout_ms: 200,
            ..cfg()
        };
        let r = reporter(&c, &link);
        r.record(ev(1));
        let began = Instant::now();
        assert!(!r.flush().await);
        let took = began.elapsed();
        assert!(
            took >= Duration::from_millis(150) && took < Duration::from_millis(1_500),
            "{took:?}"
        );
        // Nothing is lost by a failed flush.
        assert_eq!(r.stats().pending(), 1);
        link.set_up(true);
        assert!(r.flush().await);
        assert_eq!(r.stats().sent, 1);
    }

    #[tokio::test]
    async fn shutdown_flushes_then_later_records_count_as_dropped() {
        let link = FakeLink::new(true);
        let r = reporter(&cfg(), &link);
        r.record_events((1..=4).map(ev));
        r.record_audit(audit(5));
        assert!(r.shutdown().await);
        assert_eq!(link.items().len(), 5);
        r.record(ev(6));
        let s = r.stats();
        assert_eq!((s.submitted, s.sent, s.dropped_closed), (6, 5, 1));
        assert!(s.is_settled());
        assert!(!r.flush().await, "a stopped reporter cannot flush");
    }

    #[tokio::test]
    async fn shutdown_while_down_abandons_and_counts() {
        let link = FakeLink::new(false);
        let c = DataLogConfig {
            flush_timeout_ms: 150,
            ..cfg()
        };
        let r = reporter(&c, &link);
        r.record_events((1..=3).map(ev));
        assert!(!r.shutdown().await);
        let s = r.stats();
        assert_eq!((s.submitted, s.sent, s.abandoned), (3, 0, 3));
        assert!(s.is_settled());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flush_blocking_waits_on_a_multi_thread_runtime() {
        let link = FakeLink::new(true);
        let r = reporter(&cfg(), &link);
        r.record_events((1..=2).map(ev));
        assert!(r.flush_blocking());
        assert_eq!(link.items().len(), 2);
    }

    #[tokio::test]
    async fn flush_blocking_on_a_current_thread_runtime_only_requests() {
        let link = FakeLink::new(true);
        let r = reporter(&cfg(), &link);
        r.record(ev(1));
        assert!(!r.flush_blocking());
        eventually("the requested flush", Duration::from_secs(2), || {
            link.items().len() == 1
        })
        .await;
    }

    #[test]
    fn flush_blocking_waits_outside_a_runtime() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let link = FakeLink::new(true);
        let r = rt.block_on(async { reporter(&cfg(), &link) });
        r.record(ev(1));
        assert!(r.flush_blocking());
        assert_eq!(link.items().len(), 1);
        drop(r);
        rt.shutdown_timeout(Duration::from_secs(1));
    }

    // =========================================================================
    // Caller-side latency while kunlun-data is down
    // =========================================================================

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn record_latency_stays_in_microseconds_while_data_is_down() {
        const QUEUE: usize = 10_000;
        const CALLS: usize = 200_000;
        // A real data_log channel to an address where nothing listens: every offer fails, the
        // queue fills, and the rest is dropped.
        let r = unreachable_reporter(DataLogConfig {
            queue_capacity: QUEUE,
            buffer_size: 1_000,
            flush_interval_ms: 20,
            flush_timeout_ms: 100,
            ..cfg()
        });
        let events: Vec<LogEvent> = (0..CALLS as u64).map(ev).collect();
        let mut lat = Vec::with_capacity(CALLS);
        let began = std::time::Instant::now();
        for e in events {
            let t = std::time::Instant::now();
            r.record(e);
            lat.push(t.elapsed());
        }
        let total = began.elapsed();
        let s = r.stats();
        assert_eq!(s.submitted, CALLS as u64);
        // Accepted at most: the queue, plus the buffer (twice buffer_size) and one sealed payload.
        assert!(s.dropped_full >= (CALLS - QUEUE - 4_000) as u64, "{s:?}");
        assert_eq!(s.sent, 0);
        let (with_room, full) = lat.split_at(QUEUE / 2);
        let report = |name: &str, v: &[Duration]| {
            let mut v = v.to_vec();
            v.sort();
            let pick = |q: f64| v[((v.len() as f64) * q) as usize - 1];
            let mean = v.iter().sum::<Duration>() / (v.len() as u32);
            println!(
                "record() latency, kunlun-data down, {name} ({} calls): mean {:?} p50 {:?} p99 {:?} p99.9 {:?} max {:?}",
                v.len(),
                mean,
                pick(0.5),
                pick(0.99),
                pick(0.999),
                v[v.len() - 1]
            );
            (mean, pick(0.99))
        };
        let (mean_room, p99_room) = report("queue with room", with_room);
        let (mean_full, p99_full) = report("queue full, dropping", full);
        println!("record() total {CALLS} calls in {total:?}; dropped {}", s.dropped_full);
        // Generous bounds for an unoptimized build on a busy machine; typical values are far lower.
        for (mean, p99) in [(mean_room, p99_room), (mean_full, p99_full)] {
            assert!(mean < Duration::from_micros(50), "mean {mean:?}");
            assert!(p99 < Duration::from_micros(500), "p99 {p99:?}");
        }
        r.shutdown().await;
    }
}
