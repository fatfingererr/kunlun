//! Startup phase three: engines after replay, routing, report pipeline, K6a, heartbeat halt schedule, and intake listener.
//!
//! With `[engine.cna] fill_mode = "quote_bar"` the A-share engine also loads the exchange
//! holidays before the replay, and once it runs (its resting orders rebuilt from the journal)
//! K19 starts with exactly the symbols that still have resting orders ([`crate::quote_link`]).
//!
//! The holidays (`[calendar] source`):
//!
//! | Source | Holidays at startup | While running |
//! |---|---|---|
//! | `file` | `[engine.cna.quote_bar] holidays_file` | unchanged |
//! | `quote` | the cached calendar (`{[order] data_dir}/{[calendar] cache_dir}/cna.json`) merged with the holiday file, or the holiday file alone without a usable cache | replaced by each calendar K19 receives ([`crate::quote_link::CalendarLink`]) |
//!
//! Startup queues resends before new reports: reports not acknowledged by reply enter the queue
//! with `43=Y` before the report pipeline and intake start. An offline reply service does not
//! block startup; K6a reconnects in the background while reports remain queued and journaled.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use kunlun_common::engine::{JournalEvent, TradingEngine};
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::{HolidayCalendar, Market};
use kunlun_common::uds_mux_protocol::SHARD_ID_NONE;
use kunlun_common::wire::order::OrderRequest;
use kunlun_sim_cna::{CnaRules, CnaSimEngine};
use kunlun_sim_core::{Clock, SimEngine};
use kunlun_sim_fx::{FxRules, FxSimEngine};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use super::shared_stores::SharedStores;
use crate::config::{CalendarSourceKind, OrderConfig, LABEL_ORDER_FORWARD, LABEL_ORDER_QUOTE, LABEL_REPLY_INTAKE};
use crate::fault_inject::FaultInjector;
use crate::handlers::envelope::OrderEnvelopeReceiver;
use crate::handlers::IntakeContext;
use crate::heartbeat::{spawn_stop_schedulers, HeartbeatHub};
use crate::journal::{MarketReplay, ReplayItem};
use crate::quote_link::CalendarLink;
use crate::report::channel::{Outgoing, ReplyLink, ReportOutbox};
use crate::report::encode_fix::{resend_with_poss_dup, CompIds};
use crate::report::ReportPipeline;
use crate::router::market::{OverrideTable, ProductDbResolver, ResolverChain};
use crate::router::Router;
use crate::tcp::server::{bind, spawn_accept_loop, ServerContext};

/// Named background task.
pub type NamedTask = (String, JoinHandle<()>);

/// Report pipeline input capacity.
const REPORT_QUEUE_CAPACITY: usize = 8192;

/// Running background services.
pub struct BackgroundServices {
    /// Intake's actual listen address.
    pub intake_addr: SocketAddr,
    /// K6a
    pub reply_link: ReplyLink,
    /// Report queue.
    pub outbox: Arc<ReportOutbox>,
    /// Shutdown signal.
    pub shutdown_tx: watch::Sender<bool>,
    /// Background tasks as `(name, handle)` pairs.
    pub tasks: Vec<NamedTask>,
    /// Reports queued for resend at startup.
    pub resent_on_boot: usize,
}

fn journal_event(item: &ReplayItem) -> JournalEvent {
    match item {
        ReplayItem::Accepted {
            request: OrderRequest::New(n),
            ..
        } => JournalEvent::Accepted(n.clone()),
        ReplayItem::Accepted {
            request: OrderRequest::Cancel(c),
            ..
        } => JournalEvent::CancelAccepted(c.clone()),
        ReplayItem::Accepted {
            request: OrderRequest::Replace(r),
            ..
        } => JournalEvent::ReplaceAccepted(r.clone()),
        ReplayItem::Report(r) => JournalEvent::Report(r.output.clone()),
    }
}

fn replay_into(engine: &mut dyn TradingEngine, replays: &[MarketReplay]) -> usize {
    let market = engine.market();
    let mut n = 0;
    for replay in replays.iter().filter(|r| r.market == market) {
        for item in &replay.items {
            engine.replay_at(&journal_event(item), item.ts_us());
            n += 1;
        }
    }
    n
}

/// Build both engines, replay journal events, start enabled engines, and construct the router.
fn build_router(
    cfg: &OrderConfig,
    replays: &[MarketReplay],
    clock: &Clock,
    reports: &mpsc::Sender<kunlun_common::engine::EngineOutput>,
) -> Result<(Router, Vec<NamedTask>)> {
    let overrides = OverrideTable::from_config(&cfg.router.symbol_overrides).map_err(|e| anyhow!(e))?;
    let mut router = Router::new(ResolverChain::standard(overrides, ProductDbResolver::stub()));
    let mut tasks = Vec::new();

    let mut fx: FxSimEngine = SimEngine::with_clock(
        FxRules,
        cfg.markets.params(Market::Fx),
        cfg.engine.fx.sim.clone(),
        clock.clone(),
    )
    .map_err(|e| anyhow!("[engine.fx] {e}"))?;
    let mut cna: CnaSimEngine = SimEngine::with_clock(
        CnaRules::default(),
        cfg.markets.params(Market::CnA),
        cfg.engine.cna.sim.clone(),
        clock.clone(),
    )
    .map_err(|e| anyhow!("[engine.cna] {e}"))?;
    let quote_bar = cfg.engine.cna.sim.quote_bar();
    let mut calendar = None;
    if quote_bar {
        for w in cfg.engine.cna.sim.unused_settings() {
            warn!("order.main: order.boot.config.unused market=cna rsn=\"{w}\"");
        }
        calendar = cna_holidays(cfg, &mut cna)?;
    } else if cfg.calendar.source == CalendarSourceKind::Quote {
        warn!(
            "order.calendar: no.link rsn=\"[engine.cna] fill_mode is not quote_bar\" hint=\"only quote_bar checks the exchange holidays; the calendar is not followed\""
        );
    }
    let fx_events = replay_into(&mut fx, replays);
    let cna_events = replay_into(&mut cna, replays);
    info!("order.main: order.boot.engine.replayed fx.events={fx_events} cna.events={cna_events}");

    if cfg.engine.fx.enabled {
        tasks.push((
            "engine.fx".to_string(),
            fx.start(reports.clone()).map_err(|e| anyhow!(e))?,
        ));
    } else {
        warn!("order.main: order.boot.engine.disabled market=fx");
    }
    if cfg.engine.cna.enabled {
        tasks.push((
            "engine.cna".to_string(),
            cna.start(reports.clone()).map_err(|e| anyhow!(e))?,
        ));
        if quote_bar {
            tasks.extend(start_quote_link(cfg, &cna, calendar));
        }
    } else {
        warn!("order.main: order.boot.engine.disabled market=cna");
    }
    router.add_engine(Arc::new(fx), cfg.engine.fx.enabled);
    router.add_engine(Arc::new(cna), cfg.engine.cna.enabled);
    Ok((router, tasks))
}

/// The A-share engine's holidays (`quote_bar`, before the replay): the holiday file, and with
/// `[calendar] source = "quote"` the cached calendar merged with it. Returns what K19 keeps
/// current (`None` with `source = "file"`).
fn cna_holidays(cfg: &OrderConfig, cna: &mut CnaSimEngine) -> Result<Option<CalendarLink>> {
    let mut fallback = HolidayCalendar::new();
    let path = cfg.cna_holidays_path();
    if let Some(path) = &path {
        let n = fallback
            .load_file(Market::CnA, path)
            .map_err(|e| anyhow!("[engine.cna.quote_bar] holidays_file: {e}"))?;
        if !path.exists() {
            warn!(
                "order.main: order.boot.holidays.missing market=cna path=\"{}\" rsn=\"only weekends are closed\"",
                path.display()
            );
        }
        info!(
            "order.main: order.boot.holidays market=cna path=\"{}\" n={n} calendar.source={}",
            path.display(),
            cfg.calendar.source.as_str()
        );
    }
    match cfg.calendar.source {
        CalendarSourceKind::File => {
            if path.is_some() {
                cna.set_holidays(fallback).map_err(|e| anyhow!(e))?;
            }
            Ok(None)
        }
        CalendarSourceKind::Quote => {
            let link = CalendarLink::load(fallback, CalendarCache::new(cfg.calendar_cache_dir()));
            cna.set_calendar(link.calendar()).map_err(|e| anyhow!(e))?;
            Ok(Some(link))
        }
    }
}

/// K19 for the running A-share engine (`quote_bar`); without `[quote_link]` resting orders only
/// expire and `calendar` stays as loaded.
fn start_quote_link(cfg: &OrderConfig, cna: &CnaSimEngine, calendar: Option<CalendarLink>) -> Vec<NamedTask> {
    let Some(sink) = cna.bar_sink() else {
        return Vec::new();
    };
    let interest = cna.interest();
    let resting = interest.borrow().len();
    if !cfg.quote_link.enabled {
        warn!("order.main: order.boot.quote_link.disabled market=cna fill.mode=quote_bar resting.symbols={resting} rsn=\"no bars: resting orders only expire\"");
        if let Some(c) = &calendar {
            warn!("order.calendar: no.link rsn=\"[quote_link] enabled = false\" hint=\"the holiday file and the cache are used\" origin={}", c.origin());
        }
        return Vec::new();
    }
    let k19 = cfg
        .redundant_channel
        .resolve(LABEL_ORDER_QUOTE)
        .to_runtime(cfg.report.client_role.clone(), SHARD_ID_NONE);
    info!(
        "order.main: order.boot.quote_link addr=\"{}\" subscriber={} resting.symbols={resting}",
        cfg.quote_link.addr, cfg.quote_link.subscriber
    );
    crate::quote_link::spawn(&cfg.quote_link, k19, sink, interest, calendar)
}

/// Queue reports not acknowledged by reply with 43=Y.
fn enqueue_resends(outbox: &ReportOutbox, replays: &[MarketReplay], clock: &Clock) -> usize {
    let now_us = clock().timestamp_micros();
    let mut n = 0;
    for replay in replays {
        for r in replay.unacked() {
            let (fix, poss_dup) = match resend_with_poss_dup(&r.fix, now_us) {
                Ok(f) => (f, true),
                Err(e) => {
                    warn!(
                        "order.main: resend.encode.failed market={} report.id={} err=\"{e}\"",
                        r.market, r.report_id
                    );
                    (r.fix.clone(), false)
                }
            };
            outbox.push_back(Outgoing {
                market: r.market,
                date: r.date,
                report_id: r.report_id,
                fix,
                poss_dup,
            });
            n += 1;
        }
    }
    n
}

/// Start all background services.
pub async fn launch_background_services(
    cfg: &OrderConfig,
    stores: &SharedStores,
    clock: Clock,
) -> Result<BackgroundServices> {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (report_tx, report_rx) = mpsc::channel(REPORT_QUEUE_CAPACITY);
    let mut tasks: Vec<NamedTask> = Vec::new();

    // Engines and routing.
    let (router, engine_tasks) = build_router(cfg, &stores.replays, &clock, &report_tx)?;
    tasks.extend(engine_tasks);

    // Resends, then K6a, then report pipeline.
    let outbox = Arc::new(ReportOutbox::new());
    let resent_on_boot = enqueue_resends(&outbox, &stores.replays, &clock);
    if resent_on_boot > 0 {
        info!("order.main: order.boot.resend.queued n={resent_on_boot}");
    }
    let k6a = cfg
        .redundant_channel
        .resolve(LABEL_REPLY_INTAKE)
        .to_runtime(cfg.report.client_role.clone(), SHARD_ID_NONE);
    let reply_link = ReplyLink::start(
        &cfg.report.reply_addr,
        k6a,
        outbox.clone(),
        stores.journal.clone(),
        clock.clone(),
    );
    let pipeline = ReportPipeline::new(
        stores.journal.clone(),
        stores.index.clone(),
        outbox.clone(),
        CompIds::from_config(&cfg.report),
        clock.clone(),
        Duration::from_millis(cfg.journal.group_commit_ms),
    );
    tasks.push(("report.pipeline".to_string(), pipeline.spawn(report_rx)));

    // Flush periodically even when only inbound records are written.
    {
        let journal = stores.journal.clone();
        let every = Duration::from_millis(cfg.journal.group_commit_ms.max(10));
        tasks.push((
            "journal.commit".to_string(),
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(every);
                loop {
                    tick.tick().await;
                    if journal.is_dirty() {
                        if let Err(e) = journal.commit().await {
                            warn!("order.journal: commit.failed err=\"{e}\"");
                        }
                    }
                }
            }),
        ));
    }

    // Heartbeat and trading-halt schedule.
    let params: BTreeMap<Market, _> = Market::ALL.iter().map(|m| (*m, cfg.markets.params(*m))).collect();
    let hub = Arc::new(HeartbeatHub::new(cfg.heartbeat.reply_alive, params, clock.clone()));
    let stops = cfg.heartbeat.parsed_stop_times().map_err(|e| anyhow!(e))?;
    for (i, h) in spawn_stop_schedulers(hub.clone(), stops).into_iter().enumerate() {
        tasks.push((format!("heartbeat.stop.{i}"), h));
    }

    // intake
    let k5 = cfg.redundant_channel.resolve(LABEL_ORDER_FORWARD);
    let intake = Arc::new(IntakeContext {
        router: Arc::new(router),
        index: stores.index.clone(),
        journal: stores.journal.clone(),
        reports: report_tx,
        fault: FaultInjector::from_env_or(cfg.order.fault_reject_every_n),
        clock: clock.clone(),
    });
    let server_ctx = Arc::new(ServerContext {
        intake,
        receiver: Arc::new(OrderEnvelopeReceiver::new()),
        hub,
        ack_batch_size: k5.ack_batch_size,
        ack_batch_interval: Duration::from_millis(k5.ack_batch_interval_ms),
        first_frame_timeout: Duration::from_millis(cfg.order.first_frame_timeout_ms.max(1)),
        allowed_peers: cfg.order.allowed_peers.clone(),
        shutdown: shutdown_rx.clone(),
        trackers: parking_lot::Mutex::new(std::collections::HashMap::new()),
    });
    let listener = bind(&cfg.order.bind).await?;
    let intake_addr = listener.local_addr()?;
    tasks.push((
        "intake.accept".to_string(),
        spawn_accept_loop(listener, server_ctx, shutdown_rx),
    ));

    Ok(BackgroundServices {
        intake_addr,
        reply_link,
        outbox,
        shutdown_tx,
        tasks,
        resent_on_boot,
    })
}
