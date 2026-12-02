//! Service assembly and lifecycle.
//!
//! [`run`] in order:
//!
//! 1. Create `[position] data_dir`, build the charge model and the ledger settings, and load
//!    `[position] instruments` and the trading calendar of the target day (`[targets]
//!    holidays_file`, and with `[calendar] source = "quote"` the calendar cached by the last run);
//!    an invalid rule, instrument file, or holiday file stops startup with exit code 2. With
//!    `[calendar] source = "quote"` but no `[quote]` connection to carry kunlun-quote's calendar,
//!    `position.calendar: no.link` is logged and the cache and the holiday file are used.
//! 2. Bind the admin interface (a busy port stops startup with exit code 4); `/ready` answers 503
//!    `recovering` until step 5.
//! 3. Recover the engine ([`Engine::recover`]: newest snapshot, then WAL replay); with
//!    `[reconcile] enabled`, book every report of reply's FIX log after the saved read offsets
//!    (missed while the service was down; on a first start only what reply received today);
//!    roll the markets whose trading day moved while the service was down, import the
//!    opening-lot file when it was not imported before, load the manual marks, and backfill the
//!    drawdown of every market that keeps days from a state written before the drawdown was kept
//!    ([`Engine::backfill_drawdown`], from the end-of-day exports; a file that cannot be read
//!    leaves the market as it is, with a warning, and never stops startup). A state whose
//!    drawdown windows were measured at the closes only (drawdown basis 0) is measured again with
//!    the daily price ranges ([`crate::engine::rebase`]): with `[bars] enabled`, the bars of its
//!    end-of-day history are read from kunlun-data (K23, the `position_bars` channel opened before
//!    recovery) before the engine runs; bars that cannot be read leave basis 0 with a warning and
//!    never stop startup. Then verify and write the startup snapshot. A state that cannot be read
//!    stops startup with exit code 3.
//! 4. With `[data_export] enabled`, open the K17 channel to kunlun-data and start the exporter,
//!    resuming after the acknowledged cursor (the engine sends every node once at its first
//!    flush). With `[quote] enabled`, open the quote source on the engine's poll list (the K18
//!    subscription at the quote service, whose first `sync` declares the recovered poll list; the
//!    K18 channel for `0x14` polling; or the quotes file) and start the quote poller, which polls
//!    or hands the pushed quotes on; with `[calendar] source = "quote"` the quote service source
//!    also keeps the trading calendar; the subscription hands its pushed bars to the engine's
//!    quote lane. Then start the engine task, the task that reads today's bars of the poll list
//!    from kunlun-data (with `[bars] enabled`: at once, and whenever a symbol joins the list,
//!    [`crate::bars::follow_today`]), the reconciler (with `[reconcile] enabled`: a pass every
//!    `interval_ms` and whenever a K14 report shows a gap), the WAL flush task, and the periodic
//!    counter log. Neither the export, the bars, nor the quotes hold up readiness: kunlun-data and
//!    the quote service may be down.
//! 5. Bind the K14 listener (a busy port stops startup with exit code 4; K15 client queries and
//!    target changes from dispatch and K27 queries from kunlun-system share it), start the intake
//!    worker, and report ready. Until then reply keeps its copies in its outbox (or skips them behind its breaker),
//!    dispatch answers client position queries with "unavailable", kunlun-system answers PnL
//!    requests with E6102, and position never sees a report before its state is complete.
//!
//! It then waits for the shutdown signal and calls [`shutdown::graceful`]. The service also stops
//! when the admin interface or the K14 listener exits unexpectedly (exit code 4) or the engine
//! task ends (exit code 5).

pub mod bootstrap;
pub mod error;
pub mod shutdown;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

pub use error::PositionError;
pub use shutdown::ShutdownReport;

use crate::bars::{self, BarClient};
use crate::config::{PositionConfig, LABEL_INTAKE};
use crate::engine::actor::{self, system_clock, Clock, Engine, EngineSettings, EngineTimers};
use crate::export;
use crate::intake::decode::DecodeCtx;
use crate::intake::{server, IntakeWorker};
use crate::metrics::PositionMetrics;
use crate::query::admin::{self, AdminContext, Readiness};
use crate::query::client::QueryServer;
use crate::query::system::SystemQueryServer;
use crate::quote::poller::{PollerSettings, QuotePoller};
use crate::quote::{self, PollerStats, QuoteLink};
use crate::reconcile::fixlog::FixLogReader;
use crate::reconcile::{ReconcileLink, Reconciler};
use crate::store::dead_letter::DeadLetterWriter;
use crate::store::wal::PositionWal;
use crate::targets::{CalendarLinkKind, TargetServer};

/// Start and run until `shutdown_signal` completes; return a shutdown summary.
pub async fn run<F>(cfg: PositionConfig, shutdown_signal: F) -> Result<ShutdownReport, PositionError>
where
    F: Future<Output = ()>,
{
    run_with_clock(cfg, shutdown_signal, system_clock()).await
}

/// Why the main loop ended.
enum Stop {
    Signal,
    Admin(String),
    Intake(String),
    Engine,
}

/// [`run`] with the time taken from `clock` (trading days, rollovers, timestamps).
pub async fn run_with_clock<F>(
    cfg: PositionConfig,
    shutdown_signal: F,
    clock: Clock,
) -> Result<ShutdownReport, PositionError>
where
    F: Future<Output = ()>,
{
    let metrics = Arc::new(PositionMetrics::default());
    let readiness = Readiness::new("recovering");
    std::fs::create_dir_all(&cfg.position.data_dir)?;
    let charges = cfg.charges.model().map_err(PositionError::Config)?;
    let ledger_settings = cfg.ledger_settings().map_err(PositionError::Config)?;
    let mut settings = EngineSettings::from_config(&cfg);
    settings.instruments = Arc::new(cfg.load_instruments().map_err(PositionError::Config)?);
    settings.target_calendar = cfg.load_target_calendar().map_err(PositionError::Config)?;
    let calendar = settings.target_calendar.shared().clone();
    calendar.attach_metrics(metrics.clone());
    let (link, no_link) = cfg.calendar_link();
    calendar.set_link(link);
    if let Some(rsn) = no_link {
        warn!(
            "position.calendar: no.link rsn=\"{}\" hint=\"the cache and the holiday file are used\" origin={}",
            rsn.replace('"', "'"),
            calendar.origin()
        );
    }
    let charges_summary = charges.summary();

    // Binding synchronously turns a busy port into a startup failure.
    let admin_listener = std::net::TcpListener::bind(&cfg.admin.bind)
        .map_err(|e| PositionError::Listener(format!("admin interface failed to bind {}: {e}", cfg.admin.bind)))?;
    let admin_addr = admin_listener.local_addr()?;
    let (engine, inbox) = actor::channel(cfg.intake.queue_capacity);
    let (stop_tx, stop_rx) = watch::channel(false);
    let ctx = Arc::new(AdminContext {
        readiness: readiness.clone(),
        metrics: metrics.clone(),
        engine: Some(engine.clone()),
        data_dir: cfg.position.data_dir.clone(),
    });
    let admin = tokio::spawn(admin::serve(admin_listener, ctx, stop_rx.clone()));

    // Recovery, catch-up rollovers, opening lots, manual marks.
    let dead_letter = Arc::new(DeadLetterWriter::new(&cfg.position.data_dir));
    let opening = cfg.opening_path();
    let manual = cfg.manual_marks_path();
    let decode = Arc::new(DecodeCtx {
        markets: settings.markets.clone(),
        ccy_overrides: settings.ccy_overrides.clone(),
    });
    let reconcile = cfg
        .reconcile
        .enabled
        .then(|| cfg.reconcile.settings(cfg.position.keep_fill_days));
    // K23 to kunlun-data for the daily price ranges; the link comes up while the state recovers.
    let (bar_client, bar_tasks) = if cfg.bars.enabled {
        let (client, tasks) = BarClient::start(&cfg);
        (Some(client), tasks)
    } else {
        (None, Vec::new())
    };
    let bars_enabled = cfg.bars.enabled;
    let recovered = {
        let (metrics, dead_letter, clock, decode, reconcile) = (
            metrics.clone(),
            dead_letter.clone(),
            clock.clone(),
            decode.clone(),
            reconcile.clone(),
        );
        tokio::task::spawn_blocking(move || {
            let (mut engine, report) =
                Engine::recover(settings, ledger_settings, charges, dead_letter, metrics, clock)?;
            let reader = reconcile.map(|rs| {
                let mut reader = FixLogReader::new(&rs.dir, engine.reconcile_progress(), rs.window_days);
                if report.is_fresh() {
                    // A first start: the markets start today, and earlier dates are not read.
                    engine.check_days();
                    reader.skip_before(engine.now().date_naive());
                }
                let stats = engine.reconcile_now(&mut reader, &decode);
                info!(
                    "position.app: reconciled dir=\"{}\" lines={} reports={} unrecoverable={} rejected={} failed={:?}",
                    rs.dir.display(),
                    stats.lines,
                    stats.reports,
                    stats.unrecoverable,
                    stats.rejected,
                    stats.failed
                );
                reader
            });
            engine.check_days();
            if let Some(p) = &opening {
                engine.import_opening(p)?;
            }
            if let Some(p) = manual {
                engine.watch_manual_marks(p);
            }
            engine.backfill_drawdown();
            let plans = engine.rebase_plan(bars_enabled);
            Ok::<_, String>((engine, report, reader, plans))
        })
        .await
    };
    let stop_bars = || {
        for t in &bar_tasks {
            t.abort();
        }
    };
    let (mut engine_state, report, reader, plans) = match recovered {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => {
            stop_bars();
            let _ = stop_tx.send(true);
            let _ = admin.await;
            return Err(PositionError::Io(std::io::Error::other(format!(
                "recovery failed: {e}"
            ))));
        }
        Err(e) => {
            stop_bars();
            let _ = stop_tx.send(true);
            return Err(PositionError::Runtime(format!("recovery task failed: {e}")));
        }
    };
    // The drawdown rebase reads its bars before the engine runs; every read is bounded by
    // [bars] request_timeout_ms.
    let mut read = Vec::new();
    if let Some(client) = &bar_client {
        for plan in plans {
            let ranges = bars::fetch_ranges(client, &plan).await;
            read.push((plan, ranges));
        }
    }
    let finished = tokio::task::spawn_blocking(move || {
        if !read.is_empty() {
            engine_state.rebase_drawdown(read);
        }
        engine_state.verify();
        engine_state.write_snapshot("startup");
        engine_state
    })
    .await;
    let mut engine_state = match finished {
        Ok(e) => e,
        Err(e) => {
            stop_bars();
            let _ = stop_tx.send(true);
            return Err(PositionError::Runtime(format!("recovery task failed: {e}")));
        }
    };
    info!(
        "position.app: recovered snapshot.day={} replayed={} replay.errors={} recalcs.restored={} targets.restored={} clean={} wal.day={} {}",
        report.snapshot_day.map_or_else(|| "-".to_string(), |d| d.to_string()),
        report.replayed,
        report.replay_errors,
        report.recalcs_restored,
        report.targets_restored,
        report.clean,
        report.wal_day,
        engine_state.day_summary()
    );
    let wal = engine_state.wal();
    let mut background = Vec::new();
    let mut exporter = None;
    if cfg.data_export.enabled {
        let (link, task, loops) = export::connect(
            &cfg,
            engine_state.export_cursor(),
            engine_state.wal_day(),
            metrics.clone(),
        );
        engine_state.attach_export(link);
        background.extend(loops);
        let (export_stop, export_stop_rx) = watch::channel(false);
        exporter = Some((export_stop, tokio::spawn(task.run(export_stop_rx))));
    }
    let mut quote_poller = None;
    if cfg.quote.enabled {
        let follow = (link != CalendarLinkKind::None).then(|| calendar.clone());
        let opened = quote::open_source(
            &cfg,
            clock.clone(),
            metrics.clone(),
            engine_state.subscribe_poll_list(),
            follow,
            Some(engine.quote_sink()),
        );
        background.extend(opened.tasks);
        let stats = Arc::new(PollerStats::default());
        engine_state.attach_quotes(QuoteLink {
            source: opened.source.name(),
            poll_interval_ms: opened.source.polls().then_some(cfg.quote.poll_interval_ms),
            stats: stats.clone(),
            subscription: opened.subscription,
        });
        let poller = QuotePoller::new(
            opened.source,
            engine_state.subscribe_poll_list(),
            engine.quote_sink(),
            PollerSettings::from_config(&cfg.quote),
            stats,
            metrics.clone(),
            clock.clone(),
        );
        let (quote_stop, quote_stop_rx) = watch::channel(false);
        quote_poller = Some((quote_stop, tokio::spawn(poller.run(quote_stop_rx))));
    }
    let mut reconciler = None;
    if let (Some(settings), Some(reader)) = (reconcile, reader) {
        let (link, requests) = ReconcileLink::new(settings.clone());
        engine_state.attach_reconcile(link);
        let task = Reconciler::new(
            reader,
            settings,
            decode.clone(),
            engine.reconcile_sink(),
            requests,
            dead_letter.clone(),
            metrics.clone(),
            clock.clone(),
        );
        let (stop, stop_rx) = watch::channel(false);
        reconciler = Some((stop, tokio::spawn(task.run(stop_rx))));
    }
    if cfg.directory.enabled {
        background.push(crate::directory::start(&cfg, engine.clone()));
    }
    let poll_symbols = engine_state.poll_list().len();
    let today_list = engine_state.subscribe_poll_list();
    let mut engine_task = tokio::spawn(engine_state.run(inbox, EngineTimers::from_config(&cfg)));
    background.extend(bar_tasks);
    if let Some(client) = &bar_client {
        background.push(tokio::spawn(bars::follow_today(
            client.clone(),
            engine.clone(),
            today_list,
        )));
    }

    background.push(spawn_wal_flush(
        wal,
        Duration::from_millis(cfg.position.wal_fsync_interval_ms.max(1)),
    ));
    if cfg.position.metrics_interval_ms > 0 {
        let parts = Summaries {
            export: cfg.data_export.enabled,
            quote: cfg.quote.enabled,
            reconcile: cfg.reconcile.enabled,
        };
        background.push(spawn_metrics_reporter(
            Duration::from_millis(cfg.position.metrics_interval_ms),
            metrics.clone(),
            parts,
        ));
    }

    // K14 listener and intake worker.
    let intake_rc = cfg.redundant_channel.resolve(LABEL_INTAKE);
    let (tx, rx) = mpsc::channel(cfg.intake.queue_capacity);
    let listener = match server::bind(
        &cfg.intake.bind,
        tx,
        intake_rc.ack_batch_size,
        intake_rc.ack_batch_interval_ms,
    )
    .await
    {
        Ok(l) => l,
        Err(e) => {
            let reason = format!("K14 intake failed to bind {}: {e}", cfg.intake.bind);
            error!("position.app: intake.bind.failed err=\"{reason}\"");
            let parts = shutdown::ShutdownParts {
                stop_tx,
                admin: Some(admin),
                listener: None,
                worker: None,
                engine: Some(engine),
                engine_task: Some(engine_task),
                quote: quote_poller,
                reconciler,
                exporter,
                background,
                readiness,
                metrics,
            };
            shutdown::graceful(parts, &cfg.shutdown).await;
            return Err(PositionError::Listener(reason));
        }
    };
    let intake_addr = listener.local_addr();
    if cfg.intake.allowed_peers.is_empty() {
        warn!("position.app: intake.peers.unrestricted hint=\"[intake] allowed_peers is empty; any source that reaches this address can send\"");
    }
    let worker = IntakeWorker {
        allowed_peers: cfg.intake.allowed_peers.clone(),
        decode,
        engine: engine.clone(),
        dead_letter,
        metrics: metrics.clone(),
        queries: QueryServer::new(engine.clone(), cfg.intake.allowed_peers.clone(), metrics.clone()),
        targets: TargetServer::new(engine.clone(), cfg.intake.allowed_peers.clone(), metrics.clone()),
        system_queries: SystemQueryServer::new(engine.clone(), cfg.intake.allowed_peers.clone(), metrics.clone()),
    };
    let worker = tokio::spawn(worker.run(rx, stop_rx));

    readiness.set_ready();
    info!(
        "position.app: started admin=\"{admin_addr}\" intake=\"{intake_addr}\" data.dir=\"{}\" wal.day.market={} dedup.keep.days={} keep.fill.days={} export={} bars={} quote={} reconcile={} targets.enabled={} targets.holidays=\"{}\" calendar.source={} calendar.link={} calendar.origin={} calendar.version={} calendar.years={:?} poll.list={poll_symbols} charges.source=config {charges_summary}",
        cfg.position.data_dir.display(),
        cfg.position.wal_day_market,
        cfg.position.dedup_keep_days,
        cfg.position.keep_fill_days,
        if cfg.data_export.enabled { cfg.data_export.addr.as_str() } else { "-" },
        bar_client.as_ref().map_or("-", |c| c.addr()),
        quote_target(&cfg),
        if cfg.reconcile.enabled { cfg.reconcile.fix_log_dir.display().to_string() } else { "-".to_string() },
        cfg.targets.enabled,
        cfg.target_holidays_path().map_or_else(|| "-".to_string(), |p| p.display().to_string()),
        cfg.calendar.source.as_str(),
        link.as_str(),
        calendar.origin(),
        calendar.version().map_or_else(|| "-".to_string(), |v| v.to_string()),
        calendar.years()
    );

    let mut admin = admin;
    tokio::pin!(shutdown_signal);
    let stop = tokio::select! {
        _ = &mut shutdown_signal => Stop::Signal,
        r = &mut admin => Stop::Admin(match r {
            Ok(Ok(())) => "admin interface exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        }),
        _ = wait_finished(&listener) => Stop::Intake("K14 listener exited".to_string()),
        _ = &mut engine_task => Stop::Engine,
    };
    let (admin, engine_task) = match &stop {
        Stop::Signal => {
            info!("position.app: shutdown.signal");
            (Some(admin), Some(engine_task))
        }
        Stop::Admin(reason) => {
            error!("position.app: admin.failed addr=\"{admin_addr}\" err=\"{reason}\"");
            (None, Some(engine_task))
        }
        Stop::Intake(reason) => {
            error!("position.app: intake.failed addr=\"{intake_addr}\" err=\"{reason}\"");
            (Some(admin), Some(engine_task))
        }
        Stop::Engine => {
            error!("position.app: engine.exited");
            (Some(admin), None)
        }
    };

    let parts = shutdown::ShutdownParts {
        stop_tx,
        admin,
        listener: Some(listener),
        worker: Some(worker),
        engine: Some(engine),
        engine_task,
        quote: quote_poller,
        reconciler,
        exporter,
        background,
        readiness,
        metrics,
    };
    let report = shutdown::graceful(parts, &cfg.shutdown).await;
    match stop {
        Stop::Signal => Ok(report),
        Stop::Admin(reason) | Stop::Intake(reason) => Err(PositionError::Listener(reason)),
        Stop::Engine => Err(PositionError::Runtime("engine task ended".to_string())),
    }
}

/// Where quotes come from, for the startup log: `-` when disabled.
fn quote_target(cfg: &PositionConfig) -> String {
    match (cfg.quote.enabled, cfg.quote.source) {
        (false, _) => "-".to_string(),
        (true, crate::config::QuoteSourceKind::Subscribe) => {
            format!("subscribe:{}@{}", cfg.quote.subscriber, cfg.quote.addr)
        }
        (true, crate::config::QuoteSourceKind::Service) => format!("service:{}", cfg.quote.addr),
        (true, crate::config::QuoteSourceKind::File) => format!("file:{}", cfg.quote_file_path().display()),
    }
}

async fn wait_finished(listener: &kunlun_common::redundant_tcp_server::RedundantTcpServer) {
    while !listener.is_finished() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn spawn_wal_flush(wal: Arc<PositionWal>, every: Duration) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let w = wal.clone();
            let _ = tokio::task::spawn_blocking(move || w.fsync_if_dirty()).await;
        }
    })
}

/// Parts of the periodic counter log besides the main summary.
#[derive(Clone, Copy)]
struct Summaries {
    export: bool,
    quote: bool,
    reconcile: bool,
}

fn spawn_metrics_reporter(every: Duration, metrics: Arc<PositionMetrics>, parts: Summaries) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let mut line = metrics.summary();
            if parts.export {
                line.push(' ');
                line.push_str(&metrics.export_summary());
            }
            if parts.quote {
                line.push(' ');
                line.push_str(&metrics.quote_summary());
            }
            if parts.reconcile {
                line.push(' ');
                line.push_str(&metrics.reconcile_summary());
            }
            info!("position.metrics: {line}");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(dir: &std::path::Path, bind: &str) -> PositionConfig {
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = dir.join("position");
        cfg.position.metrics_interval_ms = 10;
        cfg.position.wal_initial_mb = 1;
        cfg.admin.bind = bind.to_string();
        cfg.intake.bind = "127.0.0.1:0".to_string();
        cfg.marks.manual_file = std::path::PathBuf::new();
        cfg.shutdown.grace_ms = 500;
        cfg
    }

    #[tokio::test]
    async fn starts_and_stops_on_signal() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path(), "127.0.0.1:0");
        let report = run(cfg, tokio::time::sleep(Duration::from_millis(300))).await.unwrap();
        assert!(report.admin_stopped && report.engine_stopped);
        assert!(dir.path().join("position").is_dir());
        // The first start leaves a daily directory with a snapshot.
        let days = crate::store::day_dirs(&dir.path().join("position"));
        assert_eq!(days.len(), 1);
        assert!(
            crate::store::snapshot::read(&crate::store::day_dir(&dir.path().join("position"), days[0]))
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn busy_admin_port_is_a_listener_error() {
        let dir = tempfile::tempdir().unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let cfg = config(dir.path(), &taken.local_addr().unwrap().to_string());
        let err = run(cfg, std::future::pending()).await.unwrap_err();
        assert_eq!(err.exit_code(), 4, "{err}");
    }

    #[tokio::test]
    async fn busy_intake_port_is_a_listener_error() {
        let dir = tempfile::tempdir().unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut cfg = config(dir.path(), "127.0.0.1:0");
        cfg.intake.bind = taken.local_addr().unwrap().to_string();
        let err = run(cfg, std::future::pending()).await.unwrap_err();
        assert_eq!(err.exit_code(), 4, "{err}");
    }

    #[tokio::test]
    async fn unusable_data_dir_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let mut cfg = config(dir.path(), "127.0.0.1:0");
        cfg.position.data_dir = file.join("sub");
        let err = run(cfg, std::future::pending()).await.unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err}");
    }

    #[tokio::test]
    async fn unreadable_wal_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path(), "127.0.0.1:0");
        let day_dir = crate::store::day_dir(&cfg.position.data_dir, 20261030);
        std::fs::create_dir_all(&day_dir).unwrap();
        std::fs::write(day_dir.join(crate::store::wal::WAL_FILE), b"NOTAWAL!garbage-garbage").unwrap();
        let err = run(cfg, std::future::pending()).await.unwrap_err();
        assert_eq!(err.exit_code(), 3, "{err}");
    }
}
