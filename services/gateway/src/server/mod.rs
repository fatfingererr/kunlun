//! Gateway server: shared state, counters, startup, and shutdown.
//!
//! Startup binds every listener first, `[gateway] bind` and one per `[gateway] backup_ports` entry,
//! and fails naming the address that cannot be bound before anything else is started. Each
//! listener then runs its own accept task over the same shared [`Gateway`] (TLS, connection
//! limits and blocklist, market hub, bars, instruments, router), registered with the shutdown
//! coordinator as `accept`, `accept.backup1`, `accept.backup2`, …
//!
//! With `[market]` enabled, startup also opens K22 to kunlun-quote and the market hub (the first
//! request to kunlun-quote is a `sync` of nothing; with `[instruments]` it declares the
//! `instruments` feature); with `[bars]` or `[instruments]` enabled, K23 to kunlun-data (one channel
//! for both when they name the same address). Shutdown stops accepting, waits for the relays, then
//! stops K22 and K23.

pub mod accept;
pub mod login;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::graceful_shutdown::{wait_for_shutdown_signal, ShutdownCoordinator};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::info;

use crate::bars::Bars;
use crate::config::GatewayConfig;
use crate::fills::Fills;
use crate::guard::Guard;
use crate::instruments::Instruments;
use crate::market::{MarketHub, QuoteLink};
use crate::router::{DispatchRouter, SingleDispatch};

pub use accept::ListenerTag;

/// Current time in Unix milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Gateway counters written periodically to logs.
#[derive(Debug, Default)]
pub struct GatewayMetrics {
    /// Connections admitted by the gate.
    pub accepted: AtomicU64,
    /// Connections rejected by the gate.
    pub rejected: AtomicU64,
    /// TLS handshake failures.
    pub tls_failed: AtomicU64,
    /// Handshake timeouts.
    pub handshake_timeouts: AtomicU64,
    /// Invalid first frames.
    pub bad_first_frame: AtomicU64,
    /// Failed connections to dispatch.
    pub dispatch_unavailable: AtomicU64,
    /// Connections that entered relay.
    pub relays_total: AtomicU64,
    /// Connections currently relaying.
    pub relays_active: AtomicI64,
    /// Uplink frames relayed.
    pub c2d_frames: AtomicU64,
    /// Protocol violations during relay.
    pub protocol_violations: AtomicU64,
    /// Manager-app connections relayed to kunlun-system.
    pub manager_relays_total: AtomicU64,
    /// Manager logins refused because `[manager]` is off.
    pub manager_refused: AtomicU64,
    /// Manager logins kunlun-system refused for their credentials (counted against the address).
    pub manager_login_failed: AtomicU64,
    /// Failed connections to kunlun-system (manager and update connections).
    pub system_unavailable: AtomicU64,
    /// Update connections relayed to kunlun-system.
    pub update_relays_total: AtomicU64,
    /// Update hellos refused because `[client_update]` is off.
    pub update_refused: AtomicU64,
}

impl GatewayMetrics {
    /// Increment by one.
    pub fn inc(&self, c: &AtomicU64) {
        c.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment by `n`.
    pub fn add(&self, c: &AtomicU64, n: u64) {
        if n > 0 {
            c.fetch_add(n, Ordering::Relaxed);
        }
    }

    fn summary(&self) -> String {
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        format!(
            "accepted={} rejected={} tls_failed={} handshake_timeouts={} bad_first_frame={} dispatch_unavailable={} relays_total={} relays_active={} c2d_frames={} protocol_violations={} manager_relays_total={} manager_refused={} manager_login_failed={} system_unavailable={} update_relays_total={} update_refused={}",
            g(&self.accepted),
            g(&self.rejected),
            g(&self.tls_failed),
            g(&self.handshake_timeouts),
            g(&self.bad_first_frame),
            g(&self.dispatch_unavailable),
            g(&self.relays_total),
            self.relays_active.load(Ordering::Relaxed),
            g(&self.c2d_frames),
            g(&self.protocol_violations),
            g(&self.manager_relays_total),
            g(&self.manager_refused),
            g(&self.manager_login_failed),
            g(&self.system_unavailable),
            g(&self.update_relays_total),
            g(&self.update_refused)
        )
    }
}

/// State shared by connections.
pub struct Gateway {
    /// Configuration.
    pub cfg: Arc<GatewayConfig>,
    /// Connection protection.
    pub guard: Guard,
    /// Dispatch router.
    pub router: Arc<dyn DispatchRouter>,
    /// TLS acceptor, or `None` for plaintext.
    pub tls: Option<TlsAcceptor>,
    /// Counters.
    pub metrics: GatewayMetrics,
    /// Market-data subscriptions, with `[market]` enabled.
    pub market: Option<Arc<MarketHub>>,
    /// Bar pages from kunlun-data, with `[bars]` enabled.
    pub bars: Option<Arc<Bars>>,
    /// Instrument master pages from kunlun-data, with `[instruments]` enabled.
    pub instruments: Option<Arc<Instruments>>,
    /// Fill history pages from kunlun-data, with `[fills]` enabled.
    pub fills: Option<Arc<Fills>>,
}

/// Running gateway.
pub struct RunningGateway {
    /// Shared state.
    pub gateway: Arc<Gateway>,
    /// The primary listener's actual address (`[gateway] bind`).
    pub addr: SocketAddr,
    /// Actual addresses of every listener: the primary first, then the backup ports in their
    /// configured order.
    pub addrs: Vec<SocketAddr>,
    /// Every listener with its counter, in the order of `addrs`.
    pub listeners: Vec<Arc<ListenerTag>>,
    /// Development CA certificate file.
    pub dev_ca_path: Option<PathBuf>,
    coordinator: Arc<ShutdownCoordinator>,
    quote_link: Option<QuoteLink>,
}

/// Binds every listener of `[gateway]`: `bind`, then the host of `bind` with each backup port.
/// The first address that cannot be bound fails the whole start, and the listeners bound before
/// it are closed again.
async fn bind_listeners(cfg: &GatewayConfig) -> anyhow::Result<Vec<(TcpListener, Arc<ListenerTag>)>> {
    let mut bound = Vec::new();
    for (index, addr) in cfg.gateway.listen_addrs().into_iter().enumerate() {
        let listener = TcpListener::bind(&addr).await.map_err(|e| {
            if index == 0 {
                anyhow::anyhow!("gateway could not bind {addr}: {e}")
            } else {
                anyhow::anyhow!("gateway could not bind backup {addr}: {e}")
            }
        })?;
        let local = listener.local_addr()?;
        bound.push((listener, Arc::new(ListenerTag::new(index, local))));
    }
    Ok(bound)
}

/// The `listeners=` part of the stats line: every listener's address and accepted sockets,
/// `addr:count` joined by `/`; `None` when the primary listener is the only one.
pub fn listeners_summary(listeners: &[Arc<ListenerTag>]) -> Option<String> {
    if listeners.len() < 2 {
        return None;
    }
    let parts: Vec<String> = listeners
        .iter()
        .map(|l| format!("{}:{}", l.addr, l.accepted()))
        .collect();
    Some(format!("listeners={}", parts.join("/")))
}

/// Start with a specified TLS acceptor, allowing tests to inject certificates.
pub async fn start_with_tls(
    cfg: GatewayConfig,
    tls: Option<TlsAcceptor>,
    dev_ca_path: Option<PathBuf>,
) -> anyhow::Result<RunningGateway> {
    cfg.validate()?;
    let bound = bind_listeners(&cfg).await?;
    let cfg = Arc::new(cfg);
    let (market, quote_link) = if cfg.market.enabled {
        let (hub, link) = QuoteLink::start(&cfg);
        (Some(hub), Some(link))
    } else {
        (None, None)
    };
    let bars = cfg.bars.enabled.then(|| Bars::start(&cfg));
    let instruments = cfg.instruments.enabled.then(|| {
        let shared = bars
            .as_ref()
            .filter(|b| b.settings().data_addr == cfg.instruments.data_addr)
            .map(|b| b.channel().clone());
        Instruments::start(&cfg, shared)
    });
    let fills = cfg.fills.enabled.then(|| {
        let shared = bars
            .as_ref()
            .filter(|b| b.settings().data_addr == cfg.fills.data_addr)
            .map(|b| b.channel().clone())
            .or_else(|| {
                instruments
                    .as_ref()
                    .filter(|i| i.settings().data_addr == cfg.fills.data_addr)
                    .map(|i| i.channel().clone())
            });
        Fills::start(&cfg, shared)
    });
    let gw = Arc::new(Gateway {
        guard: Guard::new(&cfg.guard),
        router: Arc::new(SingleDispatch::new(cfg.dispatch.addr.clone())),
        tls,
        metrics: GatewayMetrics::default(),
        cfg: cfg.clone(),
        market,
        bars,
        instruments,
        fills,
    });
    tokio::spawn(gw.guard.blacklist().clone().run_cleanup_loop(Duration::from_secs(30)));

    let coordinator = ShutdownCoordinator::new((cfg.shutdown.grace_ms / 1000).max(1));
    let listeners: Vec<Arc<ListenerTag>> = bound.iter().map(|(_, tag)| tag.clone()).collect();
    let addrs: Vec<SocketAddr> = listeners.iter().map(|l| l.addr).collect();
    let addr = addrs[0];
    for (listener, tag) in bound {
        let name = tag.task_name();
        coordinator.register(
            &name,
            tokio::spawn(accept::run_accept_loop(listener, gw.clone(), tag, coordinator.token())),
        );
    }

    let m = gw.clone();
    let tags = listeners.clone();
    let mut token = coordinator.token();
    tokio::spawn(async move {
        let mut last = String::new();
        loop {
            tokio::select! {
                _ = token.wait() => break,
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
            let mut s = m.metrics.summary();
            if let Some(hub) = &m.market {
                s.push(' ');
                s.push_str(&hub.metrics.summary());
            }
            if let Some(bars) = &m.bars {
                s.push(' ');
                s.push_str(&bars.metrics.summary());
            }
            if let Some(instruments) = &m.instruments {
                s.push(' ');
                s.push_str(&instruments.metrics.summary());
            }
            if let Some(fills) = &m.fills {
                s.push(' ');
                s.push_str(&fills.metrics.summary());
            }
            let tail = listeners_summary(&tags).map(|l| format!(" {l}")).unwrap_or_default();
            let current = format!("{s}{tail}");
            if current != last {
                info!(
                    "gateway.stats: {s} banned={} active={}{tail}",
                    m.guard.banned(),
                    m.guard.active()
                );
                last = current;
            }
        }
    });

    let backups = if addrs.len() > 1 {
        let list: Vec<String> = addrs[1..].iter().map(SocketAddr::to_string).collect();
        format!(" backups=\"{}\"", list.join(","))
    } else {
        String::new()
    };
    info!(
        "gateway.boot: listen addr=\"{addr}\"{backups} tls={} dispatch=\"{}\" max_frame={} handshake_ms={}",
        gw.tls.is_some(),
        cfg.dispatch.addr,
        cfg.gateway.max_frame_bytes,
        cfg.gateway.handshake_timeout_ms
    );
    if cfg.market.enabled {
        info!(
            "gateway.boot: market enabled quote=\"{}\" subscriber={} max_symbols={} max_rps={} keepalive=\"{}s/{}s/{}\"",
            cfg.market.quote_addr,
            cfg.market.subscriber,
            cfg.market.max_symbols_per_connection,
            cfg.market.max_requests_per_sec,
            cfg.market.client_keepalive.idle_s,
            cfg.market.client_keepalive.interval_s,
            cfg.market.client_keepalive.retries
        );
    }
    if cfg.manager.enabled {
        info!(
            "gateway.boot: manager enabled system=\"{}\" connect_timeout_ms={}",
            cfg.manager.system_addr, cfg.manager.connect_timeout_ms
        );
    }
    if cfg.client_update.enabled {
        info!(
            "gateway.boot: client_update enabled system=\"{}\" connect_timeout_ms={}",
            cfg.client_update.system_addr, cfg.client_update.connect_timeout_ms
        );
    }
    if cfg.bars.enabled {
        info!(
            "gateway.boot: bars enabled data=\"{}\" timeout_ms={} max_limit={} max_inflight={} max_pages_per_sec={}",
            cfg.bars.data_addr,
            cfg.bars.request_timeout_ms,
            cfg.bars.max_limit,
            cfg.bars.max_inflight_per_session,
            cfg.bars.max_pages_per_sec
        );
    }
    if cfg.instruments.enabled {
        info!(
            "gateway.boot: instruments enabled data=\"{}\" timeout_ms={} max_page_bytes={} max_inflight={} max_pages_per_sec={} notices={}",
            cfg.instruments.data_addr,
            cfg.instruments.request_timeout_ms,
            cfg.instruments.max_page_bytes,
            cfg.instruments.max_inflight_per_session,
            cfg.instruments.max_pages_per_sec,
            cfg.market.enabled
        );
    }
    if cfg.fills.enabled {
        info!(
            "gateway.boot: fills enabled data=\"{}\" timeout_ms={} max_page_bytes={} max_inflight={} max_pages_per_sec={}",
            cfg.fills.data_addr,
            cfg.fills.request_timeout_ms,
            cfg.fills.max_page_bytes,
            cfg.fills.max_inflight_per_session,
            cfg.fills.max_pages_per_sec
        );
    }
    Ok(RunningGateway {
        gateway: gw,
        addr,
        addrs,
        listeners,
        dev_ca_path,
        coordinator,
        quote_link,
    })
}

/// Configure TLS and start the gateway.
pub async fn start(cfg: GatewayConfig) -> anyhow::Result<RunningGateway> {
    cfg.validate()?;
    let (tls, ca_path) = crate::tls::build_acceptor(&cfg.tls, &cfg.logging)?;
    start_with_tls(cfg, tls, ca_path).await
}

impl RunningGateway {
    /// Stop accepting and wait up to `[shutdown] grace_ms` for active connections.
    pub async fn shutdown(self) {
        let (drained, dropped, ms) = self.coordinator.shutdown().await;
        let grace = self.gateway.cfg.shutdown.grace();
        let deadline = tokio::time::Instant::now() + grace;
        while self.gateway.metrics.relays_active.load(Ordering::Relaxed) > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if let Some(link) = self.quote_link {
            link.stop();
        }
        if let Some(bars) = &self.gateway.bars {
            bars.stop();
        }
        if let Some(instruments) = &self.gateway.instruments {
            instruments.stop();
        }
        if let Some(fills) = &self.gateway.fills {
            fills.stop();
        }
        info!(
            "gateway.boot: shutdown.done tasks.drained={drained} tasks.dropped={dropped} e.ms={ms} relays_left={} {}",
            self.gateway.metrics.relays_active.load(Ordering::Relaxed),
            self.gateway.metrics.summary()
        );
    }
}

/// Start and run until a shutdown signal arrives.
pub async fn run(cfg: GatewayConfig) -> anyhow::Result<()> {
    let running = start(cfg).await?;
    wait_for_shutdown_signal().await;
    running.shutdown().await;
    Ok(())
}
