//! kunlun-system-schema: the schema of the system domain's database `kunlun_system`.
//!
//! kunlun-system owns the business rules of users, funds, accounts, the fund banks and
//! their ledger, the daily directory publications and the audit trail, but never connects to a
//! database: it sends every change as one write set over K28 to kunlun-data, whose system store
//! commits it in one transaction to the NAS (`kunlun_system`) or, while the NAS is unreachable,
//! to its local SQLite buffer. Both sides need the same description of the tables:
//!
//! | Item | Used by | Feature |
//! |---|---|---|
//! | [`SCHEMA_VERSION`] | kunlun-system's `open` and the data service's answer to it | always |
//! | [`catalog`]: tables, kinds (upsert or append-only), keys, columns | both: kunlun-system builds rows and cursors, the data service checks rows and builds statements | always |
//! | [`check`]: the catalog rules of a write set (parts, rows, balanced postings, lots) | the data service before a commit (9203), kunlun-system before a send | always |
//! | `migrations`: the MySQL and SQLite migrations, recorded in [`MIGRATIONS_TABLE`] | the data service | `db` |
//!
//! Without the `db` feature the crate links neither sqlx nor kunlun-db, so kunlun-system can use
//! the catalog without a database driver.
//!
//! # Tables
//!
//! | Table | Kind | Key | Holds |
//! |---|---|---|---|
//! | `sys_user` | upsert | `id` | manager-app users: role, status, password hash, lockout |
//! | `sys_user_fund` | upsert, deletable | `user_id, fund_code` | funds assigned to managers (a revocation deletes the row) |
//! | `sys_fund` | upsert | `code` | funds and their next seven-digit account number |
//! | `sys_account` | upsert | `full_account` | trading accounts: status, markets, password hash, DMA and risk settings |
//! | `manager_session` | upsert, deletable | `token_hash` | resumable manager sessions |
//! | `directory_publication` | append-only | `generation` | publications: reason, digests and the pushed views |
//! | `directory_ack` | append-only | `ack_uid` | consumers' acknowledgments of pushes |
//! | `audit_log` | append-only | `audit_uid` | every manager operation, with the fund it concerns |
//! | `ledger_txn`, `ledger_event`, `ledger_posting`, `ledger_lot` | append-only | ULIDs | the bank ledger: transfer requests (with the cost basis of a transfer of shares), their state changes (with the bank transfer PnL of an applied one), double-entry postings, share-batch movements |
//! | `bank_cash`, `bank_lot`, `account_funding`, `ledger_txn_state` | upsert | see [`catalog`] | projections rebuilt from the ledger |
//! | `risk_setting_event` | append-only | `event_id` | every change of an account's risk settings: one row per limit or symbol, with the state before and after, the baseline then, the actor and the reason (unique per account, version and target) |
//! | `risk_baseline` | upsert | `day, full_account` | the cash and positions each risk day starts from, as the position service had them |
//! | `task` | upsert | `task_id` | tasks of the funds: the content of the current revision (symbol, goals, deadline, note) and the state |
//! | `task_account` | upsert | `task_id, full_account` | the accounts on each task: status, the revision it belongs to, the day judging starts after, the newest judgement |
//! | `task_revision` | append-only | `task_id, rev` | every creation, change and removal of a task, with the full content after it, the changed fields, the reopened accounts, the actor and the reason |
//! | `task_eval` | append-only | `task_id, full_account, eval_day` | every daily judgement of an assignment, with the goals and deadline of the revision it applied and the figures read |
//!
//! The data service also keeps `system_store_head` (writer epoch, head sequence),
//! `system_write_set` (every committed write set, for duplicate detection and the sequence
//! check), `system_buffer_log` (the write sets of the buffer, in order, for the replay) and
//! `system_buffer_tombstone` (keys deleted while buffering). No write set may name them.
//!
//! Every time is UTC unix microseconds in a `BIGINT`; JSON values are stored as text; decimals
//! (non-negative, or signed like `ledger_event.transfer_pnl`) are `DECIMAL(38,10)` on MySQL and
//! text on SQLite, bound as strings.

pub mod catalog;
pub mod check;
#[cfg(feature = "db")]
pub mod migrations;

pub use catalog::{
    compare_keys, normalize_decimal, table, Column, ColumnType, Format, RowOp, Table, TableKind, STORE_TABLES, TABLES,
};
pub use check::check_write_set;

/// Version of the schema this build describes: the newest migration. kunlun-system sends it in
/// `open`; the data service refuses an `open` with another version (9203).
pub const SCHEMA_VERSION: u32 = 4;

/// Bookkeeping table of the migrations, apart from kunlun-data's `_sqlx_migrations` and
/// kunlun-quote's `_quote_migrations`.
pub const MIGRATIONS_TABLE: &str = "_system_migrations";
