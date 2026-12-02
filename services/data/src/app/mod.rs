//! Service assembly and lifecycle.
//!
//! [`run`] creates `[data] data_dir`, opens the spool, binds the admin interface and the K11
//! listener, starts the log pipeline (intake worker and writer) with the data queries and the
//! system store beside it, the spool replayer, retention, the database supervisor, the bar
//! store's startup check, and counter logging, then waits for shutdown and calls
//! [`shutdown::graceful`].
//!
//! The system store opens its own databases in the background (the NAS `kunlun_system` with its
//! buffer, or a local SQLite file) and answers `not_ready` meanwhile; an unreachable NAS never
//! stops the service, a system schema it cannot use does (exit code 6).
//!
//! An unusable bar store (none configured, the quote database unreachable or too old) never stops
//! the service: bar queries are answered as unavailable and everything else runs as usual.
//!
//! An unreachable database does not block startup (degraded mode): the supervisor retries in the
//! background while `/ready` answers 503, the K11 listener keeps accepting payloads, and once a
//! batch has failed for `[writer] max_retry_ms` the writer puts batches into the spool and
//! acknowledges them. The replayer stores the spool once the database is ready. The service stops
//! on its own only when a listener fails (exit code 4) or the schema turns out unusable (exit
//! code 6); a spool directory that cannot be opened stops startup with exit code 3.

pub mod bootstrap;
pub mod error;
pub mod shutdown;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

pub use error::DataError;
pub use shutdown::ShutdownReport;

use crate::admin::{self, AdminContext};
use crate::config::DataConfig;
use crate::db::pool::{DbHealth, Supervisor};
use crate::db::DbTarget;
use crate::log::dead_letter::DEAD_LETTER_DIR;
use crate::log::replay::Replayer;
use crate::log::retention::{Retention, RetentionSettings};
use crate::log::spool::{Spool, SpoolSettings, SpoolStatus};
use crate::log::writer::{DbTurn, Overflow, WriterLinks};
use crate::log::{LogPipeline, LogStatus, PipelineSettings, Stores};
use crate::metrics::DataMetrics;
use crate::query::{BarStore, FillStore, FundDaysStore, InstrumentStore, QueryService, QuerySettings};
use crate::system_store::SystemStore;

/// Why the main loop ended.
enum Stop {
    Signal,
    Admin(String),
    Ingest(String),
    Database(String),
    SystemStore(String),
    Supervisor(String),
}

/// Start and run until `shutdown_signal` completes; return a shutdown summary.
///
/// Also shut down when the admin interface or the K11 listener exits unexpectedly
/// ([`DataError::Listener`]) or the database schema is unusable ([`DataError::Database`]).
pub async fn run<F>(cfg: DataConfig, shutdown_signal: F) -> Result<ShutdownReport, DataError>
where
    F: Future<Output = ()>,
{
    let metrics = Arc::new(DataMetrics::default());
    std::fs::create_dir_all(&cfg.data.data_dir)?;
    let spool = Spool::open(SpoolSettings::from_config(&cfg), metrics.clone())?;

    let target = DbTarget::from_config(&cfg.database).map_err(|e| DataError::Config(e.to_string()))?;
    let health = DbHealth::new(&target);
    let log_status = LogStatus::new(cfg.ingest.queue_capacity_rows);

    // Admin interface; binding synchronously turns a busy port into a startup failure.
    let admin_listener = std::net::TcpListener::bind(&cfg.admin.bind)
        .map_err(|e| DataError::Listener(format!("admin interface failed to bind {}: {e}", cfg.admin.bind)))?;
    let admin_addr = admin_listener.local_addr()?;

    // K11 intake, bound before anything else is spawned so that a busy port is a clean failure.
    // The writer reaches the database only through the pool the supervisor publishes once the
    // schema is verified.
    if cfg.ingest.allowed_peers.is_empty() && !binds_loopback(&cfg.ingest.bind) {
        warn!(
            "data.app: ingest.peers.unrestricted addr=\"{}\" hint=\"[ingest] allowed_peers is empty; any source that reaches this address can send\"",
            cfg.ingest.bind
        );
    }
    let stores = Stores::sql(health.pool_handle(), cfg.writer.dedup);
    let bars = BarStore::new(&cfg, health.pool_handle(), metrics.clone());
    let instruments = InstrumentStore::new(&cfg, health.pool_handle(), metrics.clone());
    let (system_store, mut system_runtime) = SystemStore::start(&cfg, metrics.clone())?;
    let fills = FillStore::new(health.pool_handle());
    let fund_days = FundDaysStore::new(health.pool_handle());
    let queries = QueryService::new(
        QuerySettings::from_config(&cfg),
        bars.clone(),
        instruments.clone(),
        Some(fills),
        Some(fund_days),
        Some(system_store.clone()),
        metrics.clone(),
    );
    let turn = DbTurn::default();
    let links = WriterLinks {
        overflow: cfg.spool.enabled.then(|| Arc::new(spool.clone()) as Arc<dyn Overflow>),
        turn: turn.clone(),
        db_ready: Some(health.ready_signal()),
    };
    let settings = PipelineSettings {
        queries: Some(queries),
        system_store: Some(system_store.clone()),
        ..PipelineSettings::from_config(&cfg)
    };
    let mut pipeline = LogPipeline::start(settings, stores.clone(), links, log_status.clone(), metrics.clone())
        .await
        .map_err(|e| DataError::Listener(format!("K11 intake failed to bind {}: {e}", cfg.ingest.bind)))?;
    let ingest_addr = pipeline.local_addr();

    let (stop_tx, stop_rx) = watch::channel(false);
    let admin_ctx = Arc::new(AdminContext {
        health: health.clone(),
        log: log_status.clone(),
        spool: spool.status().clone(),
        metrics: metrics.clone(),
        bars: Some(bars.clone()),
        instruments: Some(instruments.clone()),
        system_store: Some(system_store.clone()),
    });
    let mut admin = tokio::spawn(admin::serve(admin_listener, admin_ctx, stop_rx.clone()));

    // Spool replay and retention; they stop first at shutdown so that the writer has the
    // database to itself while it drains.
    let (maintenance_stop, maintenance_rx) = watch::channel(false);
    let replayer = Replayer::new(
        spool.clone(),
        stores.clone(),
        turn,
        pipeline.dead_letter(),
        health.ready_signal(),
        cfg.spool.replay_batch_rows,
        metrics.clone(),
    );
    let retention = Retention::new(
        RetentionSettings::from(&cfg.retention),
        stores,
        Some(health.pool_handle()),
        health.ready_signal(),
        cfg.data.data_dir.join(DEAD_LETTER_DIR),
        Some(spool.clone()),
        metrics.clone(),
    );
    let maintenance = vec![
        tokio::spawn(replayer.run(maintenance_rx.clone())),
        tokio::spawn(retention.run(maintenance_rx)),
    ];

    // Database supervisor.
    let backend = target.backend();
    let redacted = target.redacted().to_string();
    let mut supervisor = tokio::spawn(
        Supervisor::new(target, cfg.database.clone(), health.clone(), metrics.clone()).run(stop_rx.clone()),
    );

    let mut background = vec![
        tokio::spawn(bars.clone().check_at_start(health.ready_signal())),
        tokio::spawn(instruments.clone().check_at_start(health.ready_signal())),
    ];
    if cfg.data.metrics_interval_ms > 0 {
        background.push(spawn_metrics_reporter(
            Duration::from_millis(cfg.data.metrics_interval_ms),
            metrics.clone(),
            health.clone(),
            log_status.clone(),
            spool.status().clone(),
        ));
    }

    info!(
        "data.app: started admin=\"{admin_addr}\" ingest=\"{ingest_addr}\" backend={backend} target=\"{redacted}\" data.dir=\"{}\" spool.enabled={} {} queries={} bars=\"{}\" instruments=\"{}\" system_store={}",
        cfg.data.data_dir.display(),
        cfg.spool.enabled,
        spool.status().summary(),
        cfg.query.enabled,
        bars.describe(),
        instruments.describe(),
        system_store.snapshot().enabled
    );

    tokio::pin!(shutdown_signal);
    let stop = tokio::select! {
        _ = &mut shutdown_signal => Stop::Signal,
        r = &mut admin => Stop::Admin(match r {
            Ok(Ok(())) => "admin interface exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        }),
        reason = pipeline.listener_exited() => Stop::Ingest(reason),
        r = &mut supervisor => match r {
            Ok(Err(e)) => Stop::Database(e.to_string()),
            Ok(Ok(_)) => Stop::Supervisor("database supervisor exited".to_string()),
            Err(e) => Stop::Supervisor(e.to_string()),
        },
        reason = system_runtime.failed() => Stop::SystemStore(reason),
    };
    let (admin, supervisor) = match &stop {
        Stop::Signal => {
            info!("data.app: shutdown.signal");
            (Some(admin), Some(supervisor))
        }
        Stop::Admin(reason) => {
            error!("data.app: admin.failed addr=\"{admin_addr}\" err=\"{reason}\"");
            (None, Some(supervisor))
        }
        Stop::Ingest(reason) => {
            error!("data.app: ingest.listener.failed addr=\"{ingest_addr}\" err=\"{reason}\"");
            (Some(admin), Some(supervisor))
        }
        Stop::Database(reason) => {
            error!("data.app: database.failed backend={backend} err=\"{reason}\"");
            (Some(admin), None)
        }
        Stop::SystemStore(reason) => {
            error!("data.app: system_store.failed err=\"{reason}\" hint=\"the system schema cannot be used; stopping with exit code 6\"");
            (Some(admin), Some(supervisor))
        }
        Stop::Supervisor(reason) => {
            error!("data.app: supervisor.failed err=\"{reason}\"");
            (Some(admin), None)
        }
    };

    let report = shutdown::graceful(
        shutdown::ShutdownParts {
            pipeline,
            system_store: system_runtime,
            maintenance_stop,
            maintenance,
            stop_tx,
            supervisor,
            admin,
            background,
            bars,
            instruments,
            metrics,
        },
        &cfg.shutdown,
    )
    .await;

    match stop {
        Stop::Signal => Ok(report),
        Stop::Admin(reason) | Stop::Ingest(reason) => Err(DataError::Listener(reason)),
        Stop::Database(reason) | Stop::SystemStore(reason) => Err(DataError::Database(reason)),
        Stop::Supervisor(reason) => Err(DataError::Runtime(reason)),
    }
}

/// Whether `bind` is a loopback address (only local services can reach it).
fn binds_loopback(bind: &str) -> bool {
    bind.parse::<std::net::SocketAddr>().is_ok_and(|a| a.ip().is_loopback())
}

fn spawn_metrics_reporter(
    every: Duration,
    metrics: Arc<DataMetrics>,
    health: DbHealth,
    log: Arc<LogStatus>,
    spool: Arc<SpoolStatus>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let s = health.status();
            let version = s
                .migration
                .as_ref()
                .and_then(|m| m.applied_version())
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into());
            info!(
                "data.metrics: {} db.state={} db.ready={} db.version={version} db.reason=\"{}\" ingest.listening={} writer.state={} queue.rows={} {}",
                metrics.summary(),
                s.state.as_str(),
                s.is_ready(),
                s.reason.as_deref().unwrap_or("-"),
                log.is_listening(),
                log.writer_state().as_str(),
                log.queue_rows(),
                spool.summary()
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::binds_loopback;

    #[test]
    fn loopback_binds_are_recognised() {
        assert!(binds_loopback("127.0.0.1:9110"));
        assert!(binds_loopback("[::1]:9110"));
        assert!(!binds_loopback("0.0.0.0:9110"));
        assert!(!binds_loopback("10.0.0.5:9110"));
        assert!(!binds_loopback("localhost:9110"));
    }
}
