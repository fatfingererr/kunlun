//! kunlun-db: database access shared by the services that own a database.
//!
//! kunlun-data owns the shared `kunlun` database and, for kunlun-system, the system domain's
//! database `kunlun_system`; kunlun-quote owns its market-data database `kunlun_quote`. All of
//! them are reached through this crate. The backend (MySQL 8.4 or
//! bundled SQLite) is a run-time choice, so every query goes through sqlx's `Any` driver. Any only
//! carries integers, floats, text, and blobs, which is why every table stores times as `BIGINT`
//! UTC microseconds.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`config`] | [`DatabaseConfig`]: backend, MySQL connection, SQLite file, pool size and timeouts, and their validation |
//! | [`target`] | [`DbTarget`]: settings turned into sqlx connect options and a redacted URL; [`DbNames`]: the owner's log module, environment variables, and program ([`KUNLUN_DB`], [`SYSTEM_DB`]); [`DbError`] with operator hints |
//! | [`pool`] | `AnyPool` creation, SQLite file setup, health check, and the connection [`pool::Supervisor`] behind `/ready` |
//! | [`dialect`] | [`dialect::Dialect`]: the SQL that differs between MySQL and SQLite |
//! | [`migrate`] | [`migrate::Schema`]: one embedded migrator per backend recorded in the owner's bookkeeping table; the migration status check |
//! | [`check`] | The `db-check` report |
//! | [`errors`] | Whether a failed statement can succeed later (transient) or not (permanent) |
//! | [`buffer`] | [`buffer::Primary`] and [`buffer::BufferDb`]: the primary database and the local SQLite buffer used while a MySQL primary is unreachable, shared by kunlun-quote and kunlun-data's system store |
//!
//! Every type is a value, so one process can hold several targets and pools at once, such as a
//! MySQL primary and a local SQLite buffer. Owners that share one MySQL instance keep apart by
//! database and by migration bookkeeping table ([`migrate::Schema`]).
//!
//! The password only ever exists inside the connect options. [`DbTarget`] prints the URL with the
//! password replaced by `***`, both in [`DbTarget::redacted`] and in its `Debug` output.

pub mod buffer;
pub mod check;
pub mod config;
pub mod dialect;
pub mod errors;
pub mod migrate;
pub mod pool;
pub mod target;

pub use config::{DatabaseConfig, DbBackend, Password, SslMode};
pub use target::{
    mysql_url, redact_url, sqlite_read_only_url, sqlite_url, DbError, DbNames, DbTarget, SqliteLocation, KUNLUN_DB,
    SQLITE_BUSY_TIMEOUT_MS, SYSTEM_DB,
};
