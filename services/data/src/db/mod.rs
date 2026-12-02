//! Database access: backend selection, connection target, pool, SQL dialect, and migrations.
//!
//! The shared database code lives in `kunlun-db`; this module binds it to kunlun-data: the
//! `kunlun` database's names ([`KUNLUN_DB`]: log module `data.db`, variables `KUNLUN_DB_*`), the
//! embedded migrations recorded in `_sqlx_migrations`, and the data counters.
//!
//! | Module | Responsibility |
//! |---|---|
//! | this module | [`DbTarget`]: `[database]` turned into sqlx `AnyConnectOptions` and a redacted URL; [`DbError`] with operator hints |
//! | [`pool`] | `AnyPool` creation, SQLite file setup, health check, and the connection supervisor behind `/ready` |
//! | [`dialect`] | [`dialect::Dialect`]: the SQL that differs between MySQL and SQLite |
//! | [`migrate`] | Two embedded migrators (one per backend) and the migration status check |
//! | [`check`] | The `db-check` report |
//!
//! The backend is a run-time choice, so every query goes through sqlx's `Any` driver. Any only
//! carries integers, floats, text, and blobs, which is why every table stores times as `BIGINT`
//! UTC microseconds and JSON as text.
//!
//! The password only ever exists inside the connect options. [`DbTarget`] prints the URL with the
//! password replaced by `***`, both in [`DbTarget::redacted`] and in its `Debug` output.

pub mod check;
pub mod dialect;
pub mod migrate;
pub mod pool;

pub use kunlun_db::target::{
    mysql_hint, mysql_url, redact_url, sqlite_url, DbError, DbNames, DbTarget, SqliteLocation, KUNLUN_DB,
    SQLITE_BUSY_TIMEOUT_MS,
};

pub use crate::config::{DbBackend, SslMode};
