//! SQL that differs between MySQL and SQLite: [`Dialect`] and its two implementations, shared
//! through `kunlun-db`.
//!
//! Stores build their statements from these fragments and never test the backend themselves, so
//! a second backend costs one implementation of [`Dialect`] instead of a branch in every store.

pub use kunlun_db::dialect::{dialect_for, Dialect, MySqlDialect, SqliteDialect, BATCH_BIND_LIMIT};
