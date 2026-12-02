//! Component construction and startup/shutdown.
//!
//! Startup order:
//! 1. Load customer data (`clients.toml`); build the authenticator, the DMA allow list, and the accept-stage DMA source gate;
//!    start the kunlun-data reporter and audit sink (`[data_log]`; nothing is recorded when disabled).
//! 2. Build the session table and fanout; start the account link (K4; reconnects in the background, Hello/HelloAck once connected)
//!    and, with `[position_link] enabled`, the position link (K15; reconnects in the background). With
//!    `[directory] enabled`, open the connection to kunlun-system (K25) for the directory and, with
//!    `[announcements] enabled`, the system announcements.
//! 3. Bind the relay, the DMA listener (only with `[dma] enabled`), and reply ingress (K6b); any
//!    bind failure fails startup.
//! 4. Start the accept loops and the admin HTTP.
//!
//! The service still starts when account is down: logins can succeed, orders are answered
//! directly with "account temporarily unavailable", and the reply ingress lane parks on the
//! first message until account comes back (no commit; the reply side retains it). kunlun-position
//! is optional for readiness: while it is down, client position queries and target changes are
//! answered with status 6003 and nothing else changes.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::audit::{AuditSink, NoopAuditSink};
use kunlun_common::customer::{Authenticator, ClientRepository, DmaAccessList, FileClientRepository, SwappableClients};
use kunlun_common::data_log::{self, DataAuditSink, DataLogReporter};
use kunlun_common::graceful_shutdown::{wait_for_shutdown_signal, ShutdownCoordinator};
use kunlun_common::ip_defense::{
    BlacklistConfig, BlacklistThresholds, ConnectionGuard, ConnectionGuardConfig, IpBlacklist,
};
use kunlun_common::wire::client::NotificationKind;
use kunlun_common::wire::link::CloseReason;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tracing::{error, info, warn};

use crate::account_link::{AccountLink, CLIENT_ROLE};
use crate::announce::{AnnounceHub, SubscribeSettings};
use crate::config::DispatchConfig;
use crate::dma_login::DmaIpGate;
use crate::fanout::Fanout;
use crate::login_backoff::LoginBackoff;
use crate::metrics::Metrics;
use crate::position_link::PositionLink;
use crate::rate_limiter::RateLimiter;
use crate::reply_ingress::{self, ReplyIngressDeps};
use crate::router::{AccountRouter, SingleAccountLink};
use crate::session::{SessionTable, SessionTableConfig};
use crate::tcp::reject::notification_frame;
use crate::tcp::server::{allow_list, run_accept_loop, AcceptPolicy};

/// Bind state of each listener.
#[derive(Debug, Default)]
pub struct Bound {
    /// relay listener bound
    pub relay: AtomicBool,
    /// DMA listener bound
    pub dma: AtomicBool,
    /// reply ingress running
    pub reply_ingress: AtomicBool,
}

/// `/ready` verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readiness {
    /// overall ready
    pub ready: bool,
    /// account link connected
    pub account_link_up: bool,
    /// account link completed Hello
    pub account_link_ready: bool,
    /// relay listener bound
    pub relay_bound: bool,
    /// DMA listener configured (`[dma] enabled`)
    pub dma_enabled: bool,
    /// DMA listener bound; overall readiness needs it only when enabled
    pub dma_bound: bool,
    /// reply ingress running
    pub reply_ingress: bool,
    /// position link configured (`[position_link] enabled`)
    pub position_link_enabled: bool,
    /// position link connected; overall readiness does not depend on it
    pub position_link_up: bool,
}

/// Runtime state shared by all modules.
pub struct Context {
    /// config
    pub cfg: Arc<DispatchConfig>,
    /// boot_id of this startup
    pub boot_id: u64,
    /// session table
    pub sessions: Arc<SessionTable>,
    /// downstream fanout
    pub fanout: Fanout,
    /// account link
    pub link: Arc<AccountLink>,
    /// account routing
    pub router: Arc<dyn AccountRouter>,
    /// position link (client position queries and target changes); `None` when `[position_link]` is disabled
    pub position: Option<Arc<PositionLink>>,
    /// system announcements; `None` unless `[directory]` and `[announcements]` are enabled
    pub announce: Option<Arc<AnnounceHub>>,
    /// counters
    pub metrics: Arc<Metrics>,
    /// per-account order entry rate
    pub rate: Arc<RateLimiter>,
    /// Internet client authentication
    pub auth: Arc<dyn Authenticator>,
    /// DMA allow list
    pub dma_acl: Arc<dyn DmaAccessList>,
    /// accept-stage DMA source gate
    pub dma_gate: Arc<DmaIpGate>,
    /// account-level backoff of password logins
    pub login_backoff: LoginBackoff,
    /// blacklist (admin bans, accumulated login failures)
    pub blacklist: Arc<IpBlacklist>,
    /// DMA TLS (optional)
    pub dma_tls: Option<TlsAcceptor>,
    /// audit sink: kunlun-data when `[data_log]` is enabled, otherwise one that stores nothing
    pub audit: Arc<dyn AuditSink>,
    /// listener bind state
    pub bound: Bound,
}

impl Context {
    /// Current readiness state.
    pub fn readiness(&self) -> Readiness {
        let relay_bound = self.bound.relay.load(Ordering::Acquire);
        let dma_enabled = self.cfg.dma.enabled;
        let dma_bound = self.bound.dma.load(Ordering::Acquire);
        let reply_ingress = self.bound.reply_ingress.load(Ordering::Acquire);
        let account_link_up = self.link.is_up();
        let account_link_ready = self.link.is_ready();
        Readiness {
            ready: relay_bound && (dma_bound || !dma_enabled) && reply_ingress && account_link_ready,
            account_link_up,
            account_link_ready,
            relay_bound,
            dma_enabled,
            dma_bound,
            reply_ingress,
            position_link_enabled: self.position.is_some(),
            position_link_up: self.position.as_ref().is_some_and(|p| p.is_up()),
        }
    }
}

/// A running dispatch.
pub struct Running {
    /// shared state
    pub ctx: Arc<Context>,
    /// actual relay listener address
    pub relay_addr: SocketAddr,
    /// actual DMA listener address; `None` unless `[dma] enabled`
    pub dma_addr: Option<SocketAddr>,
    /// actual admin HTTP address
    pub http_addr: Option<SocketAddr>,
    coordinator: Arc<ShutdownCoordinator>,
    reply_server: JoinHandle<()>,
    fatal_rx: watch::Receiver<Option<String>>,
    data_log: DataLogReporter,
}

fn blacklist_from(cfg: &DispatchConfig) -> IpBlacklist {
    let ttl = cfg.dma.ban_secs.max(1);
    let thresholds = BlacklistThresholds {
        tier1_count: cfg.dma.ban_after_failures.max(1),
        tier1_ttl_secs: ttl,
        tier2_ttl_secs: ttl,
        tier3_ttl_secs: ttl,
        window_secs: cfg.dma.failure_window_secs.max(1),
        ..BlacklistThresholds::default()
    };
    IpBlacklist::from_config(&BlacklistConfig {
        max_entries: 100_000,
        thresholds,
        ..BlacklistConfig::default()
    })
}

fn guard(global: u64, per_ip: u32, per_ip_new_per_sec: u32) -> Arc<ConnectionGuard> {
    ConnectionGuard::new(
        &(ConnectionGuardConfig {
            enabled: true,
            global_max_connections: global,
            per_ip_max_concurrent: per_ip,
            per_ip_rate_window_ms: 1_000,
            per_ip_rate_max_new: per_ip_new_per_sec,
            ..ConnectionGuardConfig::default()
        }),
    )
}

/// Build and start all components; returns the running handle.
pub async fn start(cfg: DispatchConfig) -> anyhow::Result<Running> {
    cfg.validate()?;
    let cfg = Arc::new(cfg);
    let boot_id: u64 = rand::random();
    let metrics = Arc::new(Metrics::default());

    // 1. customer data
    let clients_path = cfg.customer.resolved_clients_path();
    let repo = Arc::new(
        FileClientRepository::load(&clients_path)
            .map_err(|e| anyhow::anyhow!("failed to load customer data {}: {e}", clients_path.display()))?,
    );
    let dma_gate = Arc::new(DmaIpGate::from_repository(repo.as_ref()));
    info!(
        "dispatch.boot: clients.loaded path=\"{}\" accounts={} dma_ip_rules={}",
        clients_path.display(),
        repo.len(),
        dma_gate.len()
    );
    // With [directory], logins read client data swapped in by every applied publication; the
    // last-applied file comes first, clients.toml only until a publication exists.
    let swappable = cfg.directory.enabled.then(|| {
        let copy = FileClientRepository::from_records(
            repo.all().iter().map(|c| (**c).clone()).collect(),
            repo.settings().clone(),
        )
        .unwrap_or_default();
        Arc::new(SwappableClients::new(copy, clients_path.exists()))
    });
    if cfg.dma.enabled && dma_gate.is_empty() {
        warn!("dispatch.boot: dma.gate.empty note=\"customer data has no DMA allowed addresses; the DMA ingress will reject all connections\"");
    }
    let channel = data_log::channel_config(&cfg.redundant_channel);
    let data_log = DataLogReporter::start(&cfg.data_log, crate::audit::SERVICE, CLIENT_ROLE, &channel)
        .map_err(|e| anyhow::anyhow!("failed to start the [data_log] reporter: {e:#}"))?;
    let audit: Arc<dyn AuditSink> = if data_log.is_enabled() {
        info!(
            "dispatch.boot: audit.targets targets=data data_log.addr=\"{}\"",
            cfg.data_log.addr
        );
        Arc::new(DataAuditSink::new(data_log.clone()))
    } else {
        Arc::new(NoopAuditSink)
    };

    // 2. session table, fanout, account link
    let sessions = SessionTable::new(SessionTableConfig {
        id_base: SessionTableConfig::id_base_from_now(),
        queue_capacity: cfg.limits.session_queue_capacity,
        slow_consumer_grace: Duration::from_millis(cfg.limits.slow_consumer_grace_ms.max(1)),
    });
    let (closed_tx, closed_rx) = mpsc::unbounded_channel();
    sessions.set_closed_listener(closed_tx);
    let fanout = Fanout::new(sessions.clone(), metrics.clone());
    let link = AccountLink::start(
        &cfg.account_link,
        boot_id,
        sessions.clone(),
        fanout.clone(),
        metrics.clone(),
        closed_rx,
    );
    let router: Arc<dyn AccountRouter> = Arc::new(SingleAccountLink::new(link.clone()));
    let position = cfg
        .position_link
        .enabled
        .then(|| PositionLink::start(&cfg.position_link, cfg.position_link_channel()));

    let announce = (cfg.directory.enabled && cfg.announcements.enabled)
        .then(|| AnnounceHub::new(sessions.clone(), metrics.clone()));

    let blacklist = Arc::new(blacklist_from(&cfg));
    tokio::spawn(blacklist.clone().run_cleanup_loop(Duration::from_secs(30)));

    let dma_tls = if cfg.dma.enabled && cfg.dma.tls.enabled {
        let acceptor = crate::dma_loop::load_tls_acceptor(
            std::path::Path::new(&cfg.dma.tls.cert_path),
            std::path::Path::new(&cfg.dma.tls.key_path),
        )?;
        info!("dispatch.boot: dma.tls.enabled cert=\"{}\"", cfg.dma.tls.cert_path);
        Some(acceptor)
    } else {
        None
    };

    let ctx = Arc::new(Context {
        cfg: cfg.clone(),
        boot_id,
        sessions: sessions.clone(),
        fanout: fanout.clone(),
        link: link.clone(),
        router: router.clone(),
        position,
        announce: announce.clone(),
        metrics: metrics.clone(),
        rate: Arc::new(RateLimiter::new(&cfg.rate_limit)),
        auth: match &swappable {
            Some(s) => s.clone(),
            None => repo.clone(),
        },
        dma_acl: match &swappable {
            Some(s) => s.clone(),
            None => repo.clone(),
        },
        dma_gate: dma_gate.clone(),
        login_backoff: LoginBackoff::new(&cfg.login_backoff),
        blacklist: blacklist.clone(),
        dma_tls,
        audit,
        bound: Bound::default(),
    });

    if let Some(clients) = &swappable {
        let client = crate::directory::system_client(&cfg);
        crate::directory::start(
            &cfg,
            client.clone(),
            clients.clone(),
            dma_gate.clone(),
            sessions.clone(),
        );
        if let Some(hub) = &announce {
            let settings = SubscribeSettings {
                request_timeout: Duration::from_millis(cfg.directory.request_timeout_ms),
                retry_interval: Duration::from_millis(cfg.directory.retry_interval_ms),
                refused_wait: Duration::from_millis(cfg.announcements.resubscribe_refused_ms),
            };
            crate::announce::spawn(client, hub.clone(), settings);
            info!(
                "dispatch.boot: announcements.enabled system_addr=\"{}\"",
                cfg.directory.system_addr
            );
        }
    }

    // 3. bind
    let relay_listener = TcpListener::bind(&cfg.relay.bind)
        .await
        .map_err(|e| anyhow::anyhow!("relay listener failed to bind {}: {e}", cfg.relay.bind))?;
    let relay_addr = relay_listener.local_addr()?;
    ctx.bound.relay.store(true, Ordering::Release);
    let dma_listener = if cfg.dma.enabled {
        let l = TcpListener::bind(&cfg.dma.bind)
            .await
            .map_err(|e| anyhow::anyhow!("DMA listener failed to bind {}: {e}", cfg.dma.bind))?;
        ctx.bound.dma.store(true, Ordering::Release);
        Some(l)
    } else {
        info!("dispatch.boot: dma.disabled note=\"[dma] enabled = false; nothing listens for DMA clients\"");
        None
    };
    let dma_addr = dma_listener.as_ref().map(TcpListener::local_addr).transpose()?;

    let reply_task = reply_ingress::start(
        &cfg.reply_ingress,
        ReplyIngressDeps {
            router: router.clone(),
            fanout: fanout.clone(),
            metrics: metrics.clone(),
        },
    )?;
    ctx.bound.reply_ingress.store(true, Ordering::Release);

    let http_listener = if cfg.http.enabled {
        Some(
            std::net::TcpListener::bind(&cfg.http.bind)
                .map_err(|e| anyhow::anyhow!("admin HTTP failed to bind {}: {e}", cfg.http.bind))?,
        )
    } else {
        None
    };
    let http_addr = http_listener.as_ref().and_then(|l| l.local_addr().ok());

    // 4. accept loops and HTTP
    let coordinator = ShutdownCoordinator::new((cfg.shutdown.grace_ms / 1000).max(1));
    let (fatal_tx, fatal_rx) = watch::channel::<Option<String>>(None);

    let relay_policy = AcceptPolicy {
        name: "relay",
        check_blacklist: false,
        allow: allow_list(cfg.relay.allowed_peers.clone()),
        guard: guard(cfg.relay.max_connections, 0, 0),
        blacklist: blacklist.clone(),
        metrics: metrics.clone(),
    };
    let c = ctx.clone();
    coordinator.register(
        "relay.accept",
        tokio::spawn(run_accept_loop(
            relay_listener,
            relay_policy,
            coordinator.token(),
            move |s, p, permit| crate::tcp::relay_session::handle(c.clone(), s, p, permit),
        )),
    );

    if let Some(dma_listener) = dma_listener {
        let gate = dma_gate.clone();
        let dma_policy = AcceptPolicy {
            name: "dma",
            check_blacklist: true,
            allow: Arc::new(move |ip| gate.allows(ip)),
            guard: guard(
                cfg.dma.max_connections,
                cfg.dma.per_ip_max_concurrent,
                cfg.dma.per_ip_new_per_sec,
            ),
            blacklist: blacklist.clone(),
            metrics: metrics.clone(),
        };
        let c = ctx.clone();
        coordinator.register(
            "dma.accept",
            tokio::spawn(run_accept_loop(
                dma_listener,
                dma_policy,
                coordinator.token(),
                move |s, p, permit| crate::dma_loop::handle(c.clone(), s, p, permit),
            )),
        );
    }

    if let Some(l) = http_listener {
        let c = ctx.clone();
        let token = coordinator.token();
        coordinator.register(
            "http",
            tokio::spawn(async move {
                if let Err(e) = crate::http::server::serve(l, c, token).await {
                    error!("dispatch.http: server.failed err=\"{e}\"");
                }
            }),
        );
    }

    // The reply ingress server task ending means the listener died: mark not-ready and notify the caller
    let c = ctx.clone();
    let reply_server = tokio::spawn(async move {
        let result = reply_task.await;
        c.bound.reply_ingress.store(false, Ordering::Release);
        let msg = match result {
            Ok(Ok(())) => "reply ingress stopped".to_string(),
            Ok(Err(e)) => format!("reply ingress failed: {e}"),
            Err(e) => format!("reply ingress task panicked: {e}"),
        };
        error!("dispatch.reply: server.stopped err=\"{msg}\"");
        let _ = fatal_tx.send(Some(msg));
    });

    info!(
        "dispatch.boot: ready.listeners relay=\"{relay_addr}\" dma=\"{}\" reply_ingress=\"{}\" http=\"{}\" account_link=\"{}\" position_link=\"{}\" boot_id={boot_id:#018x}",
        dma_addr.map(|a| a.to_string()).unwrap_or_else(|| "-".into()),
        cfg.reply_ingress.bind,
        http_addr.map(|a| a.to_string()).unwrap_or_else(|| "-".into()),
        cfg.account_link.addr,
        if cfg.position_link.enabled { cfg.position_link.addr.as_str() } else { "-" }
    );

    Ok(Running {
        ctx,
        relay_addr,
        dma_addr,
        http_addr,
        coordinator,
        reply_server,
        fatal_rx,
        data_log,
    })
}

impl Running {
    /// Wait until a fatal error (reply ingress failure) occurs; returns the error description.
    pub async fn fatal(&mut self) -> String {
        loop {
            if let Some(msg) = self.fatal_rx.borrow().clone() {
                return msg;
            }
            if self.fatal_rx.changed().await.is_err() {
                return "reply ingress watcher stopped".into();
            }
        }
    }

    /// Graceful shutdown: stop accepting, notify and close all sessions, wait for drain, then send
    /// the remaining audit events (bounded by `[data_log] flush_timeout_ms`).
    pub async fn shutdown(self) {
        let ctx = self.ctx.clone();
        let drain = ctx.cfg.shutdown.drain();
        let notice = notification_frame(NotificationKind::ServiceShutdown, "service is shutting down");
        for s in ctx.sessions.all() {
            s.deliver(notice.clone());
        }
        let (drained, dropped, ms) = self.coordinator.shutdown().await;
        tokio::time::sleep(drain).await;
        ctx.sessions.close_all(CloseReason::Shutdown);
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The pause above lets the closed sessions queue their close events before the final flush.
        self.data_log.shutdown().await;
        self.reply_server.abort();
        info!("dispatch.boot: shutdown.done tasks.drained={drained} tasks.dropped={dropped} e.ms={ms}");
    }
}

/// Start and run until a shutdown signal arrives or a fatal error occurs.
pub async fn run(cfg: DispatchConfig) -> anyhow::Result<()> {
    let mut running = start(cfg).await?;
    let fatal = tokio::select! {
        _ = wait_for_shutdown_signal() => None,
        msg = running.fatal() => Some(msg),
    };
    running.shutdown().await;
    match fatal {
        Some(msg) => Err(anyhow::anyhow!(msg)),
        None => Ok(()),
    }
}
