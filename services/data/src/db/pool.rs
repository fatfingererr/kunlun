//! Connection pool, SQLite file setup, health checks, and the connection supervisor.
//!
//! The pool and the supervisor are `kunlun_db::pool`; this module binds the supervisor to
//! kunlun-data's migrations and counters.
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
//!   ([`crate::db::SQLITE_BUSY_TIMEOUT_MS`]). sqlx sets none of them by default.
//! - The pool holds a single connection: SQLite allows one writer at a time.
//!
//! # Supervisor
//!
//! [`Supervisor::run`] owns the connection lifecycle and publishes it through [`DbHealth`]:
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
//! bounded number of lines; a change of cause is always logged.
//!
//! The supervisor also publishes the pool itself, but only while the state is `ready`: stores
//! read it through a [`PoolHandle`] and report a transient error otherwise, so nothing is written
//! before the schema has been verified. [`DbHealth::ready_signal`] turns `true` once that pool is
//! published and `false` as soon as the state leaves `ready`; the spool replayer and retention
//! wait on it.

use std::sync::Arc;

use tokio::sync::watch;

pub use kunlun_db::pool::{connect_direct, now_us, probe, DbHealth, DbObserver, DbPool, DbState, DbStatus, PoolHandle};

use crate::config::DatabaseConfig;
use crate::db::migrate::{self, MigrationError};
use crate::db::DbTarget;
use crate::metrics::DataMetrics;

impl DbObserver for DataMetrics {
    fn connect_attempt(&self) {
        DataMetrics::inc(&self.db_connect_attempts);
    }
    fn connect_failure(&self) {
        DataMetrics::inc(&self.db_connect_failures);
    }
    fn health_check(&self) {
        DataMetrics::inc(&self.db_health_checks);
    }
    fn health_check_failure(&self) {
        DataMetrics::inc(&self.db_health_check_failures);
    }
    fn disconnect(&self) {
        DataMetrics::inc(&self.db_disconnects);
    }
    fn migration_check(&self) {
        DataMetrics::inc(&self.db_migration_checks);
    }
}

/// Owns the connection lifecycle: connect, migrate, watch, reconnect.
pub struct Supervisor(kunlun_db::pool::Supervisor);

impl Supervisor {
    /// Supervisor for `target`, publishing to `health`.
    pub fn new(target: DbTarget, cfg: DatabaseConfig, health: DbHealth, metrics: Arc<DataMetrics>) -> Self {
        Self(kunlun_db::pool::Supervisor::new(
            target,
            cfg,
            health,
            migrate::schema(),
            metrics,
        ))
    }

    /// Run until `stop` turns `true` (returns the pool, if one was opened) or the schema turns out
    /// unusable (returns [`MigrationError::Failed`] after closing the pool).
    ///
    /// A migration in progress is never interrupted by `stop`: on MySQL, DDL cut off midway
    /// leaves the migration marked as failed.
    pub async fn run(self, stop: watch::Receiver<bool>) -> Result<Option<DbPool>, MigrationError> {
        self.0.run(stop).await
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use sqlx::{AnyPool, Row};

    use super::*;
    use crate::config::{DbBackend, Password};
    use crate::db::SQLITE_BUSY_TIMEOUT_MS;

    fn sqlite_cfg(path: PathBuf) -> DatabaseConfig {
        DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: path,
            ..DatabaseConfig::default()
        }
    }

    async fn pragma(pool: &AnyPool, name: &'static str) -> String {
        let sql: &'static str = match name {
            "journal_mode" => "PRAGMA journal_mode",
            "auto_vacuum" => "PRAGMA auto_vacuum",
            "synchronous" => "PRAGMA synchronous",
            "busy_timeout" => "PRAGMA busy_timeout",
            other => panic!("unexpected pragma {other}"),
        };
        let row = sqlx::raw_sql(sql).fetch_one(pool).await.unwrap();
        match row.try_get::<String, _>(0) {
            Ok(s) => s,
            Err(_) => row.try_get::<i64, _>(0).unwrap().to_string(),
        }
    }

    #[tokio::test]
    async fn sqlite_file_is_created_with_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("deeper").join("kunlun.sqlite3");
        let cfg = sqlite_cfg(path.clone());
        let target = DbTarget::from_config(&cfg).unwrap();
        let db = DbPool::open(&target, &cfg).await.unwrap();
        assert!(path.is_file());
        migrate::prepare(db.pool(), DbBackend::Sqlite, true).await.unwrap();
        assert_eq!(pragma(db.pool(), "journal_mode").await, "wal");
        assert_eq!(pragma(db.pool(), "auto_vacuum").await, "2");
        assert_eq!(pragma(db.pool(), "synchronous").await, "1");
        assert_eq!(
            pragma(db.pool(), "busy_timeout").await,
            SQLITE_BUSY_TIMEOUT_MS.to_string()
        );
        assert_eq!(db.pool().options().get_max_connections(), 1);
        db.health_check(Duration::from_secs(1)).await.unwrap();
        db.close().await;

        // Reopening keeps the file-level settings and the schema.
        let db = DbPool::open(&target, &cfg).await.unwrap();
        assert_eq!(pragma(db.pool(), "auto_vacuum").await, "2");
        assert!(migrate::status(db.pool(), DbBackend::Sqlite)
            .await
            .unwrap()
            .is_current());
        db.close().await;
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
        assert!(text.contains("KUNLUN_DB_HOST"), "{text}");
        assert_eq!(
            target.describe(&err),
            text,
            "the data target carries the kunlun database's names"
        );
    }

    #[tokio::test]
    async fn supervisor_reaches_ready_on_sqlite_and_returns_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = DatabaseConfig {
            health_check_interval_ms: 20,
            ..sqlite_cfg(dir.path().join("s.sqlite3"))
        };
        let target = DbTarget::from_config(&cfg).unwrap();
        let health = DbHealth::new(&target);
        assert!(!health.is_ready());
        let metrics = Arc::new(DataMetrics::default());
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(Supervisor::new(target, cfg, health.clone(), metrics.clone()).run(stop_rx));
        let mut rx = health.subscribe();
        tokio::time::timeout(Duration::from_secs(10), rx.wait_for(DbStatus::is_ready))
            .await
            .unwrap()
            .unwrap();
        let status = health.status();
        assert_eq!(status.state, DbState::Ready);
        assert!(status.reason.is_none());
        assert_eq!(status.migration.as_ref().unwrap().applied_version(), Some(7));
        // While ready, the stores reach the pool.
        let handle = health.pool_handle();
        handle
            .get()
            .expect("pool published while ready")
            .health_check(Duration::from_secs(1))
            .await
            .unwrap();
        // Health checks keep running while ready.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(DataMetrics::get(&metrics.db_health_checks) > 0);
        assert_eq!(DataMetrics::get(&metrics.db_health_check_failures), 0);
        assert_eq!(DataMetrics::get(&metrics.db_migration_checks), 1);
        stop_tx.send(true).unwrap();
        let pool = task.await.unwrap().unwrap().expect("pool");
        pool.close().await;
    }

    #[tokio::test]
    async fn supervisor_stays_degraded_while_mysql_is_unreachable() {
        let cfg = DatabaseConfig {
            password: Password::new("x"),
            port: 1,
            acquire_timeout_ms: 500,
            connect_retry_initial_ms: 10,
            connect_retry_max_ms: 20,
            ..DatabaseConfig::default()
        };
        let target = DbTarget::from_config(&cfg).unwrap();
        let health = DbHealth::new(&target);
        let metrics = Arc::new(DataMetrics::default());
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(Supervisor::new(target, cfg, health.clone(), metrics.clone()).run(stop_rx));
        let mut rx = health.subscribe();
        let status = tokio::time::timeout(Duration::from_secs(10), rx.wait_for(|s| s.reason.is_some()))
            .await
            .unwrap()
            .unwrap()
            .clone();
        assert_eq!(status.state, DbState::Connecting);
        assert!(!status.is_ready());
        assert!(status.target.contains(":***@"), "{}", status.target);
        assert!(
            status.reason.as_deref().unwrap().contains("KUNLUN_DB_HOST"),
            "{status:?}"
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            while DataMetrics::get(&metrics.db_connect_failures) < 2 {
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
        let out = Supervisor::new(target, cfg, health.clone(), Arc::new(DataMetrics::default()))
            .run(stop_rx)
            .await;
        assert!(matches!(out, Err(MigrationError::Failed(_))), "{out:?}");
        let status = health.status();
        assert_eq!(status.state, DbState::Failed);
        assert!(status.reason.unwrap().contains("_sqlx_migrations"));
    }
}
