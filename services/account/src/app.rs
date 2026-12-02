//! Startup sequence and shutdown.
//!
//! | Step | Action |
//! |---|---|
//! | 1 | Apply `[redundant_channel]`; load client data, instrument file, and route table; reject invalid input |
//! | 2 | Determine the service trading day and restore order cache, report cache, and deduplication set from that day's WAL; open the off-hours queue (schedules and holiday files, plus the cached trading calendar when the queue follows kunlun-quote's; with `[offhours_queue] enabled`, restore its store and reconcile it with the order cache) |
//! | 3 | Start the kunlun-data reporter (`[data_log]`), choose the audit sinks, build account-hashed shards, restore the last `trading` view (the due risk day and the task book with it), and start workers with the risk engine of `[risk]` (each shard's engine reopened from `{data_dir}/risk/shard-{n}` and reconciled with the order cache), or `PassThroughRisk` without a tracked market |
//! | 4 | Create K4 downlink queue (task changes of later views notify through it), finalization notifier, and forwarding queue |
//! | 5 | Start K5 connection fleet, connectivity monitor, and forwarding task |
//! | 6 | Establish persistent K7 system link, acquire order ID ranges (retry in background after startup timeout), start control channel, and, with a risk engine, the baseline requests (`risk_baseline`) |
//! | 7 | ClOrdID assigner, intake, and, with `[offhours_queue] enabled`, the release task of the off-hours queue and, when the queue follows kunlun-quote's trading calendar, K30; K4 listener |
//! | 8 | Start fsync thread (both WALs and the queue store) with trading-day rollover and administration interface |
//!
//! The queue reads its time from the system clock, or from the file named by
//! `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE` ([`crate::queue::clock`]). With the queue enabled, a
//! schedule halt from system leaves the queue's markets open ([`HaltFlags::new`]), and on Unix
//! `SIGHUP` reloads the queue's holiday files as `/admin/queue/reload` does.
//!
//! The queue follows kunlun-quote's trading calendar with `[calendar] source = "quote"`, the
//! queue enabled, and an A-share schedule: step 2 starts from the calendar cached in
//! `{data_dir}/{[calendar] cache_dir}` (or the holiday file alone without one), and K30
//! ([`crate::calendar_link`], subscriber `account` at `[calendar] quote_addr`) applies every
//! calendar kunlun-quote sends while running. With `source = "quote"` but the queue off or no
//! A-share schedule, K30 is not started (`account.calendar: no.link`).
//!
//! Shutdown stops the release task and K4 intake, drains shards and the forwarding queue, flushes
//! the WAL, then flushes the audit sinks and stops the reporter (bounded by `[data_log]
//! flush_timeout_ms`). A release cut short leaves its `Releasing` entries, which the next start
//! sends again.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use kunlun_common::audit::{AuditSink, FileAuditSink, TeeAuditSink};
use kunlun_common::customer::{ClientRepository, FileClientRepository, SwappableClients};
use kunlun_common::data_log::{self, DataAuditSink, DataLogReporter};
use kunlun_common::fix_protocol::dedup::ReplyDedup;
use kunlun_common::graceful_shutdown::ShutdownCoordinator;
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::order_routing::{self, RouteTable};
use kunlun_common::product::{StaticSymbolRepository, SymbolRepository};
use kunlun_common::redundant_channel_config;
use kunlun_common::risk_management::{Dispatcher, ShardMessage};
use kunlun_common::system_client_singleton;
use kunlun_risk::RiskConfig;

use crate::clordid::ClOrdIdAssigner;
use crate::config::{AccountConfig, ROLE_LABEL, SERVICE_NAME};
use crate::control::{drain_shards, ControlChannel};
use crate::directory::TaskBook;
use crate::forward::{
    spawn_link_monitor, DroppedForwardNotifier, ForwardSink, ForwardTask, Forwarder, LinkFlags, OrderFleet,
    ORDER_FORWARD_LABEL,
};
use crate::fsync::{service_day, DayRoller, FsyncThread};
use crate::gate::{HaltFlags, IntakeGate, NoopSignatureVerifier};
use crate::ingress::{LinkHandler, OrderIntake, QueryService, ReplyIngestor};
use crate::link::{start_link_server, Downlink};
use crate::metrics::Metrics;
use crate::notify::{OrderNotices, AUDIT_SERVICE};
use crate::order_cache::OrderCache;
use crate::order_id::{OrderIdAllocator, RangeCheckpoint, SystemRangeSource};
use crate::queue::{clock_from_env, EntryState, OffHoursQueue, Releaser};
use crate::reply_cache::ReplyCache;
use crate::risk::{
    build_shards_with, order_summary, spawn_shard_workers, BaselineTask, DayTracker, EngineReadiness,
    PassThroughFactory, PlanFactory, RiskEngineFactory, RiskViews, DAY_FILE,
};
use crate::util::new_boot_id;
use crate::wal::{day_dir, replay, WalHandle, ORDER_WAL_FILE, ORDER_WAL_MAGIC, REPLY_WAL_FILE, REPLY_WAL_MAGIC};

/// Number of trading days retained in the deduplication set.
const DEDUP_KEEP_DAYS: usize = 3;

/// Shared runtime components.
pub struct AppContext {
    /// Configuration.
    pub cfg: Arc<AccountConfig>,
    /// Current boot ID.
    pub boot_id: u64,
    /// Counters.
    pub metrics: Arc<Metrics>,
    /// Order cache.
    pub cache: Arc<OrderCache>,
    /// Report cache.
    pub replies: Arc<ReplyCache>,
    /// Deduplication set.
    pub dedup: Arc<ReplyDedup>,
    /// Order ID allocator.
    pub ids: Arc<OrderIdAllocator>,
    /// Order admission gate.
    pub gate: Arc<IntakeGate>,
    /// Endpoint connectivity flags.
    pub links: Arc<LinkFlags>,
    /// K5 connections.
    pub fleet: Arc<OrderFleet>,
    /// Route table.
    pub table: Arc<RouteTable>,
    /// Shard dispatcher.
    pub dispatcher: Arc<Dispatcher>,
    /// Engine readiness.
    pub readiness: Arc<EngineReadiness>,
    /// K4 downlink.
    pub downlink: Arc<Downlink>,
    /// K4 uplink.
    pub handler: Arc<LinkHandler>,
    /// Forwarding queue.
    pub forwarder: Arc<Forwarder>,
    /// Client data.
    pub clients: Arc<dyn ClientRepository>,
    /// Instrument file.
    pub symbols: Arc<dyn SymbolRepository>,
    /// Service trading day.
    pub day: Arc<AtomicU32>,
    /// Off-hours order queue.
    pub queue: Arc<OffHoursQueue>,
    /// Order notices (statuses, rejections, and queue closures).
    pub notices: Arc<OrderNotices>,
    /// The `[risk]` section in force.
    pub risk_config: RiskConfig,
    /// Read-only views of the risk engines; `None` without a tracked market.
    pub risk: Option<Arc<RiskViews>>,
    /// Whether the K4 listener has started.
    pub link_listening: AtomicBool,
}

impl AppContext {
    /// Service trading day (`YYYYMMDD`).
    pub fn service_day(&self) -> u32 {
        self.day.load(Ordering::Acquire)
    }

    /// Ready when K4 is listening, an order ID range is held, and all shard engines are ready.
    ///
    /// Downstream order connectivity is checked per request by the admission gate. Excluding it
    /// from readiness prevents other services on this host from waiting on account when order is down.
    pub fn is_ready(&self) -> bool {
        self.link_listening.load(Ordering::Acquire) && self.ids.is_ready() && self.readiness.all_ready()
    }

    /// Whether the risk engines can check new orders, per market: `{"fx": true, "cna": false}`.
    pub fn risk_ready(&self) -> Value {
        Market::ALL
            .iter()
            .map(|m| (m.as_str().to_string(), Value::Bool(self.readiness.market_ready(*m))))
            .collect::<serde_json::Map<String, Value>>()
            .into()
    }

    /// Readiness details.
    pub fn readiness_detail(&self) -> Value {
        json!({
            "link_listening": self.link_listening.load(Ordering::Acquire),
            "order_id_range": self.ids.is_ready(),
            "shards_ready": self.readiness.all_ready(),
            "risk_markets": self.risk_ready(),
            "order_link_up": self.links.any_up(),
            "instruments_ready": self.symbols.is_ready(),
        })
    }
}

/// Running account service.
pub struct App {
    /// Shared components.
    pub ctx: Arc<AppContext>,
    coord: Arc<ShutdownCoordinator>,
    tasks: Vec<JoinHandle<()>>,
    releaser: Option<JoinHandle<()>>,
    shard_threads: Vec<std::thread::JoinHandle<()>>,
    fsync: Option<FsyncThread>,
    audit: Arc<dyn AuditSink>,
    data_log: DataLogReporter,
}

/// Where audit events go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditTargets {
    /// Nowhere.
    None,
    /// JSON Lines files under `{data_dir}/audit`.
    File,
    /// kunlun-data (`audit_event`).
    Data,
    /// Both, through a tee.
    FileAndData,
}

impl AuditTargets {
    /// Name used in the startup log.
    pub fn as_str(self) -> &'static str {
        match self {
            AuditTargets::None => "none",
            AuditTargets::File => "file",
            AuditTargets::Data => "data",
            AuditTargets::FileAndData => "file+data",
        }
    }
}

/// Audit sink from `[account] audit` (files) and the reporter (`[data_log] enabled`): both on
/// give a tee, one gives that sink, neither gives a sink that stores nothing. A file sink that
/// cannot start is left out with a warning.
pub fn audit_sink(cfg: &AccountConfig, data_log: &DataLogReporter) -> (Arc<dyn AuditSink>, AuditTargets) {
    let file: Option<Arc<dyn AuditSink>> = if cfg.account.audit {
        match FileAuditSink::new(cfg.account.data_dir.join("audit"), "account", 65_536) {
            Ok(s) => Some(Arc::new(s)),
            Err(e) => {
                warn!("account.boot: audit.disabled err=\"{e}\"");
                None
            }
        }
    } else {
        None
    };
    let data: Option<Arc<dyn AuditSink>> = if data_log.is_enabled() {
        Some(Arc::new(DataAuditSink::new(data_log.clone())))
    } else {
        None
    };
    let targets = match (file.is_some(), data.is_some()) {
        (true, true) => AuditTargets::FileAndData,
        (true, false) => AuditTargets::File,
        (false, true) => AuditTargets::Data,
        (false, false) => AuditTargets::None,
    };
    (TeeAuditSink::combine(file, data), targets)
}

fn load_routes(cfg: &AccountConfig) -> Result<RouteTable> {
    let path = cfg.routes_path();
    let text = kunlun_common::config::read_config_file(&path)?;
    let table =
        order_routing::load_from_str(&text).with_context(|| format!("invalid route table {}", path.display()))?;
    if table.endpoint_count() == 0 {
        bail!("route table {} has no endpoints", path.display());
    }
    if table.has_residual_enabled_key() {
        warn!("account.boot: routes.enabled.key.ignored hint=\"[order_routing] enabled can be removed\"");
    }
    Ok(table)
}

impl App {
    /// Build all components in startup order and return an error if any required component fails.
    pub async fn start(cfg: AccountConfig) -> Result<App> {
        let cfg = Arc::new(cfg);
        let boot_id = new_boot_id();
        redundant_channel_config::set_global(cfg.redundant_channel.clone());
        info!(
            "account.boot: start version={} build.at={} boot={boot_id:#x} config.dir={}",
            env!("CARGO_PKG_VERSION"),
            env!("KUNLUN_BUILD_DATE"),
            cfg.base_dir.display()
        );

        // 1. Shared data and route table.
        let clients_path = cfg.clients_path();
        let clients = FileClientRepository::load(&clients_path)
            .with_context(|| format!("invalid client data {}", clients_path.display()))?;
        let instruments_path = cfg.instruments_path();
        let symbols = StaticSymbolRepository::load(&instruments_path)
            .with_context(|| format!("invalid instrument file {}", instruments_path.display()))?;
        info!(
            "account.boot: data.loaded clients={} instruments={}",
            clients.len(),
            symbols.len()
        );
        // With [directory], the order gate reads client data swapped in by every applied
        // publication; clients.toml only until a publication exists.
        let (clients, swappable): (Arc<dyn ClientRepository>, Option<Arc<SwappableClients>>) = if cfg.directory.enabled
        {
            let s = Arc::new(SwappableClients::new(clients, true));
            (s.clone(), Some(s))
        } else {
            (Arc::new(clients), None)
        };
        let symbols: Arc<dyn SymbolRepository> = Arc::new(symbols);
        let table = Arc::new(load_routes(&cfg)?);
        info!(
            "account.boot: routes.loaded endpoints={} rules={} digest={}",
            table.endpoint_count(),
            table.rule_count(),
            table.digest()
        );
        let markets: HashMap<Market, MarketParams> = Market::ALL.iter().map(|m| (*m, cfg.market_params(*m))).collect();

        // 2. WAL recovery.
        let day_params = cfg.market_params(cfg.account.trading_day_market);
        let today = service_day(&day_params);
        let metrics = Arc::new(Metrics::default());
        let (order_wal, reply_wal, order_recs, reply_recs) = if cfg.wal.enabled {
            let dir = day_dir(&cfg.account.data_dir, today);
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("failed to create data directory {}", dir.display()))?;
            let order_path = dir.join(ORDER_WAL_FILE);
            let reply_path = dir.join(REPLY_WAL_FILE);
            let order_recs = replay(&order_path, ORDER_WAL_MAGIC, today)
                .map_err(anyhow::Error::msg)
                .context("failed to restore order cache")?;
            let reply_recs = replay(&reply_path, REPLY_WAL_MAGIC, today)
                .map_err(anyhow::Error::msg)
                .context("failed to restore report cache")?;
            (
                Arc::new(WalHandle::new("order_cache", ORDER_WAL_MAGIC, Some(order_path), today)),
                Arc::new(WalHandle::new("reply_cache", REPLY_WAL_MAGIC, Some(reply_path), today)),
                order_recs,
                reply_recs,
            )
        } else {
            warn!("account.boot: wal.disabled hint=\"caches exist only in memory and will not recover after restart\"");
            (
                Arc::new(WalHandle::disabled("order_cache", ORDER_WAL_MAGIC)),
                Arc::new(WalHandle::disabled("reply_cache", REPLY_WAL_MAGIC)),
                Vec::new(),
                Vec::new(),
            )
        };
        let cache = Arc::new(OrderCache::new(order_wal));
        let mut order_stat = cache.restore(&order_recs);
        let (clock, clock_file) = clock_from_env();
        let queue = Arc::new(
            OffHoursQueue::open(&cfg, clock, &cache)
                .context("failed to open the off-hours queue")?
                .with_clock_file(clock_file),
        );
        Metrics::set(&metrics.calendar_version, queue.calendar_version().unwrap_or(0));
        // A queued order whose NEW record did not reach this day's WAL must not have its ID issued again.
        order_stat.max_issued_id = order_stat.max_issued_id.max(queue.max_order_id());
        let replies = Arc::new(ReplyCache::new(reply_wal));
        let dedup = Arc::new(ReplyDedup::new(DEDUP_KEEP_DAYS));
        let keys = replies.restore(&reply_recs);
        let dedup_n = dedup.rebuild(keys);
        info!(
            "account.boot: cache.restored day={today} orders={} requests={} states={} ranges={} max.id={} replies={} dedup={dedup_n} skipped={}",
            order_stat.orders,
            order_stat.requests,
            order_stat.states,
            order_stat.ranges.len(),
            order_stat.max_issued_id,
            replies.len(),
            order_stat.skipped
        );

        // 3. Reporter, audit sinks, and shards.
        let channel = data_log::channel_config(&cfg.redundant_channel);
        let data_log = DataLogReporter::start(&cfg.data_log, AUDIT_SERVICE, ROLE_LABEL, &channel)
            .context("failed to start the [data_log] reporter")?;
        let (audit, audit_targets) = audit_sink(&cfg, &data_log);
        if data_log.is_enabled() {
            info!(
                "account.boot: audit.targets targets={} data_log.addr={}",
                audit_targets.as_str(),
                cfg.data_log.addr
            );
        }
        let (dispatcher, shards) = build_shards_with(
            clients.as_ref(),
            cfg.shards.count,
            cfg.shards.channel_capacity,
            swappable.is_some(),
        );
        let risk_config = cfg.risk_config();
        let tracked = risk_config.tracked_markets();
        let (risk_views, risk_days) = if tracked.is_empty() {
            info!(
                "account.risk: engine.off engine={} hint=\"no market is tracked: every order passes untracked\"",
                crate::risk::view::engine_name(risk_config.engine)
            );
            (None, None)
        } else {
            let names: Vec<&str> = tracked.iter().map(|m| m.as_str()).collect();
            info!(
                "account.risk: engine.on engine=plan markets={} fsync_before_forward={} dir=\"{}\"",
                names.join(","),
                risk_config.fsync_before_forward,
                cfg.risk_dir().display()
            );
            (
                Some(RiskViews::new(dispatcher.num_shards(), &risk_config)),
                Some(DayTracker::new(Some(cfg.risk_dir().join(DAY_FILE)))),
            )
        };
        let task_book = swappable.as_ref().map(|_| TaskBook::new());
        let directory = swappable.as_ref().map(|s| {
            let view = crate::directory::consumer(
                &cfg,
                s.clone(),
                dispatcher.clone(),
                risk_days.clone(),
                task_book.clone(),
            );
            match view.restore() {
                Some(g) => info!("account.boot: directory.restored gen={g} accounts={}", s.len()),
                None => info!(
                    "account.boot: directory.fallback source=clients.toml accounts={}",
                    s.len()
                ),
            }
            view
        });

        // 4. Downlink, finalization, and forwarding queues.
        let (downlink, down_rx) = Downlink::new(cfg.account_link.downlink_queue, metrics.clone());
        let mut tasks = vec![tokio::spawn(downlink.clone().run(down_rx))];
        if let Some(book) = &task_book {
            book.notify_through(downlink.clone());
        }
        let notices = OrderNotices::new(
            cache.clone(),
            downlink.clone(),
            dispatcher.clone(),
            metrics.clone(),
            audit.clone(),
            queue.clone(),
        );
        let (forwarder, forward_rx) = Forwarder::new(cfg.order_link.forward_queue);
        let readiness = EngineReadiness::new(dispatcher.num_shards());
        let factory: Box<dyn RiskEngineFactory> = match (&risk_views, &risk_days) {
            (Some(views), Some(days)) => {
                // Orders still waiting in the off-hours queue have not met the engine yet.
                let orders = cache
                    .all_orders()
                    .iter()
                    .filter(|r| queue.state_of(r.order_id) != Some(EntryState::Queued))
                    .map(order_summary)
                    .collect();
                Box::new(
                    PlanFactory::new(
                        risk_config.clone(),
                        cfg.risk_dir(),
                        views.clone(),
                        days.clone(),
                        metrics.clone(),
                    )
                    .with_orders(orders),
                )
            }
            _ => Box::new(PassThroughFactory),
        };
        let shard_threads = spawn_shard_workers(
            shards,
            factory.as_ref(),
            symbols.as_ref(),
            clients.as_ref(),
            ForwardSink::new(forwarder.clone(), notices.clone()),
            readiness.clone(),
            Duration::from_millis(cfg.shards.checkpoint_interval_ms.max(10)),
        );

        // 5. K5
        let links = LinkFlags::new(table.slot_count());
        let notifier = DroppedForwardNotifier::new(cache.clone(), notices.clone(), metrics.clone());
        let resolved = redundant_channel_config::global_or_default().resolve(ORDER_FORWARD_LABEL);
        let fleet = OrderFleet::start(&table, &resolved, notifier);
        tasks.push(spawn_link_monitor(
            fleet.clone(),
            links.clone(),
            Duration::from_millis(cfg.order_link.poll_interval_ms),
            cfg.order_link.down_threshold,
        ));
        // With the queue on, a schedule halt from system leaves the queue's markets open.
        let own_schedule: Vec<Market> = if queue.is_enabled() {
            queue.schedule().iter().map(|s| s.market()).collect()
        } else {
            Vec::new()
        };
        let halts = Arc::new(HaltFlags::new(own_schedule));
        let gate = Arc::new(IntakeGate::new(
            clients.clone(),
            symbols.clone(),
            halts.clone(),
            links.clone(),
            readiness.clone(),
            Arc::new(NoopSignatureVerifier),
            cfg.limits.clone(),
            markets.clone(),
        ));
        let task = ForwardTask {
            table: table.clone(),
            fleet: fleet.clone(),
            links: links.clone(),
            cache: cache.clone(),
            notices: notices.clone(),
            gate: gate.clone(),
            metrics: metrics.clone(),
        };
        tasks.push(tokio::spawn(task.run(forward_rx)));

        // 6. K7
        let system = system_client_singleton::init(cfg.system.addr.clone(), ROLE_LABEL);
        let source = Arc::new(SystemRangeSource::new(
            system.clone(),
            SERVICE_NAME,
            Duration::from_millis(cfg.system.request_timeout_ms),
        ));
        let ids = OrderIdAllocator::new(
            source,
            cache.clone() as Arc<dyn RangeCheckpoint>,
            cfg.system.prefetch_ratio,
            Duration::from_millis(cfg.system.retry_interval_ms.max(10)),
        );
        if let Some(r) = ids.restore(&order_stat.ranges, order_stat.max_issued_id) {
            info!("account.boot: order.id.restored start={} end={}", r.start, r.end);
        }
        if ids.wait_ready(Duration::from_millis(cfg.system.boot_wait_ms)).await {
            let (cur, next, remaining, _) = ids.status();
            info!("account.boot: order.id.ready range={cur:?} next={next} remaining={remaining}");
        } else {
            warn!("account.boot: order.id.unavailable addr={} hint=\"new orders will be rejected as service not ready while ID-range requests continue in the background\"", cfg.system.addr);
        }
        let control = ControlChannel::new(
            halts,
            dispatcher.clone(),
            forwarder.clone(),
            downlink.clone(),
            audit.clone(),
            Duration::from_millis(cfg.system.drain_timeout_ms),
        );
        if let Some(view) = directory {
            tasks.push(crate::directory::subscribe(system.clone(), view));
        }
        if let (Some(views), Some(days)) = (&risk_views, &risk_days) {
            let task = BaselineTask::new(
                system.clone(),
                views.clone(),
                days.clone(),
                dispatcher.clone(),
                risk_config.clone(),
                metrics.clone(),
            );
            tasks.push(task.spawn());
        }
        tasks.push(control.spawn_subscriber(system, cfg.system.clone()));

        // 7. K4
        let day = Arc::new(AtomicU32::new(today));
        let clordids = ClOrdIdAssigner::new(cfg.clordid.master_key()?, day.clone());
        info!("account.boot: clordid.ready day={}", clordids.trading_day());
        let intake = Arc::new(OrderIntake {
            gate: gate.clone(),
            ids: ids.clone(),
            clordids: clordids.clone(),
            cache: cache.clone(),
            dispatcher: dispatcher.clone(),
            notices: notices.clone(),
            metrics: metrics.clone(),
            id_wait: Duration::from_millis(cfg.limits.id_wait_ms),
            queue: queue.clone(),
        });
        if queue.is_enabled() {
            if let Some(task) = reload_on_hangup(queue.clone()) {
                tasks.push(task);
            }
        }
        if queue.follows_quote_calendar() {
            tasks.extend(crate::calendar_link::start(
                &cfg,
                queue.clone(),
                CalendarCache::new(cfg.calendar_cache_dir()),
                metrics.clone(),
            ));
        } else if let Some(rsn) = cfg.quote_calendar_unused() {
            warn!("account.calendar: no.link rsn=\"{rsn}\" hint=\"the holiday files are used; kunlun-quote's calendar is not followed\"");
        }
        let releaser = queue.is_enabled().then(|| {
            Releaser::new(
                queue.clone(),
                cache.clone(),
                gate.clone(),
                clordids,
                dispatcher.clone(),
                notices.clone(),
                metrics.clone(),
                Duration::from_millis(cfg.offhours_queue.tick_ms),
                cfg.offhours_queue.release_rate_per_sec,
            )
            .spawn()
        });
        let query = Arc::new(
            QueryService::new(
                cache.clone(),
                replies.clone(),
                downlink.clone(),
                metrics.clone(),
                cfg.limits.query_batch_items,
                cfg.limits.query_batch_bytes,
            )
            .with_risk(risk_views.clone())
            .with_tasks(task_book.clone()),
        );
        let ingestor = Arc::new(ReplyIngestor::new(
            cache.clone(),
            replies.clone(),
            dedup.clone(),
            dispatcher.clone(),
            metrics.clone(),
            markets,
        ));
        let handler = Arc::new(LinkHandler {
            boot_id,
            intake,
            query,
            replies: ingestor,
            downlink: downlink.clone(),
            metrics: metrics.clone(),
            sessions: DashMap::new(),
        });
        let ctx = Arc::new(AppContext {
            cfg: cfg.clone(),
            boot_id,
            metrics,
            cache: cache.clone(),
            replies: replies.clone(),
            dedup,
            ids: ids.clone(),
            gate,
            links,
            fleet,
            table,
            dispatcher,
            readiness,
            downlink,
            handler: handler.clone(),
            forwarder,
            clients,
            symbols,
            day: day.clone(),
            queue: queue.clone(),
            notices,
            risk_config,
            risk: risk_views,
            link_listening: AtomicBool::new(false),
        });
        let (server, worker) = start_link_server(&cfg.account_link, handler).await?;
        tasks.push(server);
        tasks.push(worker);
        ctx.link_listening.store(true, Ordering::Release);

        // 8. Fsync and administration interface.
        let roller = cfg.wal.enabled.then(|| DayRoller {
            data_dir: cfg.account.data_dir.clone(),
            params: day_params,
            day,
            cache: cache.clone(),
            replies: replies.clone(),
            ids,
        });
        let fsync = FsyncThread::spawn(
            cache,
            replies,
            queue.store(),
            Duration::from_millis(cfg.wal.fsync_interval_ms),
            roller,
        );
        let coord = ShutdownCoordinator::new((cfg.shutdown.grace_ms / 1000).max(1));
        let admin_addr: SocketAddr = cfg
            .account
            .http_bind
            .parse()
            .with_context(|| format!("invalid [account] http_bind: {}", cfg.account.http_bind))?;
        let admin_ctx = ctx.clone();
        let token = coord.token();
        coord.register(
            "admin",
            tokio::spawn(async move {
                if let Err(e) = crate::admin::serve(admin_addr, admin_ctx, token).await {
                    warn!("account.admin: stopped err=\"{e:#}\"");
                }
            }),
        );
        info!(
            "account.boot: ready={} k4={} http={} system={}",
            ctx.is_ready(),
            cfg.account_link.bind,
            cfg.account.http_bind,
            cfg.system.addr
        );
        Ok(App {
            ctx,
            coord,
            tasks,
            releaser,
            shard_threads,
            fsync: Some(fsync),
            audit,
            data_log,
        })
    }

    /// Shut down by stopping K4 intake, draining shards and forwarding, and flushing the WAL.
    pub async fn shutdown(mut self) {
        info!("account.shutdown: begin");
        if let Some(r) = self.releaser.take() {
            r.abort();
        }
        self.ctx.link_listening.store(false, Ordering::Release);
        let drain = Duration::from_millis(self.ctx.cfg.shutdown.drain_ms.max(100));
        let (drained, total) = drain_shards(&self.ctx.dispatcher, drain).await;
        let fwd = self.ctx.forwarder.barrier(drain).await;
        info!("account.shutdown: drained shards={drained}/{total} forward={fwd}");
        self.ctx.dispatcher.broadcast(|| ShardMessage::ShutdownEngine);
        let threads = std::mem::take(&mut self.shard_threads);
        let _ = tokio::task::spawn_blocking(move || {
            for t in threads {
                let _ = t.join();
            }
        })
        .await;
        for t in &self.tasks {
            t.abort();
        }
        let (ok, dropped, ms) = self.coord.shutdown().await;
        if let Some(f) = self.fsync.take() {
            let _ = tokio::task::spawn_blocking(move || f.stop()).await;
        }
        self.audit.flush();
        self.data_log.shutdown().await;
        info!("account.shutdown: done tasks.ok={ok} tasks.dropped={dropped} elapsed.ms={ms}");
    }
}

/// Reload the off-hours queue's holiday files on every `SIGHUP`.
#[cfg(unix)]
fn reload_on_hangup(queue: Arc<OffHoursQueue>) -> Option<JoinHandle<()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut hangup = match signal(SignalKind::hangup()) {
        Ok(s) => s,
        Err(e) => {
            warn!("account.boot: sighup.unavailable err=\"{e}\" hint=\"use /admin/queue/reload\"");
            return None;
        }
    };
    Some(tokio::spawn(async move {
        while hangup.recv().await.is_some() {
            info!("account.queue: sighup action=reload_holidays");
            if let Err(e) = queue.reload_holidays() {
                warn!("account.queue: sighup.reload.failed err=\"{e}\"");
            }
        }
    }))
}

/// Without `SIGHUP` the holiday files reload through `/admin/queue/reload` only.
#[cfg(not(unix))]
fn reload_on_hangup(_queue: Arc<OffHoursQueue>) -> Option<JoinHandle<()>> {
    None
}

/// Start and run until a shutdown signal arrives.
pub async fn run(cfg: AccountConfig) -> Result<()> {
    let app = App::start(cfg).await?;
    kunlun_common::graceful_shutdown::wait_for_shutdown_signal().await;
    app.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::audit::{kind, AuditEvent};
    use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;

    /// Config with audit files under `dir` and the reporter pointed at a port where nothing listens.
    fn config(dir: &std::path::Path, audit: bool, data_log: bool) -> AccountConfig {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let text = format!(
            "[account]\ndata_dir = \"{}\"\naudit = {audit}\n\n[data_log]\nenabled = {data_log}\naddr = \"127.0.0.1:{port}\"\nflush_timeout_ms = 100\nstats_interval_ms = 0\n\n{}",
            dir.display().to_string().replace('\\', "/"),
            crate::config::tests::key_section()
        );
        AccountConfig::from_toml_str(&text).unwrap()
    }

    fn reporter(cfg: &AccountConfig) -> DataLogReporter {
        let channel = data_log::channel_config(&RedundantChannelTomlRoot::default());
        DataLogReporter::start(&cfg.data_log, AUDIT_SERVICE, ROLE_LABEL, &channel).unwrap()
    }

    fn audit_files(dir: &std::path::Path) -> usize {
        let root = dir.join("audit");
        let Ok(days) = std::fs::read_dir(&root) else {
            return 0;
        };
        days.flatten()
            .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
            .map(|f| std::fs::read_to_string(f.path()).unwrap().lines().count())
            .sum()
    }

    fn record_one(sink: &Arc<dyn AuditSink>) {
        sink.record(
            AuditEvent::now(AUDIT_SERVICE, kind::ORDER_ACCEPTED)
                .account("A0010000001".parse().unwrap())
                .order(7),
        );
        sink.flush();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn audit_and_data_log_choose_the_sinks() {
        for (audit, data, expected, file_lines, submitted) in [
            (true, true, AuditTargets::FileAndData, 1, 1),
            (true, false, AuditTargets::File, 1, 0),
            (false, true, AuditTargets::Data, 0, 1),
            (false, false, AuditTargets::None, 0, 0),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let cfg = config(dir.path(), audit, data);
            let rep = reporter(&cfg);
            assert_eq!(rep.is_enabled(), data);
            let (sink, targets) = audit_sink(&cfg, &rep);
            assert_eq!(targets, expected, "audit={audit} data_log={data}");
            record_one(&sink);
            assert_eq!(audit_files(dir.path()), file_lines, "{}", targets.as_str());
            assert_eq!(rep.stats().submitted, submitted, "{}", targets.as_str());
            rep.shutdown().await;
        }
    }

    #[tokio::test]
    async fn file_sink_failure_leaves_only_kunlun_data() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the audit directory should be makes the file sink fail to start.
        std::fs::write(dir.path().join("audit"), b"not a directory").unwrap();
        let cfg = config(dir.path(), true, true);
        let rep = reporter(&cfg);
        let (sink, targets) = audit_sink(&cfg, &rep);
        assert_eq!(targets, AuditTargets::Data);
        sink.record(AuditEvent::now(AUDIT_SERVICE, kind::MARKET_HALT));
        assert_eq!(rep.stats().submitted, 1);
        let cfg = config(dir.path(), true, false);
        let (_, targets) = audit_sink(&cfg, &DataLogReporter::disabled());
        assert_eq!(targets, AuditTargets::None);
        assert_eq!(AuditTargets::FileAndData.as_str(), "file+data");
    }
}
