//! K17: every position record kunlun-data stores in the database.
//!
//! ```text
//! engine actor ─(1) FillRec, TargetRec in the WAL ──────────────────────┐ wal_appended
//!              ─(2) dirty nodes: fills every pnl_flush_ms, marks per    │
//!                   level every mark_refresh_ms ─► ExportMsg::Pnl ──────┤ (try_reserve: never waits)
//!              ─(3) history samples every history_interval_ms ─► ──────┤ (dropped and counted when full)
//!              ─(4) rollover: end-of-day files ─────────────────────────┤ eod_written
//!                                                                       ▼
//!   PositionExporter (own task): fills and target events from the WAL after the cursor,
//!   end-of-day files after theirs, the latest figures of every node (merged by node), marks,
//!   history (bounded)
//!     │ PositionBatch payloads ≤ max_batch_rows and max_send_bytes
//!     │ RedundantChannel "position_data" (outbox, reconnect, cumulative ack)
//!     ▼
//!   kunlun-data: store or spool, then acknowledge ─► cursors advance ─► engine writes them to
//!   the WAL (record 0x0A) and the snapshot; WAL directories older than the fill cursor may go
//! ```
//!
//! | Record | Source | Sent | Not lost because | Idempotent because |
//! |---|---|---|---|---|
//! | fills, FIFO matches | WAL `FillRec`, `RecalcRec`, and the `TransferRec` of a recall at a cost basis | as soon as they are in the WAL, in WAL order | the fill cursor moves only on acknowledgment; a restart resumes there; WAL directories are kept until the cursor passed them | natural keys; a rebuilt day's matches carry its new revision |
//! | target events | WAL `TargetRec`: a client's set or clear, an expiry at the rollover, a revision of an expired target's day totals | as soon as they are in the WAL, in WAL order with the fills | as fills (the same cursor) | natural key `(full_account, market, symbol, rev, revision)` |
//! | PnL (latest), with the drawdown of each node | dirty nodes | fills and cash allocations: every `pnl_flush_ms`; marks and corrected closes: per level `mark_refresh_ms` | every node of the current trading days is sent again at startup, after a rollover, and after every reconnect | newer `version` only |
//! | history | sample timer | every `history_interval_ms` | best effort: at most `history_buffer_max` wait; the oldest are dropped and counted | natural keys |
//! | marks | mark board | with the fill-driven flush, when they changed | as PnL | newer `ts_us` only |
//! | end of day (final PnL with the drawdown after the day's close, lots, closes) | end-of-day files, every revision | right after the rollover, and after every correction of a kept day | per market and day, the end-of-day cursor moves to a revision only on acknowledgment | final PnL: newer `version` only; lots: natural keys with the `revision` |
//!
//! The engine never waits for the exporter or for kunlun-data: when the exporter is not taking
//! its messages the changes stay in the dirty set (one entry per node) and history samples are
//! dropped and counted. The exporter keeps at most [`MAX_IN_FLIGHT`] payloads unacknowledged; a
//! payload the channel refuses (no connection, outbox full) is offered again first.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`cursor`] | WAL positions, the persisted export cursor, the WAL fill reader |
//! | [`dirty`] | Nodes changed since they were sent, with per-level throttling |
//! | [`batch`] | Records from the WAL, the ledger and marks, and the end-of-day files |

pub mod batch;
pub mod cursor;
pub mod dirty;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kunlun_common::data_log::new_boot_id;
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{HistoryRecord, MarkKind, MarkRecord, PnlLevel, PnlRecord, PositionBatch, SymbolKey};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckOutcome, AckTicket, RedundantChannel};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use serde::Serialize;
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use self::batch::{eod_records, EodRecords};
use self::cursor::{encoded_len, ExportCursorRec, FillReader, WalPos};
use self::dirty::{DirtySet, Throttle};
use crate::config::{DataExportConfig, PositionConfig};
use crate::metrics::PositionMetrics;
use crate::store::eod;

/// Most payloads not yet acknowledged.
pub const MAX_IN_FLIGHT: usize = 64;
/// Longest wait for the channel to take one payload.
pub const SEND_WAIT: Duration = Duration::from_millis(200);
/// Interval at which the exporter looks for new WAL records and end-of-day files on its own.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Messages from the engine that may wait for the exporter.
pub const QUEUE_CAPACITY: usize = 16;
/// Service name in every batch.
pub const SERVICE: &str = "position";
/// Room left in `max_send_bytes` for the batch envelope.
const ENVELOPE_BYTES: usize = 512;
/// Interval between repeated warnings about the same failure.
const WARN_INTERVAL: Duration = Duration::from_secs(30);

/// `[data_export]` in the form the engine and the exporter use.
#[derive(Clone, Debug)]
pub struct ExportSettings {
    /// Largest payload.
    pub max_send_bytes: usize,
    /// Most records per payload.
    pub max_batch_rows: usize,
    /// Flush intervals.
    pub throttle: Throttle,
    /// Interval at which the engine checks what is due.
    pub tick: Duration,
    /// Interval between history samples; `None` takes none.
    pub history_every: Option<Duration>,
    /// Levels sampled.
    pub history_levels: Vec<PnlLevel>,
    /// Most history records waiting.
    pub history_buffer_max: usize,
}

impl ExportSettings {
    /// Settings of `cfg`.
    pub fn from_config(cfg: &DataExportConfig) -> Self {
        let shortest = PnlLevel::ALL
            .iter()
            .map(|l| cfg.mark_refresh_ms.of(*l))
            .chain([cfg.pnl_flush_ms])
            .min()
            .unwrap_or(1_000);
        Self {
            max_send_bytes: cfg.max_send_bytes,
            max_batch_rows: cfg.max_batch_rows.max(1),
            throttle: Throttle::new(cfg.pnl_flush_ms, &cfg.mark_refresh_ms),
            tick: Duration::from_millis(shortest.max(10)),
            history_every: (cfg.history_interval_ms > 0 && !cfg.history_levels.is_empty())
                .then(|| Duration::from_millis(cfg.history_interval_ms)),
            history_levels: cfg.history_levels.clone(),
            history_buffer_max: cfg.history_buffer_max,
        }
    }
}

/// What kunlun-data has acknowledged, as the exporter knows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Acked {
    /// The cursors.
    pub cursor: ExportCursorRec,
    /// Fill and target records acknowledged since the exporter started: the WAL records whose
    /// acknowledgment makes the engine write the cursor.
    pub fills: u64,
}

/// State shared by the engine and the exporter.
#[derive(Debug, Default)]
pub struct ExportShared {
    acked: Mutex<Acked>,
    resync: AtomicBool,
    wal_appended: Notify,
    eod_written: Notify,
}

impl ExportShared {
    /// Acknowledged cursors.
    pub fn acked(&self) -> Acked {
        self.acked.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Record what kunlun-data has acknowledged (set by the exporter; tools and tests may set it).
    pub fn publish(&self, acked: &Acked) {
        *self.acked.lock().unwrap_or_else(|p| p.into_inner()) = acked.clone();
    }

    /// Ask the engine to send every node again.
    pub fn request_resync(&self) {
        self.resync.store(true, Ordering::Release);
    }

    /// Whether a full resend was asked for since the last call.
    pub fn take_resync(&self) -> bool {
        self.resync.swap(false, Ordering::AcqRel)
    }

    /// A record the exporter reads (a fill or a target change) was appended to the WAL.
    pub fn fill_appended(&self) {
        self.wal_appended.notify_one();
    }

    /// An end-of-day export was written.
    pub fn eod_written(&self) {
        self.eod_written.notify_one();
    }
}

/// From the engine to the exporter.
#[derive(Debug)]
pub enum ExportMsg {
    /// Latest figures of the nodes due and the marks that moved.
    Pnl {
        /// PnL records.
        pnl: Vec<PnlRecord>,
        /// Mark records.
        marks: Vec<MarkRecord>,
    },
    /// History samples.
    History(Vec<HistoryRecord>),
}

/// Monotonic microseconds the flush intervals are measured in: elapsed time, never moved by a
/// change of the wall clock.
pub type Monotonic = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Microseconds since this clock was made.
pub fn monotonic_clock() -> Monotonic {
    let base = Instant::now();
    Arc::new(move || i64::try_from(base.elapsed().as_micros()).unwrap_or(i64::MAX))
}

/// The engine's end of the export.
pub struct ExportLink {
    /// Messages to the exporter.
    pub tx: mpsc::Sender<ExportMsg>,
    /// Shared state.
    pub shared: Arc<ExportShared>,
    /// Settings.
    pub settings: ExportSettings,
    /// Changes not sent yet.
    pub dirty: DirtySet,
    /// Last mark sent per symbol (price, source, time), so unchanged marks are not sent again.
    pub sent_marks: BTreeMap<SymbolKey, (Price, MarkKind, i64)>,
    /// Acknowledged fill records when the cursor was last written to the WAL.
    pub persisted_fills: u64,
    /// Clock of the flush intervals.
    pub monotonic: Monotonic,
}

impl ExportLink {
    /// A link to an exporter that is not running (tests and tools): `tx` delivers to `rx`.
    pub fn detached(settings: ExportSettings) -> (Self, mpsc::Receiver<ExportMsg>, Arc<ExportShared>) {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        let shared = Arc::new(ExportShared::default());
        let mut dirty = DirtySet::default();
        dirty.on_everything();
        let link = Self {
            tx,
            shared: shared.clone(),
            settings,
            dirty,
            sent_marks: BTreeMap::new(),
            persisted_fills: 0,
            monotonic: monotonic_clock(),
        };
        (link, rx, shared)
    }
}

/// Records sent in one payload, per kind.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    fills: u64,
    matches: u64,
    pnl: u64,
    history: u64,
    marks: u64,
    lots: u64,
    targets: u64,
}

/// What acknowledging a payload means for the cursors.
#[derive(Clone, Copy, Debug)]
enum What {
    /// Fills and target events up to `end` (`records` of them).
    Fills { end: WalPos, records: u64 },
    /// Part of revision `revision` of the end-of-day export of `market` and `day`; `last`
    /// completes it.
    Eod {
        market: Market,
        day: u32,
        revision: u32,
        last: bool,
    },
    /// Latest figures, marks, or history.
    Other,
}

/// A payload ready for the channel; no bytes when it only moves a cursor.
struct Outgoing {
    bytes: Bytes,
    what: What,
    counts: Counts,
}

struct InFlight {
    out: Outgoing,
    ticket: Option<AckTicket>,
    acked: bool,
}

type PnlKey = (u32, u8, u8, String, String);
type MarkKey = (u32, u8, String);

fn pnl_key(r: &PnlRecord) -> PnlKey {
    (r.trading_day, r.market, r.level, r.node_key.clone(), r.ccy.clone())
}

/// Records waiting to be sent, taken from the front.
trait Queue {
    type Item;
    type Record: Serialize;
    fn pop(&mut self) -> Option<Self::Item>;
    fn unpop(&mut self, item: Self::Item);
    fn record(item: &Self::Item) -> &Self::Record;
}

impl<T: Serialize> Queue for VecDeque<T> {
    type Item = T;
    type Record = T;
    fn pop(&mut self) -> Option<T> {
        self.pop_front()
    }
    fn unpop(&mut self, item: T) {
        self.push_front(item);
    }
    fn record(item: &T) -> &T {
        item
    }
}

impl<K: Ord, V: Serialize> Queue for BTreeMap<K, V> {
    type Item = (K, V);
    type Record = V;
    fn pop(&mut self) -> Option<(K, V)> {
        self.pop_first()
    }
    fn unpop(&mut self, (k, v): (K, V)) {
        self.insert(k, v);
    }
    fn record(item: &(K, V)) -> &V {
        &item.1
    }
}

/// Room left in one payload.
struct Room {
    rows: usize,
    bytes: usize,
    max_rows: usize,
    max_bytes: usize,
}

impl Room {
    fn new(max_rows: usize, max_bytes: usize) -> Self {
        Self {
            rows: 0,
            bytes: 0,
            max_rows,
            max_bytes,
        }
    }

    /// Items taken from the front of `q` while they fit; the first item of a payload always fits.
    fn take<Q: Queue>(&mut self, q: &mut Q) -> Vec<Q::Item> {
        let mut out = Vec::new();
        while let Some(item) = q.pop() {
            let len = encoded_len(Q::record(&item));
            if self.rows > 0 && (self.rows + 1 > self.max_rows || self.bytes + len > self.max_bytes) {
                q.unpop(item);
                break;
            }
            self.rows += 1;
            self.bytes += len;
            out.push(item);
        }
        out
    }
}

/// The exporter task.
pub struct PositionExporter {
    channel: Arc<RedundantChannel<TcpTransport>>,
    rx: mpsc::Receiver<ExportMsg>,
    shared: Arc<ExportShared>,
    settings: ExportSettings,
    data_dir: PathBuf,
    boot_id: u64,
    batch_seq: u64,
    reader: FillReader,
    acked: Acked,
    eod_queued: BTreeSet<(Market, u32, u32)>,
    eod_out: VecDeque<Outgoing>,
    pnl: BTreeMap<PnlKey, PnlRecord>,
    marks: BTreeMap<MarkKey, MarkRecord>,
    history: VecDeque<HistoryRecord>,
    in_flight: VecDeque<InFlight>,
    unsent: Option<Outgoing>,
    link_ups: u64,
    metrics: Arc<PositionMetrics>,
    last_warn: Option<Instant>,
}

/// Open the `position_data` channel to `[data_export] addr` and build both ends of the export,
/// resuming after `cursor`. The returned tasks are the channel's connection loops; the exporter
/// itself runs with [`PositionExporter::run`]. Must run inside a Tokio runtime.
pub fn connect(
    cfg: &PositionConfig,
    cursor: &ExportCursorRec,
    wal_day: u32,
    metrics: Arc<PositionMetrics>,
) -> (ExportLink, PositionExporter, Vec<JoinHandle<()>>) {
    let settings = ExportSettings::from_config(&cfg.data_export);
    let runtime = cfg.data_export_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
    let slots = runtime.slot_count.max(1);
    let channel = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(cfg.data_export.addr.clone())),
        runtime,
        None,
        None,
    );
    let loops = (0..slots)
        .map(|i| tokio::spawn(run_reconnect_loop(channel.clone(), i)))
        .collect();
    let (link, rx, shared) = ExportLink::detached(settings.clone());
    let start = FillReader::start_of(&cfg.position.data_dir, cursor.fills, wal_day);
    let exporter = PositionExporter {
        channel,
        rx,
        shared,
        settings,
        data_dir: cfg.position.data_dir.clone(),
        boot_id: new_boot_id(),
        batch_seq: 0,
        reader: FillReader::new(&cfg.position.data_dir, start),
        acked: Acked {
            cursor: cursor.clone(),
            fills: 0,
        },
        eod_queued: BTreeSet::new(),
        eod_out: VecDeque::new(),
        pnl: BTreeMap::new(),
        marks: BTreeMap::new(),
        history: VecDeque::new(),
        in_flight: VecDeque::new(),
        unsent: None,
        link_ups: 0,
        metrics,
        last_warn: None,
    };
    info!(
        "position.export: started addr=\"{}\" boot.id={:#018x} fills.from={}:{} eod={:?} max.rows={} max.bytes={} pnl.flush.ms={} history.ms={}",
        cfg.data_export.addr,
        exporter.boot_id,
        start.day,
        start.offset,
        cursor.eod,
        exporter.settings.max_batch_rows,
        exporter.settings.max_send_bytes,
        cfg.data_export.pnl_flush_ms,
        cfg.data_export.history_interval_ms
    );
    (link, exporter, loops)
}

impl PositionExporter {
    /// Send until `stop` turns `true` or the engine's side is gone.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let mut acked_rx = self.channel.subscribe_acked();
        let mut link_rx = self.channel.subscribe_link_up();
        let shared = self.shared.clone();
        let mut tick = tokio::time::interval(POLL_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        self.link_ups = self.channel.link_up_count();
        self.scan_eod();
        loop {
            self.settle().await;
            self.pump().await;
            self.gauges();
            tokio::select! {
                _ = stop.wait_for(|s| *s) => break,
                m = self.rx.recv() => match m {
                    Some(m) => self.absorb(m),
                    None => break,
                },
                r = acked_rx.changed() => {
                    if r.is_err() {
                        break;
                    }
                }
                r = link_rx.changed() => {
                    if r.is_err() {
                        break;
                    }
                    self.link_up();
                }
                _ = shared.wal_appended.notified() => {}
                _ = shared.eod_written.notified() => self.scan_eod(),
                _ = tick.tick() => {}
            }
        }
        info!(
            "position.export: stop in.flight={} buffered={} fills.cursor={:?} {}",
            self.in_flight.len(),
            self.buffered(),
            self.acked.cursor.fills,
            self.metrics.export_summary()
        );
    }

    fn link_up(&mut self) {
        let before = std::mem::replace(&mut self.link_ups, self.channel.link_up_count());
        if before > 0 {
            // Every reconnect: the current trading days are sent again in full.
            self.shared.request_resync();
            PositionMetrics::inc(&self.metrics.export_resyncs);
            info!("position.export: reconnected link.ups={} resync=true", self.link_ups);
        } else {
            info!("position.export: connected");
        }
    }

    fn buffered(&self) -> usize {
        self.pnl.len() + self.marks.len() + self.history.len()
    }

    fn gauges(&self) {
        PositionMetrics::set(&self.metrics.export_in_flight, self.in_flight.len() as u64);
        PositionMetrics::set(&self.metrics.export_buffered, self.buffered() as u64);
    }

    fn warn_throttled(&mut self, what: &str, err: &str) {
        PositionMetrics::inc(&self.metrics.export_failures);
        if self.last_warn.is_none_or(|t| t.elapsed() >= WARN_INTERVAL) {
            self.last_warn = Some(Instant::now());
            warn!("position.export: {what}.failed err=\"{err}\" hint=\"retried; nothing is acknowledged past it\"");
        }
    }

    /// Take a message from the engine: figures merged by node (newest version wins), marks by
    /// symbol and day (newest time wins), history appended within its bound.
    fn absorb(&mut self, msg: ExportMsg) {
        match msg {
            ExportMsg::Pnl { pnl, marks } => {
                for r in pnl {
                    match self.pnl.get(&pnl_key(&r)) {
                        Some(old) if old.version > r.version => {}
                        _ => {
                            self.pnl.insert(pnl_key(&r), r);
                        }
                    }
                }
                for m in marks {
                    let k = (m.trading_day, m.market, m.symbol.clone());
                    match self.marks.get(&k) {
                        Some(old) if old.ts_us > m.ts_us => {}
                        _ => {
                            self.marks.insert(k, m);
                        }
                    }
                }
            }
            ExportMsg::History(rows) => {
                self.history.extend(rows);
                let excess = self.history.len().saturating_sub(self.settings.history_buffer_max);
                if excess > 0 {
                    self.history.drain(..excess);
                    PositionMetrics::add(&self.metrics.export_history_dropped, excess as u64);
                    debug!(
                        "position.export: history.dropped n={excess} max={}",
                        self.settings.history_buffer_max
                    );
                }
            }
        }
    }

    /// Queue the end-of-day exports and revisions not sent yet, oldest first per market.
    fn scan_eod(&mut self) {
        for market in Market::ALL {
            let due: Vec<(u32, u32)> = eod::files(&self.data_dir, market)
                .into_iter()
                .filter(|(d, r)| {
                    self.acked.cursor.eod_pending(market, *d, *r) && !self.eod_queued.contains(&(market, *d, *r))
                })
                .collect();
            for (day, revision) in due {
                match eod::read_revision(&self.data_dir, market, day, revision) {
                    Ok(Some(d)) => match eod_records(market, day, &d) {
                        Ok(recs) => self.queue_eod(market, day, revision, recs),
                        Err(e) => {
                            // A file that cannot be read as records is reported once and passed over.
                            warn!(
                                "position.export: eod.unusable market={} day={day} revision={revision} err=\"{e}\"",
                                market.as_str()
                            );
                            PositionMetrics::inc(&self.metrics.export_failures);
                            self.queue_eod(market, day, revision, EodRecords::default());
                        }
                    },
                    Ok(None) => {}
                    Err(e) => {
                        self.warn_throttled("eod.read", &e);
                        break;
                    }
                }
            }
        }
    }

    fn queue_eod(&mut self, market: Market, day: u32, revision: u32, recs: EodRecords) {
        self.eod_queued.insert((market, day, revision));
        let EodRecords { pnl, lots, marks } = recs;
        let mut parts = Vec::new();
        let (max_rows, max_bytes) = (self.settings.max_batch_rows, self.payload_bytes());
        let mut pnl = VecDeque::from(pnl);
        let mut lots = VecDeque::from(lots);
        let mut marks = VecDeque::from(marks);
        loop {
            let mut batch = self.next_batch();
            let mut room = Room::new(max_rows, max_bytes);
            batch.pnl = room.take(&mut pnl);
            batch.lots = room.take(&mut lots);
            batch.marks = room.take(&mut marks);
            if batch.is_empty() {
                self.batch_seq -= 1;
                break;
            }
            parts.push(batch);
        }
        let n = parts.len();
        if n == 0 {
            self.eod_out.push_back(Outgoing {
                bytes: Bytes::new(),
                what: What::Eod {
                    market,
                    day,
                    revision,
                    last: true,
                },
                counts: Counts::default(),
            });
            return;
        }
        for (i, b) in parts.into_iter().enumerate() {
            let counts = Counts {
                pnl: b.pnl.len() as u64,
                lots: b.lots.len() as u64,
                marks: b.marks.len() as u64,
                ..Counts::default()
            };
            match b.encode() {
                Ok(bytes) => self.eod_out.push_back(Outgoing {
                    bytes: Bytes::from(bytes),
                    what: What::Eod {
                        market,
                        day,
                        revision,
                        last: i + 1 == n,
                    },
                    counts,
                }),
                Err(e) => warn!("position.export: encode.failed err=\"{e}\""),
            }
        }
        info!(
            "position.export: eod.queued market={} day={day} revision={revision} payloads={n}",
            market.as_str()
        );
    }

    fn payload_bytes(&self) -> usize {
        self.settings.max_send_bytes.saturating_sub(ENVELOPE_BYTES).max(1)
    }

    fn next_batch(&mut self) -> PositionBatch {
        self.batch_seq += 1;
        PositionBatch::new(self.boot_id, SERVICE, self.batch_seq)
    }

    /// The next payload, in priority order: fills and target events, end of day, latest figures
    /// and marks, history.
    fn next_outgoing(&mut self) -> Option<Outgoing> {
        let (max_rows, max_bytes) = (self.settings.max_batch_rows, self.payload_bytes());
        match self.reader.next_chunk(max_rows, max_bytes) {
            Ok(Some(chunk)) => {
                let records = chunk.cursor_records();
                if chunk.rows() == 0 {
                    return Some(Outgoing {
                        bytes: Bytes::new(),
                        what: What::Fills {
                            end: chunk.end,
                            records: 0,
                        },
                        counts: Counts::default(),
                    });
                }
                let counts = Counts {
                    fills: chunk.fills.len() as u64,
                    matches: chunk.matches.len() as u64,
                    targets: chunk.target_events.len() as u64,
                    ..Counts::default()
                };
                let mut batch = self.next_batch();
                batch.fills = chunk.fills;
                batch.matches = chunk.matches;
                batch.target_events = chunk.target_events;
                return match batch.encode() {
                    Ok(bytes) => Some(Outgoing {
                        bytes: Bytes::from(bytes),
                        what: What::Fills {
                            end: chunk.end,
                            records,
                        },
                        counts,
                    }),
                    Err(e) => {
                        self.warn_throttled("encode", &e.to_string());
                        None
                    }
                };
            }
            Ok(None) => {}
            Err(e) => {
                let pos = self.reader.position();
                self.warn_throttled("wal.read", &format!("day {} offset {}: {e}", pos.day, pos.offset));
                // Fills after an unreadable record hold everything behind them.
                return None;
            }
        }
        if let Some(o) = self.eod_out.pop_front() {
            return Some(o);
        }
        if !self.pnl.is_empty() || !self.marks.is_empty() {
            let mut batch = self.next_batch();
            let mut room = Room::new(max_rows, max_bytes);
            batch.pnl = room.take(&mut self.pnl).into_iter().map(|(_, r)| r).collect();
            batch.marks = room.take(&mut self.marks).into_iter().map(|(_, r)| r).collect();
            let counts = Counts {
                pnl: batch.pnl.len() as u64,
                marks: batch.marks.len() as u64,
                ..Counts::default()
            };
            return self.encoded(batch, counts);
        }
        if !self.history.is_empty() {
            let mut batch = self.next_batch();
            batch.history = Room::new(max_rows, max_bytes).take(&mut self.history);
            let counts = Counts {
                history: batch.history.len() as u64,
                ..Counts::default()
            };
            return self.encoded(batch, counts);
        }
        None
    }

    fn encoded(&mut self, batch: PositionBatch, counts: Counts) -> Option<Outgoing> {
        match batch.encode() {
            Ok(bytes) => Some(Outgoing {
                bytes: Bytes::from(bytes),
                what: What::Other,
                counts,
            }),
            Err(e) => {
                self.warn_throttled("encode", &e.to_string());
                None
            }
        }
    }

    /// Hand payloads to the channel while it takes them and fewer than [`MAX_IN_FLIGHT`] wait
    /// for acknowledgment.
    async fn pump(&mut self) {
        while self.in_flight.len() < MAX_IN_FLIGHT {
            let Some(out) = self.unsent.take().or_else(|| self.next_outgoing()) else {
                break;
            };
            if out.bytes.is_empty() {
                // Nothing to send; it only moves a cursor, in turn.
                self.in_flight.push_back(InFlight {
                    out,
                    ticket: None,
                    acked: true,
                });
                continue;
            }
            match self.channel.send_bounded_with_ack(out.bytes.clone(), SEND_WAIT).await {
                Ok(ticket) => {
                    let m = &self.metrics;
                    PositionMetrics::inc(&m.export_payloads_sent);
                    PositionMetrics::add(&m.export_fills_sent, out.counts.fills);
                    PositionMetrics::add(&m.export_matches_sent, out.counts.matches);
                    PositionMetrics::add(&m.export_pnl_sent, out.counts.pnl);
                    PositionMetrics::add(&m.export_history_sent, out.counts.history);
                    PositionMetrics::add(&m.export_marks_sent, out.counts.marks);
                    PositionMetrics::add(&m.export_lots_sent, out.counts.lots);
                    PositionMetrics::add(&m.export_targets_sent, out.counts.targets);
                    self.in_flight.push_back(InFlight {
                        out,
                        ticket: Some(ticket),
                        acked: false,
                    });
                }
                Err(e) => {
                    PositionMetrics::inc(&self.metrics.export_backpressure);
                    debug!("position.export: send.refused bytes={} err=\"{e}\"", out.bytes.len());
                    self.unsent = Some(out);
                    break;
                }
            }
        }
    }

    /// Collect acknowledgments, hand dropped payloads to the channel again, and move the cursors
    /// over the acknowledged payloads at the front.
    async fn settle(&mut self) {
        for f in self.in_flight.iter_mut().filter(|f| !f.acked) {
            let Some(ticket) = f.ticket.as_mut() else {
                continue;
            };
            match ticket.try_outcome() {
                None => {}
                Some(AckOutcome::Acked) => {
                    f.acked = true;
                    PositionMetrics::inc(&self.metrics.export_payloads_acked);
                }
                Some(outcome) => {
                    debug!(
                        "position.export: payload.dropped outcome={outcome:?} bytes={}",
                        f.out.bytes.len()
                    );
                    f.ticket = None;
                }
            }
        }
        // Payloads the channel dropped go out again, in their place.
        for f in self.in_flight.iter_mut().filter(|f| !f.acked && f.ticket.is_none()) {
            match self.channel.send_bounded_with_ack(f.out.bytes.clone(), SEND_WAIT).await {
                Ok(t) => {
                    f.ticket = Some(t);
                    PositionMetrics::inc(&self.metrics.export_payloads_resent);
                }
                Err(_) => {
                    PositionMetrics::inc(&self.metrics.export_backpressure);
                    break;
                }
            }
        }
        let mut moved = false;
        while self.in_flight.front().is_some_and(|f| f.acked) {
            let Some(f) = self.in_flight.pop_front() else {
                break;
            };
            match f.out.what {
                What::Fills { end, records } => {
                    self.acked.cursor.fills = Some(end);
                    self.acked.fills += records;
                    moved = true;
                }
                What::Eod {
                    market,
                    day,
                    revision,
                    last: true,
                } => {
                    self.acked.cursor.set_eod(market, day, revision);
                    moved = true;
                    info!(
                        "position.export: eod.acked market={} day={day} revision={revision}",
                        market.as_str()
                    );
                }
                What::Eod { .. } | What::Other => {}
            }
        }
        if moved {
            self.shared.publish(&self.acked);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pnl(node: &str, version: u64) -> PnlRecord {
        serde_json::from_value(serde_json::json!({
            "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": 0, "node_key": node, "version": version,
            "mark_kind": "none", "carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0",
            "realized": "0", "unrealized": "0", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0"
        }))
        .unwrap()
    }

    fn mark(ts_us: i64, px: &str) -> MarkRecord {
        serde_json::from_value(serde_json::json!({
            "trading_day": 20261030, "market": 2, "symbol": "600519", "mark": px, "kind": "last_trade", "ts_us": ts_us
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn history_beyond_its_bound_drops_the_oldest_and_figures_merge_by_node() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = dir.path().to_path_buf();
        cfg.data_export.enabled = true;
        // Nothing listens there: the exporter only buffers.
        cfg.data_export.addr = "127.0.0.1:1".into();
        cfg.data_export.history_buffer_max = 3;
        let metrics = Arc::new(PositionMetrics::default());
        let (_link, mut x, loops) = connect(&cfg, &ExportCursorRec::default(), 20261030, metrics.clone());

        let samples = (1..=5)
            .map(|i| HistoryRecord {
                as_of_us: i,
                pnl: pnl("T", 1),
            })
            .collect();
        x.absorb(ExportMsg::History(samples));
        assert_eq!(
            x.history.iter().map(|h| h.as_of_us).collect::<Vec<_>>(),
            vec![3, 4, 5],
            "the oldest go first"
        );
        assert_eq!(PositionMetrics::get(&metrics.export_history_dropped), 2);

        x.absorb(ExportMsg::Pnl {
            pnl: vec![pnl("T", 5), pnl("A|A0010000001", 4)],
            marks: vec![mark(20, "108")],
        });
        x.absorb(ExportMsg::Pnl {
            pnl: vec![pnl("T", 3)],
            marks: vec![mark(10, "107"), mark(30, "109")],
        });
        let versions: Vec<(String, u64)> = x.pnl.values().map(|r| (r.node_key.clone(), r.version)).collect();
        assert_eq!(
            versions,
            vec![("A|A0010000001".to_string(), 4), ("T".to_string(), 5)],
            "one record per node, the newest"
        );
        assert_eq!(x.marks.len(), 1);
        assert_eq!(x.marks.values().next().unwrap().mark, "109".parse().unwrap());
        assert_eq!(x.buffered(), 6);

        // Payloads respect max_batch_rows; the first record always fits.
        x.settings.max_batch_rows = 2;
        let out = x.next_outgoing().expect("a payload");
        let batch = PositionBatch::decode(&out.bytes).unwrap();
        assert_eq!((batch.pnl.len(), batch.marks.len()), (2, 0));
        assert_eq!((batch.service.as_str(), batch.boot_id), (SERVICE, x.boot_id));
        let out = x.next_outgoing().expect("the mark");
        assert_eq!(PositionBatch::decode(&out.bytes).unwrap().marks.len(), 1);
        let out = x.next_outgoing().expect("history");
        assert_eq!(PositionBatch::decode(&out.bytes).unwrap().history.len(), 2);
        for l in loops {
            l.abort();
        }
    }
}
