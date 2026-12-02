//! `data.toml` configuration.
//!
//! Every section has defaults; missing sections or fields always fall back to defaults. Unknown
//! fields are rejected outright, so a typo cannot silently apply a default. Connection settings
//! come from `.env` through `${KUNLUN_DB_*}` references (see `.env.example`); pool sizes and
//! timeouts stay in this file.
//!
//! ```toml
//! [data]
//! data_dir = "./data/data"
//!
//! [database]
//! backend = "mysql"                 # or "sqlite"
//! host = "127.0.0.1"
//! port = 3306
//! name = "kunlun"
//! user = "kunlun"
//! password = "${KUNLUN_DB_PASSWORD}"
//! ssl_mode = "required"
//! sqlite_path = "./data/data/kunlun.sqlite3"
//! run_migrations = true
//!
//! [ingest]
//! bind = "127.0.0.1:9110"
//!
//! [query]                           # 0x11 data queries (K23 from the gateway)
//! enabled = true
//! max_concurrent = 4
//! timeout_ms = 5000
//!
//! [bars]                            # where A-share bar queries read
//! source = "none"                   # or "mysql_cross_db", "sqlite_file"
//! database = "kunlun_quote"
//! sqlite_path = "./data/quote/quote.sqlite3"
//! required_schema_version = 2
//!
//! [instruments]                     # where the A-share instrument master is read
//! source = "none"                   # or "mysql_cross_db", "sqlite_file"
//! database = "kunlun_quote"
//! sqlite_path = "./data/quote/quote.sqlite3"
//! required_schema_version = 4
//! max_rows = 2000
//!
//! [admin]
//! bind = "127.0.0.1:9111"
//!
//! [system_store]                    # K28 write sets and system_* queries of kunlun-system
//! enabled = true
//! allowed_peers = ["127.0.0.1", "::1"]
//! buffer_path = "./data/data/system-buffer.sqlite3"
//!
//! [system_store.database]           # kunlun_system; only kunlun-data reads KUNLUN_SYSTEM_DB_*
//! backend = "sqlite"                # or "mysql" (the NAS, with the buffer above)
//! name = "kunlun_system"
//! user = "kunlun_sys"
//! password = "${KUNLUN_SYSTEM_DB_PASSWORD:-}"
//! sqlite_path = "./data/data/system.sqlite3"
//!
//! [redundant_channel.overrides.data_log]
//! ack_model = "cumulative"
//! ```
//!
//! `[ingest]` and `[writer]` configure the K11 log and audit intake and the K17 position intake
//! (one listener, one batch writer), `[spool]` the local files that take batches while the
//! database is unavailable, and `[retention]` the deletion of old rows and old dead-letter files
//! (see [`crate::log`]). `[query]`, `[bars]` and `[instruments]` configure the data queries that
//! share the listener (see [`crate::query`]). `[system_store]` configures the system store of kunlun-system on the
//! same listener and its own database (see [`crate::system_store`]).

use std::net::IpAddr;
use std::path::PathBuf;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::data_query::instrument::INSTRUMENTS_MAX_LIMIT;
use kunlun_common::logging::LoggingConfig;
use kunlun_common::redundant_channel_config::RedundantChannelTomlRoot;
use serde::Deserialize;

pub use kunlun_db::config::{DatabaseConfig, DbBackend, Password, SslMode};

use kunlun_common::system_store::MAX_WRITE_SET_BYTES;
use kunlun_db::SYSTEM_DB;

/// Label of the K11 log and audit intake channel in `[redundant_channel.overrides]`.
pub const LABEL_LOG: &str = "data_log";
/// Label of kunlun-system's channel to the system store (K28 write sets and K12 `system_*`
/// queries) in `[redundant_channel.overrides]`. It shares the K11 listener.
pub const LABEL_SYSTEM_STORE: &str = "system_store";

/// Largest `[system_store] max_write_set_bytes`: the envelope payload limit.
pub const MAX_WRITE_SET_BYTES_LIMIT: usize = 64 * 1024 * 1024;

/// Watermark file of the system store under `[data] data_dir`: the newest sequence the NAS was
/// seen to hold and the newest writer epoch.
pub const SYSTEM_WATERMARK_FILE: &str = "system-store-watermark.json";
/// Default buffer file of the system store under `[data] data_dir`.
pub const SYSTEM_BUFFER_FILE: &str = "system-buffer.sqlite3";
/// Default SQLite primary of the system store under `[data] data_dir`.
pub const SYSTEM_SQLITE_FILE: &str = "system.sqlite3";
/// Label of the K12 query channel in `[redundant_channel.overrides]`.
pub const LABEL_QUERY: &str = "data_query";
/// Label of the K17 channel on which kunlun-position sends its records, in
/// `[redundant_channel.overrides]`. It shares the K11 listener, whose acknowledgment batching
/// follows the `data_log` settings.
pub const LABEL_POSITION: &str = "position_data";

/// Largest `[ingest] max_text_bytes`: what a MySQL `MEDIUMTEXT` column holds.
pub const MAX_TEXT_BYTES_LIMIT: usize = 16_777_215;

/// Largest value of the `[retention] *_days` fields (100 years).
pub const MAX_RETENTION_DAYS: u32 = 36_500;

/// Largest `[query] max_concurrent`.
pub const MAX_QUERY_CONCURRENCY: usize = 64;

/// The whole `data.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataConfig {
    /// Shared service-level settings
    pub data: DataSection,
    /// Logging
    pub logging: LoggingConfig,
    /// Database connection, pool, and migrations
    pub database: DatabaseConfig,
    /// K11 and K12 listener
    pub ingest: IngestConfig,
    /// Batch writer
    pub writer: WriterConfig,
    /// Local spool while the database is unavailable
    pub spool: SpoolConfig,
    /// Data retention
    pub retention: RetentionConfig,
    /// Data queries on the listener
    pub query: QueryConfig,
    /// Where bar queries read
    pub bars: BarsConfig,
    /// Where instrument master queries read
    pub instruments: InstrumentsConfig,
    /// Administration HTTP interface
    pub admin: AdminConfig,
    /// The system store of kunlun-system (K28 and `system_*` queries)
    pub system_store: SystemStoreConfig,
    /// Shutdown flow
    pub shutdown: ShutdownConfig,
    /// Reliable channel parameters (defaults + per-label overrides)
    pub redundant_channel: RedundantChannelTomlRoot,
}

/// `[data]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataSection {
    /// Root directory for local files (spool, dead-letter, and the default SQLite file); created
    /// at startup
    pub data_dir: PathBuf,
    /// Interval (milliseconds) at which counters are written to the log; 0 disables output
    pub metrics_interval_ms: u64,
}

impl Default for DataSection {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data/data"),
            metrics_interval_ms: 10_000,
        }
    }
}

/// `[ingest]`: K11 log and audit intake, sharing its listener with K12 queries.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IngestConfig {
    /// Listener address; use `0.0.0.0` together with `allowed_peers` to accept other hosts
    pub bind: String,
    /// Source IPs allowed to connect; an empty list means no restriction
    pub allowed_peers: Vec<IpAddr>,
    /// Capacity (rows) of the queue between intake and the writer; when full, intake waits and
    /// the senders see backpressure
    pub queue_capacity_rows: usize,
    /// Longer `text` values are truncated to this many bytes and flagged
    pub max_text_bytes: usize,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9110".to_string(),
            allowed_peers: Vec::new(),
            queue_capacity_rows: 65_536,
            max_text_bytes: 65_536,
        }
    }
}

/// `[writer]`: batched inserts.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WriterConfig {
    /// Maximum rows per insert transaction
    pub batch_max_rows: usize,
    /// Flush a partial batch after this many milliseconds
    pub flush_interval_ms: u64,
    /// Retry time (milliseconds) for a transient failure. After it the batch goes to the spool
    /// and is acknowledged, and later batches go there after a single failed attempt until the
    /// database is back. Without a spool (or with a full one) the writer reports `holding` on
    /// `/ready` instead; acknowledgments stay held and retries continue
    pub max_retry_ms: u64,
    /// Drop rows whose `(boot_id, seq)` already exists
    pub dedup: bool,
}

impl Default for WriterConfig {
    fn default() -> Self {
        Self {
            batch_max_rows: 500,
            flush_interval_ms: 200,
            max_retry_ms: 5_000,
            dedup: true,
        }
    }
}

/// `[spool]`: local JSONL files (`{data_dir}/spool`) used while the database is unavailable.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpoolConfig {
    /// Whether batches that cannot be written are spooled; files left from an earlier run are
    /// replayed either way
    pub enabled: bool,
    /// Size cap (bytes) of all spool files together; when reached, intake stops acknowledging
    /// instead of growing further. A writer batch is spooled whole or not at all, so the cap must
    /// be far larger than one batch (`[writer] batch_max_rows` rows)
    pub max_bytes: u64,
    /// Rows per insert transaction while replaying the spool
    pub replay_batch_rows: usize,
}

impl Default for SpoolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_bytes: 1_073_741_824,
            replay_batch_rows: 1_000,
        }
    }
}

/// `[retention]`: deletion of old rows and old dead-letter files.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetentionConfig {
    /// Days of `log_event` rows to keep (by `ts_us`); 0 keeps everything
    pub log_days: u32,
    /// Days of `audit_event` rows to keep (by `ts_us`); 0 keeps everything
    pub audit_days: u32,
    /// Days of dead-letter directories (`{data_dir}/dead-letter/YYYYMMDD`) to keep; 0 keeps
    /// everything
    pub dead_letter_days: u32,
    /// Days of `position_pnl_history` samples to keep (by `as_of_us`); 0 keeps everything. The
    /// other position tables are never deleted by retention
    pub position_history_days: u32,
    /// Interval (milliseconds) between purge runs
    pub purge_interval_ms: u64,
    /// Rows deleted per statement, so that a purge never holds long locks
    pub purge_batch_rows: u32,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            log_days: 30,
            audit_days: 0,
            dead_letter_days: 30,
            position_history_days: 90,
            purge_interval_ms: 3_600_000,
            purge_batch_rows: 10_000,
        }
    }
}

/// `[query]`: `0x11` data queries (K23 from the gateway) on the `[ingest]` listener, answered
/// apart from the log intake.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueryConfig {
    /// Answer data queries; when `false` every query gets an error reply
    pub enabled: bool,
    /// Queries running at once; more wait for a turn within `timeout_ms`
    pub max_concurrent: usize,
    /// Time (milliseconds) a query may take from arrival to answer, waiting included; a query
    /// over it is answered as unavailable
    pub timeout_ms: u64,
}

impl Default for QueryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_concurrent: 4,
            timeout_ms: 5_000,
        }
    }
}

/// Where bar queries read the bars kunlun-quote stores (`quote_cna_bar`); `[instruments] source`
/// takes the same values for kunlun-quote's instrument master.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarsSource {
    /// No bar store: every bar query is answered as unavailable.
    None,
    /// The quote database on the same MySQL instance as this service's database, read through
    /// this service's own connection with a read-only grant (`database.quote_cna_bar`).
    MysqlCrossDb,
    /// kunlun-quote's SQLite file on this host, opened read-only.
    SqliteFile,
}

impl BarsSource {
    /// Name used in configuration and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            BarsSource::None => "none",
            BarsSource::MysqlCrossDb => "mysql_cross_db",
            BarsSource::SqliteFile => "sqlite_file",
        }
    }
}

/// `[bars]`: the bar store of bar queries.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BarsConfig {
    /// Where the bars are read
    pub source: BarsSource,
    /// The quote database read with `mysql_cross_db`
    pub database: String,
    /// kunlun-quote's SQLite file read with `sqlite_file` (relative to the working directory)
    pub sqlite_path: PathBuf,
    /// Lowest version of kunlun-quote's schema (its migration bookkeeping table) the queries
    /// understand; an older or missing schema makes the store unavailable
    pub required_schema_version: i64,
    /// kunlun-quote's migration bookkeeping table
    pub migrations_table: String,
}

impl Default for BarsConfig {
    fn default() -> Self {
        Self {
            source: BarsSource::None,
            database: "kunlun_quote".to_string(),
            sqlite_path: PathBuf::from("./data/quote/quote.sqlite3"),
            required_schema_version: 2,
            migrations_table: "_quote_migrations".to_string(),
        }
    }
}

/// `[instruments]`: the store of the instrument master queries (`cna_instrument_days`,
/// `cna_instruments`): kunlun-quote's `quote_instrument_day` and `quote_cna_instrument`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InstrumentsConfig {
    /// Where the instrument master is read (the same choices as `[bars] source`)
    pub source: BarsSource,
    /// The quote database read with `mysql_cross_db`
    pub database: String,
    /// kunlun-quote's SQLite file read with `sqlite_file` (relative to the working directory)
    pub sqlite_path: PathBuf,
    /// Lowest version of kunlun-quote's schema the queries understand (its instrument tables
    /// exist from version 4 on); an older or missing schema makes the store unavailable
    pub required_schema_version: i64,
    /// kunlun-quote's migration bookkeeping table
    pub migrations_table: String,
    /// Most rows of one page
    pub max_rows: u32,
}

impl Default for InstrumentsConfig {
    fn default() -> Self {
        Self {
            source: BarsSource::None,
            database: "kunlun_quote".to_string(),
            sqlite_path: PathBuf::from("./data/quote/quote.sqlite3"),
            required_schema_version: 4,
            migrations_table: "_quote_migrations".to_string(),
            max_rows: INSTRUMENTS_MAX_LIMIT,
        }
    }
}

impl InstrumentsConfig {
    fn validate(&self) -> Result<(), String> {
        if !is_sql_identifier(&self.database) {
            return Err("[instruments] database must be a plain name (letters, digits, _)".into());
        }
        if !is_sql_identifier(&self.migrations_table) {
            return Err("[instruments] migrations_table must be a plain name (letters, digits, _)".into());
        }
        if self.source == BarsSource::SqliteFile && self.sqlite_path.as_os_str().is_empty() {
            return Err("[instruments] sqlite_path must not be empty with source = \"sqlite_file\"".into());
        }
        if self.required_schema_version < 1 {
            return Err("[instruments] required_schema_version must be at least 1".into());
        }
        if !(1..=INSTRUMENTS_MAX_LIMIT).contains(&self.max_rows) {
            return Err(format!("[instruments] max_rows must be in 1..={INSTRUMENTS_MAX_LIMIT}"));
        }
        Ok(())
    }
}

/// Whether `s` is a plain SQL identifier (letters, digits, `_`; at most 64 characters), safe to
/// put into a statement.
pub fn is_sql_identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `[admin]`: administration HTTP interface.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminConfig {
    /// Listener address; keep it on loopback
    pub bind: String,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9111".to_string(),
        }
    }
}

/// `[system_store]`: the system domain's store, written by kunlun-system over K28 (`0x18`) and
/// read with the `system_*` data queries (`0x11`), both on the `[ingest]` listener.
///
/// With `[system_store.database] backend = "mysql"` the NAS database is the primary and a local
/// SQLite buffer (`buffer_path`) takes the write sets while it is unreachable; with `sqlite` a
/// local SQLite file is the primary and there is no buffer.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SystemStoreConfig {
    /// Serve K28 and the `system_*` queries; when `false` they get error replies
    pub enabled: bool,
    /// Source IPs allowed to use the store (kunlun-system runs on this host); an empty list
    /// means no restriction
    pub allowed_peers: Vec<IpAddr>,
    /// SQLite buffer of the MySQL primary; empty means `{data_dir}/system-buffer.sqlite3`
    pub buffer_path: PathBuf,
    /// A NAS commit without an answer for this long (milliseconds) goes to the buffer instead
    pub nas_write_timeout_ms: u64,
    /// At start, how long (milliseconds) the store waits for the NAS before it buffers
    pub start_wait_ms: u64,
    /// Interval (milliseconds) between NAS probes while buffering, and between reconnects
    pub probe_interval_ms: u64,
    /// Write sets per NAS transaction while the buffer is replayed
    pub replay_batch: usize,
    /// Pause (milliseconds) after a failed storage check or a write set the NAS refused, before
    /// the replay and the check run again
    pub check_retry_ms: u64,
    /// Buffering longer than this (milliseconds) logs one error
    pub alert_after_ms: u64,
    /// Largest K28 request (bytes); a larger write set is refused (9203)
    pub max_write_set_bytes: usize,
    /// Time (milliseconds) a `system_*` query may take; a slower one is answered as unavailable
    pub query_timeout_ms: u64,
    /// The database
    pub database: SystemDatabaseConfig,
}

impl Default for SystemStoreConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_peers: vec![
                IpAddr::from([127, 0, 0, 1]),
                IpAddr::from(std::net::Ipv6Addr::LOCALHOST),
            ],
            buffer_path: PathBuf::new(),
            nas_write_timeout_ms: 3_000,
            start_wait_ms: 5_000,
            probe_interval_ms: 5_000,
            replay_batch: 50,
            check_retry_ms: 60_000,
            alert_after_ms: 1_800_000,
            max_write_set_bytes: MAX_WRITE_SET_BYTES,
            query_timeout_ms: 4_000,
            database: SystemDatabaseConfig::default(),
        }
    }
}

impl SystemStoreConfig {
    /// The buffer file for `data_dir`.
    pub fn buffer_file(&self, data_dir: &std::path::Path) -> PathBuf {
        if self.buffer_path.as_os_str().is_empty() {
            data_dir.join(SYSTEM_BUFFER_FILE)
        } else {
            self.buffer_path.clone()
        }
    }

    fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        for (name, v) in [
            ("nas_write_timeout_ms", self.nas_write_timeout_ms),
            ("start_wait_ms", self.start_wait_ms),
            ("probe_interval_ms", self.probe_interval_ms),
            ("check_retry_ms", self.check_retry_ms),
            ("alert_after_ms", self.alert_after_ms),
            ("query_timeout_ms", self.query_timeout_ms),
        ] {
            if v == 0 {
                return Err(format!("[system_store] {name} must be greater than zero"));
            }
        }
        if self.replay_batch == 0 {
            return Err("[system_store] replay_batch must be greater than zero".into());
        }
        if !(1..=MAX_WRITE_SET_BYTES_LIMIT).contains(&self.max_write_set_bytes) {
            return Err(format!(
                "[system_store] max_write_set_bytes must be in 1..={MAX_WRITE_SET_BYTES_LIMIT}"
            ));
        }
        self.database
            .connection(std::path::Path::new("."))
            .validate_for(&SYSTEM_DB, "[system_store.database]")
    }
}

/// `[system_store.database]`: the system domain's database `kunlun_system`. The connection
/// settings come from `KUNLUN_SYSTEM_DB_*`, which only kunlun-data reads; the NAS account
/// (`kunlun_sys`) has rights on `kunlun_system` only.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SystemDatabaseConfig {
    /// `sqlite` (default: a local primary, no NAS) or `mysql` (the NAS, with the buffer)
    pub backend: DbBackend,
    /// MySQL host
    pub host: String,
    /// MySQL port
    pub port: u16,
    /// MySQL database
    pub name: String,
    /// MySQL user
    pub user: String,
    /// MySQL password; required for the MySQL backend
    pub password: Password,
    /// MySQL connection encryption
    pub ssl_mode: SslMode,
    /// SQLite primary of the `sqlite` backend; empty means `{data_dir}/system.sqlite3`
    pub sqlite_path: PathBuf,
    /// MySQL pool size
    pub max_connections: u32,
    /// Upper bound (milliseconds) for opening a connection, acquiring one, or a health check
    pub acquire_timeout_ms: u64,
    /// Interval (milliseconds) between MySQL health checks while connected
    pub health_check_interval_ms: u64,
    /// Apply pending migrations at startup; `false` only verifies them (exit code 6 when one is
    /// missing)
    pub run_migrations: bool,
}

impl Default for SystemDatabaseConfig {
    fn default() -> Self {
        Self {
            backend: DbBackend::Sqlite,
            host: "127.0.0.1".into(),
            port: 3306,
            name: "kunlun_system".into(),
            user: "kunlun_sys".into(),
            password: Password::default(),
            ssl_mode: SslMode::Required,
            sqlite_path: PathBuf::new(),
            max_connections: 4,
            acquire_timeout_ms: 3_000,
            health_check_interval_ms: 5_000,
            run_migrations: true,
        }
    }
}

impl SystemDatabaseConfig {
    /// Connection settings of the primary for `data_dir` (the default SQLite file lives there).
    pub fn connection(&self, data_dir: &std::path::Path) -> DatabaseConfig {
        let sqlite_path = if self.sqlite_path.as_os_str().is_empty() {
            data_dir.join(SYSTEM_SQLITE_FILE)
        } else {
            self.sqlite_path.clone()
        };
        DatabaseConfig {
            backend: self.backend,
            host: self.host.clone(),
            port: self.port,
            name: self.name.clone(),
            user: self.user.clone(),
            password: self.password.clone(),
            ssl_mode: self.ssl_mode,
            sqlite_path,
            max_connections: self.max_connections,
            acquire_timeout_ms: self.acquire_timeout_ms,
            connect_retry_initial_ms: 500,
            connect_retry_max_ms: 10_000,
            run_migrations: self.run_migrations,
            health_check_interval_ms: self.health_check_interval_ms,
        }
    }
}

impl DataConfig {
    /// Validate configuration values and return the first error.
    pub fn validate(&self) -> Result<(), String> {
        if self.data.data_dir.as_os_str().is_empty() {
            return Err("[data] data_dir must not be empty".into());
        }
        self.database.validate()?;
        if self.ingest.bind.trim().is_empty() {
            return Err("[ingest] bind must not be empty".into());
        }
        if self.ingest.queue_capacity_rows == 0 {
            return Err("[ingest] queue_capacity_rows must be greater than zero".into());
        }
        if self.ingest.max_text_bytes == 0 {
            return Err("[ingest] max_text_bytes must be greater than zero".into());
        }
        if self.ingest.max_text_bytes > MAX_TEXT_BYTES_LIMIT {
            return Err(format!(
                "[ingest] max_text_bytes must not exceed {MAX_TEXT_BYTES_LIMIT} (the MEDIUMTEXT limit)"
            ));
        }
        if self.writer.batch_max_rows == 0 {
            return Err("[writer] batch_max_rows must be greater than zero".into());
        }
        if self.writer.flush_interval_ms == 0 {
            return Err("[writer] flush_interval_ms must be greater than zero".into());
        }
        if self.spool.enabled && self.spool.max_bytes == 0 {
            return Err("[spool] max_bytes must be greater than zero when the spool is enabled".into());
        }
        if self.spool.replay_batch_rows == 0 {
            return Err("[spool] replay_batch_rows must be greater than zero".into());
        }
        for (name, days) in [
            ("log_days", self.retention.log_days),
            ("audit_days", self.retention.audit_days),
            ("dead_letter_days", self.retention.dead_letter_days),
            ("position_history_days", self.retention.position_history_days),
        ] {
            if days > MAX_RETENTION_DAYS {
                return Err(format!(
                    "[retention] {name} must not exceed {MAX_RETENTION_DAYS} (0 keeps everything)"
                ));
            }
        }
        if self.retention.purge_interval_ms == 0 {
            return Err("[retention] purge_interval_ms must be greater than zero".into());
        }
        if self.retention.purge_batch_rows == 0 {
            return Err("[retention] purge_batch_rows must be greater than zero".into());
        }
        if !(1..=MAX_QUERY_CONCURRENCY).contains(&self.query.max_concurrent) {
            return Err(format!("[query] max_concurrent must be in 1..={MAX_QUERY_CONCURRENCY}"));
        }
        if self.query.timeout_ms == 0 {
            return Err("[query] timeout_ms must be greater than zero".into());
        }
        if !is_sql_identifier(&self.bars.database) {
            return Err("[bars] database must be a plain name (letters, digits, _)".into());
        }
        if !is_sql_identifier(&self.bars.migrations_table) {
            return Err("[bars] migrations_table must be a plain name (letters, digits, _)".into());
        }
        if self.bars.source == BarsSource::SqliteFile && self.bars.sqlite_path.as_os_str().is_empty() {
            return Err("[bars] sqlite_path must not be empty with source = \"sqlite_file\"".into());
        }
        if self.bars.required_schema_version < 1 {
            return Err("[bars] required_schema_version must be at least 1".into());
        }
        self.instruments.validate()?;
        if self.admin.bind.trim().is_empty() {
            return Err("[admin] bind must not be empty".into());
        }
        self.system_store.validate()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn parse(text: &str) -> Result<DataConfig, String> {
        kunlun_common::config::parse_toml(text).map_err(|e| e.to_string())
    }

    fn mysql_with_password() -> DataConfig {
        let mut cfg = DataConfig::default();
        cfg.database.password = Password::new("0123456789abcdef");
        cfg
    }

    #[test]
    fn empty_file_uses_defaults() {
        let cfg = parse("").unwrap();
        assert_eq!(cfg.database.backend, DbBackend::MySql);
        assert_eq!(cfg.database.host, "127.0.0.1");
        assert_eq!(cfg.database.port, 3306);
        assert_eq!(cfg.database.ssl_mode, SslMode::Required);
        assert_eq!(cfg.database.sqlite_path, PathBuf::from("./data/data/kunlun.sqlite3"));
        assert!(cfg.database.run_migrations);
        assert_eq!(cfg.ingest.bind, "127.0.0.1:9110");
        assert!(cfg.ingest.allowed_peers.is_empty());
        assert_eq!(cfg.admin.bind, "127.0.0.1:9111");
        assert_eq!(cfg.writer.batch_max_rows, 500);
        assert_eq!(cfg.spool.max_bytes, 1 << 30);
        assert_eq!(cfg.retention.log_days, 30);
        assert_eq!(cfg.retention.audit_days, 0);
        assert_eq!(cfg.retention.dead_letter_days, 30);
        assert_eq!(cfg.retention.position_history_days, 90);
        assert_eq!(cfg.shutdown.grace_ms, 5_000);
        assert!(cfg.query.enabled);
        assert_eq!((cfg.query.max_concurrent, cfg.query.timeout_ms), (4, 5_000));
        assert_eq!(cfg.bars.source, BarsSource::None, "no bar store unless configured");
        assert_eq!(cfg.bars.database, "kunlun_quote");
        assert_eq!(cfg.bars.sqlite_path, PathBuf::from("./data/quote/quote.sqlite3"));
        assert_eq!(
            (cfg.bars.required_schema_version, cfg.bars.migrations_table.as_str()),
            (2, "_quote_migrations")
        );
        let i = &cfg.instruments;
        assert_eq!(i.source, BarsSource::None, "no instrument store unless configured");
        assert_eq!(
            (
                i.database.as_str(),
                i.migrations_table.as_str(),
                i.required_schema_version,
                i.max_rows
            ),
            ("kunlun_quote", "_quote_migrations", 4, 2_000)
        );
        assert_eq!(i.sqlite_path, PathBuf::from("./data/quote/quote.sqlite3"));
        // MySQL without a password is rejected; SQLite needs none.
        assert!(cfg.validate().unwrap_err().contains("KUNLUN_DB_PASSWORD"));
        assert!(mysql_with_password().validate().is_ok());
        let sqlite = parse("[database]\nbackend = \"sqlite\"\n").unwrap();
        assert_eq!(sqlite.database.backend, DbBackend::Sqlite);
        assert!(sqlite.validate().is_ok());
    }

    #[test]
    fn every_section_parses() {
        let text = r#"
[data]
data_dir = "/tmp/data"
metrics_interval_ms = 0

[logging]
level = "debug"

[database]
backend = "mysql"
host = "203.0.113.12"
port = 3307
name = "kunlun_test"
user = "kunlun_test"
password = "abc-DEF_123.~"
ssl_mode = "verify_identity"
sqlite_path = "x.sqlite3"
max_connections = 2
acquire_timeout_ms = 100
connect_retry_initial_ms = 10
connect_retry_max_ms = 20
run_migrations = false
health_check_interval_ms = 50

[ingest]
bind = "0.0.0.0:9110"
allowed_peers = ["127.0.0.1", "::1"]
queue_capacity_rows = 8
max_text_bytes = 16

[writer]
batch_max_rows = 10
flush_interval_ms = 5
max_retry_ms = 7
dedup = false

[spool]
enabled = false
max_bytes = 0
replay_batch_rows = 3

[retention]
log_days = 7
audit_days = 3650
dead_letter_days = 14
position_history_days = 7
purge_interval_ms = 60000
purge_batch_rows = 100

[query]
enabled = false
max_concurrent = 2
timeout_ms = 250

[bars]
source = "sqlite_file"
database = "quote_db"
sqlite_path = "../quote/q.sqlite3"
required_schema_version = 3
migrations_table = "_q_migrations"

[instruments]
source = "mysql_cross_db"
database = "quote_db"
sqlite_path = "../quote/q.sqlite3"
required_schema_version = 5
migrations_table = "_q_migrations"
max_rows = 500

[admin]
bind = "127.0.0.1:0"

[shutdown]
grace_ms = 100
drain_ms = 10

[redundant_channel.overrides.data_log]
ack_model = "cumulative"
ack_batch_size = 64
ack_batch_interval_ms = 20
"#;
        let cfg = parse(text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.data.data_dir, PathBuf::from("/tmp/data"));
        assert_eq!(cfg.logging.level, "debug");
        assert_eq!(cfg.database.port, 3307);
        assert_eq!(cfg.database.password.expose(), "abc-DEF_123.~");
        assert_eq!(cfg.database.ssl_mode, SslMode::VerifyIdentity);
        assert!(!cfg.database.run_migrations);
        assert_eq!(cfg.ingest.allowed_peers.len(), 2);
        assert!(!cfg.writer.dedup);
        assert!(!cfg.spool.enabled);
        assert_eq!(cfg.retention.audit_days, 3650);
        assert_eq!(cfg.retention.dead_letter_days, 14);
        assert_eq!(cfg.retention.position_history_days, 7);
        assert_eq!(cfg.shutdown.drain_ms, 10);
        assert!(!cfg.query.enabled);
        assert_eq!((cfg.query.max_concurrent, cfg.query.timeout_ms), (2, 250));
        assert_eq!(cfg.bars.source, BarsSource::SqliteFile);
        assert_eq!(
            (
                cfg.bars.database.as_str(),
                cfg.bars.required_schema_version,
                cfg.bars.migrations_table.as_str()
            ),
            ("quote_db", 3, "_q_migrations")
        );
        assert_eq!(cfg.bars.sqlite_path, PathBuf::from("../quote/q.sqlite3"));
        let i = &cfg.instruments;
        assert_eq!(
            (i.source, i.database.as_str(), i.required_schema_version, i.max_rows),
            (BarsSource::MysqlCrossDb, "quote_db", 5, 500)
        );
        let log = cfg.redundant_channel.resolve(LABEL_LOG);
        assert_eq!(log.ack_batch_size, 64);
        assert_eq!(log.ack_batch_interval_ms, 20);
    }

    #[test]
    fn unknown_fields_and_values_are_rejected() {
        assert!(parse("[database]\nbackned = \"mysql\"\n").is_err());
        assert!(parse("[datbase]\nbackend = \"mysql\"\n").is_err());
        assert!(parse("[ingest]\nbnid = \"x\"\n").is_err());
        assert!(parse("[spool]\nmax_byte = 1\n").is_err());
        assert!(parse("[database]\nbackend = \"postgres\"\n").is_err());
        assert!(parse("[database]\nbackend = \"MySQL\"\n").is_err());
        assert!(parse("[database]\nssl_mode = \"REQUIRED\"\n").is_err());
        assert!(parse("[database]\nport = 70000\n").is_err());
        assert!(parse("[bars]\nsource = \"mysql\"\n").is_err());
        assert!(parse("[query]\nmax_concurent = 4\n").is_err());
        assert!(parse("[instruments]\nsource = \"file\"\n").is_err());
        assert!(parse("[instruments]\nmax_row = 1\n").is_err());
        for (text, source) in [
            ("none", BarsSource::None),
            ("mysql_cross_db", BarsSource::MysqlCrossDb),
            ("sqlite_file", BarsSource::SqliteFile),
        ] {
            let cfg = parse(&format!("[bars]\nsource = \"{text}\"\n")).unwrap();
            assert_eq!((cfg.bars.source, cfg.bars.source.as_str()), (source, text));
        }
    }

    #[test]
    fn validate_rejects_bad_values() {
        type Mutate = fn(&mut DataConfig);
        let cases: Vec<(Mutate, &str)> = vec![
            (|c: &mut DataConfig| c.database.host = " ".into(), "host"),
            (|c: &mut DataConfig| c.database.host = "db/x".into(), "host"),
            (|c: &mut DataConfig| c.database.port = 0, "port"),
            (|c: &mut DataConfig| c.database.name = String::new(), "name"),
            (|c: &mut DataConfig| c.database.user = String::new(), "user"),
            (
                |c: &mut DataConfig| c.database.password = Password::new("has\"quote"),
                "password may only contain",
            ),
            (
                |c: &mut DataConfig| c.database.password = Password::new("p@ss"),
                "password may only contain",
            ),
            (|c: &mut DataConfig| c.database.max_connections = 0, "max_connections"),
            (
                |c: &mut DataConfig| c.database.acquire_timeout_ms = 0,
                "acquire_timeout_ms",
            ),
            (
                |c: &mut DataConfig| c.database.connect_retry_initial_ms = 0,
                "connect_retry_initial_ms",
            ),
            (
                |c: &mut DataConfig| c.database.connect_retry_max_ms = 1,
                "connect_retry_max_ms",
            ),
            (
                |c: &mut DataConfig| c.database.health_check_interval_ms = 0,
                "health_check_interval_ms",
            ),
            (|c: &mut DataConfig| c.data.data_dir = PathBuf::new(), "data_dir"),
            (|c: &mut DataConfig| c.ingest.bind = String::new(), "[ingest] bind"),
            (
                |c: &mut DataConfig| c.ingest.queue_capacity_rows = 0,
                "queue_capacity_rows",
            ),
            (|c: &mut DataConfig| c.ingest.max_text_bytes = 0, "max_text_bytes"),
            (
                |c: &mut DataConfig| c.ingest.max_text_bytes = MAX_TEXT_BYTES_LIMIT + 1,
                "MEDIUMTEXT",
            ),
            (|c: &mut DataConfig| c.writer.batch_max_rows = 0, "batch_max_rows"),
            (|c: &mut DataConfig| c.spool.max_bytes = 0, "max_bytes"),
            (
                |c: &mut DataConfig| c.retention.purge_batch_rows = 0,
                "purge_batch_rows",
            ),
            (
                |c: &mut DataConfig| c.retention.purge_interval_ms = 0,
                "purge_interval_ms",
            ),
            (
                |c: &mut DataConfig| c.retention.log_days = MAX_RETENTION_DAYS + 1,
                "log_days",
            ),
            (|c: &mut DataConfig| c.retention.audit_days = u32::MAX, "audit_days"),
            (
                |c: &mut DataConfig| c.retention.dead_letter_days = MAX_RETENTION_DAYS + 1,
                "dead_letter_days",
            ),
            (
                |c: &mut DataConfig| c.retention.position_history_days = MAX_RETENTION_DAYS + 1,
                "position_history_days",
            ),
            (|c: &mut DataConfig| c.spool.replay_batch_rows = 0, "replay_batch_rows"),
            (|c: &mut DataConfig| c.admin.bind = String::new(), "[admin] bind"),
            (|c: &mut DataConfig| c.query.max_concurrent = 0, "max_concurrent"),
            (
                |c: &mut DataConfig| c.query.max_concurrent = MAX_QUERY_CONCURRENCY + 1,
                "max_concurrent",
            ),
            (|c: &mut DataConfig| c.query.timeout_ms = 0, "[query] timeout_ms"),
            (
                |c: &mut DataConfig| c.bars.database = "kunlun_quote; DROP TABLE x".into(),
                "[bars] database",
            ),
            (|c: &mut DataConfig| c.bars.database = String::new(), "[bars] database"),
            (
                |c: &mut DataConfig| c.bars.migrations_table = "a.b".into(),
                "migrations_table",
            ),
            (
                |c: &mut DataConfig| c.bars.required_schema_version = 0,
                "required_schema_version",
            ),
            (
                |c: &mut DataConfig| {
                    c.bars.source = BarsSource::SqliteFile;
                    c.bars.sqlite_path = PathBuf::new();
                },
                "[bars] sqlite_path",
            ),
            (
                |c: &mut DataConfig| c.instruments.database = "a b".into(),
                "[instruments] database",
            ),
            (
                |c: &mut DataConfig| c.instruments.migrations_table = String::new(),
                "[instruments] migrations_table",
            ),
            (
                |c: &mut DataConfig| c.instruments.required_schema_version = 0,
                "[instruments] required_schema_version",
            ),
            (
                |c: &mut DataConfig| c.instruments.max_rows = 0,
                "[instruments] max_rows",
            ),
            (
                |c: &mut DataConfig| c.instruments.max_rows = 2_001,
                "[instruments] max_rows",
            ),
            (
                |c: &mut DataConfig| {
                    c.instruments.source = BarsSource::SqliteFile;
                    c.instruments.sqlite_path = PathBuf::new();
                },
                "[instruments] sqlite_path",
            ),
        ];
        for (mutate, needle) in cases {
            let mut cfg = mysql_with_password();
            mutate(&mut cfg);
            let err = cfg.validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
        // Host names, IPv4, and IPv6 literals are all accepted.
        for host in ["db.internal", "203.0.113.12", "::1", "kunlun-mysql"] {
            let mut cfg = mysql_with_password();
            cfg.database.host = host.into();
            cfg.validate().unwrap();
        }
        // SQLite ignores the MySQL fields but needs a file path.
        let mut cfg = DataConfig::default();
        cfg.database.backend = DbBackend::Sqlite;
        cfg.database.host = String::new();
        cfg.validate().unwrap();
        cfg.database.sqlite_path = PathBuf::new();
        assert!(cfg.validate().unwrap_err().contains("sqlite_path"));
    }

    #[test]
    fn system_store_section() {
        let cfg = parse("").unwrap();
        let s = &cfg.system_store;
        assert!(s.enabled);
        assert_eq!(
            s.database.backend,
            DbBackend::Sqlite,
            "a local SQLite primary unless the NAS is configured"
        );
        assert_eq!(
            (s.database.name.as_str(), s.database.user.as_str()),
            ("kunlun_system", "kunlun_sys")
        );
        assert_eq!(s.allowed_peers.len(), 2);
        assert_eq!(s.max_write_set_bytes, MAX_WRITE_SET_BYTES);
        let dir = Path::new("/srv/data");
        assert_eq!(s.buffer_file(dir), dir.join("system-buffer.sqlite3"));
        assert_eq!(s.database.connection(dir).sqlite_path, dir.join("system.sqlite3"));
        mysql_with_password().validate().unwrap();

        let text = r#"
[system_store]
enabled = true
allowed_peers = ["127.0.0.1"]
buffer_path = "b.sqlite3"
nas_write_timeout_ms = 100
start_wait_ms = 200
probe_interval_ms = 300
replay_batch = 7
check_retry_ms = 400
alert_after_ms = 500
max_write_set_bytes = 1024
query_timeout_ms = 600

[system_store.database]
backend = "mysql"
host = "203.0.113.12"
name = "kunlun_system"
user = "kunlun_sys"
password = "abc-DEF_123.~"
sqlite_path = "s.sqlite3"
max_connections = 2
"#;
        let mut cfg: DataConfig = parse(text).unwrap();
        cfg.database.password = Password::new("0123456789abcdef");
        cfg.validate().unwrap();
        let s = &cfg.system_store;
        assert_eq!(
            (s.replay_batch, s.max_write_set_bytes, s.database.backend),
            (7, 1024, DbBackend::MySql)
        );
        assert_eq!(s.buffer_file(dir), PathBuf::from("b.sqlite3"));
        assert_eq!(s.database.connection(dir).sqlite_path, PathBuf::from("s.sqlite3"));
        assert!(format!("{cfg:?}").contains("***") && !format!("{cfg:?}").contains("abc-DEF"));

        assert!(parse("[system_store]\nbufer_path = \"x\"\n").is_err());
        assert!(parse("[system_store.database]\nbackend = \"postgres\"\n").is_err());
        type Mutate = fn(&mut DataConfig);
        let cases: Vec<(Mutate, &str)> = vec![
            (
                |c| c.system_store.database.backend = DbBackend::MySql,
                "KUNLUN_SYSTEM_DB_PASSWORD",
            ),
            (|c| c.system_store.nas_write_timeout_ms = 0, "nas_write_timeout_ms"),
            (|c| c.system_store.replay_batch = 0, "replay_batch"),
            (|c| c.system_store.max_write_set_bytes = 0, "max_write_set_bytes"),
            (
                |c| c.system_store.max_write_set_bytes = MAX_WRITE_SET_BYTES_LIMIT + 1,
                "max_write_set_bytes",
            ),
            (|c| c.system_store.query_timeout_ms = 0, "query_timeout_ms"),
        ];
        for (mutate, needle) in cases {
            let mut cfg = mysql_with_password();
            mutate(&mut cfg);
            let err = cfg.validate().unwrap_err();
            assert!(
                err.contains(needle) && err.contains("[system_store"),
                "expected \"{needle}\" in \"{err}\""
            );
        }
        // A disabled store is not checked.
        let mut cfg = mysql_with_password();
        cfg.system_store.enabled = false;
        cfg.system_store.database.backend = DbBackend::MySql;
        cfg.validate().unwrap();
    }

    #[test]
    fn password_is_never_printed() {
        let mut cfg = mysql_with_password();
        cfg.database.password = Password::new("s3cr3t-value");
        let text = format!("{cfg:?} {:?}", cfg.database);
        assert!(!text.contains("s3cr3t-value"), "{text}");
        assert!(text.contains("\"***\""), "{text}");
        assert_eq!(format!("{:?}", Password::default()), "\"\"");
    }

    #[test]
    fn dev_config_file_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/data/data.toml");
        let raw = std::fs::read_to_string(&path).unwrap();
        // Expanded without a `.env`: every variable falls back to its default except the
        // password, which has none.
        assert!(kunlun_common::config::expand_env_with(&raw, "data.toml", |_| None).is_err());
        let text = kunlun_common::config::expand_env_with(&raw, "data.toml", |name| {
            (name == "KUNLUN_DB_PASSWORD").then(|| "0123456789abcdef".to_string())
        })
        .unwrap();
        let cfg: DataConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(
            cfg.database.backend,
            DbBackend::Sqlite,
            "a single machine needs no database server"
        );
        assert_eq!(cfg.database.host, "127.0.0.1");
        assert_eq!(cfg.database.port, 3306);
        assert_eq!(cfg.database.name, "kunlun");
        assert_eq!(cfg.database.user, "kunlun");
        assert_eq!(cfg.database.ssl_mode, SslMode::Required);
        assert_eq!(cfg.database.sqlite_path, PathBuf::from("./data/data/kunlun.sqlite3"));
        assert_eq!(cfg.ingest.bind, "0.0.0.0:9110", "open to the gateway host");
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        assert_eq!(
            cfg.ingest.allowed_peers,
            vec![lo, lo],
            "loopback and the gateway host (loopback on one host)"
        );
        assert_eq!(cfg.admin.bind, "127.0.0.1:9111");
        assert!(cfg.query.enabled);
        assert_eq!((cfg.query.max_concurrent, cfg.query.timeout_ms), (4, 5_000));
        assert_eq!(
            cfg.bars.source,
            BarsSource::SqliteFile,
            "kunlun-quote's file on the same host"
        );
        assert_eq!(cfg.bars.database, "kunlun_quote");
        assert_eq!(
            cfg.bars.sqlite_path,
            PathBuf::from("./data/quote/quote.sqlite3"),
            "the file kunlun-quote writes on the same host"
        );
        assert_eq!(cfg.bars.required_schema_version, 2);
        // The instrument master is read from the same quote database as the bars.
        let i = &cfg.instruments;
        assert_eq!(
            (i.source, i.database.as_str(), i.sqlite_path.clone()),
            (
                cfg.bars.source,
                cfg.bars.database.as_str(),
                cfg.bars.sqlite_path.clone()
            )
        );
        assert_eq!(
            (i.required_schema_version, i.migrations_table.as_str(), i.max_rows),
            (4, "_quote_migrations", 2_000)
        );
        assert_eq!(cfg.retention.log_days, 30);
        assert_eq!(cfg.retention.audit_days, 0, "audit rows are never purged by default");
        assert_eq!(cfg.retention.dead_letter_days, 30);
        assert_eq!(
            cfg.retention.position_history_days, 90,
            "history samples are kept for 90 days"
        );
        assert!(cfg.spool.enabled);
        assert_eq!(cfg.spool.max_bytes, 1 << 30);
        assert_eq!(cfg.redundant_channel.resolve(LABEL_LOG).ack_batch_size, 64);
        let position = cfg.redundant_channel.resolve(LABEL_POSITION);
        assert_eq!(position.slot_count, 1);
        assert!(matches!(
            position.ack_model,
            kunlun_common::redundant_channel::AckModel::Cumulative
        ));
        let system = cfg.redundant_channel.resolve(LABEL_SYSTEM_STORE);
        assert_eq!(system.slot_count, 1);
        assert!(cfg.system_store.enabled);
        assert_eq!(
            cfg.system_store.database.backend,
            DbBackend::Sqlite,
            "the system store runs on SQLite until the NAS is set up"
        );
        assert_eq!(
            cfg.system_store.buffer_path,
            PathBuf::from("./data/data/system-buffer.sqlite3")
        );
        assert_eq!(
            cfg.system_store.database.sqlite_path,
            PathBuf::from("./data/data/system.sqlite3")
        );
        assert_eq!(
            cfg.system_store.allowed_peers,
            vec![lo, "::1".parse::<IpAddr>().unwrap()],
            "kunlun-system on this host only"
        );

        // The NAS needs its own password; only kunlun-data reads it.
        let text = kunlun_common::config::expand_env_with(&raw, "data.toml", |name| match name {
            "KUNLUN_DB_PASSWORD" => Some("0123456789abcdef".to_string()),
            "KUNLUN_SYSTEM_DB_BACKEND" => Some("mysql".to_string()),
            "KUNLUN_SYSTEM_DB_HOST" => Some("203.0.113.12".to_string()),
            _ => None,
        })
        .unwrap();
        let cfg: DataConfig = kunlun_common::config::parse_toml(&text).unwrap();
        assert!(cfg.validate().unwrap_err().contains("KUNLUN_SYSTEM_DB_PASSWORD"));

        // The MySQL switch only needs the backend variable and a valid password.
        let text = kunlun_common::config::expand_env_with(&raw, "data.toml", |name| match name {
            "KUNLUN_DB_PASSWORD" => Some("0123456789abcdef".to_string()),
            "KUNLUN_DB_BACKEND" => Some("mysql".to_string()),
            _ => None,
        })
        .unwrap();
        let cfg: DataConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.database.backend, DbBackend::MySql);
        // The template's placeholder password is accepted by the SQLite backend.
        let text = kunlun_common::config::expand_env_with(&raw, "data.toml", |name| {
            (name == "KUNLUN_DB_PASSWORD").then(|| "replace-with-output-of-kunlun-secret-db-password".to_string())
        })
        .unwrap();
        let cfg: DataConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.database.backend, DbBackend::Sqlite);

        // The gateway host and kunlun-quote's names come from the same variables as elsewhere.
        let text = kunlun_common::config::expand_env_with(&raw, "data.toml", |name| match name {
            "KUNLUN_DB_PASSWORD" => Some("0123456789abcdef".to_string()),
            "KUNLUN_GATEWAY_HOST" => Some("192.0.2.10".to_string()),
            "KUNLUN_QUOTE_DB_NAME" => Some("kq".to_string()),
            "KUNLUN_QUOTE_DB_SQLITE_PATH" => Some("/srv/quote.sqlite3".to_string()),
            _ => None,
        })
        .unwrap();
        let cfg: DataConfig = kunlun_common::config::parse_toml(&text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.ingest.allowed_peers[1], "192.0.2.10".parse::<IpAddr>().unwrap());
        assert_eq!(
            (cfg.bars.database.as_str(), cfg.bars.sqlite_path.clone()),
            ("kq", PathBuf::from("/srv/quote.sqlite3"))
        );
        assert_eq!(
            (cfg.instruments.database.as_str(), cfg.instruments.sqlite_path.clone()),
            ("kq", PathBuf::from("/srv/quote.sqlite3"))
        );
    }

    #[test]
    fn compose_config_file_matches_the_dev_file() {
        let load = |rel: &str, vars: &dyn Fn(&str) -> Option<String>| {
            let raw = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap();
            let text = kunlun_common::config::expand_env_with(&raw, "data.toml", vars).unwrap();
            let cfg: DataConfig = kunlun_common::config::parse_toml(&text).unwrap();
            cfg.validate().unwrap();
            cfg
        };
        // The values docker-compose.dev.yml gives kunlun-b by default.
        let compose_env = |name: &str| match name {
            "KUNLUN_DB_PASSWORD" => Some("0123456789abcdef".to_string()),
            "KUNLUN_DB_BACKEND" => Some("sqlite".to_string()),
            "KUNLUN_DB_SQLITE_PATH" => Some("./data/data/kunlun.sqlite3".to_string()),
            _ => None,
        };
        let mut compose = load("../../deploy/compose/data/data.toml", &compose_env);
        let mut dev = load("../../configs/dev/data/data.toml", &compose_env);
        assert_eq!(compose.database.backend, DbBackend::Sqlite);
        assert_eq!(compose.data.data_dir, PathBuf::from("./data/data"));
        assert_eq!(compose.ingest.bind, "0.0.0.0:9110");
        // The gateway on kunlun-a (front network) may query; kunlun-quote's file is in another
        // container, so neither a bar store nor an instrument store is configured.
        let peers = |c: &DataConfig| {
            c.ingest
                .allowed_peers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(peers(&compose), ["127.0.0.1", "192.0.2.10"]);
        assert_eq!(peers(&dev), ["127.0.0.1", "127.0.0.1"]);
        assert_eq!(
            (compose.bars.source, dev.bars.source),
            (BarsSource::None, BarsSource::SqliteFile)
        );
        assert_eq!(
            (compose.instruments.source, dev.instruments.source),
            (BarsSource::None, BarsSource::SqliteFile)
        );
        compose.ingest.allowed_peers.clone_from(&dev.ingest.allowed_peers);
        compose.bars.source = dev.bars.source;
        compose.instruments.source = dev.instruments.source;
        // Same values everywhere, so the two files cannot drift apart. The channel overrides are a
        // hash map, compared in label order.
        let overrides = |c: &mut DataConfig| {
            std::mem::take(&mut c.redundant_channel.overrides)
                .into_iter()
                .map(|(k, v)| (k, format!("{v:?}")))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(overrides(&mut compose), overrides(&mut dev));
        assert_eq!(format!("{compose:?}"), format!("{dev:?}"));
    }
}
