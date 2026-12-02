//! kunlun-data: data service.
//!
//! kunlun-data is the only service that connects to the shared `kunlun` database (logs, audit,
//! positions) and to the system domain's database `kunlun_system` (users, funds, accounts,
//! the fund bank ledger, directory publications), which it keeps for kunlun-system. Other
//! services send it data or queries over envelope TCP and never open a connection to those
//! databases themselves; the market-data database `kunlun_quote` belongs to
//! kunlun-quote, and kunlun-data only reads its bars and its instrument master (read-only, for bar
//! and instrument queries). The backend is
//! chosen at run time from `[database] backend` (`mysql` or `sqlite`), and every statement goes
//! through sqlx `AnyPool`s.
//!
//! ```text
//! startup ─► admin HTTP (/health /ready /metrics)
//!         ├► K11 intake :9110 ─► intake worker ─► writer queue ─► writer ─► log_event / audit_event
//!         │      │                                                  │ (uses the pool only while ready)
//!         │      │                              database failing ──┴► spool ({data_dir}/spool)
//!         │      ├► 0x11 data queries (K23, K12) ─► query tasks ─► bar and instrument stores (quote_*, read-only)
//!         │      └► 0x18 K28 write sets and 0x11 system_* queries (kunlun-system) ─► system store task
//!         │                                     └► NAS kunlun_system ⇄ SQLite buffer, or a local SQLite file
//!         ├► spool replayer: database ready ─► spool files ─► log_event / audit_event
//!         ├► retention: old rows (batched), SQLite vacuum, old dead-letter directories
//!         └► database supervisor
//!              connect (exponential backoff, degraded until connected)
//!              → migrations (apply, or only verify when run_migrations = false)
//!              → ready ─► periodic health check ─► disconnected ─► reconnect ─┐
//!                 ▲                                                            │
//!                 └──────────────────── migrations re-checked ◄────────────────┘
//! ```
//!
//! An unreachable database never stops the process: it keeps running, `/ready` answers 503 with
//! the reason, the supervisor keeps reconnecting, and the writer puts batches into the local spool
//! (and acknowledges them) until the database is back; the spool is replayed then. Only a full
//! spool holds acknowledgments, which pushes back to the senders. A migration that fails, or an
//! applied migration whose checksum differs from the embedded file, stops the process with exit
//! code 6, so the service never runs against a schema it does not understand.
//!
//! Modules:
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`app`] | Startup, shutdown, command line, and exit codes |
//! | [`config`] | `data.toml` structure and validation |
//! | [`db`] | Backend selection, connection URL, pool, SQL dialect, migrations, `db-check` |
//! | [`store`] | Model layer: one trait plus SQL implementation per domain, and [`store::StoreError`] |
//! | [`log`] | K11 log and audit intake: listener, intake worker, batch writer, spool and replay, retention, dead-letter file |
//! | [`query`] | `0x11` data queries (K23 from the gateway): bar pages read from kunlun-quote's bar store, apart from the intake |
//! | [`system_store`] | The system domain's database for kunlun-system: K28 write sets (`0x18`) and the `system_*` queries, NAS primary with a local SQLite buffer, replay, fencing |
//! | [`admin`] | `/health`, `/ready`, `/metrics` |
//! | [`metrics`] | Counters |

pub mod admin;
pub mod app;
pub mod config;
pub mod db;
pub mod log;
pub mod metrics;
pub mod query;
pub mod store;
pub mod system_store;

/// Role label (8 characters) used by this service on envelope handshakes and system connections.
pub const ROLE: &str = "data    ";

/// Service name used in logs and on system connections.
pub const SERVICE_NAME: &str = "kunlun-data";
