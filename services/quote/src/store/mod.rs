//! The quote store: subscriptions, subscribers, bars, the fetch log and the A-share trading
//! calendar in a database.
//!
//! | Module | Contents |
//! |---|---|
//! | [`schema`] | The embedded migrations (recorded in `_quote_migrations`) |
//! | [`rows`] | Row types and the writes ([`rows::WriteOp`]) |
//! | [`sql`] | The statements, the same for MySQL and SQLite |
//! | [`writer`] | The writer task: primary, local buffer, replay |
//! | [`cli`] | `subs list|remove`, `db-check`, `db-copy`, `bars-reset` |
//! | [`refetch`] | `bars-refetch`: past bars fetched again from one source, the stored bars of other sources rewritten |
//! | [`instruments`] | The daily instrument master: day headers, the one-transaction publication, the retention of the newest ready days, the reads (primary only) |
//!
//! **Where the data lives.** `[database] backend = "sqlite"` (the default) keeps everything in a
//! local SQLite file. `backend = "mysql"` makes MySQL `kunlun_quote` the primary, kept by the
//! connection supervisor of `kunlun-db`; while MySQL is unreachable, writes go to a local SQLite
//! buffer with the same schema and are replayed when it is back (see [`writer`]).
//!
//! **Nothing waits for the store.** [`Store::write`] puts a write on a bounded queue and returns
//! at once: pushes, control answers and fetches never wait for a database. Only one task writes.
//! A full queue drops the write (counted, logged); with the buffer taking over after
//! `buffer_after_ms` the queue only fills when the buffer fails as well.
//!
//! **Reads** (startup restore, catch-up older than memory, the subcommands) merge the primary and
//! the buffer: the newer subscription or subscriber row wins (`updated_us`), the higher bar
//! revision wins, and a buffered tombstone hides a subscription written before it. While the
//! store is buffering, the primary is not read (it is known to be unreachable).
//!
//! **Calendar rows** ([`Store::calendar_rows`]) are append-only with natural keys: the read is
//! the union of the primary and the buffer by key. It needs the primary: while the primary cannot
//! be read the rows are incomplete and the read fails.
//!
//! **Instrument master** ([`instruments`]): written and read on the primary alone, never
//! through the queue or the buffer; while the primary is unreachable the calls fail.

pub mod cli;
pub mod instruments;
pub mod refetch;
pub mod rows;
pub mod schema;
pub mod sql;
pub mod writer;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::quote::QuoteSymbol;
use kunlun_db::migrate::{self, MigrationError};
use kunlun_db::pool::{DbHealth, DbPool, DbState, Supervisor};
use kunlun_db::{DbBackend, DbTarget};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::app::QuoteError;
use crate::config::{DatabaseConfig, QUOTE_DB};
use crate::core::clock::system_now_us;
use crate::core::registry::{SubscriberState, Subscription};
use crate::metrics::QuoteMetrics;
use rows::{
    BarRow, CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow, FetchLogRow, SubRow, SubscriberRow, WriteOp,
};
use writer::{BufferDb, Writer, WriterSettings};

/// Writes the queue holds before new ones are dropped.
pub const WRITE_QUEUE: usize = 65_536;
/// Longest wait for one read of the store.
pub const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Where writes go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreMode {
    /// The local SQLite file.
    Sqlite,
    /// MySQL.
    Mysql,
    /// The local buffer: MySQL is unreachable.
    Buffer,
    /// MySQL is back and the buffer is being copied into it; new writes still go to the buffer.
    Replay,
}

impl StoreMode {
    /// Every mode.
    pub const ALL: [StoreMode; 4] = [
        StoreMode::Sqlite,
        StoreMode::Mysql,
        StoreMode::Buffer,
        StoreMode::Replay,
    ];

    /// Name for views, logs and metrics.
    pub const fn as_str(self) -> &'static str {
        match self {
            StoreMode::Sqlite => "sqlite",
            StoreMode::Mysql => "mysql",
            StoreMode::Buffer => "buffer",
            StoreMode::Replay => "replay",
        }
    }
}

/// The primary database: a local SQLite file, or MySQL kept by the connection supervisor.
pub use kunlun_db::buffer::Primary;

#[derive(Debug)]
struct ModeState {
    mode: StoreMode,
    since_us: i64,
    reason: Option<String>,
}

/// State shared by the writer and the readers.
#[derive(Debug)]
pub struct StoreState {
    mode: Mutex<ModeState>,
    queued: AtomicUsize,
    buffer_rows: AtomicI64,
    buffer_bytes: AtomicU64,
}

impl StoreState {
    fn new(mode: StoreMode, reason: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            mode: Mutex::new(ModeState {
                mode,
                since_us: system_now_us(),
                reason,
            }),
            queued: AtomicUsize::new(0),
            buffer_rows: AtomicI64::new(0),
            buffer_bytes: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ModeState> {
        self.mode.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Current mode.
    pub fn mode(&self) -> StoreMode {
        self.lock().mode
    }

    /// Change the mode; `reason` says why it is not the normal one.
    pub fn set_mode(&self, mode: StoreMode, reason: Option<String>) {
        let mut g = self.lock();
        if g.mode != mode {
            g.since_us = system_now_us();
        }
        g.mode = mode;
        g.reason = reason;
    }

    /// Record the latest failure (or clear it).
    pub fn set_reason(&self, reason: Option<String>) {
        self.lock().reason = reason;
    }

    fn snapshot(&self) -> (StoreMode, i64, Option<String>) {
        let g = self.lock();
        (g.mode, g.since_us, g.reason.clone())
    }

    fn queued(&self) {
        self.queued.fetch_add(1, Ordering::Relaxed);
    }

    /// One queued write was taken.
    // `fetch_update` (named `try_update` in newer Rust) keeps the minimum supported Rust version.
    #[allow(deprecated)]
    pub fn dequeued(&self) {
        let _ = self
            .queued
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some(v.saturating_sub(1)));
    }

    /// Writes waiting in the queue.
    pub fn queue_len(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    /// Rows in the buffer (as of the last count).
    pub fn buffer_rows(&self) -> i64 {
        self.buffer_rows.load(Ordering::Relaxed)
    }

    /// Set the buffer row count.
    pub fn set_buffer_rows(&self, n: i64) {
        self.buffer_rows.store(n.max(0), Ordering::Relaxed);
    }

    /// Adjust the buffer row count.
    // `fetch_update` (named `try_update` in newer Rust) keeps the minimum supported Rust version.
    #[allow(deprecated)]
    pub fn add_buffer_rows(&self, n: i64) {
        let _ = self
            .buffer_rows
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some((v + n).max(0)));
    }

    /// Size of the buffer file (bytes, as of the last check).
    pub fn buffer_bytes(&self) -> u64 {
        self.buffer_bytes.load(Ordering::Relaxed)
    }

    /// Set the buffer size.
    pub fn set_buffer_bytes(&self, n: u64) {
        self.buffer_bytes.store(n, Ordering::Relaxed);
    }
}

/// Everything [`Store::start`] needs.
pub struct StoreParts {
    /// The primary database.
    pub primary: Primary,
    /// Backend of the primary.
    pub backend: DbBackend,
    /// Redacted target of the primary, for views and logs.
    pub target: String,
    /// The local buffer of a MySQL primary.
    pub buffer: Option<BufferDb>,
    /// Writer timing and size settings.
    pub settings: WriterSettings,
    /// Mode at start.
    pub mode: StoreMode,
    /// Why the mode at start is not the normal one.
    pub reason: Option<String>,
    /// Bookkeeping table of the migrations.
    pub migrations_table: String,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
}

/// The MySQL connection supervisor's task: the pool when stopped, or why the schema is unusable.
pub type SupervisorTask = JoinHandle<Result<Option<DbPool>, MigrationError>>;

/// Tasks and resources of the store, for shutdown.
pub struct StoreRuntime {
    writer: JoinHandle<()>,
    supervisor: Option<SupervisorTask>,
    supervisor_stop: Option<watch::Sender<bool>>,
}

impl StoreRuntime {
    /// Resolves with the reason when the MySQL supervisor stops on an unusable schema; never
    /// resolves otherwise.
    pub async fn failed(&mut self) -> String {
        let Some(sup) = self.supervisor.as_mut() else {
            return std::future::pending().await;
        };
        let reason = match sup.await {
            Ok(Err(e)) => e.to_string(),
            Ok(Ok(_)) => "the database supervisor stopped".to_string(),
            Err(e) => e.to_string(),
        };
        self.supervisor = None;
        reason
    }

    /// Stop: let the writer finish what is queued within `budget`, then stop the supervisor and
    /// close the pools. Returns whether every queued write was done.
    pub async fn close(self, store: &Store, budget: Duration) -> bool {
        let flushed = store.flush(budget).await;
        self.writer.abort();
        if let Some(stop) = &self.supervisor_stop {
            let _ = stop.send(true);
        }
        if let Some(sup) = self.supervisor {
            if let Ok(Ok(Ok(Some(pool)))) = tokio::time::timeout(budget, sup).await {
                pool.close().await;
            }
        }
        if let Primary::Local(pool) = &store.inner.primary {
            pool.close().await;
        }
        let buffer = store.inner.buffer.borrow().clone();
        if let Some(pool) = buffer {
            pool.close().await;
        }
        flushed
    }
}

struct Inner {
    tx: mpsc::Sender<WriteOp>,
    state: Arc<StoreState>,
    primary: Primary,
    buffer: watch::Receiver<Option<DbPool>>,
    backend: DbBackend,
    target: String,
    buffer_path: Option<PathBuf>,
    migrations_table: String,
    health: Option<DbHealth>,
    metrics: Arc<QuoteMetrics>,
    dropped_logged: AtomicI64,
}

/// Handle to the store; clones share it.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("backend", &self.inner.backend)
            .field("mode", &self.mode())
            .finish()
    }
}

/// What a startup restore read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// Every subscription.
    pub subscriptions: Vec<SubRow>,
    /// Every subscriber's last session.
    pub subscribers: Vec<SubscriberRow>,
}

/// The trading calendar's rows ([`Store::calendar_rows`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarRows {
    /// Every status row of every version, by market, year, revision and `decided_us`.
    pub revisions: Vec<CalendarRevisionRow>,
    /// Every emergency change and revocation, by id and action.
    pub overrides: Vec<CalendarOverrideRow>,
    /// The newest requests, oldest first.
    pub fetches: Vec<CalendarFetchRow>,
}

impl Store {
    /// Open the store of `[database]`.
    ///
    /// - `sqlite`: open (create) the file and apply the migrations; a failure stops startup
    ///   ([`QuoteError::Db`], exit code 6).
    /// - `mysql`: start the connection supervisor and wait for its first outcome (at most
    ///   `acquire_timeout_ms` plus two seconds). Ready: writes go to MySQL (a buffer left from an
    ///   earlier run is replayed). Unreachable: writes go to the buffer, opened now. A schema the
    ///   service cannot use stops startup (exit code 6).
    ///
    /// `primary` replaces the MySQL connection by a given one (tests); the buffer settings apply
    /// to it as to MySQL.
    pub async fn open(
        cfg: &DatabaseConfig,
        metrics: Arc<QuoteMetrics>,
        primary: Option<Primary>,
    ) -> Result<(Store, StoreRuntime), QuoteError> {
        let schema = Arc::new(schema::schema(&cfg.migrations_table));
        let conn = cfg.connection();
        let target = DbTarget::from_config(&conn)
            .map_err(|e| QuoteError::Db(e.describe_for(conn.backend, &QUOTE_DB)))?
            .with_names(&QUOTE_DB);
        let settings = WriterSettings {
            buffer_after: Duration::from_millis(cfg.buffer.buffer_after_ms),
            max_buffer_bytes: cfg.buffer.max_mb.saturating_mul(1024 * 1024),
            alert_after: Duration::from_millis(cfg.buffer.alert_after_ms),
        };
        let buffer = || -> Result<BufferDb, QuoteError> {
            let bcfg = cfg.buffer_connection();
            let t = DbTarget::from_config(&bcfg)
                .map_err(|e| QuoteError::Db(e.describe_for(DbBackend::Sqlite, &QUOTE_DB)))?
                .with_names(&QUOTE_DB);
            Ok(BufferDb {
                target: t,
                cfg: bcfg,
                schema: schema.clone(),
                pool: None,
            })
        };
        if let Some(primary) = primary {
            let ready = primary.get().is_some();
            let mut buf = if cfg.buffer.enabled { Some(buffer()?) } else { None };
            let (mode, reason) = Self::remote_start(&mut buf, ready).await?;
            let parts = StoreParts {
                primary,
                backend: DbBackend::MySql,
                target: "given".into(),
                buffer: buf,
                settings,
                mode,
                reason,
                migrations_table: cfg.migrations_table.clone(),
                metrics,
            };
            return Ok(Self::start(parts, None, None));
        }
        match cfg.backend {
            DbBackend::Sqlite => {
                let pool = DbPool::open(&target, &conn)
                    .await
                    .map_err(|e| QuoteError::Db(target.describe(&e)))?;
                let status = migrate::prepare(pool.pool(), DbBackend::Sqlite, &schema, conn.run_migrations)
                    .await
                    .map_err(|e| QuoteError::Db(e.to_string()))?;
                info!(
                    "quote.db: ready backend=sqlite target=\"{}\" migrations=\"{}\"",
                    target.redacted(),
                    status.summary()
                );
                let parts = StoreParts {
                    primary: Primary::Local(pool),
                    backend: DbBackend::Sqlite,
                    target: target.redacted().to_string(),
                    buffer: None,
                    settings,
                    mode: StoreMode::Sqlite,
                    reason: None,
                    migrations_table: cfg.migrations_table.clone(),
                    metrics,
                };
                Ok(Self::start(parts, None, None))
            }
            DbBackend::MySql => {
                let health = DbHealth::new(&target);
                let (stop_tx, stop_rx) = watch::channel(false);
                let mut sup = tokio::spawn(
                    Supervisor::new(
                        target.clone(),
                        conn.clone(),
                        health.clone(),
                        schema.clone(),
                        metrics.clone(),
                    )
                    .run(stop_rx),
                );
                let mut rx = health.subscribe();
                let wait = conn.acquire_timeout() + Duration::from_secs(2);
                tokio::select! {
                    _ = tokio::time::timeout(wait, rx.wait_for(|s| s.is_ready() || s.reason.is_some() || s.state == DbState::Failed)) => {}
                    r = &mut sup => {
                        let reason = match r {
                            Ok(Err(e)) => e.to_string(),
                            Ok(Ok(_)) => "the database supervisor stopped".to_string(),
                            Err(e) => e.to_string(),
                        };
                        return Err(QuoteError::Db(reason));
                    }
                }
                let status = health.status();
                if status.state == DbState::Failed {
                    let reason = status.reason.unwrap_or_else(|| "the schema cannot be used".into());
                    let _ = stop_tx.send(true);
                    return Err(QuoteError::Db(reason));
                }
                let ready = health.is_ready();
                let mut buf = if cfg.buffer.enabled { Some(buffer()?) } else { None };
                let (mode, mut reason) = Self::remote_start(&mut buf, ready).await?;
                if !ready {
                    reason = status.reason.or(reason);
                    warn!(
                        "quote.db: mysql.unreachable target=\"{}\" mode={} reason=\"{}\" hint=\"the service starts; the connection is retried in the background\"",
                        target.redacted(),
                        mode.as_str(),
                        reason.as_deref().unwrap_or("-").replace('"', "'")
                    );
                }
                let parts = StoreParts {
                    primary: Primary::Remote(health.pool_handle()),
                    backend: DbBackend::MySql,
                    target: target.redacted().to_string(),
                    buffer: buf,
                    settings,
                    mode,
                    reason,
                    migrations_table: cfg.migrations_table.clone(),
                    metrics,
                };
                Ok(Self::start(parts, Some(health), Some((sup, stop_tx))))
            }
        }
    }

    /// Mode of a MySQL-like primary at start: open the buffer when the primary is unreachable,
    /// or when a buffer file is left from an earlier run; a ready primary with buffered rows
    /// left starts with their replay.
    async fn remote_start(buf: &mut Option<BufferDb>, ready: bool) -> Result<(StoreMode, Option<String>), QuoteError> {
        let Some(b) = buf.as_mut() else {
            return Ok((
                StoreMode::Mysql,
                (!ready).then(|| "the primary database is not ready; no buffer is configured".to_string()),
            ));
        };
        if !ready {
            b.open().await.map_err(QuoteError::Db)?;
            return Ok((StoreMode::Buffer, Some("the primary database is not ready".into())));
        }
        if !std::fs::metadata(&b.cfg.sqlite_path).is_ok_and(|m| m.len() > 0) {
            return Ok((StoreMode::Mysql, None));
        }
        let pool = b.open().await.map_err(QuoteError::Db)?;
        let mut rows = 0;
        if let Ok(mut c) = pool.pool().acquire().await {
            for t in sql::TABLES {
                rows += sql::count(&mut c, t).await.unwrap_or(0);
            }
        }
        if rows > 0 {
            info!(
                "quote.db: buffer.pending rows={rows} path=\"{}\" hint=\"replaying the buffer left by an earlier run\"",
                b.cfg.sqlite_path.display()
            );
            return Ok((StoreMode::Replay, None));
        }
        Ok((StoreMode::Mysql, None))
    }

    /// Start the writer for `parts`.
    pub fn start(
        parts: StoreParts,
        health: Option<DbHealth>,
        supervisor: Option<(SupervisorTask, watch::Sender<bool>)>,
    ) -> (Store, StoreRuntime) {
        let (tx, rx) = mpsc::channel(WRITE_QUEUE);
        let state = StoreState::new(parts.mode, parts.reason);
        let opened = parts.buffer.as_ref().and_then(|b| b.pool.clone());
        let buffer_path = parts.buffer.as_ref().map(|b| b.cfg.sqlite_path.clone());
        let (buffer_tx, buffer_rx) = watch::channel(opened);
        let writer = Writer::new(
            rx,
            parts.primary.clone(),
            parts.buffer,
            buffer_tx,
            state.clone(),
            parts.settings,
            parts.metrics.clone(),
        );
        let writer = tokio::spawn(writer.run());
        let (supervisor, supervisor_stop) = match supervisor {
            Some((h, s)) => (Some(h), Some(s)),
            None => (None, None),
        };
        let store = Store {
            inner: Arc::new(Inner {
                tx,
                state,
                primary: parts.primary,
                buffer: buffer_rx,
                backend: parts.backend,
                target: parts.target,
                buffer_path,
                migrations_table: parts.migrations_table,
                health,
                metrics: parts.metrics,
                dropped_logged: AtomicI64::new(0),
            }),
        };
        (
            store,
            StoreRuntime {
                writer,
                supervisor,
                supervisor_stop,
            },
        )
    }

    /// Current mode.
    pub fn mode(&self) -> StoreMode {
        self.inner.state.mode()
    }

    /// Shared state (mode, queue, buffer size).
    pub fn state(&self) -> &StoreState {
        &self.inner.state
    }

    /// Backend of the primary.
    pub fn backend(&self) -> DbBackend {
        self.inner.backend
    }

    /// Redacted target of the primary.
    pub fn target(&self) -> &str {
        &self.inner.target
    }

    /// Queue a write; never waits. A full queue drops it (counted, logged at most once a minute).
    pub fn write(&self, op: WriteOp) {
        let kind = op.kind();
        match self.inner.tx.try_send(op) {
            Ok(()) => self.inner.state.queued(),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.inner.metrics.db_dropped.inc(&[("kind", kind)]);
                let now = system_now_us();
                let last = self.inner.dropped_logged.load(Ordering::Relaxed);
                if now - last > 60_000_000
                    && self
                        .inner
                        .dropped_logged
                        .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    warn!("quote.db: queue.full kind={kind} capacity={WRITE_QUEUE} mode={} hint=\"writes are dropped; the store cannot keep up\"", self.mode().as_str());
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.inner.metrics.db_dropped.inc(&[("kind", kind)]);
            }
        }
    }

    /// Queue the subscription changes of `subscriber` at `at_us`: `added` symbols with their
    /// subscription, `removed` symbols. Nothing is queued when both are empty.
    pub fn subscriptions(
        &self,
        subscriber: &str,
        added: &[(QuoteSymbol, Subscription)],
        removed: &[QuoteSymbol],
        at_us: i64,
    ) {
        if added.is_empty() && removed.is_empty() {
            return;
        }
        let upsert = added
            .iter()
            .map(|(s, sub)| SubRow {
                subscriber: subscriber.to_string(),
                market: s.market,
                symbol: s.symbol.clone(),
                created_us: sub.created_us,
                updated_us: at_us,
            })
            .collect();
        self.write(WriteOp::Subscriptions {
            subscriber: subscriber.to_string(),
            upsert,
            remove: removed.to_vec(),
            at_us,
        });
    }

    /// Queue the session state of `subscriber` at `at_us`.
    pub fn subscriber(&self, subscriber: &str, st: &SubscriberState, at_us: i64) {
        self.write(WriteOp::Subscriber(subscriber_row(subscriber, st, at_us)));
    }

    /// Queue new or changed bars.
    pub fn bars(&self, rows: Vec<BarRow>) {
        if !rows.is_empty() {
            self.write(WriteOp::Bars(rows));
        }
    }

    /// Queue one fetch-log row.
    pub fn fetch_log(&self, row: FetchLogRow) {
        self.write(WriteOp::FetchLog(row));
    }

    /// Queue one request of the trading calendar.
    pub fn calendar_fetch(&self, row: CalendarFetchRow) {
        self.write(WriteOp::CalendarFetch(row));
    }

    /// Queue one status of a calendar version.
    pub fn calendar_revision(&self, row: CalendarRevisionRow) {
        self.write(WriteOp::CalendarRevision(Box::new(row)));
    }

    /// Queue one emergency change of the calendar, or its revocation.
    pub fn calendar_override(&self, row: CalendarOverrideRow) {
        self.write(WriteOp::CalendarOverride(row));
    }

    /// Wait up to `timeout` until every write queued before this call is done; `false` on
    /// timeout.
    pub async fn flush(&self, timeout: Duration) -> bool {
        let (tx, rx) = oneshot::channel();
        if self.inner.tx.send_timeout(WriteOp::Flush(tx), timeout).await.is_err() {
            return false;
        }
        self.inner.state.queued();
        matches!(tokio::time::timeout(timeout, rx).await, Ok(Ok(())))
    }

    /// The primary pool, unless the store is buffering (then the primary is known to be down).
    fn primary_for_read(&self) -> Option<DbPool> {
        if self.mode() == StoreMode::Buffer {
            return None;
        }
        self.inner.primary.get()
    }

    fn buffer_for_read(&self) -> Option<DbPool> {
        self.inner.buffer.borrow().clone()
    }

    /// Every subscription and subscriber, merged from the primary and the buffer.
    pub async fn restore(&self) -> Result<Restored, String> {
        let primary = self.primary_for_read();
        let buffer = self.buffer_for_read();
        if primary.is_none() && buffer.is_none() {
            return Err("neither the primary database nor a buffer can be read".into());
        }
        let mut subs: BTreeMap<(String, u8, String), SubRow> = BTreeMap::new();
        let mut people: BTreeMap<String, SubscriberRow> = BTreeMap::new();
        let mut errors = Vec::new();
        for (label, pool) in [("primary", primary), ("buffer", buffer.clone())] {
            let Some(pool) = pool else {
                continue;
            };
            let read = async {
                let mut c = pool.pool().acquire().await?;
                Ok::<_, sqlx::Error>((sql::subscriptions(&mut c).await?, sql::subscribers(&mut c).await?))
            };
            match tokio::time::timeout(READ_TIMEOUT * 5, read).await {
                Ok(Ok((s, p))) => {
                    for r in s {
                        let key = (r.subscriber.clone(), r.market, r.symbol.clone());
                        if subs.get(&key).is_none_or(|old| r.updated_us > old.updated_us) {
                            subs.insert(key, r);
                        }
                    }
                    for r in p {
                        if people
                            .get(&r.subscriber)
                            .is_none_or(|old| r.updated_us > old.updated_us)
                        {
                            people.insert(r.subscriber.clone(), r);
                        }
                    }
                }
                Ok(Err(e)) => errors.push(format!("{label}: {e}")),
                Err(_) => errors.push(format!("{label}: no answer in time")),
            }
        }
        if let Some(pool) = buffer {
            if let Ok(mut c) = pool.pool().acquire().await {
                if let Ok(tombs) = sql::tombstones(&mut c).await {
                    for t in tombs {
                        let key = (t.subscriber.clone(), t.market, t.symbol.clone());
                        if subs.get(&key).is_some_and(|r| r.updated_us <= t.removed_us) {
                            subs.remove(&key);
                        }
                    }
                }
            }
        }
        if !errors.is_empty() && subs.is_empty() && people.is_empty() {
            return Err(errors.join("; "));
        }
        for e in errors {
            warn!("quote.db: restore.partial err=\"{}\"", e.replace('"', "'"));
        }
        Ok(Restored {
            subscriptions: subs.into_values().collect(),
            subscribers: people.into_values().collect(),
        })
    }

    /// The trading calendar's rows: the union by key of the primary and the buffer, with the
    /// newest `fetch_limit` requests. Fails when the primary cannot be read (the store is
    /// buffering, or the read fails) or the buffer cannot, since the rows would be incomplete.
    pub async fn calendar_rows(&self, fetch_limit: usize) -> Result<CalendarRows, String> {
        let Some(primary) = self.primary_for_read() else {
            return Err("the primary database cannot be read".into());
        };
        let limit = i64::try_from(fetch_limit).unwrap_or(i64::MAX);
        let mut revisions: BTreeMap<(String, i32, u32, String), CalendarRevisionRow> = BTreeMap::new();
        let mut overrides: BTreeMap<(i64, String), CalendarOverrideRow> = BTreeMap::new();
        let mut fetches: BTreeMap<(i64, String), CalendarFetchRow> = BTreeMap::new();
        for (label, pool) in [("primary", Some(primary)), ("buffer", self.buffer_for_read())] {
            let Some(pool) = pool else {
                continue;
            };
            let read = async {
                let mut c = pool.pool().acquire().await?;
                Ok::<_, sqlx::Error>((
                    sql::calendar_revisions(&mut c).await?,
                    sql::calendar_overrides(&mut c).await?,
                    sql::calendar_fetches_newest(&mut c, limit).await?,
                ))
            };
            match tokio::time::timeout(READ_TIMEOUT * 5, read).await {
                Ok(Ok((r, o, f))) => {
                    for x in r {
                        revisions
                            .entry((x.market.clone(), x.year, x.revision, x.status.clone()))
                            .or_insert(x);
                    }
                    for x in o {
                        overrides.entry((x.id, x.action.clone())).or_insert(x);
                    }
                    for x in f {
                        fetches.entry((x.fetched_us, x.kind.clone())).or_insert(x);
                    }
                }
                Ok(Err(e)) => {
                    return Err(format!("{label}: {e}"));
                }
                Err(_) => {
                    return Err(format!("{label}: no answer in time"));
                }
            }
        }
        let mut revisions: Vec<CalendarRevisionRow> = revisions.into_values().collect();
        revisions.sort_by(|a, b| {
            (&a.market, a.year, a.revision, a.decided_us).cmp(&(&b.market, b.year, b.revision, b.decided_us))
        });
        let skip = fetches.len().saturating_sub(fetch_limit);
        Ok(CalendarRows {
            revisions,
            overrides: overrides.into_values().collect(),
            fetches: fetches.into_values().skip(skip).collect(),
        })
    }

    async fn read_bars<F, Fut>(&self, f: F) -> Vec<BarRow>
    where
        F: Fn(DbPool) -> Fut,
        Fut: std::future::Future<Output = Result<Vec<BarRow>, sqlx::Error>>,
    {
        let mut out: BTreeMap<i64, BarRow> = BTreeMap::new();
        for pool in [self.primary_for_read(), self.buffer_for_read()].into_iter().flatten() {
            match tokio::time::timeout(READ_TIMEOUT, f(pool)).await {
                Ok(Ok(rows)) => {
                    for r in rows {
                        if out.get(&r.bar.bar_end_us).is_none_or(|old| r.bar.rev > old.bar.rev) {
                            out.insert(r.bar.bar_end_us, r);
                        }
                    }
                }
                Ok(Err(e)) => warn!(
                    "quote.db: read.failed what=bars err=\"{}\"",
                    e.to_string().replace('"', "'")
                ),
                Err(_) => warn!(
                    "quote.db: read.timeout what=bars timeout.ms={}",
                    READ_TIMEOUT.as_millis()
                ),
            }
        }
        out.into_values().collect()
    }

    /// Bars of `symbol` of trading day `from_day` and later, oldest first.
    pub async fn bars_from_day(&self, symbol: &str, period_s: u32, from_day: u32) -> Vec<BarRow> {
        let symbol = symbol.to_string();
        self.read_bars(|pool| {
            let symbol = symbol.clone();
            async move {
                let mut c = pool.pool().acquire().await?;
                sql::bars_from_day(&mut c, &symbol, period_s, from_day).await
            }
        })
        .await
    }

    /// Bars of `symbol` ending after `after_us` and before `before_us`, oldest first, at most
    /// `limit`.
    pub async fn bars_between(
        &self,
        symbol: &str,
        period_s: u32,
        after_us: i64,
        before_us: i64,
        limit: usize,
    ) -> Vec<BarRow> {
        let symbol = symbol.to_string();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut rows = self
            .read_bars(|pool| {
                let symbol = symbol.clone();
                async move {
                    let mut c = pool.pool().acquire().await?;
                    sql::bars_between(&mut c, &symbol, period_s, after_us, before_us, limit).await
                }
            })
            .await;
        rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        rows
    }

    /// Ends of the bars of `symbol` ending after `after_us` and before `before_us`, oldest first,
    /// from the primary and the buffer together.
    pub async fn bar_ends_between(&self, symbol: &str, period_s: u32, after_us: i64, before_us: i64) -> Vec<i64> {
        let mut out = std::collections::BTreeSet::new();
        for pool in [self.primary_for_read(), self.buffer_for_read()].into_iter().flatten() {
            let read = async {
                let mut c = pool.pool().acquire().await?;
                sql::bar_ends_between(&mut c, symbol, period_s, after_us, before_us).await
            };
            match tokio::time::timeout(READ_TIMEOUT, read).await {
                Ok(Ok(ends)) => out.extend(ends),
                Ok(Err(e)) => warn!(
                    "quote.db: read.failed what=bar_ends err=\"{}\"",
                    e.to_string().replace('"', "'")
                ),
                Err(_) => warn!(
                    "quote.db: read.timeout what=bar_ends timeout.ms={}",
                    READ_TIMEOUT.as_millis()
                ),
            }
        }
        out.into_iter().collect()
    }

    /// The newest `limit` bars of `symbol`, oldest first.
    pub async fn bars_newest(&self, symbol: &str, period_s: u32, limit: usize) -> Vec<BarRow> {
        let symbol = symbol.to_string();
        let n = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = self
            .read_bars(|pool| {
                let symbol = symbol.clone();
                async move {
                    let mut c = pool.pool().acquire().await?;
                    sql::bars_newest(&mut c, &symbol, period_s, n).await
                }
            })
            .await;
        let skip = rows.len().saturating_sub(limit);
        rows.into_iter().skip(skip).collect()
    }

    /// Administration view (`/admin/db`).
    pub fn view(&self) -> Value {
        let (mode, since_us, reason) = self.inner.state.snapshot();
        let st = &self.inner.state;
        json!({
            "backend": self.inner.backend.as_str(),
            "target": self.inner.target,
            "mode": mode.as_str(),
            "since_us": since_us,
            "reason": reason,
            "migrations_table": self.inner.migrations_table,
            "queue": st.queue_len(),
            "queue_capacity": WRITE_QUEUE,
            "buffer": self.inner.buffer_path.as_ref().map(|p| json!({
                "path": p.display().to_string(),
                "open": self.inner.buffer.borrow().is_some(),
                "rows": st.buffer_rows(),
                "bytes": st.buffer_bytes(),
            })),
            "primary": self.inner.health.as_ref().map(|h| serde_json::to_value(h.status()).unwrap_or(Value::Null)),
        })
    }
}

/// The stored row of a subscriber's state at `at_us`: the instance only while online.
pub fn subscriber_row(subscriber: &str, st: &SubscriberState, at_us: i64) -> SubscriberRow {
    SubscriberRow {
        subscriber: subscriber.to_string(),
        instance: if st.online { st.instance } else { None },
        last_seen_us: st.last_seen_us,
        last_sync_us: st.last_sync_us,
        updated_us: at_us,
    }
}
