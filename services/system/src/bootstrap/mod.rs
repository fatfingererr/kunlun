//! Startup and shutdown flow.
//!
//! [`start`] proceeds in stages:
//!
//! 1. Check `RLIMIT_NOFILE` and clock synchronization; log findings only.
//! 2. Open and recover the ID-range distribution log; fail startup to prevent ID reuse.
//! 3. Build subscriber registry and trading-halt control plane.
//! 4. Evaluate the schedule immediately, then check periodically.
//! 5. With `[store] enabled`, start the store (it connects to kunlun-data and loads the state in
//!    the background, degraded until it succeeds) and, with `[directory] enabled`, the
//!    directory publication; with `[position_query] enabled`, open the link to kunlun-position
//!    (it connects in the background); then the risk service and its funding adjustment task, and
//!    with `[tasks] enabled` the task service and its daily evaluation (its clock is
//!    [`StartOptions::task_clock`], or the one of [`crate::tasks::clock::clock_from_env`]).
//!    With `[announcements] enabled`, open the announcements: read and compact the journal, end the
//!    `until_restart` ones (a journal that cannot be used leaves announcements unavailable, never
//!    the service).
//! 6. Start inbound listener and workers (directory subscriptions and acknowledgments and the
//!    risk baseline requests included); fail startup on a bind error. With `[manager] enabled`,
//!    open the link to kunlun-quote (with `[quote_admin] enabled`; it connects in the
//!    background) and bind the manager listener; with `[client_update] enabled`,
//!    bind the client-update listener (its release root is scanned in the background; a missing
//!    root is not an error); with `[admin_http] enabled`, bind the administration interface. A
//!    bind error fails startup.
//! 7. Start order heartbeats with nonblocking background reconnects.
//! 8. Launch child services in the background: data, position, account, dispatch, then reply.
//!
//! The announcement scheduler starts once everything is bound. [`SystemHandle::shutdown`] stops it
//! first, then closes the manager sessions, the links to kunlun-position and
//! kunlun-quote and the update connections, stops the risk task, the directory, the store and
//! the administration interface, stops heartbeat and schedule checks, terminates child services
//! in reverse order, then closes the listener and other background tasks.

pub mod cli;
pub mod env_check;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use crate::account_registry::AccountRegistry;
use crate::admin_http::{self, AdminContext};
use crate::announce::{Announcements, AnnouncementsTask};
use crate::client_update::ClientUpdateServer;
use crate::config::{SystemConfig, LABEL_SYSTEM};
use crate::control::ControlPlane;
use crate::directory::{Directory, DirectorySettings, DirectoryTask};
use crate::error::SystemError;
use crate::launcher::{Launcher, LauncherStatus};
use crate::listener_workers;
use crate::manager::ManagerServer;
use crate::metrics::SystemMetrics;
use crate::position_link::PositionLink;
use crate::range_allocator::Allocators;
use crate::risk::{Risk, RiskTask};
use crate::store::{Store, StoreTask};
use crate::tasks::{Clock, Tasks, TasksTask};
use crate::{order_heartbeat, schedule, tcp_listener};

/// Time to wait for the listener's bind result after startup.
const BIND_CHECK: Duration = Duration::from_millis(300);

/// Running system service.
pub struct SystemHandle {
    /// ID-range allocator.
    pub allocators: Arc<Allocators>,
    /// Control-channel subscribers.
    pub registry: Arc<AccountRegistry>,
    /// Trading-halt control plane.
    pub control: Arc<ControlPlane>,
    /// The store, with `[store] enabled`.
    pub store: Option<Store>,
    /// The directory publication, with `[directory] enabled`.
    pub directory: Option<Directory>,
    /// The risk service, with `[store] enabled`.
    pub risk: Option<Arc<Risk>>,
    /// The task service, with `[tasks] enabled`.
    pub tasks: Option<Arc<Tasks>>,
    /// The system announcements, with `[announcements] enabled`.
    pub announcements: Option<Announcements>,
    /// Address of the manager listener, with `[manager] enabled`.
    pub manager_addr: Option<SocketAddr>,
    /// Address of the client-update listener, with `[client_update] enabled`.
    pub client_update_addr: Option<SocketAddr>,
    /// Address of the administration interface, with `[admin_http] enabled`.
    pub admin_addr: Option<SocketAddr>,
    /// Counters.
    pub metrics: Arc<SystemMetrics>,
    /// The launcher's children.
    pub launcher_status: LauncherStatus,
    store_task: Option<StoreTask>,
    directory_task: Option<DirectoryTask>,
    risk_task: Option<RiskTask>,
    tasks_task: Option<TasksTask>,
    announcements_task: Option<AnnouncementsTask>,
    position: Option<Arc<PositionLink>>,
    manager: Option<ManagerServer>,
    client_update: Option<ClientUpdateServer>,
    admin: Option<JoinHandle<()>>,
    listener: JoinHandle<anyhow::Result<()>>,
    stop_tx: watch::Sender<bool>,
    heartbeat: Option<JoinHandle<()>>,
    schedule: JoinHandle<()>,
    launcher: JoinHandle<Launcher>,
    background: Vec<JoinHandle<()>>,
    children_grace: Duration,
}

/// What a start takes besides the configuration.
#[derive(Default)]
pub struct StartOptions {
    /// The tasks' clock and its description; `None` for the one of the environment.
    pub task_clock: Option<(Clock, String)>,
    /// The announcements' clock; `None` for the system clock.
    pub announce_clock: Option<Clock>,
}

/// Start system from configuration.
pub async fn start(cfg: SystemConfig) -> Result<SystemHandle, SystemError> {
    start_with(cfg, StartOptions::default()).await
}

/// Start system from configuration with `options`.
pub async fn start_with(cfg: SystemConfig, options: StartOptions) -> Result<SystemHandle, SystemError> {
    env_check::run(cfg.system.max_clock_offset_ms);
    let directory_settings = if cfg.directory.enabled {
        Some(DirectorySettings::from_config(&cfg).map_err(SystemError::Config)?)
    } else {
        None
    };
    let task_calendar = directory_settings
        .as_ref()
        .and_then(|d| d.tasks.as_ref())
        .map(|t| t.calendar.clone());

    let allocators = Arc::new(Allocators::open(&cfg.ranges, &cfg.system.data_dir)?);

    let registry = Arc::new(AccountRegistry::new());
    let (control, pusher) = ControlPlane::spawn(registry.clone(), cfg.shutdown_grace.ready_timeout());
    let (stop_tx, stop_rx) = watch::channel(false);

    let markets = schedule::scheduled_markets(&cfg.markets).map_err(SystemError::Config)?;
    let schedule_task = schedule::spawn(
        markets,
        Duration::from_millis(cfg.system.schedule_check_interval_ms),
        control.clone(),
        stop_rx.clone(),
    );

    let metrics = Arc::new(SystemMetrics::default());
    // Made before the children start, so the store and the administration interface follow
    // them from the beginning.
    let launcher_status = LauncherStatus::new(&cfg.launcher);
    let (store, store_task) = if cfg.store.enabled {
        let (s, t) = Store::start(&cfg, metrics.clone());
        s.attach_launcher(launcher_status.clone());
        (Some(s), Some(t))
    } else {
        info!("system.boot: store.disabled");
        (None, None)
    };
    let (directory, directory_task) = match (&store, directory_settings) {
        (Some(s), Some(settings)) => {
            let (d, t) = Directory::start(settings, s.clone(), metrics.clone());
            (Some(d), Some(t))
        }
        _ => (None, None),
    };
    let position = (store.is_some() && cfg.position_query.enabled).then(|| PositionLink::start(&cfg, metrics.clone()));
    let risk = store
        .as_ref()
        .map(|s| Risk::new(&cfg, s.clone(), directory.clone(), position.clone(), metrics.clone()));
    let risk_task = risk.as_ref().filter(|_| directory.is_some()).map(|r| r.spawn());
    let tasks = match (&store, &directory, task_calendar) {
        (Some(s), Some(_), Some(calendar)) if cfg.tasks.enabled => {
            let (clock, label) = options.task_clock.unwrap_or_else(crate::tasks::clock::clock_from_env);
            Some(Tasks::new(
                &cfg,
                s.clone(),
                position.clone(),
                calendar,
                clock,
                label,
                metrics.clone(),
            ))
        }
        _ => None,
    };
    let tasks_task = tasks.as_ref().map(|t| t.spawn());
    let announcements = if cfg.announcements.enabled {
        let settings = crate::announce::Settings::from_config(&cfg).map_err(SystemError::Config)?;
        let clock = options
            .announce_clock
            .clone()
            .unwrap_or_else(crate::tasks::clock::system_clock);
        Some(Announcements::open(settings, clock, None))
    } else {
        None
    };
    let stop_stores = |store_task: Option<StoreTask>,
                       directory_task: Option<DirectoryTask>,
                       risk_task: Option<RiskTask>,
                       tasks_task: Option<TasksTask>,
                       position: Option<Arc<PositionLink>>| async move {
        if let Some(t) = tasks_task {
            t.stop().await;
        }
        if let Some(t) = risk_task {
            t.stop().await;
        }
        if let Some(l) = position {
            l.stop();
        }
        if let Some(t) = directory_task {
            t.stop().await;
        }
        if let Some(t) = store_task {
            t.stop().await;
        }
    };

    let (dispatchers, receivers) = listener_workers::channels(directory.clone(), announcements.clone());
    let mut background = listener_workers::spawn_workers(
        receivers,
        allocators.clone(),
        registry.clone(),
        control.clone(),
        directory.clone(),
        risk.clone(),
        announcements.clone(),
    );
    background.push(pusher);
    let rc = cfg.redundant_channel.resolve(LABEL_SYSTEM);
    let mut listener = tcp_listener::spawn_listener(
        cfg.system.bind.clone(),
        dispatchers,
        registry.clone(),
        rc.ack_batch_size,
        rc.ack_batch_interval_ms,
    );
    if let Ok(r) = tokio::time::timeout(BIND_CHECK, &mut listener).await {
        let reason = match r {
            Ok(Ok(())) => "listener exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        };
        schedule_task.abort();
        for h in background {
            h.abort();
        }
        stop_stores(store_task, directory_task, risk_task, tasks_task, position).await;
        return Err(SystemError::Listener(format!("{}: {reason}", cfg.system.bind)));
    }

    let services = match start_manager_services(
        &cfg,
        store.clone(),
        directory.clone(),
        position.clone(),
        risk.clone(),
        tasks.clone(),
        announcements.clone(),
        launcher_status.clone(),
        metrics.clone(),
        stop_rx.clone(),
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            schedule_task.abort();
            listener.abort();
            for h in background {
                h.abort();
            }
            stop_stores(store_task, directory_task, risk_task, tasks_task, position).await;
            return Err(e);
        }
    };

    let heartbeat = if cfg.order_heartbeat.enabled {
        Some(order_heartbeat::spawn(
            cfg.order_heartbeat.clone(),
            control.clone(),
            stop_rx,
        ))
    } else {
        info!("system.boot: order_hb.disabled");
        None
    };

    let launcher_cfg = cfg.launcher.clone();
    let status = launcher_status.clone();
    let launcher = tokio::spawn(async move { Launcher::start_with(&launcher_cfg, status).await });

    info!(
        "system.boot: ready bind=\"{}\" data_dir=\"{}\" launcher={} order_hb={} store={} directory={} manager={} position_query={} quote_admin={} client_update={} admin={} announcements={}",
        cfg.system.bind,
        cfg.system.data_dir.display(),
        cfg.launcher.enabled,
        if cfg.order_heartbeat.enabled { cfg.order_heartbeat.addr.as_str() } else { "disabled" },
        if cfg.store.enabled { cfg.store.data_addr.as_str() } else { "disabled" },
        directory.is_some(),
        services.manager.as_ref().map_or_else(|| "disabled".to_string(), |m| m.local_addr().to_string()),
        position.as_ref().map_or("disabled", |l| l.addr()),
        services.manager.as_ref().and_then(|m| m.context().quote.as_ref()).map_or("disabled", |l| l.addr()),
        services.client_update.as_ref().map_or_else(|| "disabled".to_string(), |c| c.local_addr().to_string()),
        services.admin_addr.map_or_else(|| "disabled".to_string(), |a| a.to_string()),
        match &announcements {
            None => "disabled",
            Some(a) if a.broken().is_some() => "journal_corrupt",
            Some(_) => "enabled",
        }
    );
    let announcements_task = announcements.as_ref().map(Announcements::spawn);

    Ok(SystemHandle {
        allocators,
        registry,
        control,
        store,
        directory,
        risk,
        tasks,
        announcements,
        manager_addr: services.manager.as_ref().map(ManagerServer::local_addr),
        client_update_addr: services.client_update.as_ref().map(ClientUpdateServer::local_addr),
        admin_addr: services.admin_addr,
        metrics,
        launcher_status,
        store_task,
        directory_task,
        risk_task,
        tasks_task,
        announcements_task,
        position,
        manager: services.manager,
        client_update: services.client_update,
        admin: services.admin,
        listener,
        stop_tx,
        heartbeat,
        schedule: schedule_task,
        launcher,
        background,
        children_grace: cfg.shutdown_grace.children(),
    })
}

impl SystemHandle {
    /// Wait for unexpected listener exit and return its reason.
    pub async fn listener_failed(&mut self) -> String {
        match (&mut self.listener).await {
            Ok(Ok(())) => "listener exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        }
    }

    /// Shut down heartbeat and schedule checks, children in reverse order, then listener and background tasks.
    pub async fn shutdown(self) {
        info!("system.shutdown: begin");
        if let Some(t) = self.announcements_task {
            t.stop().await;
        }
        if let Some(m) = self.manager {
            m.stop().await;
        }
        if let Some(c) = self.client_update {
            c.stop().await;
        }
        if let Some(l) = &self.position {
            l.stop();
        }
        if let Some(t) = self.tasks_task {
            t.stop().await;
        }
        if let Some(t) = self.risk_task {
            t.stop().await;
        }
        if let Some(t) = self.directory_task {
            t.stop().await;
        }
        if let Some(t) = self.store_task {
            t.stop().await;
        }
        let _ = self.stop_tx.send(true);
        if let Some(a) = self.admin {
            let _ = tokio::time::timeout(Duration::from_secs(2), a).await;
        }
        if let Some(h) = self.heartbeat {
            let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
        }
        self.schedule.abort();
        if self.launcher.is_finished() {
            match self.launcher.await {
                Ok(l) => l.shutdown(self.children_grace).await,
                Err(e) => warn!("system.shutdown: launcher.join.failed err=\"{e}\""),
            }
        } else {
            // Abort an ongoing child startup; kill_on_drop terminates children already started.
            warn!("system.shutdown: launcher.still.starting action=abort");
            self.launcher.abort();
            let _ = self.launcher.await;
        }
        self.listener.abort();
        for h in self.background {
            h.abort();
        }
        info!("system.shutdown: done");
    }
}

/// The manager listener, the client-update listener and the administration interface.
struct ManagerServices {
    manager: Option<ManagerServer>,
    client_update: Option<ClientUpdateServer>,
    admin: Option<JoinHandle<()>>,
    admin_addr: Option<SocketAddr>,
}

#[allow(clippy::too_many_arguments)]
async fn start_manager_services(
    cfg: &SystemConfig,
    store: Option<Store>,
    directory: Option<Directory>,
    position: Option<Arc<PositionLink>>,
    risk: Option<Arc<Risk>>,
    tasks: Option<Arc<Tasks>>,
    announcements: Option<Announcements>,
    launcher: LauncherStatus,
    metrics: Arc<SystemMetrics>,
    stop: watch::Receiver<bool>,
) -> Result<ManagerServices, SystemError> {
    let manager = match (&store, cfg.manager.enabled) {
        (Some(s), true) => {
            let ledger = crate::ledger::LedgerSettings::from_config(cfg).map_err(SystemError::Config)?;
            let quote = cfg
                .quote_admin
                .enabled
                .then(|| crate::quote_link::QuoteLink::start(cfg, metrics.clone()));
            if let (Some(t), Some(q)) = (&tasks, &quote) {
                t.attach_quote(q.clone());
            }
            match ManagerServer::start(
                &cfg.manager,
                s.clone(),
                directory.clone(),
                metrics.clone(),
                ledger,
                position,
                quote.clone(),
                risk,
                tasks.clone(),
                announcements.clone(),
            )
            .await
            {
                Ok(m) => {
                    if let Some(a) = &announcements {
                        let ctx = Arc::downgrade(m.context());
                        a.attach_managers(Arc::new(move |ev| {
                            ctx.upgrade().map_or(0, |c| {
                                c.sessions
                                    .broadcast(&kunlun_common::manager::event::EventBody::Announcement(ev))
                                    as u64
                            })
                        }));
                    }
                    Some(m)
                }
                Err(e) => {
                    if let Some(l) = quote {
                        l.stop();
                    }
                    return Err(e);
                }
            }
        }
        _ => None,
    };
    let client_update = if cfg.client_update.enabled {
        match ClientUpdateServer::start(&cfg.client_update).await {
            Ok(c) => Some(c),
            Err(e) => {
                if let Some(m) = manager {
                    m.stop().await;
                }
                return Err(e);
            }
        }
    } else {
        None
    };
    let (admin, admin_addr) = if cfg.admin_http.enabled {
        let bound = std::net::TcpListener::bind(&cfg.admin_http.bind).and_then(|l| l.local_addr().map(|a| (l, a)));
        match bound {
            Ok((l, addr)) => {
                let ctx = Arc::new(AdminContext {
                    store,
                    directory,
                    manager: manager
                        .as_ref()
                        .map(|m| (m.context().clone(), m.local_addr().to_string())),
                    launcher: Some(launcher),
                    metrics,
                    client_update: client_update
                        .as_ref()
                        .map(|c| (c.context().clone(), c.local_addr().to_string())),
                    tasks,
                    announcements,
                });
                let task = tokio::spawn(async move {
                    if let Err(e) = admin_http::serve(l, ctx, stop).await {
                        error!("system.admin: failed err=\"{e}\"");
                    }
                });
                (Some(task), Some(addr))
            }
            Err(e) => {
                if let Some(m) = manager {
                    m.stop().await;
                }
                if let Some(c) = client_update {
                    c.stop().await;
                }
                return Err(SystemError::Listener(format!(
                    "admin interface {}: {e}",
                    cfg.admin_http.bind
                )));
            }
        }
    } else {
        (None, None)
    };
    Ok(ManagerServices {
        manager,
        client_update,
        admin,
        admin_addr,
    })
}

/// Start and run until `shutdown_signal` completes.
pub async fn run<F>(cfg: SystemConfig, shutdown_signal: F) -> Result<(), SystemError>
where
    F: Future<Output = ()>,
{
    let mut handle = start(cfg).await?;
    tokio::pin!(shutdown_signal);
    let failure = tokio::select! {
        _ = &mut shutdown_signal => None,
        reason = handle.listener_failed() => Some(reason),
    };
    if let Some(reason) = &failure {
        error!("system.boot: listener.failed err=\"{reason}\"");
    } else {
        info!("system.boot: shutdown.signal");
    }
    handle.shutdown().await;
    match failure {
        Some(reason) => Err(SystemError::Listener(reason)),
        None => Ok(()),
    }
}
