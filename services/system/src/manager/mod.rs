//! The manager listener (K24, `[manager] bind`, default `0.0.0.0:7778`): manager-app sessions.
//!
//! ```text
//! manager-app ─K1 TLS─► gateway ─K24: RelayHeader (32 bytes) + client frame v1─► here
//! tool on this host ─────────────────── client frame v1 from a loopback address ─► here
//! ```
//!
//! | Step | Rule |
//! |---|---|
//! | Accept | the peer is in `[manager] allowed_peers` (relays) or a loopback address (direct); at most `max_connections` |
//! | Relay header | a connection whose first 4 bytes are `KLRH` carries the gateway's [`RelayHeader`](kunlun_common::wire::relay::RelayHeader) with the manager-app's address and must come from an allowed peer; any other connection must come from a loopback address |
//! | Login | the first frame is `0x02 ManagerLogin` within `handshake_timeout_ms`, answered by `0x82`; a password or a resume token ([`auth`]) |
//! | Requests | `0x30 ManagerRequest`, up to `max_inflight_per_session` at once, each answered by one or more `0xB0` ([`kunlun_common::wire::manager::split_response`]) |
//! | Heartbeat | a `0x7F` is answered with a `0x7F`; a connection without any frame for `idle_timeout_ms` is closed |
//! | Events | `0xB1`: `store.mode` on every mode change (and every change of the launcher's restarts of kunlun-data), `directory.published` once a publication is stored (or, for an emergency one, journaled), `account.emergency` when an emergency suspension is pushed and when it is in kunlun-data, `transfer.state` when a transfer of a fund the session sees changes state (also one confirmed after a write set in doubt), `risk.changed` when the risk settings of an account of a fund the session sees change, `task.changed` when a task of a fund the session sees changes or the fund's tasks were evaluated, `announcement` when a system announcement for managers opens its window, is sent as an instant one or ends early (every session), `session.revoked` before the server closes a session |
//!
//! A session is bound to its connection: when the connection closes the session ends, and its
//! resume token stays valid for `resume_token_ttl_ms`. While the store is `degraded` logins are
//! answered E6100 `degraded`.

// `ManagerError` is the error JSON of the manager protocol (about 180 bytes). It is built only
// when a request fails and is moved into the answer, so functions return it by value.
#![allow(clippy::result_large_err)]

pub mod auth;
pub mod conn;
pub mod ops;
pub mod sessions;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::manager::event::{EventBody, StoreModeEvent};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Semaphore};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::announce::Announcements;
use crate::config::ManagerConfig;
use crate::directory::Directory;
use crate::error::SystemError;
use crate::ledger::LedgerSettings;
use crate::metrics::SystemMetrics;
use crate::position_link::PositionLink;
use crate::quote_link::QuoteLink;
use crate::risk::Risk;
use crate::store::{ModeInfo, Notice, Store};
use crate::tasks::Tasks;
use auth::{LoginGuard, LoginPolicy, Passwords, ResumeTokens};
use sessions::SessionRegistry;

/// What every connection shares.
pub struct ManagerContext {
    /// `[manager]`.
    pub cfg: ManagerConfig,
    /// The store.
    pub store: Store,
    /// The directory publication, with `[directory] enabled`.
    pub directory: Option<Directory>,
    /// Open sessions.
    pub sessions: SessionRegistry,
    /// Failed logins and locks.
    pub guard: LoginGuard,
    /// Resume tokens.
    pub tokens: ResumeTokens,
    /// Password hashing.
    pub passwords: Passwords,
    /// Counters.
    pub metrics: Arc<SystemMetrics>,
    /// Trading days of funded shares and the share-transfer cutoff.
    pub ledger: LedgerSettings,
    /// The PnL link to kunlun-position (K27), with `[position_query] enabled`.
    pub position: Option<Arc<PositionLink>>,
    /// The trading calendar and fetch status link to kunlun-quote (K31), with `[quote_admin] enabled`.
    pub quote: Option<Arc<QuoteLink>>,
    /// The risk settings and baselines.
    pub risk: Option<Arc<Risk>>,
    /// The tasks, with `[tasks] enabled`.
    pub tasks: Option<Arc<Tasks>>,
    /// The system announcements, with `[announcements] enabled`.
    pub announcements: Option<Announcements>,
    /// The checks of the derived cash of `pnl.fund_days` and `pnl.account_days` that matched, kept
    /// until the next A-share trading day.
    pub cash_checks: ops::pnl::CashChecks,
}

impl ManagerContext {
    /// The context of `[manager]` over `store`, `directory`, `position`, `quote` and `risk`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: &ManagerConfig,
        store: Store,
        directory: Option<Directory>,
        metrics: Arc<SystemMetrics>,
        ledger: LedgerSettings,
        position: Option<Arc<PositionLink>>,
        quote: Option<Arc<QuoteLink>>,
        risk: Option<Arc<Risk>>,
        tasks: Option<Arc<Tasks>>,
        announcements: Option<Announcements>,
    ) -> Result<Self, String> {
        let ms = |v: u64| i64::try_from(v.saturating_mul(1_000)).unwrap_or(i64::MAX);
        Ok(Self {
            cfg: cfg.clone(),
            store,
            directory,
            sessions: SessionRegistry::new(),
            guard: LoginGuard::new(LoginPolicy {
                max_failures: cfg.max_failed_logins,
                lockout_us: ms(cfg.lockout_ms),
                source_backoff_after: cfg.source_backoff_after,
                source_backoff_us: ms(cfg.source_backoff_ms),
            }),
            tokens: ResumeTokens::new(ms(cfg.resume_token_ttl_ms)),
            passwords: Passwords::new(cfg.password_hash_memory_kib, cfg.password_hash_iterations)?,
            metrics,
            ledger,
            position,
            quote,
            risk,
            tasks,
            announcements,
            cash_checks: ops::pnl::CashChecks::default(),
        })
    }
}

/// The `store.mode` event of `m` (with the launcher's restarts of kunlun-data).
pub fn mode_event(m: &ModeInfo) -> EventBody {
    EventBody::StoreMode(StoreModeEvent {
        mode: m.mode,
        since_us: m.since_us,
        reason: m.unavailable,
        data_mode: m.data_mode,
        data_restarts: m.data_restarts,
        launcher_gave_up: m.launcher_gave_up,
    })
}

/// The running listener.
pub struct ManagerServer {
    ctx: Arc<ManagerContext>,
    local: SocketAddr,
    accept: JoinHandle<()>,
    events: JoinHandle<()>,
}

impl ManagerServer {
    /// Binds `[manager] bind` and starts accepting.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        cfg: &ManagerConfig,
        store: Store,
        directory: Option<Directory>,
        metrics: Arc<SystemMetrics>,
        ledger: LedgerSettings,
        position: Option<Arc<PositionLink>>,
        quote: Option<Arc<QuoteLink>>,
        risk: Option<Arc<Risk>>,
        tasks: Option<Arc<Tasks>>,
        announcements: Option<Announcements>,
    ) -> Result<Self, SystemError> {
        let ctx = Arc::new(
            ManagerContext::new(
                cfg,
                store,
                directory,
                metrics,
                ledger,
                position,
                quote,
                risk,
                tasks,
                announcements,
            )
            .map_err(SystemError::Config)?,
        );
        let listener = TcpListener::bind(&cfg.bind)
            .await
            .map_err(|e| SystemError::Listener(format!("manager listener {}: {e}", cfg.bind)))?;
        let local = listener
            .local_addr()
            .map_err(|e| SystemError::Listener(e.to_string()))?;
        info!(
            "system.manager: listen addr=\"{local}\" allowed_peers={:?} max_connections={} idle.ms={}",
            cfg.allowed_peers, cfg.max_connections, cfg.idle_timeout_ms
        );
        let accept = tokio::spawn(accept_loop(listener, ctx.clone()));
        let events = tokio::spawn(event_loop(ctx.clone()));
        Ok(Self {
            ctx,
            local,
            accept,
            events,
        })
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// The shared context.
    pub fn context(&self) -> &Arc<ManagerContext> {
        &self.ctx
    }

    /// Stops accepting, closes every session (`session.revoked` `server_stopping`) and the link
    /// to kunlun-quote (the link to kunlun-position belongs to the service).
    pub async fn stop(self) {
        self.accept.abort();
        self.events.abort();
        if let Some(l) = &self.ctx.quote {
            l.stop();
        }
        self.ctx.sessions.revoke_all("server_stopping");
        tokio::time::sleep(Duration::from_millis(50)).await;
        info!("system.manager: stop sessions={}", self.ctx.sessions.count());
    }
}

async fn accept_loop(listener: TcpListener, ctx: Arc<ManagerContext>) {
    let limit = Arc::new(Semaphore::new(ctx.cfg.max_connections));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                warn!("system.manager: accept.failed err=\"{e}\"");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let ip = peer.ip().to_canonical();
        let relay_allowed = ctx.cfg.allowed_peers.iter().any(|p| p.to_canonical() == ip);
        if !relay_allowed && !ip.is_loopback() {
            ctx.metrics.connections.inc("rejected");
            warn!("system.manager: peer.not_allowed peer=\"{peer}\"");
            continue;
        }
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            ctx.metrics.connections.inc("rejected");
            warn!(
                "system.manager: conn.limit peer=\"{peer}\" max={}",
                ctx.cfg.max_connections
            );
            continue;
        };
        ctx.metrics.connections.inc("accepted");
        tokio::spawn(conn::serve(ctx.clone(), stream, peer, relay_allowed, permit));
    }
}

/// Pushes mode changes to every session and acts on the store's notices.
async fn event_loop(ctx: Arc<ManagerContext>) {
    let mut modes = ctx.store.watch_mode();
    let mut notices = ctx.store.notices();
    loop {
        tokio::select! {
            r = modes.changed() => {
                if r.is_err() {
                    break;
                }
                let m = modes.borrow_and_update().clone();
                let _ = ctx.sessions.broadcast(&mode_event(&m));
            }
            n = notices.recv() => match n {
                Ok(Notice::Revoke { user_id, reason, keep_session }) => {
                    ctx.tokens.revoke(None, Some(user_id));
                    ctx.sessions.revoke_user(user_id, reason, keep_session);
                }
                Ok(Notice::Published(p)) => {
                    let _ = ctx.sessions.broadcast(&EventBody::DirectoryPublished(p.event()));
                }
                Ok(Notice::Emergency(ev)) => {
                    let _ = ctx.sessions.broadcast(&EventBody::AccountEmergency(ev));
                }
                Ok(Notice::Transfer(ev)) => {
                    let fund = ev.fund_code.clone();
                    let store = ctx.store.clone();
                    ctx.sessions.broadcast_where(&EventBody::TransferState(ev), |user_id| {
                        let s = store.read();
                        s.user(user_id).is_some_and(|u| u.role == kunlun_common::manager::model::Role::Admin) || s.is_assigned(user_id, &fund)
                    });
                }
                Ok(Notice::Risk(ev)) => {
                    let fund = ev.full_account.fund_str().to_string();
                    let store = ctx.store.clone();
                    ctx.sessions.broadcast_where(&EventBody::RiskChanged(ev), |user_id| {
                        let s = store.read();
                        s.user(user_id).is_some_and(|u| u.role == kunlun_common::manager::model::Role::Admin) || s.is_assigned(user_id, &fund)
                    });
                }
                Ok(Notice::Task(t)) => {
                    let fund = t.event.fund.clone();
                    let store = ctx.store.clone();
                    ctx.sessions.broadcast_where(&EventBody::TaskChanged(t.event), |user_id| {
                        let s = store.read();
                        s.user(user_id).is_some_and(|u| u.role == kunlun_common::manager::model::Role::Admin) || s.is_assigned(user_id, &fund)
                    });
                }
                Ok(Notice::SecurityChange | Notice::RiskBaseline) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => warn!("system.manager: notices.lagged n={n}"),
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}
