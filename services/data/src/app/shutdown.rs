//! Graceful shutdown.
//!
//! Order:
//!
//! 1. **Stop replay and retention:** they are signalled first, so that the writer has the
//!    database to itself; a replay chunk cut off here is replayed again after the next start.
//! 2. **Stop intake and drain the writer:** the intake worker stops taking payloads and the writer
//!    stores and acknowledges what it holds within `[shutdown] grace_ms`. What is still unstored
//!    at the deadline goes to the spool and is acknowledged (when the spool is enabled and has
//!    room); the final cumulative acks go out, and only then the K11 listener closes its
//!    connections. Rows neither stored nor spooled are never acknowledged, so their senders
//!    resend them to the next instance. Then the system store's task stops (a write set in
//!    progress finishes its transaction first) and closes its pools and its NAS supervisor; an
//!    unanswered K28 request is resent by kunlun-system and recognised by its uid.
//! 3. **Join replay and retention:** wait at least `drain_ms` for them to end, then abort them.
//! 4. **Stop the supervisor:** signal it and wait for it to hand back the pool. A migration in
//!    progress is allowed to finish inside the grace period.
//! 5. **Close the pools:** wait at least `drain_ms` (or what is left of the grace period) for
//!    borrowed connections to return, then close them; the bar store's and the instrument
//!    store's own read-only pools (`source = "sqlite_file"`) close with it.
//! 6. **Stop the admin interface** and abort the remaining background tasks.
//!
//! Steps 3 to 6 each get at least `drain_ms` even when the writer used the whole grace period.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::db::migrate::MigrationError;
use crate::db::pool::DbPool;
use crate::log::LogPipeline;
use crate::metrics::DataMetrics;
use crate::query::{BarStore, InstrumentStore};
use crate::system_store::SystemStoreRuntime;

/// Components needed for shutdown.
pub struct ShutdownParts {
    /// K11 listener, intake worker, and writer.
    pub pipeline: LogPipeline,
    /// The system store's task and NAS supervisor.
    pub system_store: SystemStoreRuntime,
    /// Stop signal for the spool replayer and retention.
    pub maintenance_stop: watch::Sender<bool>,
    /// Spool replayer and retention tasks.
    pub maintenance: Vec<JoinHandle<()>>,
    /// Stop signal for the supervisor and the admin interface.
    pub stop_tx: watch::Sender<bool>,
    /// Database supervisor; `None` when it already finished.
    pub supervisor: Option<JoinHandle<Result<Option<DbPool>, MigrationError>>>,
    /// Admin HTTP interface; `None` when it already finished.
    pub admin: Option<JoinHandle<anyhow::Result<()>>>,
    /// Other background tasks, aborted directly.
    pub background: Vec<JoinHandle<()>>,
    /// The store bar queries read.
    pub bars: Arc<BarStore>,
    /// The store the instrument master queries read.
    pub instruments: Arc<InstrumentStore>,
    /// Counters.
    pub metrics: Arc<DataMetrics>,
}

/// Shutdown summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Whether every received row was stored or spooled, and acknowledged, before the deadline.
    pub log_drained: bool,
    /// Rows put into the spool because the database did not take them within the grace period.
    pub spooled_rows: u64,
    /// Rows received but neither stored nor spooled; their senders resend them.
    pub pending_rows: usize,
    /// Whether the pool was closed (or never opened) before the deadline.
    pub db_closed: bool,
    /// Whether the admin interface stopped before the deadline.
    pub admin_stopped: bool,
}

/// Perform shutdown.
pub async fn graceful(parts: ShutdownParts, cfg: &ShutdownConfig) -> ShutdownReport {
    let began = tokio::time::Instant::now();
    let deadline = began + cfg.grace();
    info!(
        "data.shutdown: begin grace.ms={} drain.ms={}",
        cfg.grace_ms, cfg.drain_ms
    );

    // 1. Stop replay and retention.
    let _ = parts.maintenance_stop.send(true);

    // 2. Stop intake and drain the writer while the database is still available.
    let log = parts.pipeline.shutdown(deadline, cfg.drain()).await;
    if log.drained {
        info!("data.shutdown: log.drained spooled.rows={}", log.spooled_rows);
    }
    let deadline = deadline.max(tokio::time::Instant::now() + cfg.drain());
    let budget = deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .max(cfg.drain().max(Duration::from_millis(500)));
    parts.system_store.close(budget).await;

    // 3. Join replay and retention.
    for mut handle in parts.maintenance {
        let budget = deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .max(cfg.drain().max(Duration::from_millis(500)));
        if tokio::time::timeout(budget, &mut handle).await.is_err() {
            warn!("data.shutdown: maintenance.stop.timeout ms={}", budget.as_millis());
            handle.abort();
        }
    }
    let _ = parts.stop_tx.send(true);

    // 4. Stop the supervisor and take back the pool.
    let mut db_closed = true;
    let pool = match parts.supervisor {
        None => None,
        Some(handle) => match tokio::time::timeout_at(deadline, handle).await {
            Ok(Ok(Ok(pool))) => pool,
            Ok(Ok(Err(_))) => None,
            Ok(Err(e)) => {
                warn!("data.shutdown: supervisor.join.failed err=\"{e}\"");
                None
            }
            Err(_) => {
                warn!("data.shutdown: supervisor.stop.timeout");
                db_closed = false;
                None
            }
        },
    };

    // 5. Close the pool.
    if let Some(pool) = pool {
        let budget = deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .max(cfg.drain().max(Duration::from_millis(500)));
        if tokio::time::timeout(budget, pool.close()).await.is_err() {
            warn!("data.shutdown: db.close.timeout ms={}", budget.as_millis());
            db_closed = false;
        }
    }
    let budget = deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .max(cfg.drain().max(Duration::from_millis(500)));
    if tokio::time::timeout(budget, parts.bars.close()).await.is_err() {
        warn!("data.shutdown: bars.close.timeout ms={}", budget.as_millis());
    }
    let budget = deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .max(cfg.drain().max(Duration::from_millis(500)));
    if tokio::time::timeout(budget, parts.instruments.close()).await.is_err() {
        warn!("data.shutdown: instruments.close.timeout ms={}", budget.as_millis());
    }

    // 6. Stop the admin interface.
    let admin_stopped = match parts.admin {
        None => true,
        Some(mut handle) => {
            let remaining = deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .max(Duration::from_millis(100));
            match tokio::time::timeout(remaining, &mut handle).await {
                Ok(_) => true,
                Err(_) => {
                    handle.abort();
                    false
                }
            }
        }
    };

    for h in parts.background {
        h.abort();
    }
    info!(
        "data.shutdown: done e.ms={} log.drained={} spooled.rows={} pending.rows={} db.closed={db_closed} admin.stopped={admin_stopped} {}",
        began.elapsed().as_millis(),
        log.drained,
        log.spooled_rows,
        log.pending_rows,
        parts.metrics.summary()
    );
    ShutdownReport {
        log_drained: log.drained,
        spooled_rows: log.spooled_rows,
        pending_rows: log.pending_rows,
        db_closed,
        admin_stopped,
    }
}
