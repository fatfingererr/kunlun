//! Connection pool, SQLite file setup, health checks, and the connection supervisor.
//!
//! # Opening a pool
//!
//! [`DbPool::open`] first makes one direct connection. A pool retries refused connections
//! silently and finally reports only "pool timed out", while the direct attempt surfaces the real
//! cause (refused, access denied, TLS failure, unknown database) for the log and `/ready`.
//!
//! SQLite specifics:
//!
//! - The parent directory of the file is created when missing. A new (missing or empty) file is
//!   created with `auto_vacuum = INCREMENTAL` before anything else, because that setting only
//!   takes effect while the database has no tables and must precede the switch to WAL.
//! - Every connection runs `journal_mode = WAL`, `synchronous = NORMAL`, and `busy_timeout`
//!   ([`SQLITE_BUSY_TIMEOUT_MS`]). sqlx sets none of them by default.
//! - The pool holds a single connection: SQLite allows one writer at a time.
//!
//! Pools are values: a process may hold several at once (a MySQL primary and a SQLite buffer).
//!
//! # Supervisor
//!
//! [`Supervisor::run`] owns the connection lifecycle of one target and publishes it through
//! [`DbHealth`]:
//!
//! ```text
//! connecting ──connected──► migrating ──current──► ready ──health check fails──► disconnected
//!     ▲  │ fails: retry with backoff        │                                      │
//!     └──┘                                  │ failed: exit code 6                  │ answers again
//!                                           ▼                                      │
//!                                         failed            migrating ◄────────────┘
//! ```
//!
//! Retries use [`kunlun_common::backoff::ExponentialBackoff`] between `connect_retry_initial_ms`
//! and `connect_retry_max_ms`. Failure logs go through
//! [`kunlun_common::peer_down_throttle::PeerDownThrottle`] so that a long outage produces a
//! bounded number of lines; a change of cause is always logged. Log lines carry the owner's log
//! module ([`DbNames::log`]) and the counters go to the owner's [`DbObserver`].
//!
//! The supervisor also publishes the pool itself, but only while the state is `ready`: stores
//! read it through a [`PoolHandle`] and report a transient error otherwise, so nothing is written
//! before the schema has been verified. [`DbHealth::ready_signal`] turns `true` once that pool is
//! published and `false` as soon as the state leaves `ready`.

use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kunlun_common::backoff::ExponentialBackoff;
use kunlun_common::peer_down_throttle::{LogDecision, PeerDownThrottle, ThrottleConfig};
use serde::Serialize;
use sqlx::any::AnyPoolOptions;
use sqlx::{AnyConnection, AnyPool, AssertSqlSafe, Connection};
use tokio::sync::watch;
use tracing::{error, info, warn};

use crate::config::{DatabaseConfig, DbBackend};
use crate::dialect::{dialect_for, Dialect};
use crate::migrate::{self, MigrationError, MigrationStatus, Schema};
use crate::target::{sqlite_read_only_url, DbError, DbNames, DbTarget, SqliteLocation, SQLITE_BUSY_TIMEOUT_MS};

/// Interval between failure logs while the database stays unreachable.
const FAILURE_RELOG_INTERVAL: Duration = Duration::from_secs(30);
/// Outage length after which one ERROR is logged and further identical failures stay silent.
const FAILURE_ESCALATION: Duration = Duration::from_secs(300);

/// An open pool and its backend.
#[derive(Debug, Clone)]
pub struct DbPool {
    pool: AnyPool,
    backend: DbBackend,
}

impl DbPool {
    /// Open the pool for `target`, creating a missing SQLite file and its directory.
    pub async fn open(target: &DbTarget, cfg: &DatabaseConfig) -> Result<Self, DbError> {
        sqlx::any::install_default_drivers();
        if prepare_sqlite_file(target, cfg.acquire_timeout()).await? {
            if let Some(SqliteLocation::File(path)) = target.sqlite_location() {
                info!(
                    "{}: sqlite.created path=\"{}\" auto_vacuum=incremental journal_mode=wal",
                    target.names().log,
                    path.display()
                );
            }
        }
        Self::connect(target, cfg).await
    }

    /// Open the pool without creating anything; a missing SQLite file is an error.
    pub async fn open_existing(target: &DbTarget, cfg: &DatabaseConfig) -> Result<Self, DbError> {
        sqlx::any::install_default_drivers();
        if let Some(SqliteLocation::File(path)) = target.sqlite_location() {
            if !path.is_file() {
                return Err(DbError::Missing(path.clone()));
            }
        }
        Self::connect(target, cfg).await
    }

    async fn connect(target: &DbTarget, cfg: &DatabaseConfig) -> Result<Self, DbError> {
        probe(target, cfg.acquire_timeout()).await?;
        let pool = pool_options(target, cfg).connect_with(target.options().clone()).await?;
        Ok(Self {
            pool,
            backend: target.backend(),
        })
    }

    /// The sqlx pool.
    pub fn pool(&self) -> &AnyPool {
        &self.pool
    }

    /// Backend.
    pub fn backend(&self) -> DbBackend {
        self.backend
    }

    /// SQL dialect of the backend.
    pub fn dialect(&self) -> &'static dyn Dialect {
        dialect_for(self.backend)
    }

    /// One `SELECT 1` round trip through the pool within `timeout`.
    pub async fn health_check(&self, timeout: Duration) -> Result<(), DbError> {
        match tokio::time::timeout(timeout, sqlx::raw_sql("SELECT 1").execute(&self.pool)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(e.into()),
            Err(_) => Err(DbError::Timeout(timeout)),
        }
    }

    /// Close every connection, waiting for borrowed ones to come back.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Free pages the database file keeps after deletes; `None` for a backend that reuses freed
    /// space by itself.
    pub async fn free_pages(&self) -> Result<Option<i64>, sqlx::Error> {
        let Some(sql) = self.dialect().free_pages_sql() else {
            return Ok(None);
        };
        let row = sqlx::raw_sql(sql).fetch_one(&self.pool).await?;
        Ok(Some(sqlx::Row::try_get::<i64, _>(&row, 0)?))
    }

    /// Give at most `pages` free pages back to the file system; returns `false` for a backend that
    /// needs no such step.
    pub async fn reclaim_pages(&self, pages: u32) -> Result<bool, sqlx::Error> {
        let Some(sql) = self.dialect().reclaim_pages_sql(pages) else {
            return Ok(false);
        };
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(true)
    }
}

/// Open a pool of at most `max_connections` read-only connections to another program's SQLite file
/// at `path` (`mode=ro`, `query_only`, [`SQLITE_BUSY_TIMEOUT_MS`]). The file must exist; it is
/// never created, migrated, or written, and its journal mode is left as its owner set it, so
/// readers in WAL mode never block the owner's writer. Fails within `timeout` with the cause.
pub async fn open_sqlite_read_only(path: &Path, max_connections: u32, timeout: Duration) -> Result<DbPool, DbError> {
    sqlx::any::install_default_drivers();
    if !path.is_file() {
        return Err(DbError::Missing(path.to_path_buf()));
    }
    let options = sqlx::any::AnyConnectOptions::from_str(&sqlite_read_only_url(path))
        .map_err(|e| DbError::Config(format!("invalid database URL: {e}")))?;
    let connect = AnyPoolOptions::new()
        .max_connections(max_connections.max(1))
        .min_connections(0)
        .acquire_timeout(timeout)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::raw_sql("PRAGMA query_only = ON").execute(&mut *conn).await?;
                sqlx::raw_sql(AssertSqlSafe(format!("PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}")))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options);
    let pool = match tokio::time::timeout(timeout, connect).await {
        Ok(r) => r?,
        Err(_) => {
            return Err(DbError::Timeout(timeout));
        }
    };
    Ok(DbPool {
        pool,
        backend: DbBackend::Sqlite,
    })
}

/// Open one connection directly (outside any pool) and close it again.
pub async fn probe(target: &DbTarget, timeout: Duration) -> Result<(), DbError> {
    let conn = connect_direct(target, timeout).await?;
    let _ = conn.close().await;
    Ok(())
}

/// One direct connection within `timeout`, without the pool's per-connection settings.
pub async fn connect_direct(target: &DbTarget, timeout: Duration) -> Result<AnyConnection, DbError> {
    sqlx::any::install_default_drivers();
    match tokio::time::timeout(timeout, AnyConnection::connect_with(target.options())).await {
        Ok(Ok(conn)) => Ok(conn),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(DbError::Timeout(timeout)),
    }
}

fn pool_options(target: &DbTarget, cfg: &DatabaseConfig) -> AnyPoolOptions {
    let options = AnyPoolOptions::new().acquire_timeout(cfg.acquire_timeout());
    let Some(location) = target.sqlite_location() else {
        return options.max_connections(cfg.max_connections);
    };
    let wal = matches!(location, SqliteLocation::File(_));
    options
        .max_connections(1)
        .min_connections(0)
        // A named in-memory database lives only while a connection is open.
        .idle_timeout(None::<Duration>)
        .max_lifetime(None::<Duration>)
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                if wal {
                    sqlx::raw_sql("PRAGMA journal_mode = WAL").execute(&mut *conn).await?;
                }
                sqlx::raw_sql("PRAGMA synchronous = NORMAL").execute(&mut *conn).await?;
                sqlx::raw_sql(AssertSqlSafe(format!("PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}")))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
}

/// Create the directory of a SQLite file and, for a new file, set the file-level settings.
/// Returns whether the file was new.
async fn prepare_sqlite_file(target: &DbTarget, timeout: Duration) -> Result<bool, DbError> {
    let Some(SqliteLocation::File(path)) = target.sqlite_location() else {
        return Ok(false);
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|source| DbError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let is_new = match std::fs::metadata(path) {
        Ok(meta) => meta.len() == 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(source) => {
            return Err(DbError::Io {
                path: path.clone(),
                source,
            });
        }
    };
    let Some(create) = target.sqlite_create_options()?.filter(|_| is_new) else {
        return Ok(false);
    };
    let mut conn = match tokio::time::timeout(timeout, AnyConnection::connect_with(&create)).await {
        Ok(r) => r?,
        Err(_) => {
            return Err(DbError::Timeout(timeout));
        }
    };
    sqlx::raw_sql("PRAGMA auto_vacuum = INCREMENTAL")
        .execute(&mut conn)
        .await?;
    sqlx::raw_sql("PRAGMA journal_mode = WAL").execute(&mut conn).await?;
    conn.close().await?;
    Ok(true)
}

/// Connection state published to `/ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DbState {
    /// Not connected yet; retrying.
    Connecting,
    /// Connected; applying or verifying migrations.
    Migrating,
    /// Connected with the expected schema.
    Ready,
    /// Was ready; the connection failed and is being re-established.
    Disconnected,
    /// The schema cannot be used; the service is stopping with exit code 6.
    Failed,
}

impl DbState {
    /// Name used in logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            DbState::Connecting => "connecting",
            DbState::Migrating => "migrating",
            DbState::Ready => "ready",
            DbState::Disconnected => "disconnected",
            DbState::Failed => "failed",
        }
    }
}

/// Snapshot of the database connection.
#[derive(Debug, Clone, Serialize)]
pub struct DbStatus {
    /// Backend
    pub backend: DbBackend,
    /// Redacted connection URL
    pub target: String,
    /// Current state
    pub state: DbState,
    /// Why the state is not `ready`, when known
    pub reason: Option<String>,
    /// When the state last changed (UTC unix microseconds)
    pub since_us: i64,
    /// Migration status from the last successful check
    pub migration: Option<MigrationStatus>,
}

impl DbStatus {
    /// Ready to serve: connected and every migration applied.
    pub fn is_ready(&self) -> bool {
        self.state == DbState::Ready && self.migration.as_ref().is_some_and(MigrationStatus::is_current)
    }
}

/// Read side of the pool that the supervisor publishes while the database is ready.
#[derive(Debug, Clone)]
pub struct PoolHandle {
    rx: watch::Receiver<Option<DbPool>>,
}

impl PoolHandle {
    /// A handle that always yields `pool`, for tools and tests that open the pool themselves.
    pub fn fixed(pool: DbPool) -> Self {
        Self {
            rx: watch::channel(Some(pool)).1,
        }
    }

    /// A handle following `rx`: whatever pool it holds, or none.
    pub fn watching(rx: watch::Receiver<Option<DbPool>>) -> Self {
        Self { rx }
    }

    /// The pool, or `None` while the database is not ready.
    pub fn get(&self) -> Option<DbPool> {
        self.rx.borrow().clone()
    }
}

/// Shared, observable [`DbStatus`], plus the pool while the database is ready.
#[derive(Debug, Clone)]
pub struct DbHealth {
    tx: Arc<watch::Sender<DbStatus>>,
    pool: Arc<watch::Sender<Option<DbPool>>>,
    ready: Arc<watch::Sender<bool>>,
}

impl DbHealth {
    /// Initial state: connecting to `target`.
    pub fn new(target: &DbTarget) -> Self {
        let status = DbStatus {
            backend: target.backend(),
            target: target.redacted().to_string(),
            state: DbState::Connecting,
            reason: None,
            since_us: now_us(),
            migration: None,
        };
        Self {
            tx: Arc::new(watch::channel(status).0),
            pool: Arc::new(watch::channel(None).0),
            ready: Arc::new(watch::channel(false).0),
        }
    }

    /// Handle through which stores reach the pool; it yields `None` unless the state is `ready`.
    pub fn pool_handle(&self) -> PoolHandle {
        PoolHandle {
            rx: self.pool.subscribe(),
        }
    }

    /// `true` while the stores can reach the pool: set once the pool is published after the schema
    /// check, cleared as soon as the state leaves `ready`.
    pub fn ready_signal(&self) -> watch::Receiver<bool> {
        self.ready.subscribe()
    }

    /// Current snapshot.
    pub fn status(&self) -> DbStatus {
        self.tx.borrow().clone()
    }

    /// Whether the database is ready.
    pub fn is_ready(&self) -> bool {
        self.tx.borrow().is_ready()
    }

    /// Receiver notified on every change.
    pub fn subscribe(&self) -> watch::Receiver<DbStatus> {
        self.tx.subscribe()
    }

    fn set(&self, state: DbState, reason: Option<String>) {
        if state != DbState::Ready {
            self.pool.send_replace(None);
            self.ready.send_if_modified(|r| std::mem::replace(r, false));
        }
        self.tx.send_modify(|s| {
            if s.state != state {
                s.since_us = now_us();
            }
            s.state = state;
            s.reason = reason;
        });
    }

    /// Publish `pool` to the stores; called once the schema is current.
    fn attach_pool(&self, pool: &DbPool) {
        self.pool.send_replace(Some(pool.clone()));
        self.ready.send_if_modified(|r| !std::mem::replace(r, true));
    }

    fn set_ready(&self, migration: MigrationStatus) {
        self.tx.send_modify(|s| {
            if s.state != DbState::Ready {
                s.since_us = now_us();
            }
            s.state = DbState::Ready;
            s.reason = None;
            s.migration = Some(migration);
        });
    }
}

/// Current time (UTC unix microseconds).
pub fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// Counters of the connection lifecycle, kept by the owner's metrics.
pub trait DbObserver: Send + Sync {
    /// A connect or reconnect attempt started.
    fn connect_attempt(&self);
    /// A connect or reconnect attempt failed.
    fn connect_failure(&self);
    /// A periodic health check ran.
    fn health_check(&self);
    /// A periodic health check failed.
    fn health_check_failure(&self);
    /// A ready connection was lost.
    fn disconnect(&self);
    /// The migration check passed.
    fn migration_check(&self);
}

/// Plain [`DbObserver`] counters.
#[derive(Debug, Default)]
pub struct DbCounters {
    /// Connect and reconnect attempts.
    pub connect_attempts: AtomicU64,
    /// Failed attempts.
    pub connect_failures: AtomicU64,
    /// Health checks.
    pub health_checks: AtomicU64,
    /// Failed health checks.
    pub health_check_failures: AtomicU64,
    /// Lost connections.
    pub disconnects: AtomicU64,
    /// Passed migration checks.
    pub migration_checks: AtomicU64,
}

impl DbCounters {
    /// Value of `counter`.
    pub fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }
}

impl DbObserver for DbCounters {
    fn connect_attempt(&self) {
        self.connect_attempts.fetch_add(1, Ordering::Relaxed);
    }
    fn connect_failure(&self) {
        self.connect_failures.fetch_add(1, Ordering::Relaxed);
    }
    fn health_check(&self) {
        self.health_checks.fetch_add(1, Ordering::Relaxed);
    }
    fn health_check_failure(&self) {
        self.health_check_failures.fetch_add(1, Ordering::Relaxed);
    }
    fn disconnect(&self) {
        self.disconnects.fetch_add(1, Ordering::Relaxed);
    }
    fn migration_check(&self) {
        self.migration_checks.fetch_add(1, Ordering::Relaxed);
    }
}

/// Reconnect delay and failure-log throttling.
struct Reconnect {
    backoff: ExponentialBackoff,
    initial: Duration,
    throttle: PeerDownThrottle,
    last_reason: Option<String>,
    attempts: u64,
}

impl Reconnect {
    fn new(cfg: &DatabaseConfig) -> Self {
        Self {
            backoff: ExponentialBackoff::new(cfg.connect_retry_initial(), cfg.connect_retry_max()),
            initial: cfg.connect_retry_initial(),
            throttle: PeerDownThrottle::with_config(ThrottleConfig {
                warn_relog_interval: FAILURE_RELOG_INTERVAL,
                escalation_threshold: FAILURE_ESCALATION,
            }),
            last_reason: None,
            attempts: 0,
        }
    }

    /// Record a failure, log it when due, and return the delay before the next attempt.
    fn failed(&mut self, event: &str, target: &DbTarget, reason: &str) -> Duration {
        self.attempts += 1;
        let delay = self.backoff.current();
        self.backoff.advance();
        let changed = self.last_reason.as_deref() != Some(reason);
        self.last_reason = Some(reason.to_string());
        let log = target.names().log;
        let backend = target.backend();
        let url = target.redacted();
        let attempt = self.attempts;
        let retry_ms = delay.as_millis();
        match self.throttle.on_failure() {
            LogDecision::Warn { suppressed_since_last } => {
                warn!(
                    "{log}: {event} backend={backend} target=\"{url}\" attempt={attempt} retry.ms={retry_ms} suppressed={suppressed_since_last} err=\"{reason}\""
                );
            }
            LogDecision::Escalate {
                down_for_ms,
                suppressed,
            } => {
                error!(
                    "{log}: unavailable.persistent backend={backend} target=\"{url}\" down.for.ms={down_for_ms} attempt={attempt} suppressed={suppressed} err=\"{reason}\" hint=\"running degraded; /ready answers 503 until the database answers\""
                );
            }
            LogDecision::Suppress if changed => {
                warn!("{log}: {event} backend={backend} target=\"{url}\" attempt={attempt} retry.ms={retry_ms} err=\"{reason}\"");
            }
            LogDecision::Suppress => {}
        }
        delay
    }

    /// Record a success; logs the recovery after earlier failures.
    fn succeeded(&mut self, target: &DbTarget) {
        if let Some(stats) = self.throttle.on_success() {
            info!(
                "{}: connect.recovered backend={} target=\"{}\" downtime.ms={} attempts={} suppressed={}",
                target.names().log,
                target.backend(),
                target.redacted(),
                stats.downtime_ms,
                self.attempts,
                stats.suppressed
            );
        }
        self.backoff.reset_to(self.initial);
        self.last_reason = None;
        self.attempts = 0;
    }
}

/// Owns the connection lifecycle: connect, migrate, watch, reconnect.
pub struct Supervisor {
    target: DbTarget,
    cfg: DatabaseConfig,
    health: DbHealth,
    schema: Arc<Schema>,
    observer: Arc<dyn DbObserver>,
}

impl Supervisor {
    /// Supervisor for `target` with the migrations of `schema`, publishing to `health` and
    /// counting into `observer`.
    pub fn new(
        target: DbTarget,
        cfg: DatabaseConfig,
        health: DbHealth,
        schema: Arc<Schema>,
        observer: Arc<dyn DbObserver>,
    ) -> Self {
        Self {
            target,
            cfg,
            health,
            schema,
            observer,
        }
    }

    fn names(&self) -> &'static DbNames {
        self.target.names()
    }

    /// Run until `stop` turns `true` (returns the pool, if one was opened) or the schema turns out
    /// unusable (returns [`MigrationError::Failed`] after closing the pool).
    ///
    /// A migration in progress is never interrupted by `stop`: on MySQL, DDL cut off midway
    /// leaves the migration marked as failed.
    pub async fn run(self, mut stop: watch::Receiver<bool>) -> Result<Option<DbPool>, MigrationError> {
        let backend = self.target.backend();
        let log = self.names().log;
        let mut reconnect = Reconnect::new(&self.cfg);
        info!(
            "{log}: connect.start backend={backend} target=\"{}\" run_migrations={}",
            self.target.redacted(),
            self.cfg.run_migrations
        );

        let pool = loop {
            self.observer.connect_attempt();
            let opened = tokio::select! {
                r = DbPool::open(&self.target, &self.cfg) => r,
                _ = stopped(&mut stop) => return Ok(None),
            };
            match opened {
                Ok(pool) => {
                    break pool;
                }
                Err(e) => {
                    self.observer.connect_failure();
                    let reason = self.target.describe(&e);
                    self.health.set(DbState::Connecting, Some(reason.clone()));
                    let delay = reconnect.failed("connect.failed", &self.target, &reason);
                    if sleep_or_stop(delay, &mut stop).await {
                        return Ok(None);
                    }
                }
            }
        };
        reconnect.succeeded(&self.target);
        info!(
            "{log}: connected backend={backend} target=\"{}\"",
            self.target.redacted()
        );

        loop {
            self.health.set(DbState::Migrating, None);
            match migrate::prepare(pool.pool(), backend, &self.schema, self.cfg.run_migrations).await {
                Ok(status) => {
                    self.observer.migration_check();
                    info!("{log}: ready backend={backend} migrations=\"{}\"", status.summary());
                    self.health.set_ready(status);
                    self.health.attach_pool(&pool);
                }
                Err(MigrationError::Unavailable(reason)) => {
                    self.health.set(DbState::Disconnected, Some(reason.clone()));
                    if !self.recover(&pool, &mut reconnect, reason, &mut stop).await {
                        return Ok(Some(pool));
                    }
                    continue;
                }
                Err(e @ MigrationError::Failed(_)) => {
                    error!("{log}: migration.failed backend={backend} err=\"{e}\" hint=\"stopping with exit code 6\"");
                    self.health.set(DbState::Failed, Some(e.to_string()));
                    pool.close().await;
                    return Err(e);
                }
            }

            let Some(reason) = self.watch(&pool, &mut stop).await else {
                return Ok(Some(pool));
            };
            self.observer.disconnect();
            self.health.set(DbState::Disconnected, Some(reason.clone()));
            if !self.recover(&pool, &mut reconnect, reason, &mut stop).await {
                return Ok(Some(pool));
            }
        }
    }

    /// Health-check the pool every interval; returns the failure reason, or `None` when stopped.
    async fn watch(&self, pool: &DbPool, stop: &mut watch::Receiver<bool>) -> Option<String> {
        let mut tick = tokio::time::interval(self.cfg.health_check_interval());
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stopped(stop) => return None,
            }
            self.observer.health_check();
            let checked = tokio::select! {
                r = self.check(pool) => r,
                _ = stopped(stop) => return None,
            };
            if let Err(reason) = checked {
                self.observer.health_check_failure();
                return Some(reason);
            }
        }
    }

    /// Retry until the pool answers again; `false` when stopped first.
    async fn recover(
        &self,
        pool: &DbPool,
        reconnect: &mut Reconnect,
        first: String,
        stop: &mut watch::Receiver<bool>,
    ) -> bool {
        let mut reason = first;
        let mut event = "connection.lost";
        loop {
            let delay = reconnect.failed(event, &self.target, &reason);
            event = "reconnect.failed";
            if sleep_or_stop(delay, stop).await {
                return false;
            }
            self.observer.connect_attempt();
            let checked = tokio::select! {
                r = self.check(pool) => r,
                _ = stopped(stop) => return false,
            };
            match checked {
                Ok(()) => {
                    reconnect.succeeded(&self.target);
                    return true;
                }
                Err(r) => {
                    self.observer.connect_failure();
                    self.health.set(DbState::Disconnected, Some(r.clone()));
                    reason = r;
                }
            }
        }
    }

    /// Health check with a readable reason on failure.
    async fn check(&self, pool: &DbPool) -> Result<(), String> {
        let timeout = self.cfg.acquire_timeout();
        let Err(e) = pool.health_check(timeout).await else {
            return Ok(());
        };
        // The pool reports a connect failure as a timeout; one direct attempt names the cause.
        if matches!(e, DbError::Timeout(_) | DbError::Sqlx(sqlx::Error::PoolTimedOut)) {
            if let Err(direct) = probe(&self.target, timeout).await {
                return Err(self.target.describe(&direct));
            }
        }
        Err(self.target.describe(&e))
    }
}

/// Resolves once `stop` is `true` or its sender is gone.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|s| *s).await;
}

/// Sleep for `delay`; returns `true` when `stop` fired first.
async fn sleep_or_stop(delay: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        _ = stopped(stop) => true,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use sqlx::Row;

    use super::*;
    use crate::config::Password;
    use crate::migrate::tests::test_schema;

    fn sqlite_cfg(path: PathBuf) -> DatabaseConfig {
        DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: path,
            ..DatabaseConfig::default()
        }
    }

    async fn pragma(pool: &AnyPool, sql: &'static str) -> String {
        let row = sqlx::raw_sql(sql).fetch_one(pool).await.unwrap();
        match row.try_get::<String, _>(0) {
            Ok(s) => s,
            Err(_) => row.try_get::<i64, _>(0).unwrap().to_string(),
        }
    }

    #[tokio::test]
    async fn sqlite_file_is_created_with_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("deeper").join("t.sqlite3");
        let cfg = sqlite_cfg(path.clone());
        let target = DbTarget::from_config(&cfg).unwrap();
        let db = DbPool::open(&target, &cfg).await.unwrap();
        assert!(path.is_file());
        assert_eq!(pragma(db.pool(), "PRAGMA journal_mode").await, "wal");
        assert_eq!(pragma(db.pool(), "PRAGMA auto_vacuum").await, "2");
        assert_eq!(pragma(db.pool(), "PRAGMA synchronous").await, "1");
        assert_eq!(
            pragma(db.pool(), "PRAGMA busy_timeout").await,
            SQLITE_BUSY_TIMEOUT_MS.to_string()
        );
        assert_eq!(db.pool().options().get_max_connections(), 1);
        db.health_check(Duration::from_secs(1)).await.unwrap();
        db.close().await;
    }

    #[tokio::test]
    async fn two_sqlite_files_are_open_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let a = DbTarget::from_config(&sqlite_cfg(dir.path().join("a.sqlite3"))).unwrap();
        let b = DbTarget::from_config(&sqlite_cfg(dir.path().join("b.sqlite3"))).unwrap();
        let (da, db) = (
            DbPool::open(&a, &DatabaseConfig::default()).await.unwrap(),
            DbPool::open(&b, &DatabaseConfig::default()).await.unwrap(),
        );
        let schema = test_schema("_x_migrations");
        migrate::prepare(da.pool(), DbBackend::Sqlite, &schema, true)
            .await
            .unwrap();
        assert!(migrate::status(da.pool(), DbBackend::Sqlite, &schema)
            .await
            .unwrap()
            .is_current());
        assert!(
            !migrate::status(db.pool(), DbBackend::Sqlite, &schema)
                .await
                .unwrap()
                .table_present,
            "each file has its own schema"
        );
        da.close().await;
        db.close().await;
    }

    #[tokio::test]
    async fn open_existing_never_creates_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("absent.sqlite3");
        let cfg = sqlite_cfg(path.clone());
        let target = DbTarget::from_config(&cfg).unwrap();
        let err = DbPool::open_existing(&target, &cfg).await.unwrap_err();
        assert!(matches!(err, DbError::Missing(_)), "{err}");
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_read_only_pool_reads_another_programs_file_while_it_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.sqlite3");
        let wait = Duration::from_secs(2);
        assert!(
            matches!(
                open_sqlite_read_only(&path, 2, wait).await.unwrap_err(),
                DbError::Missing(_)
            ),
            "the file is never created"
        );
        assert!(!path.exists());

        let cfg = sqlite_cfg(path.clone());
        let owner = DbPool::open(&DbTarget::from_config(&cfg).unwrap(), &cfg).await.unwrap();
        sqlx::raw_sql("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT NOT NULL); INSERT INTO t (v) VALUES ('a')")
            .execute(owner.pool())
            .await
            .unwrap();
        let reader = open_sqlite_read_only(&path, 2, wait).await.unwrap();
        let count = |p: AnyPool| async move {
            sqlx::raw_sql("SELECT COUNT(*) FROM t")
                .fetch_one(&p)
                .await
                .unwrap()
                .try_get::<i64, _>(0)
                .unwrap()
        };
        assert_eq!(count(reader.pool().clone()).await, 1);
        assert_eq!(pragma(reader.pool(), "PRAGMA query_only").await, "1");
        assert_eq!(
            pragma(reader.pool(), "PRAGMA busy_timeout").await,
            SQLITE_BUSY_TIMEOUT_MS.to_string()
        );
        assert!(
            sqlx::raw_sql("INSERT INTO t (v) VALUES ('x')")
                .execute(reader.pool())
                .await
                .is_err(),
            "nothing is written"
        );
        // The owner keeps writing while the reader is open, and the reader sees it.
        sqlx::raw_sql("INSERT INTO t (v) VALUES ('b')")
            .execute(owner.pool())
            .await
            .unwrap();
        assert_eq!(count(reader.pool().clone()).await, 2);
        assert_eq!(
            pragma(owner.pool(), "PRAGMA journal_mode").await,
            "wal",
            "the owner's journal mode is untouched"
        );
        reader.close().await;
        // Once the owner closed its file (the WAL checkpointed away), a reader still opens it.
        owner.close().await;
        let reader = open_sqlite_read_only(&path, 1, wait).await.unwrap();
        assert_eq!(count(reader.pool().clone()).await, 2);
        reader.close().await;
    }

    #[tokio::test]
    async fn unreachable_mysql_reports_the_cause() {
        // Port 1 on loopback: nothing listens there, so the connection is refused at once.
        let cfg = DatabaseConfig {
            password: Password::new("x"),
            port: 1,
            acquire_timeout_ms: 2_000,
            ..DatabaseConfig::default()
        };
        let target = DbTarget::from_config(&cfg).unwrap();
        let err = DbPool::open(&target, &cfg).await.unwrap_err();
        let text = err.describe(DbBackend::MySql);
        assert!(
            matches!(err, DbError::Sqlx(sqlx::Error::Io(_)) | DbError::Timeout(_)),
            "{text}"
        );
        assert!(text.contains("KUNLUN_DB_HOST"), "{text}");
    }

    #[tokio::test]
    async fn supervisor_reaches_ready_with_the_owners_schema() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = DatabaseConfig {
            health_check_interval_ms: 20,
            ..sqlite_cfg(dir.path().join("s.sqlite3"))
        };
        let target = DbTarget::from_config(&cfg).unwrap();
        let health = DbHealth::new(&target);
        let counters = Arc::new(DbCounters::default());
        let (stop_tx, stop_rx) = watch::channel(false);
        let schema = Arc::new(test_schema("_owner_migrations"));
        let task = tokio::spawn(Supervisor::new(target, cfg, health.clone(), schema, counters.clone()).run(stop_rx));
        let mut rx = health.subscribe();
        tokio::time::timeout(Duration::from_secs(10), rx.wait_for(DbStatus::is_ready))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(health.status().migration.unwrap().applied_version(), Some(2));
        health
            .pool_handle()
            .get()
            .expect("pool published while ready")
            .health_check(Duration::from_secs(1))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(DbCounters::get(&counters.health_checks) > 0);
        assert_eq!(DbCounters::get(&counters.migration_checks), 1);
        stop_tx.send(true).unwrap();
        let pool = task.await.unwrap().unwrap().expect("pool");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _owner_migrations")
            .fetch_one(pool.pool())
            .await
            .unwrap();
        assert_eq!(n, 2);
        pool.close().await;
    }

    #[tokio::test]
    async fn supervisor_names_the_owner_while_mysql_is_unreachable() {
        static QUOTE: DbNames = DbNames {
            log: "quote.db",
            env: "KUNLUN_QUOTE_DB",
            program: "kunlun-quote",
        };
        let cfg = DatabaseConfig {
            password: Password::new("x"),
            port: 1,
            acquire_timeout_ms: 500,
            connect_retry_initial_ms: 10,
            connect_retry_max_ms: 20,
            ..DatabaseConfig::default()
        };
        let target = DbTarget::from_config(&cfg).unwrap().with_names(&QUOTE);
        let health = DbHealth::new(&target);
        let counters = Arc::new(DbCounters::default());
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(
            Supervisor::new(
                target,
                cfg,
                health.clone(),
                Arc::new(test_schema("_q")),
                counters.clone(),
            )
            .run(stop_rx),
        );
        let mut rx = health.subscribe();
        let status = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|s| s.reason.is_some()))
            .await
            .unwrap()
            .unwrap()
            .clone();
        assert_eq!(status.state, DbState::Connecting);
        assert!(status.target.contains(":***@"), "{}", status.target);
        assert!(
            status.reason.as_deref().unwrap().contains("KUNLUN_QUOTE_DB_HOST"),
            "{status:?}"
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            while DbCounters::get(&counters.connect_failures) < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        stop_tx.send(true).unwrap();
        let out = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(out, Ok(None)));
    }

    #[tokio::test]
    async fn supervisor_fails_when_migrations_are_missing_and_may_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = DatabaseConfig {
            run_migrations: false,
            ..sqlite_cfg(dir.path().join("v.sqlite3"))
        };
        let target = DbTarget::from_config(&cfg).unwrap();
        let health = DbHealth::new(&target);
        let (_stop_tx, stop_rx) = watch::channel(false);
        let out = Supervisor::new(
            target,
            cfg,
            health.clone(),
            Arc::new(test_schema("_v_migrations")),
            Arc::new(DbCounters::default()),
        )
        .run(stop_rx)
        .await;
        assert!(matches!(out, Err(MigrationError::Failed(_))), "{out:?}");
        let status = health.status();
        assert_eq!(status.state, DbState::Failed);
        assert!(status.reason.unwrap().contains("_v_migrations"));
    }

    #[test]
    fn readiness_needs_ready_state_and_current_migrations() {
        let target = DbTarget::sqlite(SqliteLocation::Memory("health".into())).unwrap();
        let health = DbHealth::new(&target);
        assert_eq!(health.status().state, DbState::Connecting);
        health.set(DbState::Migrating, None);
        assert!(!health.is_ready());
        let behind = MigrationStatus {
            table_present: true,
            expected: vec![1],
            pending: vec![1],
            ..MigrationStatus::default()
        };
        health.set_ready(behind);
        assert!(!health.is_ready());
        let current = MigrationStatus {
            table_present: true,
            expected: vec![1],
            applied: vec![1],
            ..MigrationStatus::default()
        };
        health.set_ready(current);
        assert!(health.is_ready());
        health.set(DbState::Disconnected, Some("lost".into()));
        assert!(!health.is_ready());
        assert_eq!(health.status().reason.as_deref(), Some("lost"));
    }

    #[tokio::test]
    async fn pool_is_published_only_while_ready() {
        let target = DbTarget::sqlite(SqliteLocation::Memory("pool-publish".into())).unwrap();
        let pool = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
        let health = DbHealth::new(&target);
        let handle = health.pool_handle();
        let mut ready = health.ready_signal();
        assert!(handle.get().is_none());
        assert!(!*ready.borrow_and_update());
        health.set_ready(MigrationStatus {
            table_present: true,
            expected: vec![1],
            applied: vec![1],
            ..MigrationStatus::default()
        });
        assert!(!*ready.borrow(), "the signal waits for the pool");
        health.attach_pool(&pool);
        assert!(handle.get().is_some());
        assert!(ready.has_changed().unwrap());
        assert!(*ready.borrow_and_update());
        health.set(DbState::Disconnected, Some("lost".into()));
        assert!(handle.get().is_none());
        assert!(!*ready.borrow_and_update());
        health.set(DbState::Disconnected, Some("still lost".into()));
        assert!(!ready.has_changed().unwrap());
        assert!(PoolHandle::fixed(pool.clone()).get().is_some());
        let (tx, rx) = watch::channel(None);
        let watching = PoolHandle::watching(rx);
        assert!(watching.get().is_none());
        tx.send_replace(Some(pool.clone()));
        assert!(watching.get().is_some());
        pool.close().await;
    }
}
