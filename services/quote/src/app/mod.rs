//! Service assembly and lifecycle.
//!
//! [`run`] in order:
//!
//! 1. Create `[quote] data_dir` (failure: exit code 3), load the A-share trading calendar from
//!    `[markets.cna] holidays_file` (a malformed file stops startup with exit code 2; a missing
//!    one means no holidays), load `[quote] instruments` (exit code 2), and raise the start
//!    counter in `{data_dir}/server_epoch` (exit code 3).
//! 2. Bind the admin interface (a busy port stops startup with exit code 4); `/ready` answers 503
//!    `starting` until step 6.
//! 3. Open the store ([`crate::store::Store::open`]): the local SQLite file, or MySQL with the
//!    local buffer when MySQL is unreachable. A store that cannot be opened or a schema the
//!    service cannot use stops startup with exit code 6. With `[calendar] enabled = true`, start
//!    the trading calendar ([`crate::calendar::CalendarService::start`]): read its rows, import
//!    the holiday file's years that have no applied version, and replace the holidays read in
//!    step 1 by the effective calendar (merged with the holiday file for the years it does not
//!    cover). Rows that cannot be read do not stop startup (the calendar then serves its last
//!    snapshot file, or the holiday file, until they can be read).
//! 4. Build the chain of data sources (`[markets.cna.source] kind`, then each kind of `fallback`
//!    in rank order), with `[markets.cna.revise] enabled = true` the exchange source of the
//!    after-close revision, and the A-share module; the registry
//!    (allowlist, the fetch capacity of the market). Restore **every** stored subscription
//!    (subscribers stay offline until they reconnect) and load the stored bars of every active
//!    symbol (watchlist and restored), so that revisions continue and nothing already pushed is
//!    pushed again. Create the push hub, start the event router and the module's fetch task, and
//!    activate the symbols: each gets its first fetch at once, asking only for the bars missing
//!    since its newest stored complete one. The calendar's changes go through the same event
//!    queue and router (to the sessions that declared `calendar`).
//! 5. Bind the listener (a busy port stops startup with exit code 4) and start its worker (control
//!    requests, queries, and the admin queries of `[admin_query]`), the housekeeping task
//!    (session connection state, lingering symbols, orphans), the daily purge, the periodic
//!    counter log, the calendar's maintenance task and, with `[calendar] crawl = true`, the
//!    calendar's crawler schedule ([`crate::calendar::CalendarService::spawn_crawler`]).
//!    With `[markets.cna.instruments] enabled = true` the instrument master's sources are built
//!    (a bad setting stops startup with exit code 2) and its schedule starts: the day's header,
//!    then the pre-open version at `fetch_at`, or at once when the service starts later without
//!    one ([`crate::markets::cna::instruments`]); its versions go through the event queue to the
//!    sessions that declared `instruments`. A process started with [`INSTRUMENTS_CLOCK_FILE_VAR`]
//!    naming a file runs that schedule on the instant held in the file ([`Clock::file`]) while
//!    everything else keeps the system clock; end-to-end tests move the schedule through its
//!    days with it.
//! 6. Report ready and log the startup banner: listener and admin addresses, the day plan, the
//!    sources in rank order, the revision's source (`off` when disabled), the subscriber
//!    allowlist, the watchlist, the start counter, the store, the calendar (version, years with
//!    an applied version, provisional days), the admin query clients (`off` when disabled) and
//!    the instrument master (`off` when disabled).
//!
//! It then waits for the shutdown signal and calls [`shutdown::graceful`]. The service also stops
//! when the admin interface or the listener exits unexpectedly (exit code 4), or when MySQL
//! comes back with a schema the service cannot use (exit code 6).
//!
//! Subscribers still declare their complete sets with `sync` on every reconnect and whenever the
//! start counter changes; the restore makes fetching resume before they do.

pub mod bootstrap;
pub mod error;
pub mod shutdown;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDate;
use kunlun_common::quote::cna::CNA_MARKET;
use kunlun_common::quote::sub::MarketEvent;
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::redundant_tcp_server::RedundantTcpServer;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

pub use error::QuoteError;
pub use shutdown::ShutdownReport;

use crate::calendar::{CalendarParts, CalendarService};
use crate::config::{QuoteConfig, RetentionConfig, SourceKind, LABEL_INTAKE};
use crate::core::admin::{self, AdminContext, Readiness};
use crate::core::clock::Clock;
use crate::core::hub::Hub;
use crate::core::module::{MarketModule, ModuleCtx, NamedTask};
use crate::core::registry::{Registry, Subscription};
use crate::core::server::{notify_modules, ControlServer, Modules};
use crate::markets::cna::calendar::CnaCalendar;
use crate::markets::cna::instruments::{self as instruments, InstrumentJob, JobParts};
#[cfg(feature = "cn-vendor-sources")]
use crate::markets::cna::source::eastmoney::EastmoneyKline;
use crate::markets::cna::source::file::FileBars;
#[cfg(feature = "cn-vendor-sources")]
use crate::markets::cna::source::sina::SinaKline;
use crate::markets::cna::source::sse::SseMink;
#[cfg(feature = "cn-vendor-sources")]
use crate::markets::cna::source::tencent::TencentKline;
use crate::markets::cna::source::CnaBarSource;
use crate::markets::cna::{
    random_jitter, CnaInstruments, CnaModule, CnaParts, DayPlan, FallbackSource, JitterFn, ReviseSource,
};
use crate::metrics::QuoteMetrics;
use crate::store::rows::WriteOp;
use crate::store::{Primary, Store};

/// File in `[quote] data_dir` holding the last start counter.
pub const EPOCH_FILE: &str = "server_epoch";
/// Interval of the housekeeping task.
pub const HOUSEKEEPING_EVERY: Duration = Duration::from_secs(1);
/// Market events waiting for the router.
const EVENT_QUEUE: usize = 4_096;
/// Microseconds in a day.
const DAY_US: i64 = 86_400_000_000;
/// Interval at which the purge task looks at the clock.
const PURGE_CHECK_EVERY: Duration = Duration::from_secs(60);
/// Environment variable naming the file the instrument master's schedule reads its time from
/// ([`Clock::file`]: an RFC 3339 instant that stands still until the file changes); unset or
/// empty, the schedule follows the service's clock.
pub const INSTRUMENTS_CLOCK_FILE_VAR: &str = "KUNLUN_QUOTE_INSTRUMENTS_CLOCK_FILE";

/// What startup prepared.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// A-share trading calendar.
    pub calendar: CnaCalendar,
    /// A-share fetch plan of a trading day.
    pub plan: DayPlan,
}

/// Create the data directory, load the holiday file and derive the day plan.
pub fn prepare(cfg: &QuoteConfig) -> Result<Prepared, QuoteError> {
    std::fs::create_dir_all(&cfg.quote.data_dir)?;
    let mut calendar = CnaCalendar::new(&cfg.markets.cna.trading_weekdays);
    if let Some(path) = cfg.holidays_path() {
        calendar
            .load_holidays(&path)
            .map_err(|e| QuoteError::Config(format!("[markets.cna] holidays_file: {e}")))?;
    }
    Ok(Prepared {
        calendar,
        plan: DayPlan::of(&cfg.markets.cna),
    })
}

/// Raise the start counter kept in `data_dir` and return it (1 on the first start).
pub fn next_epoch(data_dir: &Path) -> Result<u64, QuoteError> {
    let path = data_dir.join(EPOCH_FILE);
    let last = match std::fs::read_to_string(&path) {
        Ok(s) => s
            .trim()
            .parse::<u64>()
            .map_err(|e| QuoteError::Io(std::io::Error::other(format!("{}: {e}", path.display()))))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => {
            return Err(QuoteError::Io(e));
        }
    };
    let next = last.saturating_add(1);
    let tmp = data_dir.join(format!("{EPOCH_FILE}.tmp"));
    std::fs::write(&tmp, format!("{next}\n"))?;
    std::fs::rename(&tmp, &path)?;
    Ok(next)
}

/// A data source with its label for the logs and views (`eastmoney:<endpoint>`, `file:<directory>`).
pub type LabeledSource = (Arc<dyn CnaBarSource>, String);

/// The data source of `kind` with the settings of `[markets.cna.source]` and the blocking
/// statuses of its breaker (`[markets.cna.breaker.<kind>]` over `[markets.cna.breaker]`), and
/// its label. Builds no service: a command can use it on its own. The `scripted` kind exists only
/// in in-process tests, which hand the source over ([`Deps`]). A vendor kind in a build without
/// the cargo feature `cn-vendor-sources`, or an HTTP kind without its `base_url`, is a
/// configuration error that names what to set.
pub fn build_source(cfg: &QuoteConfig, kind: SourceKind, clock: &Clock) -> Result<LabeledSource, QuoteError> {
    let cna = &cfg.markets.cna;
    cna.source.require(kind).map_err(QuoteError::Config)?;
    let tz = cna.market_params().tz().map_err(QuoteError::Config)?;
    let label = |url: &str| format!("{}:{url}", kind.as_str());
    let block = cna.breaker.of(kind).block_statuses;
    match kind {
        #[cfg(feature = "cn-vendor-sources")]
        SourceKind::Tencent => {
            let s = TencentKline::new(&cna.source, &block, tz).map_err(QuoteError::Config)?;
            Ok((Arc::new(s), label(&cna.source.tencent.base_url)))
        }
        #[cfg(feature = "cn-vendor-sources")]
        SourceKind::Eastmoney => {
            let s = EastmoneyKline::new(&cna.source, &block, tz).map_err(QuoteError::Config)?;
            Ok((Arc::new(s), label(&cna.source.eastmoney.base_url)))
        }
        #[cfg(feature = "cn-vendor-sources")]
        SourceKind::Sina => {
            let s = SinaKline::new(&cna.source, &block, tz).map_err(QuoteError::Config)?;
            Ok((Arc::new(s), label(&cna.source.sina.base_url)))
        }
        #[cfg(not(feature = "cn-vendor-sources"))]
        SourceKind::Tencent | SourceKind::Eastmoney | SourceKind::Sina => {
            // `require` refuses these kinds in this build; kept for an exhaustive match.
            Err(QuoteError::Config(format!(
                "the {} source needs the cargo feature {}",
                kind.as_str(),
                crate::config::VENDOR_FEATURE
            )))
        }
        SourceKind::Sse => {
            let s = SseMink::new(&cna.source, &block, tz).map_err(QuoteError::Config)?;
            Ok((Arc::new(s), label(&cna.source.sse.base_url)))
        }
        SourceKind::File => {
            let dir = cfg.bars_dir();
            let label = format!("file:{}", dir.display());
            Ok((
                Arc::new(FileBars::new(dir, cna.source.follow_clock, tz, clock.clone())),
                label,
            ))
        }
        SourceKind::Scripted => Err(QuoteError::Config(
            "[markets.cna.source] the \"scripted\" source is only available to in-process tests".into(),
        )),
    }
}

/// The primary source and the ranked fallbacks of `[markets.cna.source]`; sources given in
/// `deps` take the place of the configured ones.
pub fn build_sources(cfg: &QuoteConfig, deps: &Deps) -> Result<(LabeledSource, Vec<FallbackSource>), QuoteError> {
    let given = |s: &Arc<dyn CnaBarSource>| (s.clone(), s.name().to_string());
    let primary = match &deps.source {
        Some(s) => given(s),
        None => build_source(cfg, cfg.markets.cna.source.kind, &deps.clock)?,
    };
    let fallbacks = match &deps.fallbacks {
        Some(list) => list.iter().map(given).collect(),
        None => cfg
            .markets
            .cna
            .source
            .fallback
            .iter()
            .map(|kind| build_source(cfg, *kind, &deps.clock))
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok((
        primary,
        fallbacks
            .into_iter()
            .map(|(source, label)| FallbackSource { source, label })
            .collect(),
    ))
}

/// The exchange source of `[markets.cna.revise]` while it is enabled; a source given in `deps`
/// takes the place of the configured one.
pub fn build_revise(cfg: &QuoteConfig, deps: &Deps) -> Result<Option<ReviseSource>, QuoteError> {
    let rv = &cfg.markets.cna.revise;
    if !rv.enabled {
        return Ok(None);
    }
    let (source, label) = match &deps.revise {
        Some(s) => (s.clone(), s.name().to_string()),
        None => build_source(cfg, rv.source, &deps.clock)?,
    };
    Ok(Some(ReviseSource { source, label }))
}

/// What the service is built from besides its configuration; tests replace the clock, the
/// source and the jitter. The default is the system clock, the configured source and random
/// jitter.
#[derive(Clone, Default)]
pub struct Deps {
    /// Wall clock.
    pub clock: Clock,
    /// Primary data source instead of `[markets.cna.source] kind`.
    pub source: Option<Arc<dyn CnaBarSource>>,
    /// Ranked fallbacks instead of `[markets.cna.source] fallback` (used even when the file names
    /// none).
    pub fallbacks: Option<Vec<Arc<dyn CnaBarSource>>>,
    /// Exchange source of the after-close revision instead of `[markets.cna.revise] source` (used
    /// while it is enabled; its name must be that of an exchange source kind).
    pub revise: Option<Arc<dyn CnaBarSource>>,
    /// Jitter of the fetch times instead of a random one.
    pub jitter: Option<JitterFn>,
    /// Called with the listener and admin addresses once the service is ready.
    pub on_ready: Option<Arc<dyn Fn(std::net::SocketAddr, std::net::SocketAddr) + Send + Sync>>,
    /// Primary database instead of the MySQL of `[database]` (the buffer settings apply to it).
    pub primary: Option<Primary>,
    /// Clock of the instrument master's schedule instead of `clock`.
    pub instruments_clock: Option<Clock>,
}

/// What the startup restore put back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Subscribers with subscriptions.
    pub subscribers: usize,
    /// Subscriptions.
    pub subscriptions: usize,
    /// Symbols that became active.
    pub activated: Vec<QuoteSymbol>,
    /// Stored subscriptions of a market the service does not serve (left in the store).
    pub skipped: usize,
}

/// Put every stored subscription back into `registry`; returns what was restored. A store that
/// cannot be read leaves the registry empty (subscribers declare their sets when they
/// reconnect).
pub async fn restore(store: &Store, registry: &mut Registry, modules: &Modules) -> RestoreReport {
    let restored = match store.restore().await {
        Ok(r) => r,
        Err(e) => {
            warn!("quote.app: restore.failed err=\"{}\" hint=\"subscribers declare their sets again when they reconnect\"", e.replace('"', "'"));
            return RestoreReport::default();
        }
    };
    let mut report = RestoreReport::default();
    let mut by_subscriber: BTreeMap<String, Vec<(QuoteSymbol, Subscription)>> = BTreeMap::new();
    for r in restored.subscriptions {
        if !modules.contains_key(&r.market) {
            report.skipped += 1;
            warn!(
                "quote.app: restore.skipped subscriber={} market={} symbol={} hint=\"the market is not served\"",
                r.subscriber, r.market, r.symbol
            );
            continue;
        }
        report.subscriptions += 1;
        by_subscriber.entry(r.subscriber.clone()).or_default().push((
            r.symbol(),
            Subscription {
                created_us: r.created_us,
                updated_us: r.updated_us,
            },
        ));
    }
    let sessions: BTreeMap<&str, (i64, i64)> = restored
        .subscribers
        .iter()
        .map(|r| (r.subscriber.as_str(), (r.last_seen_us, r.last_sync_us)))
        .collect();
    report.subscribers = by_subscriber.len();
    for (name, list) in by_subscriber {
        let (seen, sync) = sessions.get(name.as_str()).copied().unwrap_or((0, 0));
        report.activated.extend(registry.restore(&name, list, seen));
        registry.restore_sync(&name, sync);
    }
    for r in &restored.subscribers {
        if registry.allowed(&r.subscriber) && registry.subscriber(&r.subscriber).is_none() {
            registry.restore(&r.subscriber, [], r.last_seen_us);
            registry.restore_sync(&r.subscriber, r.last_sync_us);
        }
    }
    report
}

/// Start and run until `shutdown_signal` completes; return a shutdown summary. The instrument
/// master's schedule reads the file named by [`INSTRUMENTS_CLOCK_FILE_VAR`] when it is set.
pub async fn run<F>(cfg: QuoteConfig, shutdown_signal: F) -> Result<ShutdownReport, QuoteError>
where
    F: Future<Output = ()>,
{
    run_with(
        cfg,
        shutdown_signal,
        Deps {
            instruments_clock: instruments_clock_from_env(),
            ..Deps::default()
        },
    )
    .await
}

/// The file clock named by [`INSTRUMENTS_CLOCK_FILE_VAR`], or `None` when the variable is unset
/// or empty.
pub fn instruments_clock_from_env() -> Option<Clock> {
    let path = std::env::var_os(INSTRUMENTS_CLOCK_FILE_VAR).filter(|v| !v.is_empty())?;
    info!(
        "quote.instruments: clock file=\"{}\" hint=\"the instrument master's schedule reads its time from this file\"",
        Path::new(&path).display()
    );
    Some(Clock::file(path))
}

/// Why the main loop ended.
enum Stop {
    Signal,
    Admin(String),
    Listener(String),
    Database(String),
}

/// [`run`] with the parts of `deps`.
pub async fn run_with<F>(cfg: QuoteConfig, shutdown_signal: F, deps: Deps) -> Result<ShutdownReport, QuoteError>
where
    F: Future<Output = ()>,
{
    let Prepared { calendar, plan } = prepare(&cfg)?;
    let params = cfg.markets.cna.market_params();
    let instruments = CnaInstruments::load(cfg.instruments_path().as_deref(), &params).map_err(QuoteError::Config)?;
    let epoch = next_epoch(&cfg.quote.data_dir)?;
    let metrics = Arc::new(QuoteMetrics::default());
    let readiness = Readiness::new("starting");
    let clock = deps.clock.clone();

    // Binding synchronously turns a busy port into a startup failure.
    let admin_listener = std::net::TcpListener::bind(&cfg.admin.bind)
        .map_err(|e| QuoteError::Listener(format!("admin interface failed to bind {}: {e}", cfg.admin.bind)))?;
    let admin_addr = admin_listener.local_addr()?;

    let (store, store_rt) = Store::open(&cfg.database, metrics.clone(), deps.primary.clone()).await?;

    let trading_calendar = if cfg.calendar.enabled {
        let parts = CalendarParts {
            cfg: cfg.calendar.clone(),
            tz: params.tz().map_err(QuoteError::Config)?,
            store: store.clone(),
            clock: clock.clone(),
            calendar: calendar.holidays().clone(),
            fallback: calendar.holidays().load().as_ref().clone(),
            dir: cfg.calendar_dir(),
            metrics: metrics.clone(),
        };
        Some(CalendarService::start(parts).await)
    } else {
        None
    };
    let holidays = calendar.holiday_count();
    let calendar_banner = trading_calendar.as_ref().map_or_else(
        || "off".to_string(),
        |c| {
            let s = c.snapshot();
            let years: Vec<String> = s.years.iter().map(i32::to_string).collect();
            let provisional: Vec<String> = s.provisional.iter().map(NaiveDate::to_string).collect();
            format!(
                "\"version={} years={} provisional={} loaded={} crawl={}\"",
                s.version,
                years.join(","),
                provisional.join(","),
                c.loaded(),
                c.crawls()
            )
        },
    );

    let ((source, source_label), fallbacks) = build_sources(&cfg, &deps)?;
    let fallback_label = if fallbacks.is_empty() {
        "-".to_string()
    } else {
        fallbacks.iter().map(|f| f.label.as_str()).collect::<Vec<_>>().join(",")
    };
    let revise = build_revise(&cfg, &deps)?;
    let revise_banner = revise.as_ref().map_or_else(
        || "off".to_string(),
        |r| {
            let rv = &cfg.markets.cna.revise;
            format!(
                "\"{} at={} retry_s={} give_up_at={}\"",
                r.label,
                rv.at.format("%H:%M"),
                rv.retry_s,
                rv.give_up_at.format("%H:%M")
            )
        },
    );
    let instrument_sources = if cfg.markets.cna.instruments.enabled {
        Some(instruments::build_sources(&cfg).map_err(QuoteError::Config)?)
    } else {
        None
    };
    let instrument_calendar = calendar.clone();
    let cna = CnaModule::new(CnaParts {
        cfg: cfg.markets.cna.clone(),
        calendar,
        instruments,
        source,
        clock: clock.clone(),
        metrics: metrics.clone(),
        jitter: deps.jitter.clone().unwrap_or_else(random_jitter),
        source_label: source_label.clone(),
        fallbacks,
        revise,
        store: Some(store.clone()),
    })
    .map_err(QuoteError::Config)?;
    let mut modules: Modules = BTreeMap::new();
    modules.insert(CNA_MARKET, cna.clone() as Arc<dyn MarketModule>);
    let mut watchlist = Vec::new();
    for s in &cfg.markets.cna.watchlist {
        cna.validate(s).map_err(|v| {
            QuoteError::Config(format!(
                "[markets.cna] watchlist symbol {s:?} is not an A-share symbol ({v:?})"
            ))
        })?;
        watchlist.push(QuoteSymbol {
            market: CNA_MARKET,
            symbol: s.clone(),
        });
    }
    let mut registry = Registry::new(&cfg.registry, watchlist.clone());
    for (m, module) in &modules {
        if let Some(c) = module.capacity() {
            registry.set_capacity(*m, c);
        }
    }
    let restored = restore(&store, &mut registry, &modules).await;
    let mut active: Vec<QuoteSymbol> = watchlist.clone();
    for s in &restored.activated {
        if !active.contains(s) {
            active.push(s.clone());
        }
    }
    let mut seeded = 0;
    for s in active.iter().filter(|s| s.market == CNA_MARKET) {
        seeded += cna.seed(&s.symbol).await;
    }
    info!(
        "quote.app: restored subscribers={} subscriptions={} symbols={} bars={seeded} skipped={} store={}",
        restored.subscribers,
        restored.subscriptions,
        restored.activated.len(),
        restored.skipped,
        store.mode().as_str()
    );
    let tiers = registry.tiers_of(&active);
    let registry = Arc::new(Mutex::new(registry));
    let hub = Hub::new(epoch, cfg.hub.session_queue_batches, metrics.clone());
    let server = ControlServer {
        registry: registry.clone(),
        hub: hub.clone(),
        modules: modules.clone(),
        clock: clock.clone(),
        metrics: metrics.clone(),
        allowed_peers: cfg.listener.allowed_peers.clone(),
        max_catch_up_bars: cfg.hub.max_catch_up_bars,
        bulk_remove_warn: cfg.registry.bulk_remove_warn,
        store: Some(store.clone()),
        calendar: trading_calendar.clone(),
        admin_query: cfg.admin_query.clone(),
    };
    let (stop_tx, stop_rx) = watch::channel(false);
    // Market events: modules (the trading calendar, the instrument master) -> router -> hub.
    let (events_tx, events_rx) = mpsc::channel::<MarketEvent>(EVENT_QUEUE);
    let instrument_job = match instrument_sources {
        Some(src) => {
            let opening = cfg
                .markets
                .cna
                .sessions
                .iter()
                .map(|w| w.start)
                .min()
                .unwrap_or(chrono::NaiveTime::MIN);
            Some(InstrumentJob::new(JobParts {
                cfg: cfg.markets.cna.instruments.clone(),
                tz: params.tz().map_err(QuoteError::Config)?,
                opening,
                calendar: instrument_calendar,
                store: store.clone(),
                clock: deps.instruments_clock.clone().unwrap_or_else(|| clock.clone()),
                metrics: metrics.clone(),
                events: Some(events_tx.clone()),
                primary: src.primary,
                fallback: src.fallback,
                exdiv: src.exdiv,
                industries: src.industries,
                jitter: Arc::new(crate::calendar::schedule::random_jitter),
            }))
        }
        None => None,
    };
    let ctx = Arc::new(AdminContext {
        readiness: readiness.clone(),
        metrics: metrics.clone(),
        server: server.clone(),
        calendar: trading_calendar.clone(),
        instruments: instrument_job.clone(),
    });
    let admin = tokio::spawn(admin::serve(admin_listener, ctx, stop_rx.clone()));

    if let Some(c) = &trading_calendar {
        c.attach(cna.clone(), &events_tx);
    }
    let router = tokio::spawn(route_events(events_rx, registry.clone(), hub.clone()));
    let (module_stop_tx, module_stop_rx) = watch::channel(false);
    let mut module_tasks: Vec<NamedTask> = Vec::new();
    for module in modules.values() {
        module_tasks.extend(module.clone().spawn(ModuleCtx {
            events: events_tx.clone(),
            stop: module_stop_rx.clone(),
        }));
    }
    drop(events_tx);
    notify_modules(&modules, &active, &[], &tiers);

    // Listener and worker.
    let rc = cfg.redundant_channel.resolve(LABEL_INTAKE);
    let (tx, rx) = mpsc::channel(cfg.listener.queue_capacity);
    let mut background: Vec<JoinHandle<()>> = Vec::new();
    let mut crawler = None;
    if let Some(c) = &trading_calendar {
        background.push(c.clone().spawn());
        crawler = c.clone().spawn_crawler();
    }
    if let Some(job) = &instrument_job {
        background.push(job.clone().spawn(module_stop_rx.clone()));
    }
    let listener = match RedundantTcpServer::bind(
        &cfg.listener.bind,
        tx,
        rc.ack_batch_size,
        rc.ack_batch_interval_ms,
        crate::ROLE,
    )
    .await
    {
        Ok(l) => l,
        Err(e) => {
            let reason = format!("listener failed to bind {}: {e}", cfg.listener.bind);
            error!("quote.app: listener.bind.failed err=\"{reason}\"");
            let parts = shutdown::ShutdownParts {
                stop_tx,
                module_stop_tx,
                admin: Some(admin),
                listener: None,
                worker: None,
                module_tasks,
                crawler,
                router: Some(router),
                hub,
                store: Some((store, store_rt)),
                background,
                readiness,
                metrics,
            };
            shutdown::graceful(parts, &cfg.shutdown).await;
            return Err(QuoteError::Listener(reason));
        }
    };
    let listener_addr = listener.local_addr();
    if cfg.listener.allowed_peers.is_empty() {
        warn!("quote.app: listener.peers.unrestricted hint=\"[listener] allowed_peers is empty; any source that reaches this address can subscribe\"");
    }
    let worker = tokio::spawn(server.clone().run(rx, stop_rx.clone()));
    background.push(tokio::spawn(housekeeping(server.clone(), HOUSEKEEPING_EVERY)));
    background.push(tokio::spawn(purge_daily(
        store.clone(),
        cfg.retention.clone(),
        cna.clone(),
        clock.clone(),
    )));
    if cfg.quote.metrics_interval_ms > 0 {
        background.push(spawn_metrics_reporter(
            Duration::from_millis(cfg.quote.metrics_interval_ms),
            server.clone(),
        ));
    }

    readiness.set_ready();
    let subscribers: Vec<String> = cfg
        .registry
        .subscribers
        .iter()
        .map(|(name, s)| format!("{name}:{}", s.max_symbols))
        .collect();
    info!(
        "quote.app: started listener=\"{listener_addr}\" admin=\"{admin_addr}\" epoch={epoch} store={} target=\"{}\" data.dir=\"{}\" peers={:?}",
        store.mode().as_str(),
        store.target(),
        cfg.quote.data_dir.display(),
        cfg.listener.allowed_peers
    );
    let admin_query = if cfg.admin_query.enabled {
        cfg.admin_query.clients.join(",")
    } else {
        "off".to_string()
    };
    let inst = &cfg.markets.cna.instruments;
    let instruments_banner = if inst.enabled {
        format!(
            "\"fetch_at={} confirm_at={} source={} fallback={} industries={} boards={}\"",
            inst.fetch_at.format("%H:%M"),
            inst.confirm_at
                .map_or_else(|| "-".to_string(), |c| c.format("%H:%M").to_string()),
            inst.source.as_str(),
            inst.fallback.as_str(),
            inst.industries.as_str(),
            inst.boards.iter().map(|b| b.as_str()).collect::<Vec<_>>().join(",")
        )
    } else {
        "off".to_string()
    };
    info!(
        "quote.app: plan market=cna {plan} holidays={holidays} calendar={calendar_banner} admin_query={admin_query} instruments={instruments_banner} source=\"{source_label}\" fallback=\"{fallback_label}\" revise={revise_banner} subscribers={} watchlist={} capacity={}",
        subscribers.join(","),
        if cfg.markets.cna.watchlist.is_empty() { "-".to_string() } else { cfg.markets.cna.watchlist.join(",") },
        cna.capacity().map_or_else(|| "unlimited".to_string(), |c| c.to_string())
    );
    if let Some(f) = &deps.on_ready {
        f(listener_addr, admin_addr);
    }

    let mut admin = admin;
    let mut store_rt = store_rt;
    tokio::pin!(shutdown_signal);
    let stop = tokio::select! {
        () = &mut shutdown_signal => Stop::Signal,
        r = &mut admin => Stop::Admin(match r {
            Ok(Ok(())) => "admin interface exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        }),
        () = wait_finished(&listener) => Stop::Listener("listener exited".to_string()),
        reason = store_rt.failed() => Stop::Database(reason),
    };
    let admin = match &stop {
        Stop::Signal => {
            info!("quote.app: shutdown.signal");
            Some(admin)
        }
        Stop::Admin(reason) => {
            error!("quote.app: admin.failed addr=\"{admin_addr}\" err=\"{reason}\"");
            None
        }
        Stop::Listener(reason) => {
            error!("quote.app: listener.failed addr=\"{listener_addr}\" err=\"{reason}\"");
            Some(admin)
        }
        Stop::Database(reason) => {
            error!(
                "quote.app: database.failed err=\"{}\" hint=\"stopping with exit code 6\"",
                reason.replace('"', "'")
            );
            Some(admin)
        }
    };
    let parts = shutdown::ShutdownParts {
        stop_tx,
        module_stop_tx,
        admin,
        listener: Some(listener),
        worker: Some(worker),
        module_tasks,
        crawler,
        router: Some(router),
        hub,
        store: Some((store, store_rt)),
        background,
        readiness,
        metrics,
    };
    let report = shutdown::graceful(parts, &cfg.shutdown).await;
    match stop {
        Stop::Signal => Ok(report),
        Stop::Admin(reason) | Stop::Listener(reason) => Err(QuoteError::Listener(reason)),
        Stop::Database(reason) => Err(QuoteError::Db(reason)),
    }
}

async fn wait_finished(listener: &RedundantTcpServer) {
    while !listener.is_finished() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Hand every market event to the hub, in order.
async fn route_events(mut rx: mpsc::Receiver<MarketEvent>, registry: Arc<Mutex<Registry>>, hub: Arc<Hub>) {
    while let Some(ev) = rx.recv().await {
        let reg = registry.lock().unwrap_or_else(|p| p.into_inner());
        hub.route(&reg, ev);
    }
}

/// Every `every`: record which subscribers have a connected session, end lingering symbols,
/// remove orphans when configured, and log the orphans once a day.
async fn housekeeping(server: ControlServer, every: Duration) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut orphans_logged: Option<NaiveDate> = None;
    loop {
        tick.tick().await;
        let now = server.clock.now_us();
        let connected = server.hub.connected();
        let (expired, removed, orphans) = {
            let mut reg = server.registry.lock().unwrap_or_else(|p| p.into_inner());
            for (name, up) in connected {
                if reg.set_online(&name, up, now) {
                    let n = reg.subscriber(&name).map_or(0, |s| s.symbols.len());
                    if up {
                        info!("quote.registry: subscriber.online subscriber={name} symbols={n}");
                    } else {
                        info!("quote.registry: subscriber.offline subscriber={name} symbols={n} hint=\"its subscriptions stay and are still fetched\"");
                    }
                    if let (Some(store), Some(st)) = (&server.store, reg.subscriber(&name)) {
                        store.subscriber(&name, st, now);
                    }
                }
            }
            let expired = reg.expire_lingering(now);
            let removed = reg.auto_remove(now);
            let day = chrono::DateTime::from_timestamp_micros(now).map(|t| t.date_naive());
            let orphans = if day.is_some() && orphans_logged != day {
                orphans_logged = day;
                reg.orphans(now)
            } else {
                Vec::new()
            };
            (expired, removed, orphans)
        };
        notify_modules(&server.modules, &[], &expired, &[]);
        for (name, change) in removed {
            warn!(
                "quote.registry: orphan.removed subscriber={name} symbols={}",
                change.removed.len()
            );
            if let Some(store) = &server.store {
                store.subscriptions(&name, &[], &change.removed, now);
            }
            notify_modules(&server.modules, &[], &change.deactivated, &change.tiers);
        }
        for o in orphans {
            warn!(
                "quote.registry: orphan subscriber={} symbols={} last_seen_us={} reason={} hint=\"remove with POST /admin/subscriptions/remove?subscriber={}\"",
                o.subscriber,
                o.symbols,
                o.last_seen_us,
                o.reason.as_str(),
                o.subscriber
            );
        }
    }
}

/// Once a day, after the close-sweep deadline (local time of the A-share market), purge the
/// fetch log older than `[retention] fetch_log_days` and, when `cna_bar_days` is set, the bars
/// older than that.
async fn purge_daily(store: Store, cfg: RetentionConfig, cna: Arc<CnaModule>, clock: Clock) {
    let mut tick = tokio::time::interval(PURGE_CHECK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let after = cna.cfg.schedule.close_sweep_deadline;
    let mut done: Option<NaiveDate> = None;
    loop {
        tick.tick().await;
        let now = clock.now_us();
        let local = cna.to_local(now);
        if local.time() < after || done == Some(local.date()) {
            continue;
        }
        done = Some(local.date());
        let fetch_log_before_us = now.saturating_sub(i64::from(cfg.fetch_log_days).saturating_mul(DAY_US));
        let bars_before_us =
            (cfg.cna_bar_days > 0).then(|| now.saturating_sub(i64::from(cfg.cna_bar_days).saturating_mul(DAY_US)));
        store.write(WriteOp::Purge {
            fetch_log_before_us,
            bars_before_us,
        });
    }
}

fn spawn_metrics_reporter(every: Duration, server: ControlServer) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let (subs, online) = {
                let reg = server.registry.lock().unwrap_or_else(|p| p.into_inner());
                let subs: usize = reg.subscribers().map(|(_, s)| s.symbols.len()).sum();
                let online = reg.subscribers().filter(|(_, s)| s.online).count();
                (subs, online)
            };
            let active = server.registry.lock().map(|r| r.active().len()).unwrap_or(0);
            let store = server.store.as_ref().map_or_else(
                || "store=memory".to_string(),
                |s| {
                    format!(
                        "store={} db.queue={} db.buffer.rows={}",
                        s.mode().as_str(),
                        s.state().queue_len(),
                        s.state().buffer_rows()
                    )
                },
            );
            info!(
                "quote.metrics: {} active={active} subscriptions={subs} online={online} {store}",
                server.metrics.summary()
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markets::cna::source::scripted::ScriptedBars;

    fn config(dir: &Path) -> QuoteConfig {
        let mut cfg = QuoteConfig {
            base_dir: dir.to_path_buf(),
            ..QuoteConfig::default()
        };
        cfg.quote.data_dir = dir.join("data");
        cfg.database.sqlite_path = dir.join("data").join("quote.sqlite3");
        cfg.database.buffer.path = dir.join("data").join("quote-buffer.sqlite3");
        cfg.admin.bind = "127.0.0.1:0".into();
        cfg.listener.bind = "127.0.0.1:0".into();
        cfg.shutdown.grace_ms = 500;
        cfg
    }

    fn deps() -> Deps {
        Deps {
            source: Some(Arc::new(ScriptedBars::empty(Clock::system()))),
            ..Deps::default()
        }
    }

    #[test]
    fn prepare_reads_the_holiday_file() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        // No holiday file: no holidays.
        let p = prepare(&cfg).unwrap();
        assert_eq!((p.calendar.holiday_count(), p.plan.bars), (0, 48));
        assert!(cfg.quote.data_dir.is_dir());
        std::fs::write(dir.path().join("cna_holidays.txt"), "2026-10-01\n2026-10-02\n").unwrap();
        assert_eq!(prepare(&cfg).unwrap().calendar.holiday_count(), 2);
        std::fs::write(dir.path().join("cna_holidays.txt"), "October 1st\n").unwrap();
        assert_eq!(prepare(&cfg).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn the_start_counter_rises() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(next_epoch(dir.path()).unwrap(), 1);
        assert_eq!(next_epoch(dir.path()).unwrap(), 2);
        std::fs::write(dir.path().join(EPOCH_FILE), "x").unwrap();
        assert_eq!(next_epoch(dir.path()).unwrap_err().exit_code(), 3);
    }

    #[tokio::test]
    async fn runs_until_the_signal() {
        let dir = tempfile::tempdir().unwrap();
        let report = run_with(
            config(dir.path()),
            tokio::time::sleep(Duration::from_millis(300)),
            deps(),
        )
        .await
        .unwrap();
        assert!(report.admin_stopped);
        assert!(report.store_flushed);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("data").join(EPOCH_FILE))
                .unwrap()
                .trim(),
            "1"
        );
        assert!(
            dir.path().join("data").join("quote.sqlite3").is_file(),
            "the SQLite store is created"
        );
    }

    #[tokio::test]
    async fn an_unusable_store_is_a_database_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        // The store's directory is a file.
        std::fs::write(dir.path().join("blocker"), "x").unwrap();
        cfg.database.sqlite_path = dir.path().join("blocker").join("quote.sqlite3");
        assert_eq!(
            run_with(cfg, std::future::pending(), deps())
                .await
                .unwrap_err()
                .exit_code(),
            6
        );
        // Verify-only against a store without the migrations.
        let mut cfg = config(dir.path());
        cfg.database.run_migrations = false;
        cfg.database.sqlite_path = dir.path().join("empty.sqlite3");
        assert_eq!(
            run_with(cfg, std::future::pending(), deps())
                .await
                .unwrap_err()
                .exit_code(),
            6
        );
    }

    #[tokio::test]
    async fn busy_ports_are_listener_errors() {
        let dir = tempfile::tempdir().unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut cfg = config(dir.path());
        cfg.admin.bind = taken.local_addr().unwrap().to_string();
        assert_eq!(
            run_with(cfg, std::future::pending(), deps())
                .await
                .unwrap_err()
                .exit_code(),
            4
        );
        let mut cfg = config(dir.path());
        cfg.listener.bind = taken.local_addr().unwrap().to_string();
        assert_eq!(
            run_with(cfg, std::future::pending(), deps())
                .await
                .unwrap_err()
                .exit_code(),
            4
        );
    }

    #[tokio::test]
    async fn bad_instruments_and_watchlist_are_config_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        std::fs::write(dir.path().join("instruments.toml"), "[[instrument]]\nsymbol = 1\n").unwrap();
        cfg.quote.instruments = "instruments.toml".into();
        assert_eq!(
            run_with(cfg, std::future::pending(), deps())
                .await
                .unwrap_err()
                .exit_code(),
            2
        );
        let mut cfg = config(dir.path());
        cfg.markets.cna.watchlist = vec!["830799".into()];
        assert_eq!(
            run_with(cfg, std::future::pending(), deps())
                .await
                .unwrap_err()
                .exit_code(),
            2
        );
    }
}
