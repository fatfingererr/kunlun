//! The client-update listener (K29, `[client_update] bind`, default `0.0.0.0:7780`): trading-App
//! releases from `[client_update] root`.
//!
//! ```text
//! trading-app ─K1 TLS─► gateway ─K29: RelayHeader (32 bytes) + update frames─► here
//! tool on this host ──────────────── update frames from a loopback address ─► here
//! ```
//!
//! | Step | Rule |
//! |---|---|
//! | Accept | the peer is in `[client_update] allowed_peers` (relays) or a loopback address (direct); at most `max_connections` |
//! | Relay header | a connection whose first 4 bytes are `KLRH` carries the gateway's [`RelayHeader`](kunlun_common::wire::relay::RelayHeader) with the App's address and must come from an allowed peer; any other connection must come from a loopback address |
//! | Hello | the first frame is `0x03 UpdateHello` within `handshake_timeout_ms`, answered by `0x83` with the newest release for the hello's platform and target ([`catalog`]); no login |
//! | Requests | `0x40 UpdateRequest`: `manifest` is answered by `0xC0` frames with the raw manifest and signature; `file` by `0xC1` frames ([`stream`]), one `file` request at a time per connection, at most `max_downloads` over all connections, paced to `max_bytes_per_sec` |
//! | Heartbeat | a `0x7F` is answered with a `0x7F`; a connection without a request for `idle_timeout_ms` that is not streaming a file is closed |
//!
//! The protocol is [`kunlun_common::wire::update`]; the release format is
//! [`kunlun_common::client_update`]. Only files listed in a version's manifest are ever read.

pub mod catalog;
pub mod conn;
pub mod stream;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::config::ClientUpdateConfig;
use crate::error::SystemError;
use catalog::{Catalog, Snapshot};

/// `retry_after_ms` of a `file` request refused because every download slot is taken.
pub const BUSY_RETRY_AFTER_MS: u64 = 5_000;

/// Outcomes of an accepted TCP connection.
pub const CONNECTION_RESULTS: [&str; 2] = ["accepted", "rejected"];
/// Outcomes of a hello: answered, refused as invalid (E4xxx), refused while the catalog cannot be
/// read (E6000).
pub const HELLO_RESULTS: [&str; 3] = ["ok", "invalid", "unavailable"];
/// Outcomes of a `file` request: streamed to the end, the connection closed while streaming,
/// refused for lack of a slot (E6001), refused as invalid (E4005), failed (E9000).
pub const DOWNLOAD_RESULTS: [&str; 5] = ["ok", "aborted", "busy", "invalid", "error"];
/// Platform label of a download for a platform that is not configured.
pub const OTHER_PLATFORM: &str = "other";

/// Counters of the listener, rendered by `/metrics`.
///
/// | Metric | Meaning |
/// |---|---|
/// | `system_client_update_connections_total{result}` | connections: `accepted`, `rejected` (peer, header, limit) |
/// | `system_client_update_hellos_total{result}` | hellos: `ok`, `invalid`, `unavailable` |
/// | `system_client_update_downloads_total{platform,result}` | `file` requests: `ok`, `aborted`, `busy`, `invalid`, `error` |
/// | `system_client_update_bytes_total` | file bytes queued for the clients |
/// | gauges | `system_client_update_active_downloads`, `system_client_update_connections` |
#[derive(Debug)]
pub struct UpdateMetrics {
    connections: [AtomicU64; 2],
    hellos: [AtomicU64; 3],
    downloads: Mutex<BTreeMap<(String, &'static str), u64>>,
    bytes: AtomicU64,
    open: AtomicI64,
}

impl UpdateMetrics {
    fn new(platforms: &[String]) -> Self {
        let mut downloads = BTreeMap::new();
        for p in platforms.iter().map(String::as_str).chain([OTHER_PLATFORM]) {
            for r in DOWNLOAD_RESULTS {
                downloads.insert((p.to_string(), r), 0);
            }
        }
        Self {
            connections: Default::default(),
            hellos: Default::default(),
            downloads: Mutex::new(downloads),
            bytes: AtomicU64::new(0),
            open: AtomicI64::new(0),
        }
    }

    fn inc(values: &[AtomicU64], labels: &[&str], label: &str) {
        if let Some(i) = labels.iter().position(|l| *l == label) {
            values[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Counts a connection outcome.
    pub fn connection(&self, result: &str) {
        Self::inc(&self.connections, &CONNECTION_RESULTS, result);
    }

    /// Counts a hello outcome.
    pub fn hello(&self, result: &str) {
        Self::inc(&self.hellos, &HELLO_RESULTS, result);
    }

    /// Counts a `file` request outcome for `platform` (already mapped to a configured platform or
    /// [`OTHER_PLATFORM`]).
    pub fn download(&self, platform: &str, result: &'static str) {
        if let Ok(mut m) = self.downloads.lock() {
            *m.entry((platform.to_string(), result)).or_insert(0) += 1;
        }
    }

    /// Counts streamed bytes.
    pub fn add_bytes(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
    }

    /// Current value of a connection outcome.
    pub fn connections(&self, result: &str) -> u64 {
        CONNECTION_RESULTS
            .iter()
            .position(|l| *l == result)
            .map_or(0, |i| self.connections[i].load(Ordering::Relaxed))
    }

    /// Current value of a download outcome.
    pub fn downloads(&self, platform: &str, result: &str) -> u64 {
        self.downloads
            .lock()
            .ok()
            .and_then(|m| {
                m.iter()
                    .find(|((p, r), _)| p == platform && *r == result)
                    .map(|(_, v)| *v)
            })
            .unwrap_or(0)
    }

    /// Bytes streamed so far.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Open connections.
    pub fn open_connections(&self) -> i64 {
        self.open.load(Ordering::Relaxed)
    }

    /// Prometheus text of the counters and the gauges (`active_downloads` passed in).
    pub fn render(&self, active_downloads: usize) -> String {
        let mut out = String::with_capacity(1024);
        let family = |out: &mut String, name: &str, labels: &[&str], values: &[AtomicU64]| {
            let _ = writeln!(out, "# TYPE {name} counter");
            for (l, v) in labels.iter().zip(values) {
                let _ = writeln!(out, "{name}{{result=\"{l}\"}} {}", v.load(Ordering::Relaxed));
            }
        };
        family(
            &mut out,
            "system_client_update_connections_total",
            &CONNECTION_RESULTS,
            &self.connections,
        );
        family(
            &mut out,
            "system_client_update_hellos_total",
            &HELLO_RESULTS,
            &self.hellos,
        );
        let _ = writeln!(out, "# TYPE system_client_update_downloads_total counter");
        if let Ok(m) = self.downloads.lock() {
            for ((p, r), v) in m.iter() {
                let _ = writeln!(
                    out,
                    "system_client_update_downloads_total{{platform=\"{p}\",result=\"{r}\"}} {v}"
                );
            }
        }
        let _ = writeln!(
            out,
            "# TYPE system_client_update_bytes_total counter\nsystem_client_update_bytes_total {}",
            self.bytes()
        );
        let _ = writeln!(out, "# TYPE system_client_update_active_downloads gauge\nsystem_client_update_active_downloads {active_downloads}");
        let _ = writeln!(
            out,
            "# TYPE system_client_update_connections gauge\nsystem_client_update_connections {}",
            self.open_connections()
        );
        out
    }
}

/// What every connection shares.
pub struct ClientUpdateContext {
    /// `[client_update]`.
    pub cfg: ClientUpdateConfig,
    /// The release catalog.
    pub catalog: Catalog,
    /// Download slots over all connections (`max_downloads`).
    pub downloads: Arc<Semaphore>,
    /// Counters.
    pub metrics: UpdateMetrics,
    /// Cancelled when the listener stops; every connection ends with it.
    pub shutdown: CancellationToken,
}

impl ClientUpdateContext {
    /// The context of `cfg`.
    pub fn new(cfg: &ClientUpdateConfig) -> Self {
        Self {
            cfg: cfg.clone(),
            catalog: Catalog::new(cfg),
            downloads: Arc::new(Semaphore::new(cfg.max_downloads)),
            metrics: UpdateMetrics::new(&cfg.platforms),
            shutdown: CancellationToken::new(),
        }
    }

    /// Files being streamed now.
    pub fn active_downloads(&self) -> usize {
        self.cfg
            .max_downloads
            .saturating_sub(self.downloads.available_permits())
    }

    /// Platform label of `platform` in the counters: itself when configured, else
    /// [`OTHER_PLATFORM`].
    pub fn platform_label<'a>(&'a self, platform: &'a str) -> &'a str {
        if self.cfg.platforms.iter().any(|p| p == platform) {
            platform
        } else {
            OTHER_PLATFORM
        }
    }

    /// Prometheus text of the listener.
    pub fn render_metrics(&self) -> String {
        self.metrics.render(self.active_downloads())
    }

    /// Newest offered version of every configured platform, from the last scan.
    pub fn latest_by_platform(&self) -> Value {
        let s = self.catalog.snapshot();
        let mut m = serde_json::Map::new();
        for p in &s.platforms {
            m.insert(
                p.platform.clone(),
                p.releases
                    .first()
                    .map_or(Value::Null, |r| Value::String(r.version().to_string())),
            );
        }
        Value::Object(m)
    }

    /// The `GET /admin/client-update` body for `snapshot`.
    pub fn status_view(&self, addr: &str, snapshot: &Snapshot) -> Value {
        let platforms: Vec<Value> = snapshot
            .platforms
            .iter()
            .map(|p| {
                let versions: Vec<Value> = p
                    .releases
                    .iter()
                    .map(|r| {
                        json!({
                            "version": r.version().to_string(),
                            "targets": r.manifest.targets,
                            "published_at": r.manifest.published_at,
                            "commit": r.manifest.commit,
                            "files": r.manifest.files.len(),
                            "total_bytes": r.manifest.total_size(),
                            "manifest_sha256": r.manifest_sha256,
                            "signed": r.signature.is_some(),
                        })
                    })
                    .collect();
                let skipped: Vec<Value> = p
                    .skipped
                    .iter()
                    .map(|k| json!({ "dir": k.dir, "reason": k.reason }))
                    .collect();
                json!({
                    "platform": p.platform,
                    "latest": p.releases.first().map(|r| r.version().to_string()),
                    "versions": versions,
                    "skipped": skipped,
                    "ignored": p.ignored,
                    "error": p.error,
                })
            })
            .collect();
        let c = &self.cfg;
        json!({
            "enabled": true,
            "addr": addr,
            "root": c.root.display().to_string(),
            "root_state": snapshot.root.as_text(),
            "scanned_at_ms": snapshot.scanned_at_ms,
            "scan_ms": snapshot.scan_ms,
            "platforms": platforms,
            "connections": self.metrics.open_connections(),
            "active_downloads": self.active_downloads(),
            "settings": {
                "platforms": c.platforms,
                "require_signature": c.require_signature,
                "max_connections": c.max_connections,
                "max_downloads": c.max_downloads,
                "max_bytes_per_sec": c.max_bytes_per_sec,
                "rescan_ms": c.rescan_ms,
                "idle_timeout_ms": c.idle_timeout_ms,
                "allowed_peers": c.allowed_peers,
            },
        })
    }
}

/// The running listener.
pub struct ClientUpdateServer {
    ctx: Arc<ClientUpdateContext>,
    local: SocketAddr,
    accept: JoinHandle<()>,
}

impl ClientUpdateServer {
    /// Binds `[client_update] bind`, starts accepting and scans the root in the background.
    pub async fn start(cfg: &ClientUpdateConfig) -> Result<Self, SystemError> {
        let ctx = Arc::new(ClientUpdateContext::new(cfg));
        let listener = TcpListener::bind(&cfg.bind)
            .await
            .map_err(|e| SystemError::Listener(format!("client-update listener {}: {e}", cfg.bind)))?;
        let local = listener
            .local_addr()
            .map_err(|e| SystemError::Listener(e.to_string()))?;
        info!(
            "system.update: listen addr=\"{local}\" root=\"{}\" platforms={:?} allowed_peers={:?} max_connections={} max_downloads={} max_bytes_per_sec={} require_signature={}",
            cfg.root.display(),
            cfg.platforms,
            cfg.allowed_peers,
            cfg.max_connections,
            cfg.max_downloads,
            cfg.max_bytes_per_sec,
            cfg.require_signature
        );
        // The first scan, unless a hello made one already.
        let first = ctx.clone();
        tokio::spawn(async move {
            first.catalog.refresh(false).await;
        });
        let accept = tokio::spawn(accept_loop(listener, ctx.clone()));
        Ok(Self { ctx, local, accept })
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// The shared context.
    pub fn context(&self) -> &Arc<ClientUpdateContext> {
        &self.ctx
    }

    /// Stops accepting and closes every connection (streams in progress end).
    pub async fn stop(self) {
        self.accept.abort();
        self.ctx.shutdown.cancel();
        tokio::time::sleep(Duration::from_millis(50)).await;
        info!(
            "system.update: stop connections={}",
            self.ctx.metrics.open_connections()
        );
    }
}

async fn accept_loop(listener: TcpListener, ctx: Arc<ClientUpdateContext>) {
    let limit = Arc::new(Semaphore::new(ctx.cfg.max_connections));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                warn!("system.update: accept.failed err=\"{e}\"");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let ip = peer.ip().to_canonical();
        let relay_allowed = ctx.cfg.allowed_peers.iter().any(|p| p.to_canonical() == ip);
        if !relay_allowed && !ip.is_loopback() {
            ctx.metrics.connection("rejected");
            warn!("system.update: peer.not_allowed peer=\"{peer}\"");
            continue;
        }
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            ctx.metrics.connection("rejected");
            warn!(
                "system.update: conn.limit peer=\"{peer}\" max={}",
                ctx.cfg.max_connections
            );
            continue;
        };
        ctx.metrics.connection("accepted");
        tokio::spawn(conn::serve(ctx.clone(), stream, peer, relay_allowed, permit));
    }
}
