//! Batch writer: bounded queue, batched inserts, retries, and in-order acknowledgments.
//!
//! ```text
//! intake worker ─ push(unit) ─► queue: at most queue_capacity_rows rows received but not stored
//!                                 │ full: push waits → the listener stops reading → backpressure
//!                                 ▼
//! writer ─ collect units until batch_max_rows rows, or flush_interval_ms after the first one
//!        ─ LogStore::insert_batch, AuditStore::insert_batch, then the seven PositionStore tables
//!          (one transaction each)
//!        ─ rows the database rejected ─► dead-letter file
//!        ─ release the units' queue room and acknowledge them in queue order
//! ```
//!
//! # Units and acknowledgments
//!
//! A [`Unit`] is everything one K11 or K17 payload produced: its rows (log events, audit
//! records, or position records) and its acknowledgment ([`Ack`]).
//! A unit is never split across batches. Units are acknowledged in queue order, and only after
//! every row of their batch is stored or isolated into the dead-letter file. The queue room a
//! unit holds is released just before its acknowledgment, so the queue bounds the rows that are
//! received but not yet stored, wherever they are.
//!
//! # Failures
//!
//! | Error | Writer |
//! |---|---|
//! | transient | Retry with exponential backoff from [`RETRY_INITIAL`] to [`RETRY_MAX`]. After `[writer] max_retry_ms` the batch is offered to the [`Overflow`] (the spool); once it is there it is acknowledged and the writer is `spooling` |
//! | transient, spool full or failing | The state turns `holding` (`/ready` answers 503); the batch stays in memory, its acknowledgments stay held, and retries (database first, then spool) continue |
//! | transient, no spool attached | `holding` after `[writer] max_retry_ms`, as above, until the database takes the batch |
//! | permanent | Split the failing rows in halves until the rejected rows are isolated; those go to the dead-letter file (`db_rejected`) and the rest are stored |
//!
//! Each table is written in its own transaction, and progress is kept per table and per row
//! range, so a retry resumes where the failure happened and never repeats a committed part. The
//! queue counts rows of every table alike.
//!
//! # Spooling
//!
//! While spooling, a batch still gets one attempt at the database, and goes to the spool at once
//! if that attempt fails transiently: a known outage costs no further retry budget per batch.
//! The writer stops spooling when a batch is stored again, or when the database readiness signal
//! ([`WriterLinks::db_ready`]) turns `true`.
//!
//! # Shutdown
//!
//! When the pipeline raises the spool signal (after `[shutdown] grace_ms`), an attempt in progress
//! is abandoned and the current batch and every queued one go to the spool and are acknowledged.
//! A range whose statement was cut off may have been committed already; the spool replay then
//! counts it as duplicates.
//!
//! # Database turn
//!
//! The writer and the spool replayer take turns on the database through [`DbTurn`], a fair
//! (first come, first served) lock held for one store attempt or one replay chunk. When both
//! wait, they alternate, so live batches wait for at most one replay chunk.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use kunlun_common::backoff::ExponentialBackoff;
use kunlun_common::peer_down_throttle::{LogDecision, PeerDownThrottle, ThrottleConfig};
use kunlun_common::redundant_tcp_server::AckCommitter;
use serde::Serialize;
use tokio::sync::{mpsc, oneshot, watch, MutexGuard, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

use crate::config::WriterConfig;
use crate::db::pool::now_us;
use crate::log::dead_letter::{DeadLetterKind, DeadLetterRecord, DeadLetterWriter};
use crate::log::{LogStatus, Stores, WriterState};
use crate::metrics::DataMetrics;
use crate::store::audit::{AuditRow, AuditStore};
use crate::store::log::{LogRow, LogStore};
use crate::store::position::{
    FillRow, HistoryRow, LotRow, MarkRow, MatchRow, PnlRow, PositionRows, PositionStore, TargetEventRow, TABLES,
};
use crate::store::{InsertOutcome, StoreError};

/// First retry delay after a transient failure.
pub const RETRY_INITIAL: Duration = Duration::from_millis(50);
/// Retry delay cap; also the retry interval while holding.
pub const RETRY_MAX: Duration = Duration::from_secs(1);
/// Dead-letter reason of a row the database rejected.
pub const REASON_DB_REJECTED: &str = "db_rejected";

/// Failure reason recorded for a batch handed to the spool by the shutdown.
const SHUTDOWN_REASON: &str = "shutting down: the database did not take the batch within [shutdown] grace_ms";

/// Interval between failure logs while storing keeps failing.
const FAILURE_RELOG_INTERVAL: Duration = Duration::from_secs(30);
/// Failure length after which one ERROR is logged and further identical failures stay silent.
const FAILURE_ESCALATION: Duration = Duration::from_secs(300);

/// `[writer]` settings in the form the writer uses.
#[derive(Debug, Clone)]
pub struct WriterSettings {
    /// Rows after which a batch is written without waiting for `flush_interval`.
    pub batch_max_rows: usize,
    /// Longest wait between the first unit of a batch and its write.
    pub flush_interval: Duration,
    /// Retry time after which the writer reports `holding`.
    pub max_retry: Duration,
}

impl From<&WriterConfig> for WriterSettings {
    fn from(cfg: &WriterConfig) -> Self {
        Self {
            batch_max_rows: cfg.batch_max_rows.max(1),
            flush_interval: Duration::from_millis(cfg.flush_interval_ms.max(1)),
            max_retry: Duration::from_millis(cfg.max_retry_ms),
        }
    }
}

/// What the writer does once a unit's rows are stored.
pub enum Ack {
    /// Commit the K11 sequence number on its channel (cumulative ack).
    Channel {
        /// Committer of the payload's channel.
        committer: Arc<AckCommitter>,
        /// K11 sequence number.
        seq: u64,
    },
    /// Signal a waiting caller (tools and tests).
    Notify(oneshot::Sender<()>),
}

impl Ack {
    async fn complete(self) {
        match self {
            Ack::Channel { committer, seq } => {
                if let Err(e) = committer.commit(seq).await {
                    debug!("data.writer: commit.failed seq={seq} err=\"{e}\"");
                }
            }
            Ack::Notify(tx) => {
                let _ = tx.send(());
            }
        }
    }
}

/// Rows of one payload and its acknowledgment.
pub struct Unit {
    /// `log_event` rows.
    pub logs: Vec<LogRow>,
    /// `audit_event` rows.
    pub audits: Vec<AuditRow>,
    /// Rows of the position tables.
    pub position: PositionRows,
    /// Acknowledgment, completed once the rows are stored.
    pub ack: Ack,
}

impl Unit {
    /// Unit with log and audit rows.
    pub fn new(logs: Vec<LogRow>, audits: Vec<AuditRow>, ack: Ack) -> Self {
        Self {
            logs,
            audits,
            position: PositionRows::default(),
            ack,
        }
    }

    /// Unit with position rows.
    pub fn position(position: PositionRows, ack: Ack) -> Self {
        Self {
            logs: Vec::new(),
            audits: Vec::new(),
            position,
            ack,
        }
    }

    /// Unit without rows, acknowledged in turn (rejected payloads).
    pub fn empty(ack: Ack) -> Self {
        Self::new(Vec::new(), Vec::new(), ack)
    }

    /// Number of rows.
    pub fn rows(&self) -> usize {
        self.logs.len() + self.audits.len() + self.position.len()
    }
}

struct Queued {
    unit: Unit,
    _room: OwnedSemaphorePermit,
}

/// Sending half of the writer queue; the writer ends after this is dropped and the queue is empty.
pub struct QueueSender {
    tx: mpsc::UnboundedSender<Queued>,
    room: Arc<Semaphore>,
    capacity: usize,
}

/// Receiving half of the writer queue.
pub struct QueueReceiver {
    rx: mpsc::UnboundedReceiver<Queued>,
}

/// Writer queue whose room is accounted in `status`.
pub fn queue(status: &LogStatus) -> (QueueSender, QueueReceiver) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        QueueSender {
            tx,
            room: status.room(),
            capacity: status.queue_capacity_rows(),
        },
        QueueReceiver { rx },
    )
}

impl QueueSender {
    /// Queue `unit`, waiting while the queue lacks room for its rows. A unit takes room for at
    /// least one row (so that rejected payloads are bounded too) and at most the whole queue (so
    /// that a payload larger than the queue still passes, alone). Returns the unit when the
    /// writer is gone.
    pub async fn push(&self, unit: Unit) -> Result<(), Unit> {
        let need = unit.rows().clamp(1, self.capacity).min(u32::MAX as usize) as u32;
        let room = match self.room.clone().acquire_many_owned(need).await {
            Ok(r) => r,
            Err(_) => {
                return Err(unit);
            }
        };
        self.tx.send(Queued { unit, _room: room }).map_err(|e| e.0.unit)
    }
}

/// Destination for a batch the database could not take within `[writer] max_retry_ms`.
#[async_trait]
pub trait Overflow: Send + Sync {
    /// Keep `logs`, `audits`, and `position` durably; `Ok` means the batch may be acknowledged.
    async fn absorb(&self, logs: &[LogRow], audits: &[AuditRow], position: &PositionRows) -> Result<(), String>;
}

/// Fair lock that the writer and the spool replayer take for each piece of database work, so
/// that they alternate when both are waiting (see the module documentation).
#[derive(Debug, Clone, Default)]
pub struct DbTurn(Arc<tokio::sync::Mutex<()>>);

impl DbTurn {
    /// Wait for the turn; it lasts until the guard is dropped.
    pub async fn take(&self) -> MutexGuard<'_, ()> {
        self.0.lock().await
    }
}

/// How the writer reaches the spool and shares the database.
#[derive(Clone, Default)]
pub struct WriterLinks {
    /// Destination of batches the database cannot take in time; `None` holds them instead.
    pub overflow: Option<Arc<dyn Overflow>>,
    /// Turn shared with the spool replayer.
    pub turn: DbTurn,
    /// Database readiness (`true` while the stores can reach the pool); a change to `true` ends
    /// spooling. Without it, spooling ends with the next stored batch.
    pub db_ready: Option<watch::Receiver<bool>>,
}

/// A row type the writer stores.
pub(crate) trait Row: Serialize + Clone + Send + Sync {
    const KIND: DeadLetterKind;
    fn boot_id(&self) -> u64;
    fn service(&self) -> &str;
}

impl Row for LogRow {
    const KIND: DeadLetterKind = DeadLetterKind::LogEvent;
    fn boot_id(&self) -> u64 {
        self.boot_id
    }
    fn service(&self) -> &str {
        &self.service
    }
}

impl Row for AuditRow {
    const KIND: DeadLetterKind = DeadLetterKind::AuditEvent;
    fn boot_id(&self) -> u64 {
        self.boot_id
    }
    fn service(&self) -> &str {
        &self.service
    }
}

/// Position rows carry the identity of the batch they came in.
macro_rules! position_row {
    ($($row:ty => $kind:expr),* $(,)?) => {
        $(
            impl Row for $row {
                const KIND: DeadLetterKind = $kind;
                fn boot_id(&self) -> u64 {
                    self.boot_id
                }
                fn service(&self) -> &str {
                    &self.service
                }
            }
        )*
    };
}

position_row!(
    FillRow => DeadLetterKind::PositionFill,
    MatchRow => DeadLetterKind::PositionMatch,
    PnlRow => DeadLetterKind::PositionPnl,
    HistoryRow => DeadLetterKind::PositionPnlHistory,
    MarkRow => DeadLetterKind::PositionMark,
    LotRow => DeadLetterKind::PositionLotEod,
    TargetEventRow => DeadLetterKind::PositionTargetEvent,
);

/// The store of one row type.
#[async_trait]
pub(crate) trait RowSink<R: Row>: Send + Sync {
    async fn insert(&self, rows: &[R]) -> Result<InsertOutcome, StoreError>;
}

/// Each position table is one method of the position store.
macro_rules! position_sink {
    ($($row:ty => $method:ident),* $(,)?) => {
        $(
            #[async_trait]
            impl RowSink<$row> for Arc<dyn PositionStore> {
                async fn insert(&self, rows: &[$row]) -> Result<InsertOutcome, StoreError> {
                    self.$method(rows).await
                }
            }
        )*
    };
}

position_sink!(
    FillRow => insert_fills,
    MatchRow => insert_matches,
    PnlRow => upsert_pnl,
    HistoryRow => insert_history,
    MarkRow => upsert_marks,
    LotRow => insert_lots,
    TargetEventRow => insert_target_events,
);

#[async_trait]
impl RowSink<LogRow> for Arc<dyn LogStore> {
    async fn insert(&self, rows: &[LogRow]) -> Result<InsertOutcome, StoreError> {
        LogStore::insert_batch(self.as_ref(), rows).await
    }
}

#[async_trait]
impl RowSink<AuditRow> for Arc<dyn AuditStore> {
    async fn insert(&self, rows: &[AuditRow]) -> Result<InsertOutcome, StoreError> {
        AuditStore::insert_batch(self.as_ref(), rows).await
    }
}

/// Rows of one table in a batch, with the ranges still to store.
pub(crate) struct Part<R> {
    pub(crate) rows: Vec<R>,
    pub(crate) pending: VecDeque<Range<usize>>,
    pub(crate) outcome: InsertOutcome,
}

impl<R: Row> Part<R> {
    pub(crate) fn new() -> Self {
        Self {
            rows: Vec::new(),
            pending: VecDeque::new(),
            outcome: InsertOutcome::default(),
        }
    }

    /// Part of `rows`, all of them pending.
    pub(crate) fn of(rows: Vec<R>) -> Self {
        let mut part = Self { rows, ..Self::new() };
        part.arm();
        part
    }

    pub(crate) fn arm(&mut self) {
        self.pending.clear();
        if !self.rows.is_empty() {
            self.pending.push_back(0..self.rows.len());
        }
    }

    pub(crate) fn remaining(&self) -> Vec<R> {
        self.pending
            .iter()
            .flat_map(|r| self.rows[r.clone()].iter().cloned())
            .collect()
    }

    pub(crate) fn remaining_len(&self) -> usize {
        self.pending.iter().map(|r| r.len()).sum()
    }
}

/// Store what is left of `part`. Returns once every row is stored or isolated, or at the first
/// transient error with the failed range kept, so that the next call resumes there.
///
/// Cancel-safe: a range leaves `pending` only after its statement returned, so a call dropped
/// midway resumes with that range.
pub(crate) async fn flush_part<R: Row>(
    sink: &dyn RowSink<R>,
    part: &mut Part<R>,
    rejected: &mut Vec<DeadLetterRecord>,
    metrics: &DataMetrics,
) -> Result<(), StoreError> {
    while let Some(range) = part.pending.front().cloned() {
        match sink.insert(&part.rows[range.clone()]).await {
            Ok(o) => {
                part.pending.pop_front();
                part.outcome.add(o);
            }
            Err(e) if e.is_transient() => {
                return Err(e);
            }
            Err(e) => {
                part.pending.pop_front();
                DataMetrics::inc(&metrics.writer_rejections);
                if range.len() == 1 {
                    let row = &part.rows[range.start];
                    rejected.push(DeadLetterRecord::item(
                        now_us(),
                        REASON_DB_REJECTED,
                        e.to_string(),
                        R::KIND,
                        row.boot_id(),
                        row.service(),
                        row,
                    ));
                } else {
                    debug!("data.writer: batch.split rows={} err=\"{e}\"", range.len());
                    let mid = range.start + range.len() / 2;
                    part.pending.push_front(mid..range.end);
                    part.pending.push_front(range.start..mid);
                }
            }
        }
    }
    Ok(())
}

/// Rows of the seven position tables in a batch, each with its own progress.
pub(crate) struct PositionParts {
    pub(crate) fills: Part<FillRow>,
    pub(crate) matches: Part<MatchRow>,
    pub(crate) pnl: Part<PnlRow>,
    pub(crate) history: Part<HistoryRow>,
    pub(crate) marks: Part<MarkRow>,
    pub(crate) lots: Part<LotRow>,
    pub(crate) target_events: Part<TargetEventRow>,
}

impl PositionParts {
    pub(crate) fn new() -> Self {
        Self {
            fills: Part::new(),
            matches: Part::new(),
            pnl: Part::new(),
            history: Part::new(),
            marks: Part::new(),
            lots: Part::new(),
            target_events: Part::new(),
        }
    }

    /// Parts of `rows`, all pending.
    pub(crate) fn of(rows: PositionRows) -> Self {
        let PositionRows {
            fills,
            matches,
            pnl,
            history,
            marks,
            lots,
            target_events,
        } = rows;
        Self {
            fills: Part::of(fills),
            matches: Part::of(matches),
            pnl: Part::of(pnl),
            history: Part::of(history),
            marks: Part::of(marks),
            lots: Part::of(lots),
            target_events: Part::of(target_events),
        }
    }

    /// Move `rows` behind the rows already collected.
    pub(crate) fn append(&mut self, rows: &mut PositionRows) {
        self.fills.rows.append(&mut rows.fills);
        self.matches.rows.append(&mut rows.matches);
        self.pnl.rows.append(&mut rows.pnl);
        self.history.rows.append(&mut rows.history);
        self.marks.rows.append(&mut rows.marks);
        self.lots.rows.append(&mut rows.lots);
        self.target_events.rows.append(&mut rows.target_events);
    }

    pub(crate) fn arm(&mut self) {
        self.fills.arm();
        self.matches.arm();
        self.pnl.arm();
        self.history.arm();
        self.marks.arm();
        self.lots.arm();
        self.target_events.arm();
    }

    pub(crate) fn rows(&self) -> usize {
        self.fills.rows.len()
            + self.matches.rows.len()
            + self.pnl.rows.len()
            + self.history.rows.len()
            + self.marks.rows.len()
            + self.lots.rows.len()
            + self.target_events.rows.len()
    }

    pub(crate) fn remaining_len(&self) -> usize {
        self.fills.remaining_len()
            + self.matches.remaining_len()
            + self.pnl.remaining_len()
            + self.history.remaining_len()
            + self.marks.remaining_len()
            + self.lots.remaining_len()
            + self.target_events.remaining_len()
    }

    /// Rows not stored yet.
    pub(crate) fn remaining(&self) -> PositionRows {
        PositionRows {
            fills: self.fills.remaining(),
            matches: self.matches.remaining(),
            pnl: self.pnl.remaining(),
            history: self.history.remaining(),
            marks: self.marks.remaining(),
            lots: self.lots.remaining(),
            target_events: self.target_events.remaining(),
        }
    }

    pub(crate) fn clear_pending(&mut self) {
        self.fills.pending.clear();
        self.matches.pending.clear();
        self.pnl.pending.clear();
        self.history.pending.clear();
        self.marks.pending.clear();
        self.lots.pending.clear();
        self.target_events.pending.clear();
    }

    /// Outcome of each table, in the order of [`crate::store::position::TABLES`].
    pub(crate) fn outcomes(&self) -> [InsertOutcome; TABLES.len()] {
        [
            self.fills.outcome,
            self.matches.outcome,
            self.pnl.outcome,
            self.history.outcome,
            self.marks.outcome,
            self.lots.outcome,
            self.target_events.outcome,
        ]
    }

    /// Store what is left, table by table.
    async fn flush(
        &mut self,
        store: &Arc<dyn PositionStore>,
        rejected: &mut Vec<DeadLetterRecord>,
        metrics: &DataMetrics,
    ) -> Result<(), StoreError> {
        flush_part(store, &mut self.fills, rejected, metrics).await?;
        flush_part(store, &mut self.matches, rejected, metrics).await?;
        flush_part(store, &mut self.pnl, rejected, metrics).await?;
        flush_part(store, &mut self.history, rejected, metrics).await?;
        flush_part(store, &mut self.marks, rejected, metrics).await?;
        flush_part(store, &mut self.lots, rejected, metrics).await?;
        flush_part(store, &mut self.target_events, rejected, metrics).await
    }
}

/// One batch being stored.
pub(crate) struct Batch {
    pub(crate) logs: Part<LogRow>,
    pub(crate) audits: Part<AuditRow>,
    pub(crate) position: PositionParts,
    pub(crate) rejected: Vec<DeadLetterRecord>,
}

impl Batch {
    /// Batch of `logs`, `audits`, and `position`, all pending.
    pub(crate) fn of(logs: Vec<LogRow>, audits: Vec<AuditRow>, position: PositionRows) -> Self {
        Self {
            logs: Part::of(logs),
            audits: Part::of(audits),
            position: PositionParts::of(position),
            rejected: Vec::new(),
        }
    }

    /// Rows not stored yet.
    pub(crate) fn remaining_len(&self) -> usize {
        self.logs.remaining_len() + self.audits.remaining_len() + self.position.remaining_len()
    }

    /// Store what is left: the log part, the audit part, then the position tables.
    pub(crate) async fn flush(&mut self, stores: &Stores, metrics: &DataMetrics) -> Result<(), StoreError> {
        flush_part(&stores.log, &mut self.logs, &mut self.rejected, metrics).await?;
        flush_part(&stores.audit, &mut self.audits, &mut self.rejected, metrics).await?;
        self.position.flush(&stores.position, &mut self.rejected, metrics).await
    }

    /// Add the stored and duplicate counts of every table to the counters.
    pub(crate) fn count(&self, metrics: &DataMetrics) {
        DataMetrics::add(&metrics.log_inserted, self.logs.outcome.inserted);
        DataMetrics::add(&metrics.log_duplicates, self.logs.outcome.duplicates);
        DataMetrics::add(&metrics.audit_inserted, self.audits.outcome.inserted);
        DataMetrics::add(&metrics.audit_duplicates, self.audits.outcome.duplicates);
        metrics.record_position_outcomes(&self.position.outcomes());
    }
}

/// Write rejected rows to the dead-letter file; `who` names the caller in the log.
pub(crate) async fn write_rejected(
    who: &str,
    dead_letter: &Arc<DeadLetterWriter>,
    metrics: &DataMetrics,
    records: Vec<DeadLetterRecord>,
) {
    let n = records.len();
    let Some(detail) = records.first().map(|r| r.detail.clone()) else {
        return;
    };
    for r in &records {
        metrics.record_dead_letter(&r.reason);
        if r.kind.is_position() {
            DataMetrics::inc(&metrics.position_dead_letter);
        }
    }
    match dead_letter.append(records).await {
        Ok(path) => {
            warn!(
                "data.{who}: dead.letter rows={n} reason={REASON_DB_REJECTED} detail=\"{detail}\" path=\"{}\"",
                path.display()
            );
        }
        Err(e) => {
            DataMetrics::inc(&metrics.dead_letter_write_failed);
            error!("data.{who}: dead.letter.write.failed rows={n} reason={REASON_DB_REJECTED} detail=\"{detail}\" err=\"{e}\"");
        }
    }
}

/// How a batch left the writer.
enum Settled {
    /// Every row is in the database (or isolated into the dead-letter file).
    Stored,
    /// What was left went to the spool after the database failed with `reason`.
    Spooled { reason: String },
}

/// Resolves once `flag` is `true`; never when its sender is gone first.
async fn raised(flag: &mut watch::Receiver<bool>) {
    if flag.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Resolves when `ready` changes to `true`; never without a signal or once its sender is gone.
async fn ready_again(ready: &mut Option<watch::Receiver<bool>>) {
    let Some(rx) = ready.as_mut() else {
        return std::future::pending().await;
    };
    loop {
        if rx.changed().await.is_err() {
            return std::future::pending().await;
        }
        if *rx.borrow_and_update() {
            return;
        }
    }
}

/// The single writer task.
pub struct Writer {
    settings: WriterSettings,
    stores: Stores,
    dead_letter: Arc<DeadLetterWriter>,
    links: WriterLinks,
    spool_now: watch::Receiver<bool>,
    status: Arc<LogStatus>,
    metrics: Arc<DataMetrics>,
    throttle: PeerDownThrottle,
    /// Database failure that started spooling, while the writer is spooling.
    spooling: Option<String>,
}

impl Writer {
    /// Writer on `stores`. `links` attach the spool and the database turn; once `spool_now` turns
    /// `true` (shutdown), whatever is not stored goes to the spool without further attempts.
    pub fn new(
        settings: WriterSettings,
        stores: Stores,
        dead_letter: Arc<DeadLetterWriter>,
        links: WriterLinks,
        spool_now: watch::Receiver<bool>,
        status: Arc<LogStatus>,
        metrics: Arc<DataMetrics>,
    ) -> Self {
        Self {
            settings,
            stores,
            dead_letter,
            links,
            spool_now,
            status,
            metrics,
            throttle: PeerDownThrottle::with_config(ThrottleConfig {
                warn_relog_interval: FAILURE_RELOG_INTERVAL,
                escalation_threshold: FAILURE_ESCALATION,
            }),
            spooling: None,
        }
    }

    /// Store batches until the queue is closed and empty.
    pub async fn run(mut self, mut queue: QueueReceiver) {
        info!(
            "data.writer: start batch.rows={} flush.ms={} max.retry.ms={} spool={}",
            self.settings.batch_max_rows,
            self.settings.flush_interval.as_millis(),
            self.settings.max_retry.as_millis(),
            self.links.overflow.is_some()
        );
        loop {
            self.set_idle();
            let first = tokio::select! {
                q = queue.rx.recv() => q,
                _ = ready_again(&mut self.links.db_ready), if self.spooling.is_some() => {
                    self.leave_spooling("database ready");
                    continue;
                }
            };
            let Some(first) = first else {
                break;
            };
            let mut rows = first.unit.rows();
            let mut units = vec![first];
            let deadline = Instant::now() + self.settings.flush_interval;
            let mut closed = false;
            while rows < self.settings.batch_max_rows {
                match tokio::time::timeout_at(deadline, queue.rx.recv()).await {
                    Ok(Some(q)) => {
                        rows += q.unit.rows();
                        units.push(q);
                    }
                    Ok(None) => {
                        closed = true;
                        break;
                    }
                    Err(_) => {
                        break;
                    }
                }
            }
            self.process(units).await;
            if closed {
                break;
            }
        }
        self.status.set_writer(WriterState::Stopped, None);
        info!("data.writer: stop {}", self.metrics.writer_summary());
    }

    async fn process(&mut self, mut units: Vec<Queued>) {
        let began = Instant::now();
        let mut batch = Batch {
            logs: Part::new(),
            audits: Part::new(),
            position: PositionParts::new(),
            rejected: Vec::new(),
        };
        for q in &mut units {
            batch.logs.rows.append(&mut q.unit.logs);
            batch.audits.rows.append(&mut q.unit.audits);
            batch.position.append(&mut q.unit.position);
        }
        batch.logs.arm();
        batch.audits.arm();
        batch.position.arm();
        let rows = batch.logs.rows.len() + batch.audits.rows.len() + batch.position.rows();
        let mut spooled = false;
        if rows > 0 {
            if self.spooling.is_none() {
                self.status.set_writer(WriterState::Writing, None);
            }
            spooled = matches!(self.store(&mut batch, units.len()).await, Settled::Spooled { .. });
            batch.count(&self.metrics);
        }
        if !batch.rejected.is_empty() {
            write_rejected(
                "writer",
                &self.dead_letter,
                &self.metrics,
                std::mem::take(&mut batch.rejected),
            )
            .await;
        }
        if rows > 0 {
            self.metrics.record_batch(began.elapsed());
        }
        let n = units.len();
        for q in units {
            // The rows are stored or spooled, so their queue room is free before the sender hears
            // of it.
            let Queued { unit, _room: room } = q;
            drop(room);
            DataMetrics::inc(&self.metrics.ingest_committed);
            unit.ack.complete().await;
        }
        let position: InsertOutcome = batch
            .position
            .outcomes()
            .iter()
            .fold(InsertOutcome::default(), |mut acc, o| {
                acc.add(*o);
                acc
            });
        debug!(
            "data.writer: batch.done units={n} rows={rows} spooled={spooled} log.ins={} log.dup={} audit.ins={} audit.dup={} pos.ins={} pos.dup={} e.us={}",
            batch.logs.outcome.inserted,
            batch.logs.outcome.duplicates,
            batch.audits.outcome.inserted,
            batch.audits.outcome.duplicates,
            position.inserted,
            position.duplicates,
            began.elapsed().as_micros()
        );
    }

    /// Store `batch`, retrying transient failures. What is left goes to the overflow once the
    /// retry budget is spent, after a single failed attempt while spooling, and without any
    /// attempt once the shutdown raised the spool signal. Without an overflow, or while it refuses
    /// the batch, this keeps retrying for as long as it takes.
    async fn store(&mut self, batch: &mut Batch, units: usize) -> Settled {
        let began = Instant::now();
        let mut backoff = ExponentialBackoff::new(RETRY_INITIAL, RETRY_MAX);
        let mut held: Option<String> = None;
        let mut failures = 0u64;
        let settled = loop {
            let attempt = if self.draining() {
                Err(StoreError::Transient(SHUTDOWN_REASON.into()))
            } else {
                self.attempt(batch).await
            };
            let e = match attempt {
                Ok(()) => {
                    break Settled::Stored;
                }
                Err(e) => e,
            };
            failures += 1;
            DataMetrics::inc(&self.metrics.writer_retries);
            let reason = e.to_string();
            let left = batch.remaining_len();
            let delay = backoff.current();
            self.log_failure(left, failures, delay, &reason);
            let spent = began.elapsed() >= self.settings.max_retry;
            if let Some(overflow) = self.links.overflow.clone() {
                if self.spooling.is_some() || spent || self.draining() {
                    match overflow
                        .absorb(
                            &batch.logs.remaining(),
                            &batch.audits.remaining(),
                            &batch.position.remaining(),
                        )
                        .await
                    {
                        Ok(()) => {
                            batch.logs.pending.clear();
                            batch.audits.pending.clear();
                            batch.position.clear_pending();
                            break Settled::Spooled { reason };
                        }
                        Err(why) => {
                            if held.is_none() {
                                error!(
                                    "data.writer: holding rows={left} units={units} e.ms={} err=\"{reason}\" spool.err=\"{why}\" hint=\"the spool did not take the batch; acknowledgments are held and retries continue\"",
                                    began.elapsed().as_millis()
                                );
                            }
                            held = Some(format!("{reason}; the spool did not take the batch: {why}"));
                        }
                    }
                }
            } else if spent {
                if held.is_none() {
                    error!(
                        "data.writer: holding rows={left} units={units} e.ms={} err=\"{reason}\" hint=\"no spool is attached; acknowledgments are held and retries continue until the database takes the batch\"",
                        began.elapsed().as_millis()
                    );
                }
                held = Some(reason.clone());
            }
            match &held {
                Some(why) => self.status.set_writer(WriterState::Holding, Some(why.clone())),
                None => self.status.set_writer(WriterState::Retrying, Some(reason)),
            }
            self.pause(delay).await;
            backoff.advance();
        };
        match &settled {
            Settled::Stored => {
                if failures > 0 {
                    let downtime = self.throttle.on_success().map(|s| s.downtime_ms).unwrap_or(0);
                    info!(
                        "data.writer: store.recovered failures={failures} e.ms={} down.ms={downtime} held={}",
                        began.elapsed().as_millis(),
                        held.is_some()
                    );
                }
                if self.spooling.is_some() {
                    self.leave_spooling("batch stored");
                }
            }
            Settled::Spooled { reason } => {
                if self.spooling.is_none() {
                    warn!(
                        "data.writer: spooling.on units={units} e.ms={} err=\"{reason}\" hint=\"batches go to the spool and are acknowledged; the spool is replayed once the database is ready\"",
                        began.elapsed().as_millis()
                    );
                    if let Some(rx) = self.links.db_ready.as_mut() {
                        rx.borrow_and_update();
                    }
                }
                self.spooling = Some(reason.clone());
            }
        }
        settled
    }

    /// One attempt at what is left of `batch`, holding the database turn. With a spool attached,
    /// the spool signal of the shutdown cuts the attempt short.
    async fn attempt(&self, batch: &mut Batch) -> Result<(), StoreError> {
        let stores = &self.stores;
        let metrics = &self.metrics;
        let turn = &self.links.turn;
        let work = async move {
            let _turn = turn.take().await;
            batch.flush(stores, metrics).await
        };
        if self.links.overflow.is_none() {
            return work.await;
        }
        let mut spool_now = self.spool_now.clone();
        tokio::select! {
            r = work => r,
            _ = raised(&mut spool_now) => Err(StoreError::Transient(SHUTDOWN_REASON.into())),
        }
    }

    /// Wait `delay` before the next attempt; the spool signal ends the wait early.
    async fn pause(&self, delay: Duration) {
        if self.links.overflow.is_none() || self.draining() {
            tokio::time::sleep(delay).await;
            return;
        }
        let mut spool_now = self.spool_now.clone();
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = raised(&mut spool_now) => {}
        }
    }

    /// Whether the shutdown sends everything to the spool.
    fn draining(&self) -> bool {
        self.links.overflow.is_some() && *self.spool_now.borrow()
    }

    fn log_failure(&mut self, rows: usize, attempt: u64, delay: Duration, reason: &str) {
        match self.throttle.on_failure() {
            LogDecision::Warn { suppressed_since_last } => {
                warn!(
                    "data.writer: store.failed rows={rows} attempt={attempt} retry.ms={} spooling={} suppressed={suppressed_since_last} err=\"{reason}\"",
                    delay.as_millis(),
                    self.spooling.is_some()
                );
            }
            LogDecision::Escalate {
                down_for_ms,
                suppressed,
            } => {
                error!("data.writer: store.failing.persistent rows={rows} down.for.ms={down_for_ms} suppressed={suppressed} err=\"{reason}\"");
            }
            LogDecision::Suppress => {}
        }
    }

    fn set_idle(&self) {
        match &self.spooling {
            Some(reason) => self.status.set_writer(WriterState::Spooling, Some(reason.clone())),
            None => self.status.set_writer(WriterState::Idle, None),
        }
    }

    fn leave_spooling(&mut self, cause: &str) {
        self.spooling = None;
        info!("data.writer: spooling.off cause=\"{cause}\"");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use kunlun_common::data_log::LogLevel;

    use super::*;
    use crate::log::dead_letter::read_all;
    use crate::store::memory::{FaultMode, FaultyStore, MemoryStore};

    fn log_row(seq: u64) -> LogRow {
        LogRow {
            boot_id: 5,
            seq,
            ts_us: 1_767_600_000_000_000,
            received_us: 1_767_600_000_000_001,
            service: "account".into(),
            instance_id: None,
            source: "account_order".into(),
            level: LogLevel::Info,
            text: format!("event {seq}"),
            context: None,
            truncated: false,
            full_account: None,
            session_id: None,
            order_id: Some(seq),
        }
    }

    fn audit_row(seq: u64) -> AuditRow {
        AuditRow {
            boot_id: 5,
            seq,
            ts_us: 1_767_600_000_000_000,
            received_us: 1_767_600_000_000_001,
            service: "account".into(),
            kind: "order_accepted".into(),
            full_account: None,
            session_id: None,
            order_id: Some(seq),
            detail_json: None,
        }
    }

    fn logs(range: Range<u64>) -> Vec<LogRow> {
        range.map(log_row).collect()
    }

    struct Harness {
        tx: Option<QueueSender>,
        task: tokio::task::JoinHandle<()>,
        status: Arc<LogStatus>,
        metrics: Arc<DataMetrics>,
        store: Arc<FaultyStore<MemoryStore>>,
        spool_now: watch::Sender<bool>,
        db_ready: watch::Sender<bool>,
        _dir: tempfile::TempDir,
        dead_letter_root: std::path::PathBuf,
    }

    impl Harness {
        fn start(capacity: usize, settings: WriterSettings, overflow: Option<Arc<dyn Overflow>>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("dead-letter");
            let status = LogStatus::new(capacity);
            status.set_listening(Some("127.0.0.1:9110".parse().unwrap()));
            let metrics = Arc::new(DataMetrics::default());
            let store = Arc::new(FaultyStore::new(Arc::new(MemoryStore::new(true))));
            let (tx, rx) = queue(&status);
            let (spool_now, spool_rx) = watch::channel(false);
            let (db_ready, ready_rx) = watch::channel(false);
            let links = WriterLinks {
                overflow,
                turn: DbTurn::default(),
                db_ready: Some(ready_rx),
            };
            let writer = Writer::new(
                settings,
                Stores::shared(store.clone()),
                Arc::new(DeadLetterWriter::new(root.clone())),
                links,
                spool_rx,
                status.clone(),
                metrics.clone(),
            );
            let task = tokio::spawn(writer.run(rx));
            Self {
                tx: Some(tx),
                task,
                status,
                metrics,
                store,
                spool_now,
                db_ready,
                _dir: dir,
                dead_letter_root: root,
            }
        }

        async fn push(&self, logs: Vec<LogRow>, audits: Vec<AuditRow>) -> oneshot::Receiver<()> {
            let (ack, rx) = oneshot::channel();
            if self
                .tx
                .as_ref()
                .unwrap()
                .push(Unit::new(logs, audits, Ack::Notify(ack)))
                .await
                .is_err()
            {
                panic!("writer is gone");
            }
            rx
        }

        async fn stop(mut self) {
            drop(self.tx.take());
            tokio::time::timeout(Duration::from_secs(5), &mut self.task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(self.status.writer_state(), WriterState::Stopped);
        }
    }

    fn settings(batch_max_rows: usize, flush_ms: u64, max_retry_ms: u64) -> WriterSettings {
        WriterSettings {
            batch_max_rows,
            flush_interval: Duration::from_millis(flush_ms),
            max_retry: Duration::from_millis(max_retry_ms),
        }
    }

    async fn acked(rx: oneshot::Receiver<()>) {
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("acknowledged in time")
            .expect("acknowledged");
    }

    /// Wait until `cond` holds.
    async fn eventually(what: &str, cond: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !cond() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    #[tokio::test]
    async fn rows_are_stored_before_their_unit_is_acknowledged() {
        let h = Harness::start(1_000, settings(10, 20, 1_000), None);
        let mut acks = Vec::new();
        for i in 0..6u64 {
            acks.push((i, h.push(logs(i * 4 + 1..i * 4 + 5), vec![audit_row(1_000 + i)]).await));
        }
        for (i, rx) in acks {
            acked(rx).await;
            let stored = h.store.inner().log_rows();
            for seq in i * 4 + 1..i * 4 + 5 {
                assert!(
                    stored.iter().any(|r| r.seq == seq),
                    "row {seq} stored before its acknowledgment"
                );
            }
        }
        assert_eq!(h.store.inner().log_count(), 24);
        assert_eq!(h.store.inner().audit_count(), 6);
        assert_eq!(DataMetrics::get(&h.metrics.log_inserted), 24);
        assert_eq!(DataMetrics::get(&h.metrics.audit_inserted), 6);
        assert_eq!(DataMetrics::get(&h.metrics.ingest_committed), 6);
        assert!(
            DataMetrics::get(&h.metrics.writer_batches) >= 3,
            "batches of at most about 10 rows"
        );
        assert_eq!(h.status.queue_rows(), 0);

        // A resend is counted as duplicates and acknowledged.
        acked(h.push(logs(1..5), Vec::new()).await).await;
        assert_eq!(DataMetrics::get(&h.metrics.log_duplicates), 4);
        assert_eq!(h.store.inner().log_count(), 24);
        h.stop().await;
    }

    #[tokio::test]
    async fn a_partial_batch_waits_at_most_the_flush_interval() {
        let h = Harness::start(1_000, settings(500, 100, 1_000), None);
        let began = std::time::Instant::now();
        acked(h.push(logs(1..3), Vec::new()).await).await;
        let waited = began.elapsed();
        assert!(waited >= Duration::from_millis(90), "{waited:?}");
        assert!(waited < Duration::from_secs(2), "{waited:?}");
        // Units without rows are acknowledged in turn.
        let (ack, rx) = oneshot::channel();
        assert!(h.tx.as_ref().unwrap().push(Unit::empty(Ack::Notify(ack))).await.is_ok());
        acked(rx).await;
        h.stop().await;
    }

    #[tokio::test]
    async fn transient_failures_hold_the_acknowledgment_until_the_store_recovers() {
        let h = Harness::start(1_000, settings(100, 10, 150), None);
        h.store.set_mode(FaultMode::Transient);
        let mut rx = h.push(logs(1..11), Vec::new()).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(rx.try_recv().is_err(), "not acknowledged while the store fails");
        assert_eq!(h.status.writer_state(), WriterState::Holding);
        assert!(!h.status.is_ready());
        assert!(h.status.not_ready_reason().unwrap().contains("injected fault"));
        assert_eq!(h.status.queue_rows(), 10);
        assert_eq!(h.store.inner().log_count(), 0);
        assert!(DataMetrics::get(&h.metrics.writer_retries) >= 3);

        h.store.set_mode(FaultMode::Healthy);
        acked(rx).await;
        assert_eq!(h.store.inner().log_count(), 10);
        assert_eq!(h.status.queue_rows(), 0);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(h.status.writer_state(), WriterState::Idle);
        h.stop().await;
    }

    #[tokio::test]
    async fn rejected_rows_are_isolated_and_dead_lettered() {
        let h = Harness::start(1_000, settings(100, 10, 1_000), None);
        h.store.poison(5, 7);
        h.store.poison(5, 31);
        h.store.poison(5, 1_002);
        acked(h.push(logs(1..51), vec![audit_row(1_001), audit_row(1_002)]).await).await;
        let stored: Vec<u64> = h.store.inner().log_rows().iter().map(|r| r.seq).collect();
        assert_eq!(stored.len(), 48);
        assert!(!stored.contains(&7) && !stored.contains(&31));
        assert_eq!(h.store.inner().audit_count(), 1);
        let dead = read_all(&h.dead_letter_root).unwrap();
        assert_eq!(dead.len(), 3);
        assert!(dead.iter().all(|d| d.reason == REASON_DB_REJECTED));
        assert_eq!(dead.iter().filter(|d| d.kind == DeadLetterKind::LogEvent).count(), 2);
        let audit = dead.iter().find(|d| d.kind == DeadLetterKind::AuditEvent).unwrap();
        assert_eq!(audit.item.as_ref().unwrap()["seq"], 1_002);
        assert_eq!(audit.boot_id, Some(5));
        assert_eq!(DataMetrics::get(&h.metrics.dead_letter), 3);
        assert!(DataMetrics::get(&h.metrics.writer_rejections) >= 3);
        h.stop().await;
    }

    #[derive(Default)]
    struct Collect {
        rows: Mutex<usize>,
        refuse: std::sync::atomic::AtomicBool,
    }

    impl Collect {
        fn rows(&self) -> usize {
            *self.rows.lock().unwrap()
        }

        fn refuse(&self, on: bool) {
            self.refuse.store(on, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[async_trait]
    impl Overflow for Collect {
        async fn absorb(&self, logs: &[LogRow], audits: &[AuditRow], position: &PositionRows) -> Result<(), String> {
            if self.refuse.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("spool is full".into());
            }
            *self.rows.lock().unwrap() += logs.len() + audits.len() + position.len();
            Ok(())
        }
    }

    #[tokio::test]
    async fn an_overflow_takes_the_batch_after_the_retry_budget_and_later_ones_at_once() {
        let overflow = Arc::new(Collect::default());
        let h = Harness::start(1_000, settings(100, 10, 2_000), Some(overflow.clone()));
        h.store.set_mode(FaultMode::Transient);
        let began = std::time::Instant::now();
        acked(h.push(logs(1..6), vec![audit_row(9)]).await).await;
        assert!(
            began.elapsed() >= Duration::from_millis(2_000),
            "the first batch spends the retry budget"
        );
        assert_eq!(overflow.rows(), 6);
        assert_eq!(h.store.inner().log_count(), 0);
        eventually("spooling", || h.status.writer_state() == WriterState::Spooling).await;
        assert!(h.status.is_ready(), "spooling alone does not make the service unready");

        // While spooling, a batch gets one attempt and then goes to the spool.
        let calls = h.store.calls();
        let began = std::time::Instant::now();
        acked(h.push(logs(6..10), Vec::new()).await).await;
        assert!(
            began.elapsed() < Duration::from_millis(1_000),
            "no second retry budget: {:?}",
            began.elapsed()
        );
        assert_eq!(overflow.rows(), 10);
        assert_eq!(h.store.calls(), calls + 1);

        // The next stored batch ends spooling.
        h.store.set_mode(FaultMode::Healthy);
        acked(h.push(logs(10..12), Vec::new()).await).await;
        assert_eq!(h.store.inner().log_count(), 2);
        eventually("idle", || h.status.writer_state() == WriterState::Idle).await;
        h.stop().await;
    }

    #[tokio::test]
    async fn spooling_ends_when_the_database_turns_ready() {
        let overflow = Arc::new(Collect::default());
        let h = Harness::start(1_000, settings(100, 10, 300), Some(overflow.clone()));
        h.store.set_mode(FaultMode::Transient);
        acked(h.push(logs(1..3), Vec::new()).await).await;
        eventually("spooling", || h.status.writer_state() == WriterState::Spooling).await;
        assert!(h.status.snapshot().writer.reason.unwrap().contains("injected fault"));
        h.db_ready.send(true).unwrap();
        eventually("idle", || h.status.writer_state() == WriterState::Idle).await;
        // Out of spooling, a failing batch spends the retry budget again.
        let began = std::time::Instant::now();
        acked(h.push(logs(3..5), Vec::new()).await).await;
        assert!(began.elapsed() >= Duration::from_millis(300), "{:?}", began.elapsed());
        assert_eq!(overflow.rows(), 4);
        h.store.set_mode(FaultMode::Healthy);
        h.stop().await;
    }

    #[tokio::test]
    async fn a_refusing_overflow_holds_the_acknowledgments() {
        let overflow = Arc::new(Collect::default());
        overflow.refuse(true);
        let h = Harness::start(1_000, settings(100, 10, 100), Some(overflow.clone()));
        h.store.set_mode(FaultMode::Transient);
        let mut rx = h.push(logs(1..11), Vec::new()).await;
        eventually("holding", || h.status.writer_state() == WriterState::Holding).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            rx.try_recv().is_err(),
            "neither the database nor the spool took the batch"
        );
        assert_eq!(h.status.writer_state(), WriterState::Holding);
        assert!(!h.status.is_ready());
        let reason = h.status.not_ready_reason().unwrap();
        assert!(
            reason.contains("spool did not take") && reason.contains("spool is full"),
            "{reason}"
        );
        assert_eq!(h.status.queue_rows(), 10);
        // Once the spool has room again, the held batch goes there.
        overflow.refuse(false);
        acked(rx).await;
        assert_eq!(overflow.rows(), 10);
        assert_eq!(h.status.queue_rows(), 0);
        h.store.set_mode(FaultMode::Healthy);
        h.stop().await;
    }

    #[tokio::test]
    async fn the_spool_signal_sends_what_is_left_to_the_spool() {
        let overflow = Arc::new(Collect::default());
        let h = Harness::start(1_000, settings(4, 10, 60_000), Some(overflow.clone()));
        // A database that hangs: the attempt in progress is abandoned.
        h.store.set_mode(FaultMode::Slow(Duration::from_secs(30)));
        let first = h.push(logs(1..5), Vec::new()).await;
        let second = h.push(logs(5..9), Vec::new()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let calls = h.store.calls();
        let began = std::time::Instant::now();
        h.spool_now.send(true).unwrap();
        acked(first).await;
        acked(second).await;
        assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
        assert_eq!(overflow.rows(), 8);
        assert_eq!(h.store.calls(), calls, "no further attempt after the signal");
        assert_eq!(h.store.inner().log_count(), 0);
        h.stop().await;
    }

    #[tokio::test]
    async fn without_an_overflow_the_spool_signal_changes_nothing() {
        let h = Harness::start(1_000, settings(100, 10, 50), None);
        h.store.set_mode(FaultMode::Transient);
        let mut rx = h.push(logs(1..3), Vec::new()).await;
        h.spool_now.send(true).unwrap();
        eventually("holding", || h.status.writer_state() == WriterState::Holding).await;
        assert!(rx.try_recv().is_err());
        h.store.set_mode(FaultMode::Healthy);
        acked(rx).await;
        h.stop().await;
    }

    fn pnl_row(node: &str, version: u64) -> PnlRow {
        let mut rows = crate::store::position::test_rows(5, 1);
        let mut row = rows.pnl.remove(0);
        row.record.node_key = format!("S|A0010000001|{node}|0");
        row.record.symbol = Some(node.to_string());
        row.record.version = version;
        row
    }

    #[tokio::test]
    async fn position_rows_are_stored_per_table_before_their_unit_is_acknowledged() {
        let h = Harness::start(1_000, settings(100, 10, 1_000), None);
        let tx = h.tx.as_ref().unwrap();
        let (ack, rx) = oneshot::channel();
        let rows = crate::store::position::test_rows(5, 1);
        assert!(tx.push(Unit::position(rows.clone(), Ack::Notify(ack))).await.is_ok());
        acked(rx).await;
        assert_eq!(h.store.inner().position_rows(), rows, "every table stored");
        assert_eq!(DataMetrics::get(&h.metrics.position_inserted[0]), 1);
        assert_eq!(h.metrics.position_totals(), (7, 0));

        // A resend is duplicates everywhere; an older PnL version leaves the newer one in place.
        let (ack, rx) = oneshot::channel();
        assert!(tx.push(Unit::position(rows.clone(), Ack::Notify(ack))).await.is_ok());
        acked(rx).await;
        assert_eq!(h.metrics.position_totals(), (7, 7));
        let newer = PositionRows {
            pnl: vec![pnl_row("600519", 10), pnl_row("600519", 30), pnl_row("600519", 20)],
            ..PositionRows::default()
        };
        let (ack, rx) = oneshot::channel();
        assert!(tx.push(Unit::position(newer, Ack::Notify(ack))).await.is_ok());
        acked(rx).await;
        let stored = h.store.inner().position_rows().pnl;
        assert_eq!(stored.len(), 1);
        assert_eq!(
            stored[0].record.version, 30,
            "the newest version wins whatever the order"
        );

        // A row the database rejects is isolated; the other rows of its table are stored.
        h.store.poison_position("20261030|2|3|S|A0010000001|000002|0|CNY");
        let two = PositionRows {
            pnl: vec![pnl_row("000001", 40), pnl_row("000002", 40), pnl_row("000003", 40)],
            ..PositionRows::default()
        };
        let (ack, rx) = oneshot::channel();
        assert!(tx.push(Unit::position(two, Ack::Notify(ack))).await.is_ok());
        acked(rx).await;
        assert_eq!(h.store.inner().position_rows().pnl.len(), 3);
        let dead = read_all(&h.dead_letter_root).unwrap();
        assert_eq!(dead.len(), 1);
        assert_eq!(dead[0].kind, DeadLetterKind::PositionPnl);
        assert_eq!(dead[0].reason, REASON_DB_REJECTED);
        assert_eq!(dead[0].boot_id, Some(5));
        assert_eq!(DataMetrics::get(&h.metrics.position_dead_letter), 1);

        // So is a target event; the events next to it are stored.
        h.store.poison_position("A0010000001|2|600519|3|0");
        let event = |rev: u32| {
            let mut row = crate::store::position::test_rows(5, 2).target_events.remove(0);
            row.record.rev = rev;
            row.record.base_rev = rev - 1;
            row
        };
        let events = PositionRows {
            target_events: vec![event(2), event(3), event(4)],
            ..PositionRows::default()
        };
        let (ack, rx) = oneshot::channel();
        assert!(tx.push(Unit::position(events, Ack::Notify(ack))).await.is_ok());
        acked(rx).await;
        let revs: Vec<u32> = h
            .store
            .inner()
            .position_rows()
            .target_events
            .iter()
            .map(|r| r.record.rev)
            .collect();
        assert_eq!(revs, [1, 2, 4]);
        let dead = read_all(&h.dead_letter_root).unwrap();
        assert_eq!(dead.len(), 2);
        assert_eq!(
            (dead[1].kind, dead[1].item.as_ref().unwrap()["rev"].as_u64()),
            (DeadLetterKind::PositionTargetEvent, Some(3))
        );
        assert_eq!(DataMetrics::get(&h.metrics.position_dead_letter), 2);
        h.stop().await;
    }

    #[tokio::test]
    async fn position_rows_go_to_the_overflow_with_the_others() {
        let overflow = Arc::new(Collect::default());
        let h = Harness::start(1_000, settings(100, 10, 100), Some(overflow.clone()));
        h.store.set_mode(FaultMode::Transient);
        let tx = h.tx.as_ref().unwrap();
        let (ack, rx) = oneshot::channel();
        assert!(tx
            .push(Unit::position(
                crate::store::position::test_rows(5, 1),
                Ack::Notify(ack)
            ))
            .await
            .is_ok());
        let logs_ack = h.push(logs(1..3), Vec::new()).await;
        acked(rx).await;
        acked(logs_ack).await;
        assert_eq!(overflow.rows(), 9);
        assert_eq!(h.store.inner().position_count(), 0);
        h.store.set_mode(FaultMode::Healthy);
        h.stop().await;
    }

    #[tokio::test]
    async fn queue_room_bounds_the_rows_not_yet_stored() {
        let h = Harness::start(10, settings(100, 5, 1_000), None);
        h.store.set_mode(FaultMode::Slow(Duration::from_millis(300)));
        let first = h.push(logs(1..9), Vec::new()).await;
        assert_eq!(h.status.queue_rows(), 8);
        // 8 + 5 rows do not fit in 10: the second push waits for the first batch.
        let tx = h.tx.as_ref().unwrap();
        let (ack, second) = oneshot::channel();
        let blocked = tokio::time::timeout(
            Duration::from_millis(100),
            tx.push(Unit::new(logs(9..14), Vec::new(), Ack::Notify(ack))),
        )
        .await;
        assert!(blocked.is_err(), "push waits while the queue is full");
        drop(second);
        acked(first).await;
        // A unit larger than the queue passes on its own.
        h.store.set_mode(FaultMode::Healthy);
        acked(h.push(logs(20..45), Vec::new()).await).await;
        assert_eq!(h.store.inner().log_count(), 33);
        assert_eq!(h.status.queue_rows(), 0);
        h.stop().await;
    }
}
