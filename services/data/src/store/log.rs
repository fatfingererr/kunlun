//! `log_event`: business log events from the services.
//!
//! [`LogStore`] is what the writer depends on; [`SqlLogStore`] implements it on the shared pool
//! and [`crate::store::memory::MemoryStore`] in memory.
//!
//! One [`LogStore::insert_batch`] call is one transaction. Inside it the rows go out as multi-row
//! `INSERT` statements of at most [`Dialect::batch_rows`] rows each, so a batch of any size stays
//! under the placeholder limit of both backends. With deduplication on, the statements use the
//! dialect's insert-ignore keyword and a row whose `(boot_id, seq)` is already stored counts as a
//! duplicate; with it off, such a row fails the whole call with a permanent error.
//!
//! [`Dialect::batch_rows`]: crate::db::dialect::Dialect::batch_rows

use async_trait::async_trait;
use kunlun_common::account_id::FullAccount;
use kunlun_common::data_log::LogLevel;
use serde::{Deserialize, Serialize};
use sqlx::{Any, QueryBuilder};

use crate::db::pool::PoolHandle;
use crate::store::{to_db_u32, to_db_u64, InsertOutcome, StoreError};

/// Table name.
pub const LOG_TABLE: &str = "log_event";

/// Columns written by [`SqlLogStore::insert_batch`], in bind order.
pub const LOG_COLUMNS: [&str; 14] = [
    "boot_id",
    "seq",
    "ts_us",
    "received_us",
    "service",
    "instance_id",
    "source",
    "level",
    "text",
    "context",
    "truncated",
    "full_account",
    "session_id",
    "order_id",
];

/// One `log_event` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRow {
    /// Reporter process identity.
    pub boot_id: u64,
    /// Item number within `boot_id`.
    pub seq: u64,
    /// Event time (UTC unix microseconds).
    pub ts_us: i64,
    /// Time kunlun-data received the event (UTC unix microseconds).
    pub received_us: i64,
    /// Sending service.
    pub service: String,
    /// Instance of the sending service.
    pub instance_id: Option<u32>,
    /// Source within the service.
    pub source: String,
    /// Severity.
    pub level: LogLevel,
    /// Event text, at most `[ingest] max_text_bytes` bytes.
    pub text: String,
    /// Additional context, at most `[ingest] max_text_bytes` bytes.
    pub context: Option<String>,
    /// Whether `text` or `context` was cut.
    pub truncated: bool,
    /// Related account.
    pub full_account: Option<FullAccount>,
    /// Related session.
    pub session_id: Option<u64>,
    /// Related order.
    pub order_id: Option<u64>,
}

impl LogRow {
    /// Deduplication key.
    pub fn key(&self) -> (u64, u64) {
        (self.boot_id, self.seq)
    }
}

/// Storage of `log_event` rows.
#[async_trait]
pub trait LogStore: Send + Sync {
    /// Store `rows` in one transaction; rows already stored count as duplicates when
    /// deduplication is on. Either every row is accounted for or nothing is stored.
    async fn insert_batch(&self, rows: &[LogRow]) -> Result<InsertOutcome, StoreError>;

    /// Delete at most `limit` of the oldest rows with `ts_us` below `ts_us`; returns how many were
    /// deleted. Callers repeat until it returns less than `limit`.
    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError>;
}

/// [`LogStore`] on the shared pool.
#[derive(Debug, Clone)]
pub struct SqlLogStore {
    pool: PoolHandle,
    dedup: bool,
}

impl SqlLogStore {
    /// Store on `pool`; `dedup` follows `[writer] dedup`.
    pub fn new(pool: PoolHandle, dedup: bool) -> Self {
        Self { pool, dedup }
    }
}

#[async_trait]
impl LogStore for SqlLogStore {
    async fn insert_batch(&self, rows: &[LogRow]) -> Result<InsertOutcome, StoreError> {
        if rows.is_empty() {
            return Ok(InsertOutcome::default());
        }
        let db = self.pool.get().ok_or_else(StoreError::not_ready)?;
        let dialect = db.dialect();
        let verb = if self.dedup { dialect.insert_ignore() } else { "INSERT" };
        let head = format!("{verb} INTO {LOG_TABLE} ({}) ", LOG_COLUMNS.join(", "));
        let mut tx = db.pool().begin().await?;
        let mut inserted = 0u64;
        for chunk in rows.chunks(dialect.batch_rows(LOG_COLUMNS.len())) {
            let mut q = QueryBuilder::<Any>::new(&head);
            q.push_values(chunk, |mut b, r| {
                b.push_bind(to_db_u64(r.boot_id))
                    .push_bind(to_db_u64(r.seq))
                    .push_bind(r.ts_us)
                    .push_bind(r.received_us)
                    .push_bind(r.service.as_str())
                    .push_bind(r.instance_id.map(to_db_u32))
                    .push_bind(r.source.as_str())
                    .push_bind(i16::from(r.level.as_u8()))
                    .push_bind(r.text.as_str())
                    .push_bind(r.context.as_deref())
                    .push_bind(i16::from(r.truncated))
                    .push_bind(r.full_account.map(|a| a.to_string()))
                    .push_bind(r.session_id.map(to_db_u64))
                    .push_bind(r.order_id.map(to_db_u64));
            });
            inserted += q.build().execute(&mut *tx).await?.rows_affected();
        }
        tx.commit().await?;
        Ok(InsertOutcome::of(rows.len(), inserted))
    }

    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError> {
        let db = self.pool.get().ok_or_else(StoreError::not_ready)?;
        let sql = db.dialect().purge_sql(LOG_TABLE);
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ts_us)
            .bind(i64::from(limit))
            .execute(db.pool())
            .await?;
        Ok(done.rows_affected())
    }
}
