//! Graceful shutdown.
//!
//! Order:
//!
//! 1. **Not ready:** `/ready` answers 503 from here on.
//! 2. **Stop the listener's worker:** the request in hand is answered; later ones are not.
//! 3. **Stop the market modules:** a fetch in flight finishes and its bars are pushed; no
//!    further fetch starts. The trading calendar's crawler schedule is aborted: a run in
//!    progress ends where it is (whatever it recorded is already queued for the store; the next
//!    start runs again when a year is missing).
//! 4. **Announce and drain:** `shutting_down` is queued for every session after everything
//!    already queued, and each queue gets up to `[shutdown] grace_ms` to drain.
//! 5. **Write the store:** every queued write (the last bars included) gets up to `grace_ms`;
//!    then the MySQL supervisor stops and the pools close. A write still queued at the deadline
//!    is lost; its bars are fetched again after the next start.
//! 6. **Close the listener:** its connections close; subscribers reconnect to the next start
//!    and `sync`.
//! 7. **Stop the admin interface:** wait up to `grace_ms` for open requests; abort afterwards.
//! 8. **Abort the background tasks** (event router, housekeeping, purge, counter log, the
//!    instrument master's schedule; an attempt in progress ends where it is and its publication,
//!    one transaction, is either whole or not made).

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::quote::sub::{MarketEvent, Notice};
use kunlun_common::redundant_tcp_server::RedundantTcpServer;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::core::admin::Readiness;
use crate::core::hub::Hub;
use crate::core::module::NamedTask;
use crate::metrics::QuoteMetrics;
use crate::store::{Store, StoreRuntime};

/// Components needed for shutdown.
pub struct ShutdownParts {
    /// Stop signal of the listener's worker and the admin interface.
    pub stop_tx: watch::Sender<bool>,
    /// Stop signal of the market modules' tasks.
    pub module_stop_tx: watch::Sender<bool>,
    /// Admin HTTP interface; `None` when it already finished.
    pub admin: Option<JoinHandle<anyhow::Result<()>>>,
    /// Listener; `None` when it never bound.
    pub listener: Option<RedundantTcpServer>,
    /// The listener's worker.
    pub worker: Option<JoinHandle<()>>,
    /// Tasks of the market modules.
    pub module_tasks: Vec<NamedTask>,
    /// The trading calendar's crawler schedule; `None` without crawling.
    pub crawler: Option<JoinHandle<()>>,
    /// Event router.
    pub router: Option<JoinHandle<()>>,
    /// Push hub.
    pub hub: Arc<Hub>,
    /// The store and its tasks.
    pub store: Option<(Store, StoreRuntime)>,
    /// Other background tasks, aborted directly.
    pub background: Vec<JoinHandle<()>>,
    /// Readiness reported by `/ready`.
    pub readiness: Arc<Readiness>,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
}

/// Summary of a stop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Whether the admin interface stopped before the deadline.
    pub admin_stopped: bool,
    /// Module tasks that stopped by themselves before the deadline.
    pub tasks_stopped: usize,
    /// Whether every queued store write was done before the deadline.
    pub store_flushed: bool,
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
    info!("quote.shutdown: begin grace.ms={}", cfg.grace_ms);

    // 1. Not ready.
    parts.readiness.set_not_ready("shutting down");

    // 2. Stop the listener's worker.
    let _ = parts.stop_tx.send(true);
    if let Some(mut worker) = parts.worker {
        if !wait(&mut worker, budget).await {
            warn!("quote.shutdown: worker.timeout");
        }
    }

    // 3. Stop the market modules.
    let _ = parts.module_stop_tx.send(true);
    let mut tasks_stopped = 0;
    for mut t in parts.module_tasks {
        if wait(&mut t.handle, budget).await {
            tasks_stopped += 1;
        } else {
            warn!("quote.shutdown: task.timeout task={}", t.name);
        }
    }
    if let Some(crawler) = parts.crawler {
        crawler.abort();
    }
    // Let the router hand the last events to the hub.
    if let Some(mut router) = parts.router {
        let _ = wait(&mut router, Duration::from_millis(200)).await;
    }

    // 4. Announce and drain.
    parts
        .hub
        .close(Some(MarketEvent::notice(Notice::ShuttingDown)), budget)
        .await;

    // 5. Write the store.
    let store_flushed = match parts.store {
        None => true,
        Some((store, runtime)) => {
            let flushed = runtime.close(&store, budget).await;
            if !flushed {
                warn!(
                    "quote.shutdown: store.timeout queue={} hint=\"the writes still queued are lost\"",
                    store.state().queue_len()
                );
            }
            flushed
        }
    };

    // 6. Close the listener.
    if let Some(listener) = parts.listener {
        listener.shutdown().await;
    }

    // 7. Stop the admin interface.
    let admin_stopped = match parts.admin {
        None => true,
        Some(mut handle) => wait(&mut handle, budget).await,
    };

    // 8. Abort the background tasks.
    for h in parts.background {
        h.abort();
    }
    info!(
        "quote.shutdown: done e.ms={} admin.stopped={admin_stopped} tasks.stopped={tasks_stopped} store.flushed={store_flushed} {}",
        began.elapsed().as_millis(),
        parts.metrics.summary()
    );
    ShutdownReport {
        admin_stopped,
        tasks_stopped,
        store_flushed,
    }
}
