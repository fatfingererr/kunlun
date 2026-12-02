//! Graceful shutdown.
//!
//! Order:
//!
//! 1. **Not ready:** `/ready` answers 503 from here on.
//! 2. **Stop intake:** the intake worker finishes the payload in hand (booked and committed, or
//!    left uncommitted for reply to resend) and stops; the K14 listener closes its connections.
//! 3. **Stop the quote poller and the reconciler:** a quote request in flight is abandoned; a
//!    pass over the FIX log stops after the batch in hand (the next start continues at the read
//!    offsets saved with the last batch booked); each waits up to `grace_ms`.
//! 4. **Stop the engine:** it books a report held for a pass, writes the export cursor kunlun-data
//!    acknowledged and a final (clean) snapshot, flushes and closes the WAL; waits up to
//!    `[shutdown] grace_ms`.
//! 5. **Stop the exporter:** waits up to `[shutdown] drain_ms`; whatever kunlun-data has not
//!    acknowledged is sent again after the next start (fills from the cursor, every node in full).
//! 6. **Stop the admin interface:** wait up to `grace_ms` for open requests; abort afterwards.
//! 7. **Abort the background tasks** (WAL flush, counter log, K17 and K18 connection loops, the
//!    subscription task). Subscriptions at the quote service stay: a stop is not a removal.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::redundant_tcp_server::RedundantTcpServer;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::engine::actor::EngineHandle;
use crate::metrics::PositionMetrics;
use crate::query::admin::Readiness;

/// Components needed for shutdown.
pub struct ShutdownParts {
    /// Stop signal for the intake worker and the admin interface.
    pub stop_tx: watch::Sender<bool>,
    /// Admin HTTP interface; `None` when it already finished.
    pub admin: Option<JoinHandle<anyhow::Result<()>>>,
    /// K14 listener; `None` when it never bound.
    pub listener: Option<RedundantTcpServer>,
    /// Intake worker.
    pub worker: Option<JoinHandle<()>>,
    /// Engine lanes.
    pub engine: Option<EngineHandle>,
    /// Engine task; `None` when it already finished.
    pub engine_task: Option<JoinHandle<()>>,
    /// Quote poller: its stop signal and task; `None` without `[quote] enabled`.
    pub quote: Option<(watch::Sender<bool>, JoinHandle<()>)>,
    /// Reconciler: its stop signal and task; `None` without `[reconcile] enabled`.
    pub reconciler: Option<(watch::Sender<bool>, JoinHandle<()>)>,
    /// Exporter: its stop signal and task; `None` without `[data_export] enabled`.
    pub exporter: Option<(watch::Sender<bool>, JoinHandle<()>)>,
    /// Other background tasks, aborted directly.
    pub background: Vec<JoinHandle<()>>,
    /// Readiness reported by `/ready`.
    pub readiness: Arc<Readiness>,
    /// Counters.
    pub metrics: Arc<PositionMetrics>,
}

/// Shutdown summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Whether the admin interface stopped before the deadline.
    pub admin_stopped: bool,
    /// Whether the engine wrote its final snapshot and stopped before the deadline.
    pub engine_stopped: bool,
}

async fn wait<T>(handle: &mut JoinHandle<T>, budget: Duration) -> bool {
    if tokio::time::timeout(budget, &mut *handle).await.is_ok() {
        true
    } else {
        handle.abort();
        false
    }
}

/// Perform shutdown.
pub async fn graceful(parts: ShutdownParts, cfg: &ShutdownConfig) -> ShutdownReport {
    let began = tokio::time::Instant::now();
    let budget = cfg.grace().max(Duration::from_millis(100));
    info!(
        "position.shutdown: begin grace.ms={} drain.ms={}",
        cfg.grace_ms, cfg.drain_ms
    );

    // 1. Not ready.
    parts.readiness.set_not_ready("shutting down");

    // 2. Stop intake.
    let _ = parts.stop_tx.send(true);
    if let Some(mut worker) = parts.worker {
        if !wait(&mut worker, budget).await {
            warn!("position.shutdown: intake.worker.timeout");
        }
    }
    if let Some(listener) = parts.listener {
        listener.shutdown().await;
    }

    // 3. Stop the quote poller and the reconciler.
    if let Some((stop, mut task)) = parts.quote {
        let _ = stop.send(true);
        if !wait(&mut task, budget).await {
            warn!("position.shutdown: quote.poller.timeout");
        }
    }
    if let Some((stop, mut task)) = parts.reconciler {
        let _ = stop.send(true);
        if !wait(&mut task, budget).await {
            warn!("position.shutdown: reconciler.timeout");
        }
    }

    // 4. Stop the engine.
    let engine_stopped = match (parts.engine, parts.engine_task) {
        (Some(engine), Some(mut task)) => {
            let asked = tokio::time::timeout(budget, engine.shutdown())
                .await
                .is_ok_and(|r| r.is_ok());
            drop(engine);
            asked && wait(&mut task, budget).await
        }
        (_, Some(task)) => {
            task.abort();
            false
        }
        (_, None) => false,
    };

    // 5. Stop the exporter.
    if let Some((stop, mut task)) = parts.exporter {
        let _ = stop.send(true);
        if !wait(&mut task, cfg.drain().max(Duration::from_millis(100))).await {
            warn!("position.shutdown: exporter.timeout");
        }
    }

    // 6. Stop the admin interface.
    let admin_stopped = match parts.admin {
        None => true,
        Some(mut handle) => wait(&mut handle, budget).await,
    };

    // 7. Abort the background tasks.
    for h in parts.background {
        h.abort();
    }
    info!(
        "position.shutdown: done e.ms={} admin.stopped={admin_stopped} engine.stopped={engine_stopped} {}",
        began.elapsed().as_millis(),
        parts.metrics.summary()
    );
    ShutdownReport {
        admin_stopped,
        engine_stopped,
    }
}
