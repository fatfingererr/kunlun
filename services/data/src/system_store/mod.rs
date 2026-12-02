//! The system store: the system domain's database, kept by kunlun-data for kunlun-system.
//!
//! kunlun-system owns the business rules and the authoritative state of users, funds,
//! accounts, the fund banks and their ledger, and the directory publications, but holds no
//! database account: it sends every change as one write set over K28 and reads with the
//! `system_*` data queries. Both arrive on the `[ingest]` listener and are handed to this
//! module's task, apart from the log intake:
//!
//! ```text
//! kunlun-system ── RedundantChannel "system_store" ──► [ingest] listener
//!     [0x18][JSON StoreRequest]   (open, write, status)  ─┐ intake worker hands them over
//!     [0x11][JSON system_* query]                         ─┤ (the query service forwards system kinds)
//!                                                         ▼
//!                       system store task (one request at a time, answer after the commit)
//!                         ├─ [system_store.database] backend = "mysql":
//!                         │     NAS kunlun_system (primary) ⇄ SQLite buffer (buffer_path)
//!                         │     direct ⇄ buffered → replaying → direct
//!                         └─ backend = "sqlite": a local SQLite primary (durable: sqlite)
//! ```
//!
//! | Module | Responsibility |
//! |---|---|
//! | this module | [`SystemStore`] (the handle the intake and the queries use), [`SystemStoreRuntime`] (shutdown, fatal schema errors), start-up from `data.toml` |
//! | [`actor`] | The task: opening, the mode machine, `open` with fencing, `write`, `status`, the replay and the storage check |
//! | [`query`] | The seven `system_*` queries, merging the primary and the buffer |
//! | [`sql`] | Statements built from the table catalog of `kunlun-system-schema` |
//! | [`watermark`] | `{data_dir}/system-store-watermark.json`: what the NAS confirmed |
//! | [`status`] | The state shown by `/ready`, `/metrics` and K28 `status`; the counters |
//!
//! Requests from a source outside `[system_store] allowed_peers` get a `STATUS_ERR` reply.
//! With `[system_store] enabled = false` every K28 request gets a `STATUS_ERR` reply and the
//! query service answers the system kinds as not served. A schema the service cannot use (a
//! failed migration, a database newer than this binary) stops the service with exit code 6; an
//! unreachable NAS never does.

pub mod actor;
pub mod query;
pub mod sql;
pub mod status;
pub mod watermark;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::data_query::system::SystemQueryResult;
use kunlun_common::data_query::DataQuery;
use kunlun_common::redundant_tcp_server::{AckCommitter, InboundPayload};
use kunlun_common::system_store::{NotReady, WriteReply};
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_db::buffer::{BufferDb, Primary};
use kunlun_db::migrate::MigrationError;
use kunlun_db::pool::{now_us, DbCounters, DbHealth, DbPool, Supervisor};
use kunlun_db::{DbBackend, DbTarget, SYSTEM_DB};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::app::DataError;
use crate::config::{DataConfig, SYSTEM_WATERMARK_FILE};
use crate::metrics::DataMetrics;
use actor::{Actor, OpenPlan};
use status::{SharedStatus, SystemStoreSnapshot};

/// Requests queued for the task; with kunlun-system's window of one write the queue stays short.
pub const REQUEST_QUEUE: usize = 256;

/// Reply text of a request from a source outside `[system_store] allowed_peers`.
pub const PEER_NOT_ALLOWED_TEXT: &str = "peer not allowed";
/// Reply text of a K28 request while `[system_store] enabled = false`.
pub const DISABLED_TEXT: &str = "the system store is disabled ([system_store] enabled = false)";

/// Settings of the store's task, taken from `[system_store]`.
#[derive(Debug, Clone)]
pub struct SystemStoreSettings {
    /// Source allow-list; empty allows every source.
    pub allowed_peers: Vec<IpAddr>,
    /// A NAS step without an answer for this long goes to the buffer.
    pub nas_write_timeout: Duration,
    /// How long the start waits for the NAS.
    pub start_wait: Duration,
    /// Interval of NAS probes while buffering.
    pub probe_interval: Duration,
    /// Write sets per replay transaction.
    pub replay_batch: usize,
    /// Pause after a failed check or a refused replay.
    pub check_retry: Duration,
    /// Buffering longer than this logs one error.
    pub alert_after: Duration,
    /// Largest K28 request.
    pub max_write_set_bytes: usize,
    /// Time a query may take.
    pub query_timeout: Duration,
    /// The watermark file.
    pub watermark_path: PathBuf,
}

impl SystemStoreSettings {
    /// Settings for `cfg`.
    pub fn from_config(cfg: &DataConfig) -> Self {
        let s = &cfg.system_store;
        let ms = |v: u64| Duration::from_millis(v.max(1));
        Self {
            allowed_peers: s.allowed_peers.clone(),
            nas_write_timeout: ms(s.nas_write_timeout_ms),
            start_wait: ms(s.start_wait_ms),
            probe_interval: ms(s.probe_interval_ms),
            replay_batch: s.replay_batch.max(1),
            check_retry: ms(s.check_retry_ms),
            alert_after: ms(s.alert_after_ms),
            max_write_set_bytes: s.max_write_set_bytes,
            query_timeout: ms(s.query_timeout_ms),
            watermark_path: cfg.data.data_dir.join(SYSTEM_WATERMARK_FILE),
        }
    }
}

/// What a request asks.
pub enum RequestKind {
    /// A K28 payload (`[0x18][JSON]`).
    Store(Bytes),
    /// A decoded `system_*` query.
    Query(DataQuery),
}

/// Where the answer goes.
pub enum Reply {
    /// Back on the channel the request came on, with the envelope acknowledgment.
    Channel {
        /// Committer of the channel.
        committer: Arc<AckCommitter>,
        /// Envelope sequence number of the request.
        seq: u64,
    },
    /// To a caller in this process.
    Direct(oneshot::Sender<(u8, Vec<u8>)>),
}

/// One request to the task.
pub struct Request {
    /// What it asks.
    pub kind: RequestKind,
    /// Its source.
    pub peer: SocketAddr,
    /// Where the answer goes.
    pub reply: Reply,
}

/// Handle to the system store; clones share it.
#[derive(Clone)]
pub struct SystemStore {
    tx: Option<mpsc::Sender<Request>>,
    shared: Arc<SharedStatus>,
    metrics: Arc<DataMetrics>,
}

impl std::fmt::Debug for SystemStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.snapshot();
        f.debug_struct("SystemStore")
            .field("enabled", &s.enabled)
            .field("mode", &s.mode)
            .finish()
    }
}

/// The NAS connection supervisor's task: the pool when stopped, or why the schema is unusable.
pub type SupervisorTask = JoinHandle<Result<Option<DbPool>, MigrationError>>;

/// How the store's task runs, for shutdown and for fatal errors.
pub struct SystemStoreRuntime {
    task: Option<JoinHandle<()>>,
    stop: watch::Sender<bool>,
    supervisor: Option<SupervisorTask>,
    supervisor_stop: Option<watch::Sender<bool>>,
    fatal: watch::Receiver<Option<String>>,
}

/// Where the store keeps the system domain.
pub enum Backing {
    /// A local SQLite primary.
    Sqlite {
        /// Target of the file.
        target: DbTarget,
        /// Its settings.
        cfg: kunlun_db::DatabaseConfig,
    },
    /// The NAS primary with a local buffer.
    Nas {
        /// The NAS.
        primary: Primary,
        /// Redacted target of the NAS, for views.
        target: String,
        /// The buffer file.
        buffer: BufferDb,
    },
}

impl SystemStore {
    /// A store that answers every K28 request with [`DISABLED_TEXT`].
    pub fn disabled(metrics: Arc<DataMetrics>) -> Self {
        Self {
            tx: None,
            shared: SharedStatus::new(false, DbBackend::Sqlite, String::new(), None, now_us()),
            metrics,
        }
    }

    /// Start the store of `cfg`: with `[system_store.database] backend = "mysql"` the NAS
    /// connection supervisor (reconnecting every `probe_interval_ms`) and the buffer, otherwise
    /// the local SQLite primary. Fails only on invalid connection settings.
    pub fn start(cfg: &DataConfig, metrics: Arc<DataMetrics>) -> Result<(Self, SystemStoreRuntime), DataError> {
        if !cfg.system_store.enabled {
            info!("data.system: disabled");
            let (stop, _) = watch::channel(false);
            let (_, fatal) = watch::channel(None);
            return Ok((
                Self::disabled(metrics),
                SystemStoreRuntime {
                    task: None,
                    stop,
                    supervisor: None,
                    supervisor_stop: None,
                    fatal,
                },
            ));
        }
        let settings = SystemStoreSettings::from_config(cfg);
        let mut db = cfg.system_store.database.connection(&cfg.data.data_dir);
        let describe = |e: kunlun_db::DbError| {
            DataError::Config(format!(
                "[system_store.database]: {}",
                e.describe_for(db.backend, &SYSTEM_DB)
            ))
        };
        match db.backend {
            DbBackend::Sqlite => {
                let target = DbTarget::from_config(&db).map_err(describe)?.with_names(&SYSTEM_DB);
                Ok(Self::start_with(
                    settings,
                    Backing::Sqlite { target, cfg: db },
                    metrics,
                    None,
                ))
            }
            DbBackend::MySql => {
                let probe = cfg.system_store.probe_interval_ms.max(1);
                db.connect_retry_initial_ms = probe;
                db.connect_retry_max_ms = probe;
                let target = DbTarget::from_config(&db).map_err(describe)?.with_names(&SYSTEM_DB);
                let bcfg = kunlun_db::DatabaseConfig {
                    backend: DbBackend::Sqlite,
                    sqlite_path: cfg.system_store.buffer_file(&cfg.data.data_dir),
                    run_migrations: true,
                    ..db.clone()
                };
                let btarget = DbTarget::from_config(&bcfg).map_err(describe)?.with_names(&SYSTEM_DB);
                let schema = kunlun_system_schema::migrations::schema();
                let health = DbHealth::new(&target);
                let (sup_stop, sup_rx) = watch::channel(false);
                let redacted = target.redacted().to_string();
                let sup = tokio::spawn(
                    Supervisor::new(
                        target,
                        db,
                        health.clone(),
                        schema.clone(),
                        Arc::new(DbCounters::default()),
                    )
                    .run(sup_rx),
                );
                let backing = Backing::Nas {
                    primary: Primary::Remote(health.pool_handle()),
                    target: redacted,
                    buffer: BufferDb::new(btarget, bcfg, schema),
                };
                Ok(Self::start_with(settings, backing, metrics, Some((sup, sup_stop))))
            }
        }
    }

    /// Start the store's task on `backing`; `supervisor` is the NAS connection supervisor, when
    /// one runs (its stop on an unusable schema is fatal).
    pub fn start_with(
        settings: SystemStoreSettings,
        backing: Backing,
        metrics: Arc<DataMetrics>,
        supervisor: Option<(SupervisorTask, watch::Sender<bool>)>,
    ) -> (Self, SystemStoreRuntime) {
        let (plan, shared) = match backing {
            Backing::Sqlite { target, cfg } => {
                let shared = SharedStatus::new(true, DbBackend::Sqlite, target.redacted().to_string(), None, now_us());
                (OpenPlan::Local { target, cfg }, shared)
            }
            Backing::Nas {
                primary,
                target,
                buffer,
            } => {
                let shared = SharedStatus::new(
                    true,
                    DbBackend::MySql,
                    target,
                    Some(buffer.path().display().to_string()),
                    now_us(),
                );
                (OpenPlan::Nas { primary, buffer }, shared)
            }
        };
        let (tx, rx) = mpsc::channel(REQUEST_QUEUE);
        let (stop, stop_rx) = watch::channel(false);
        let (fatal_tx, fatal) = watch::channel(None);
        let actor = Actor::new(settings, plan, rx, shared.clone(), metrics.clone(), fatal_tx);
        let task = tokio::spawn(actor.run(stop_rx));
        let (supervisor, supervisor_stop) = match supervisor {
            Some((h, s)) => (Some(h), Some(s)),
            None => (None, None),
        };
        (
            Self {
                tx: Some(tx),
                shared,
                metrics,
            },
            SystemStoreRuntime {
                task: Some(task),
                stop,
                supervisor,
                supervisor_stop,
                fatal,
            },
        )
    }

    /// Whether the store serves requests (`[system_store] enabled`).
    pub fn is_enabled(&self) -> bool {
        self.tx.is_some()
    }

    /// The store's state.
    pub fn snapshot(&self) -> SystemStoreSnapshot {
        self.shared.snapshot()
    }

    /// Take a K28 payload: it is answered (and acknowledged) by the task, so this never waits.
    pub fn submit(&self, inbound: InboundPayload) {
        let reply = Reply::Channel {
            committer: inbound.committer.clone(),
            seq: inbound.seq,
        };
        self.enqueue(Request {
            kind: RequestKind::Store(inbound.payload),
            peer: inbound.peer_addr,
            reply,
        });
    }

    /// Take a decoded `system_*` query; answered by the task.
    pub fn submit_query(&self, inbound: InboundPayload, query: DataQuery) {
        let reply = Reply::Channel {
            committer: inbound.committer.clone(),
            seq: inbound.seq,
        };
        self.enqueue(Request {
            kind: RequestKind::Query(query),
            peer: inbound.peer_addr,
            reply,
        });
    }

    /// Ask the task directly (tools and tests): the reply status and bytes of a K28 payload.
    pub async fn call(&self, payload: Vec<u8>, peer: SocketAddr) -> (u8, Vec<u8>) {
        self.call_kind(RequestKind::Store(Bytes::from(payload)), peer).await
    }

    /// Ask the task directly (tools and tests): the reply status and bytes of a query.
    pub async fn call_query(&self, query: DataQuery, peer: SocketAddr) -> (u8, Vec<u8>) {
        self.call_kind(RequestKind::Query(query), peer).await
    }

    async fn call_kind(&self, kind: RequestKind, peer: SocketAddr) -> (u8, Vec<u8>) {
        let (tx, rx) = oneshot::channel();
        self.enqueue(Request {
            kind,
            peer,
            reply: Reply::Direct(tx),
        });
        rx.await.unwrap_or((STATUS_ERR, b"the system store stopped".to_vec()))
    }

    fn enqueue(&self, req: Request) {
        let Some(tx) = &self.tx else {
            let bytes = match &req.kind {
                RequestKind::Store(_) => DISABLED_TEXT.as_bytes().to_vec(),
                RequestKind::Query(q) => query::refusal(q, SystemQueryResult::Unavailable, DISABLED_TEXT),
            };
            let status = if matches!(req.kind, RequestKind::Store(_)) {
                STATUS_ERR
            } else {
                STATUS_OK
            };
            tokio::spawn(req.reply.send(status, bytes));
            return;
        };
        if let Err(e) = tx.try_send(req) {
            let req = match e {
                mpsc::error::TrySendError::Full(r) | mpsc::error::TrySendError::Closed(r) => r,
            };
            warn!("data.system: queue.full peer=\"{}\"", req.peer);
            let bytes = match &req.kind {
                RequestKind::Store(_) => serde_json::to_vec(&WriteReply::NotReady(NotReady {
                    detail: "the system store is busy".into(),
                }))
                .unwrap_or_default(),
                RequestKind::Query(q) => query::refusal(q, SystemQueryResult::Unavailable, "the system store is busy"),
            };
            if let RequestKind::Query(q) = &req.kind {
                self.metrics
                    .system_store
                    .query(q.kind_name(), SystemQueryResult::Unavailable);
            }
            tokio::spawn(req.reply.send(STATUS_OK, bytes));
        }
    }
}

impl SystemStoreRuntime {
    /// Resolves with the reason when the store cannot run (a schema it cannot use); never
    /// resolves otherwise.
    pub async fn failed(&mut self) -> String {
        loop {
            let done = {
                let fatal = &mut self.fatal;
                let sup = &mut self.supervisor;
                tokio::select! {
                    r = async { fatal.wait_for(Option::is_some).await.map(|v| v.clone()) } => {
                        return match r {
                            Ok(v) => v.unwrap_or_default(),
                            Err(_) => std::future::pending::<String>().await,
                        };
                    }
                    r = async {
                        match sup.as_mut() {
                            Some(h) => h.await,
                            None => std::future::pending().await,
                        }
                    } => r,
                }
            };
            self.supervisor = None;
            match done {
                Ok(Err(e)) => {
                    return format!("NAS kunlun_system: {e}");
                }
                Err(e) => {
                    return format!("NAS kunlun_system supervisor: {e}");
                }
                Ok(Ok(_)) => {}
            }
        }
    }

    /// Stop the task and the NAS supervisor within `budget`, closing the pools.
    pub async fn close(mut self, budget: Duration) {
        let _ = self.stop.send(true);
        if let Some(mut t) = self.task.take() {
            if tokio::time::timeout(budget, &mut t).await.is_err() {
                warn!("data.system: stop.timeout ms={}", budget.as_millis());
                t.abort();
            }
        }
        if let Some(s) = &self.supervisor_stop {
            let _ = s.send(true);
        }
        if let Some(sup) = self.supervisor.take() {
            if let Ok(Ok(Ok(Some(pool)))) = tokio::time::timeout(budget, sup).await {
                pool.close().await;
            }
        }
    }
}
