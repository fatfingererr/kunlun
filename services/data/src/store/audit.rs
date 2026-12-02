//! `audit_event`: audit records (logins, order acceptance and rejection, halts, administrative
//! actions).
//!
//! Same contract as [`crate::store::log`]: one [`AuditStore::insert_batch`] call is one
//! transaction of multi-row `INSERT` statements, with insert-ignore deduplication on
//! `(boot_id, seq)` when `[writer] dedup` is on.

use async_trait::async_trait;
use kunlun_common::account_id::FullAccount;
use serde::{Deserialize, Serialize};
use sqlx::{Any, QueryBuilder};

use crate::db::pool::PoolHandle;
use crate::store::{to_db_u64, InsertOutcome, StoreError};

/// Table name.
pub const AUDIT_TABLE: &str = "audit_event";

/// Columns written by [`SqlAuditStore::insert_batch`], in bind order.
pub const AUDIT_COLUMNS: [&str; 10] = [
    "boot_id",
    "seq",
    "ts_us",
    "received_us",
    "service",
    "kind",
    "full_account",
    "session_id",
    "order_id",
    "detail_json",
];

/// One `audit_event` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRow {
    /// Reporter process identity.
    pub boot_id: u64,
    /// Item number within `boot_id`.
    pub seq: u64,
    /// Event time (UTC unix microseconds).
    pub ts_us: i64,
    /// Time kunlun-data received the record (UTC unix microseconds).
    pub received_us: i64,
    /// Service that generated the event.
    pub service: String,
    /// Event type, e.g. `order_accepted`.
    pub kind: String,
    /// Related account.
    pub full_account: Option<FullAccount>,
    /// Related session.
    pub session_id: Option<u64>,
    /// Related order.
    pub order_id: Option<u64>,
    /// Additional details as JSON text; `None` when the record has none.
    pub detail_json: Option<String>,
}

impl AuditRow {
    /// Deduplication key.
    pub fn key(&self) -> (u64, u64) {
        (self.boot_id, self.seq)
    }
}

/// Storage of `audit_event` rows.
#[async_trait]
pub trait AuditStore: Send + Sync {
    /// Store `rows` in one transaction; rows already stored count as duplicates when
    /// deduplication is on. Either every row is accounted for or nothing is stored.
    async fn insert_batch(&self, rows: &[AuditRow]) -> Result<InsertOutcome, StoreError>;

    /// Delete at most `limit` of the oldest rows with `ts_us` below `ts_us`; returns how many were
    /// deleted. Callers repeat until it returns less than `limit`.
    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError>;
}

/// [`AuditStore`] on the shared pool.
#[derive(Debug, Clone)]
pub struct SqlAuditStore {
    pool: PoolHandle,
    dedup: bool,
}

impl SqlAuditStore {
    /// Store on `pool`; `dedup` follows `[writer] dedup`.
    pub fn new(pool: PoolHandle, dedup: bool) -> Self {
        Self { pool, dedup }
    }
}

#[async_trait]
impl AuditStore for SqlAuditStore {
    async fn insert_batch(&self, rows: &[AuditRow]) -> Result<InsertOutcome, StoreError> {
        if rows.is_empty() {
            return Ok(InsertOutcome::default());
        }
        let db = self.pool.get().ok_or_else(StoreError::not_ready)?;
        let dialect = db.dialect();
        let verb = if self.dedup { dialect.insert_ignore() } else { "INSERT" };
        let head = format!("{verb} INTO {AUDIT_TABLE} ({}) ", AUDIT_COLUMNS.join(", "));
        let mut tx = db.pool().begin().await?;
        let mut inserted = 0u64;
        for chunk in rows.chunks(dialect.batch_rows(AUDIT_COLUMNS.len())) {
            let mut q = QueryBuilder::<Any>::new(&head);
            q.push_values(chunk, |mut b, r| {
                b.push_bind(to_db_u64(r.boot_id))
                    .push_bind(to_db_u64(r.seq))
                    .push_bind(r.ts_us)
                    .push_bind(r.received_us)
                    .push_bind(r.service.as_str())
                    .push_bind(r.kind.as_str())
                    .push_bind(r.full_account.map(|a| a.to_string()))
                    .push_bind(r.session_id.map(to_db_u64))
                    .push_bind(r.order_id.map(to_db_u64))
                    .push_bind(r.detail_json.as_deref());
            });
            inserted += q.build().execute(&mut *tx).await?.rows_affected();
        }
        tx.commit().await?;
        Ok(InsertOutcome::of(rows.len(), inserted))
    }

    async fn purge_before(&self, ts_us: i64, limit: u32) -> Result<u64, StoreError> {
        let db = self.pool.get().ok_or_else(StoreError::not_ready)?;
        let sql = db.dialect().purge_sql(AUDIT_TABLE);
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ts_us)
            .bind(i64::from(limit))
            .execute(db.pool())
            .await?;
        Ok(done.rows_affected())
    }
}
