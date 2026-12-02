//! K11 log and audit intake and K17 position intake: listener, worker, batch writer, spool,
//! replay, retention, and dead-letter file.
//!
//! ```text
//! services ── RedundantChannel "data_log" ─────────┐
//! position ── RedundantChannel "position_data" ────┤
//! gateway  ── RedundantChannel "gateway_data" ─────┴─► redundant_tcp_server [ingest] bind
//!                                                │ envelopes, sequencing, cumulative acks
//!                                                ▼
//!                                  intake worker (one, in arrival order)
//!                                    0x11 DataQuery ──► crate::query (answered by its own task)
//!                                    0x18 SystemStore ──► crate::system_store (its own task)
//!                                    allow-list → route by the first byte (0x10 LogBatch,
//!                                    0x13 PositionBatch) → decode → validate → truncate
//!                                    rejected input ──► dead-letter file
//!                                                │ unit = rows + acknowledgment
//!                                                ▼
//!                                  writer queue (≤ [ingest] queue_capacity_rows rows)
//!                                                ▼
//!                                  writer: batch → LogStore / AuditStore / PositionStore → ack in order
//!                                    database failing past [writer] max_retry_ms
//!                                      └► spool (JSONL + fsync, ≤ [spool] max_bytes) → ack
//!                                                ▼ database ready again
//!                                  replayer: spool files → the same stores → delete file
//!
//!                                  retention: old rows (batched purge, SQLite vacuum) and old
//!                                             dead-letter directories
//! ```
//!
//! A payload is acknowledged only after its rows are stored, spooled, or written to the
//! dead-letter file, so everything a sender has not seen acknowledged is resent after a
//! reconnect, and the `(boot_id, seq)` key (for position records, their natural key and
//! version) turns the resend, and any repeated replay, into duplicates that are skipped.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`intake`] | Sequential worker: allow-list, decoding, item validation, truncation |
//! | [`writer`] | Bounded queue, batching, retries, isolation of rejected rows, spooling, acknowledgments |
//! | [`spool`] | Size-capped JSONL files that take batches while the database is unavailable |
//! | [`replay`] | Stores the spool once the database is ready, oldest file first |
//! | [`retention`] | Deletes old rows and old dead-letter directories |
//! | [`dead_letter`] | Append-only JSONL file of rejected input |
//!
//! [`LogPipeline`] assembles the listener, worker, and writer; [`LogStatus`] carries their state
//! to `/ready` and `/metrics`. The replayer and retention run as their own tasks next to it.

pub mod dead_letter;
pub mod intake;
pub mod replay;
pub mod retention;
pub mod spool;
pub mod writer;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use serde::Serialize;
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{info, warn};

use crate::config::{DataConfig, LABEL_LOG};
use crate::db::pool::PoolHandle;
use crate::log::dead_letter::{DeadLetterWriter, DEAD_LETTER_DIR};
use crate::log::intake::IntakeWorker;
use crate::log::writer::{Writer, WriterLinks, WriterSettings};
use crate::metrics::DataMetrics;
use crate::query::QueryService;
use crate::store::audit::{AuditStore, SqlAuditStore};
use crate::store::log::{LogStore, SqlLogStore};
use crate::store::position::{PositionStore, SqlPositionStore};
use crate::system_store::SystemStore;

/// Payloads buffered between the listener and the worker; when full, the listener stops reading.
pub const INBOUND_CAPACITY: usize = 32;

/// Shortest time the writer gets after `[shutdown] grace_ms` to put what is left into the spool.
pub const SHUTDOWN_SPOOL_BUDGET: Duration = Duration::from_secs(2);

/// How often the listener task checks that the accept loop is still running.
const LISTENER_CHECK_INTERVAL: Duration = Duration::from_millis(500);

/// Writer state, as shown in `/ready`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WriterState {
    /// Not running (before start and after shutdown).
    Stopped = 0,
    /// Waiting for rows.
    Idle = 1,
    /// Storing a batch.
    Writing = 2,
    /// The last attempt failed transiently; retrying within `[writer] max_retry_ms`.
    Retrying = 3,
    /// Failing for longer than `[writer] max_retry_ms` with no spool to take the batch (none
    /// attached, full, or failing); acknowledgments are held.
    Holding = 4,
    /// The database is failing and batches go to the spool, where they are acknowledged.
    Spooling = 5,
}

impl WriterState {
    /// Name used in logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            WriterState::Stopped => "stopped",
            WriterState::Idle => "idle",
            WriterState::Writing => "writing",
            WriterState::Retrying => "retrying",
            WriterState::Holding => "holding",
            WriterState::Spooling => "spooling",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => WriterState::Idle,
            2 => WriterState::Writing,
            3 => WriterState::Retrying,
            4 => WriterState::Holding,
            5 => WriterState::Spooling,
            _ => WriterState::Stopped,
        }
    }
}

/// Live state of the listener, the writer, and the writer queue.
#[derive(Debug)]
pub struct LogStatus {
    listening: AtomicBool,
    addr: Mutex<Option<SocketAddr>>,
    writer: AtomicU8,
    reason: Mutex<Option<String>>,
    room: Arc<Semaphore>,
    capacity: usize,
}

impl LogStatus {
    /// Stopped state with a queue of `queue_capacity_rows` rows.
    pub fn new(queue_capacity_rows: usize) -> Arc<Self> {
        let capacity = queue_capacity_rows.clamp(1, Semaphore::MAX_PERMITS);
        Arc::new(Self {
            listening: AtomicBool::new(false),
            addr: Mutex::new(None),
            writer: AtomicU8::new(WriterState::Stopped as u8),
            reason: Mutex::new(None),
            room: Arc::new(Semaphore::new(capacity)),
            capacity,
        })
    }

    /// Whether the K11 listener accepts connections.
    pub fn is_listening(&self) -> bool {
        self.listening.load(Ordering::Acquire)
    }

    /// Writer state.
    pub fn writer_state(&self) -> WriterState {
        WriterState::from_u8(self.writer.load(Ordering::Acquire))
    }

    /// Rows received and not yet stored (queued or in the batch being written).
    pub fn queue_rows(&self) -> usize {
        self.capacity.saturating_sub(self.room.available_permits())
    }

    /// Queue capacity in rows.
    pub fn queue_capacity_rows(&self) -> usize {
        self.capacity
    }

    /// Ready to take log input: listening, and the writer neither stopped nor holding. A spooling
    /// writer still takes input (the database state makes `/ready` answer 503 then).
    pub fn is_ready(&self) -> bool {
        self.is_listening() && !matches!(self.writer_state(), WriterState::Stopped | WriterState::Holding)
    }

    /// Why [`Self::is_ready`] is false, if it is.
    pub fn not_ready_reason(&self) -> Option<String> {
        if !self.is_listening() {
            return Some("the K11 listener is not running".into());
        }
        match self.writer_state() {
            WriterState::Stopped => Some("the writer is not running".into()),
            WriterState::Holding => Some(format!(
                "the writer is holding acknowledgments: {}",
                self.lock_reason()
                    .clone()
                    .unwrap_or_else(|| "storing keeps failing".into())
            )),
            _ => None,
        }
    }

    /// Snapshot for `/ready`.
    pub fn snapshot(&self) -> LogStatusSnapshot {
        LogStatusSnapshot {
            ingest: IngestSnapshot {
                listening: self.is_listening(),
                addr: self
                    .addr
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .map(|a| a.to_string()),
            },
            writer: WriterSnapshot {
                state: self.writer_state(),
                reason: self.lock_reason().clone(),
                queue_rows: self.queue_rows(),
                queue_capacity_rows: self.capacity,
            },
        }
    }

    fn lock_reason(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.reason.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn set_listening(&self, addr: Option<SocketAddr>) {
        *self.addr.lock().unwrap_or_else(|p| p.into_inner()) = addr;
        self.listening.store(addr.is_some(), Ordering::Release);
    }

    pub(crate) fn set_writer(&self, state: WriterState, reason: Option<String>) {
        *self.lock_reason() = reason;
        self.writer.store(state as u8, Ordering::Release);
    }

    pub(crate) fn room(&self) -> Arc<Semaphore> {
        self.room.clone()
    }
}

/// `ingest` object of `/ready`.
#[derive(Debug, Clone, Serialize)]
pub struct IngestSnapshot {
    /// Whether the K11 listener accepts connections.
    pub listening: bool,
    /// Bound address.
    pub addr: Option<String>,
}

/// `writer` object of `/ready`.
#[derive(Debug, Clone, Serialize)]
pub struct WriterSnapshot {
    /// Writer state.
    pub state: WriterState,
    /// Last failure while retrying or holding.
    pub reason: Option<String>,
    /// Rows received and not yet stored.
    pub queue_rows: usize,
    /// Queue capacity in rows.
    pub queue_capacity_rows: usize,
}

/// Listener and writer state.
#[derive(Debug, Clone, Serialize)]
pub struct LogStatusSnapshot {
    /// Listener.
    pub ingest: IngestSnapshot,
    /// Writer.
    pub writer: WriterSnapshot,
}

/// The stores the writer uses.
#[derive(Clone)]
pub struct Stores {
    /// `log_event`
    pub log: Arc<dyn LogStore>,
    /// `audit_event`
    pub audit: Arc<dyn AuditStore>,
    /// The position tables.
    pub position: Arc<dyn PositionStore>,
}

impl Stores {
    /// SQL stores on the pool published by the supervisor.
    pub fn sql(pool: PoolHandle, dedup: bool) -> Self {
        Self {
            log: Arc::new(SqlLogStore::new(pool.clone(), dedup)),
            audit: Arc::new(SqlAuditStore::new(pool.clone(), dedup)),
            position: Arc::new(SqlPositionStore::new(pool)),
        }
    }

    /// One store serving every table (the in-memory and fault-injecting stores).
    pub fn shared<S: LogStore + AuditStore + PositionStore + 'static>(store: Arc<S>) -> Self {
        Self {
            log: store.clone(),
            audit: store.clone(),
            position: store,
        }
    }
}

/// Settings of [`LogPipeline`], taken from `data.toml`.
#[derive(Debug, Clone)]
pub struct PipelineSettings {
    /// `[ingest] bind`
    pub bind: String,
    /// `[ingest] allowed_peers`
    pub allowed_peers: Vec<IpAddr>,
    /// `[ingest] max_text_bytes`
    pub max_text_bytes: usize,
    /// `[writer]`
    pub writer: WriterSettings,
    /// Dead-letter root: `{data_dir}/dead-letter`.
    pub dead_letter_dir: PathBuf,
    /// Acknowledgment batching of the `data_log` channel.
    pub ack_batch_size: u32,
    /// Acknowledgment flush interval (milliseconds) of the `data_log` channel.
    pub ack_batch_interval_ms: u64,
    /// Where `0x11` data queries go; without it they are rejected input like any unknown kind.
    pub queries: Option<Arc<QueryService>>,
    /// Where `0x18` K28 payloads go; without it they are rejected input like any unknown kind.
    pub system_store: Option<SystemStore>,
}

impl PipelineSettings {
    /// Settings for `cfg`.
    pub fn from_config(cfg: &DataConfig) -> Self {
        let rc = cfg.redundant_channel.resolve(LABEL_LOG);
        Self {
            bind: cfg.ingest.bind.clone(),
            allowed_peers: cfg.ingest.allowed_peers.clone(),
            max_text_bytes: cfg.ingest.max_text_bytes,
            writer: WriterSettings::from(&cfg.writer),
            dead_letter_dir: cfg.data.data_dir.join(DEAD_LETTER_DIR),
            ack_batch_size: rc.ack_batch_size,
            ack_batch_interval_ms: rc.ack_batch_interval_ms,
            queries: None,
            system_store: None,
        }
    }
}

/// Outcome of [`LogPipeline::shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipelineShutdown {
    /// Whether every queued row was stored or spooled, and acknowledged, before the deadline.
    pub drained: bool,
    /// Rows the shutdown put into the spool because the database did not take them within
    /// `[shutdown] grace_ms`.
    pub spooled_rows: u64,
    /// Rows received but neither stored nor spooled at the end; their senders resend them.
    pub pending_rows: usize,
}

/// Running K11 intake: listener, worker, and writer.
pub struct LogPipeline {
    local_addr: SocketAddr,
    listener: Option<JoinHandle<anyhow::Result<()>>>,
    listener_stop: watch::Sender<bool>,
    worker: JoinHandle<mpsc::Receiver<InboundPayload>>,
    worker_stop: watch::Sender<bool>,
    writer: JoinHandle<()>,
    spool_now: watch::Sender<bool>,
    spool_attached: bool,
    dead_letter: Arc<DeadLetterWriter>,
    status: Arc<LogStatus>,
    metrics: Arc<DataMetrics>,
    ack_flush: Duration,
}

impl LogPipeline {
    /// Bind the listener, then start the worker and the writer; `links` attach the spool and the
    /// database turn shared with the replayer. Fails only when the listener cannot bind.
    pub async fn start(
        settings: PipelineSettings,
        stores: Stores,
        links: WriterLinks,
        status: Arc<LogStatus>,
        metrics: Arc<DataMetrics>,
    ) -> anyhow::Result<Self> {
        let (inbound_tx, inbound_rx) = mpsc::channel::<InboundPayload>(INBOUND_CAPACITY);
        let server = RedundantTcpServer::bind(
            &settings.bind,
            inbound_tx,
            settings.ack_batch_size,
            settings.ack_batch_interval_ms,
            crate::ROLE,
        )
        .await?;
        let local_addr = server.local_addr();
        status.set_listening(Some(local_addr));

        let dead_letter = Arc::new(DeadLetterWriter::new(settings.dead_letter_dir.clone()));
        let (queue_tx, queue_rx) = writer::queue(&status);
        let (spool_now, spool_now_rx) = watch::channel(false);
        let spool_attached = links.overflow.is_some();
        let writer = Writer::new(
            settings.writer.clone(),
            stores,
            dead_letter.clone(),
            links,
            spool_now_rx,
            status.clone(),
            metrics.clone(),
        );
        status.set_writer(WriterState::Idle, None);
        let writer = tokio::spawn(writer.run(queue_rx));

        let (worker_stop, worker_stop_rx) = watch::channel(false);
        let worker = IntakeWorker {
            allowed_peers: settings.allowed_peers.clone(),
            max_text_bytes: settings.max_text_bytes,
            dead_letter: dead_letter.clone(),
            queue: queue_tx,
            metrics: metrics.clone(),
            queries: settings.queries.clone(),
            system_store: settings.system_store.clone(),
        };
        let worker = tokio::spawn(worker.run(inbound_rx, worker_stop_rx));

        let (listener_stop, listener_stop_rx) = watch::channel(false);
        let listener = tokio::spawn(supervise_listener(server, listener_stop_rx, status.clone()));
        info!(
            "data.log: started addr=\"{local_addr}\" ack.batch={} ack.ms={} batch.rows={} flush.ms={} queue.rows={} spool={spool_attached} dead.letter=\"{}\"",
            settings.ack_batch_size,
            settings.ack_batch_interval_ms,
            settings.writer.batch_max_rows,
            settings.writer.flush_interval.as_millis(),
            status.queue_capacity_rows(),
            settings.dead_letter_dir.display()
        );
        let ack_flush = Duration::from_millis(settings.ack_batch_interval_ms.max(1).saturating_mul(3))
            .max(Duration::from_millis(50));
        Ok(Self {
            local_addr,
            listener: Some(listener),
            listener_stop,
            worker,
            worker_stop,
            writer,
            spool_now,
            spool_attached,
            dead_letter,
            status,
            metrics,
            ack_flush,
        })
    }

    /// Bound listener address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The dead-letter file writer, shared with the replayer so that one writer owns the file.
    pub fn dead_letter(&self) -> Arc<DeadLetterWriter> {
        self.dead_letter.clone()
    }

    /// Shared state.
    pub fn status(&self) -> &Arc<LogStatus> {
        &self.status
    }

    /// Resolves when the listener stops on its own (the accept loop failed); returns the reason.
    /// Never resolves otherwise.
    pub async fn listener_exited(&mut self) -> String {
        let Some(handle) = self.listener.as_mut() else {
            return std::future::pending().await;
        };
        let reason = match handle.await {
            Ok(Ok(())) => "K11 listener exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        };
        self.listener = None;
        reason
    }

    /// Stop intake, let the writer store and acknowledge what it holds until `deadline`, send what
    /// is still unstored then to the spool (when one is attached) and acknowledge it, give the
    /// final acknowledgments time to reach the senders, then close the listener.
    ///
    /// Payloads not yet acknowledged at that point (no spool, or a full one) are resent by their
    /// senders after they reconnect, and skipped as duplicates where they were stored after all.
    pub async fn shutdown(mut self, deadline: Instant, drain: Duration) -> PipelineShutdown {
        // 1. Stop the worker; keep its receiver so that the connections stay up (a closed receiver
        //    ends them) while the last acknowledgments go out.
        let _ = self.worker_stop.send(true);
        let inbound = match tokio::time::timeout_at(deadline, &mut self.worker).await {
            Ok(Ok(rx)) => Some(rx),
            Ok(Err(e)) => {
                warn!("data.log: worker.join.failed err=\"{e}\"");
                None
            }
            Err(_) => {
                warn!("data.log: worker.stop.timeout");
                self.worker.abort();
                None
            }
        };

        // 2. The worker dropped the queue; the writer stores what is left and ends.
        let mut drained = tokio::time::timeout_at(deadline, &mut self.writer).await.is_ok();
        let mut spooled_rows = 0;
        if !drained && self.spool_attached {
            // 3. Past the grace period, what is left goes to the spool and is acknowledged.
            let pending = self.status.queue_rows();
            let before = DataMetrics::get(&self.metrics.spool_rows);
            let _ = self.spool_now.send(true);
            let budget = drain.max(SHUTDOWN_SPOOL_BUDGET);
            drained = tokio::time::timeout(budget, &mut self.writer).await.is_ok();
            spooled_rows = DataMetrics::get(&self.metrics.spool_rows) - before;
            if drained {
                info!("data.log: shutdown.spooled rows={spooled_rows} pending.rows={pending}");
            }
        }
        let pending_rows = self.status.queue_rows();
        if drained {
            // 4. Commits flush as cumulative acks on the channel's interval.
            tokio::time::sleep(self.ack_flush).await;
        } else {
            warn!(
                "data.log: writer.drain.timeout pending.rows={pending_rows} spooled.rows={spooled_rows} state={} hint=\"senders resend unacknowledged payloads after reconnecting\"",
                self.status.writer_state().as_str()
            );
            self.writer.abort();
            self.status.set_writer(WriterState::Stopped, None);
        }

        // 5. Close the listener and its connections.
        let _ = self.listener_stop.send(true);
        if let Some(handle) = self.listener.take() {
            let budget = drain.max(Duration::from_millis(500));
            if tokio::time::timeout(budget, handle).await.is_err() {
                warn!("data.log: listener.stop.timeout ms={}", budget.as_millis());
            }
        }
        drop(inbound);
        PipelineShutdown {
            drained,
            spooled_rows,
            pending_rows,
        }
    }
}

/// Own the listener until `stop`, watching for the accept loop to end on its own.
async fn supervise_listener(
    server: RedundantTcpServer,
    mut stop: watch::Receiver<bool>,
    status: Arc<LogStatus>,
) -> anyhow::Result<()> {
    let mut tick = tokio::time::interval(LISTENER_CHECK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stopped(&mut stop) => {
                server.shutdown().await;
                status.set_listening(None);
                return Ok(());
            }
            _ = tick.tick() => {
                if server.is_finished() {
                    status.set_listening(None);
                    return Err(match server.join().await {
                        Ok(()) => anyhow::anyhow!("K11 listener stopped accepting connections"),
                        Err(e) => e,
                    });
                }
            }
        }
    }
}

/// Resolves once `stop` is `true` or its sender is gone.
pub(crate) async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reports_readiness_and_queue_room() {
        let s = LogStatus::new(10);
        assert!(!s.is_ready());
        assert_eq!(s.not_ready_reason().unwrap(), "the K11 listener is not running");
        s.set_listening(Some("127.0.0.1:9110".parse().unwrap()));
        assert_eq!(s.not_ready_reason().unwrap(), "the writer is not running");
        s.set_writer(WriterState::Idle, None);
        assert!(s.is_ready());
        s.set_writer(WriterState::Retrying, Some("blip".into()));
        assert!(s.is_ready(), "a short retry does not make the service unready");
        s.set_writer(WriterState::Spooling, Some("database down".into()));
        assert!(s.is_ready(), "a spooling writer still takes input");
        s.set_writer(WriterState::Holding, Some("database down".into()));
        assert!(!s.is_ready());
        assert!(s.not_ready_reason().unwrap().contains("database down"));

        let snap = s.snapshot();
        assert_eq!(snap.ingest.addr.as_deref(), Some("127.0.0.1:9110"));
        assert_eq!(snap.writer.state, WriterState::Holding);
        let v = serde_json::to_value(&snap).unwrap();
        assert_eq!(v["writer"]["state"], "holding");
        assert_eq!(v["writer"]["queue_capacity_rows"], 10);

        assert_eq!(s.queue_rows(), 0);
        let permit = s.room().try_acquire_many_owned(4).unwrap();
        assert_eq!(s.queue_rows(), 4);
        drop(permit);
        assert_eq!(s.queue_rows(), 0);
        assert_eq!(LogStatus::new(0).queue_capacity_rows(), 1);
    }

    #[test]
    fn writer_states_round_trip() {
        for st in [
            WriterState::Stopped,
            WriterState::Idle,
            WriterState::Writing,
            WriterState::Retrying,
            WriterState::Holding,
            WriterState::Spooling,
        ] {
            assert_eq!(WriterState::from_u8(st as u8), st);
            assert_eq!(serde_json::to_value(st).unwrap(), st.as_str());
        }
    }
}
