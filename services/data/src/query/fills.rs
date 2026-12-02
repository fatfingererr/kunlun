//! [`FillStore`]: where fill queries (`cna_fills`, K23 from the gateway for client message `0x24`)
//! read the fill history, and one keyset page of it.
//!
//! The fills are kunlun-position's, in this service's own database (`position_fill`, written by
//! the log writer from kunlun-position's records), so the store reads with the pool the
//! supervisor publishes: while the database is not connected every query is `unavailable`.
//!
//! # Page
//!
//! ```sql
//! SELECT exec_id, order_id, side, trade_class, qty, CAST(px AS CHAR), transact_us
//!   FROM position_fill
//!  WHERE full_account = ? AND market = 2 AND symbol = ?
//!    AND transact_us >= ?from AND transact_us < ?to
//!    AND (transact_us > ?cursor_us OR (transact_us = ?cursor_us AND exec_id > ?cursor_id))
//!  ORDER BY transact_us, exec_id LIMIT ?n+1
//! ```
//!
//! Without a cursor the page starts at `from` (`cursor_us` = `from`, `cursor_id` empty). The
//! account's rows are found through `idx_fill_account_day`; an account has few enough fills that
//! the rest is filtered from them. `n` is the query's limit; the page is then cut to the byte
//! budget of a client frame ([`FillsPage::from_rows`]), and the extra row only says whether more
//! follow. The price is the column's decimal text (ten decimal places).

use std::sync::Arc;

use kunlun_common::data_query::fills::{
    parse_fill_cursor, FillRecord, FillsPage, FillsQuery, FillsResult, FILLS_MAX_LIMIT,
};
use sqlx::any::AnyRow;
use sqlx::{AssertSqlSafe, Row};

use crate::db::pool::{DbPool, PoolHandle};
use crate::store::from_db_u64;
use crate::store::position::FILL_TABLE;

/// Market code of A-shares in `position_fill`.
const CNA_MARKET: i64 = 2;

/// Reads the fill history from this service's database.
pub struct FillStore {
    pool: PoolHandle,
}

impl std::fmt::Debug for FillStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FillStore")
            .field("connected", &self.pool.get().is_some())
            .finish()
    }
}

impl FillStore {
    /// Store reading with the pool `pool` publishes.
    pub fn new(pool: PoolHandle) -> Arc<Self> {
        Arc::new(Self { pool })
    }

    /// One page of fills for `q`, a query that passed [`FillsQuery::check`].
    pub async fn page(&self, q: &FillsQuery) -> FillsPage {
        let Some(db) = self.pool.get() else {
            return FillsPage::empty(
                q.request_id,
                FillsResult::Unavailable,
                &q.cursor,
                "the database of kunlun-data is not connected",
            );
        };
        let limit = q.effective_limit(FILLS_MAX_LIMIT);
        match read(&db, q, limit as usize + 1).await {
            Ok(rows) => FillsPage::from_rows(q, rows, limit),
            Err(e) => FillsPage::empty(
                q.request_id,
                FillsResult::Unavailable,
                &q.cursor,
                format!("reading the fills failed: {e}"),
            ),
        }
    }
}

/// Up to `rows` fills of `q` after its cursor.
async fn read(db: &DbPool, q: &FillsQuery, rows: usize) -> Result<Vec<FillRecord>, sqlx::Error> {
    let (cursor_us, cursor_id) = parse_fill_cursor(&q.cursor).unwrap_or((q.from_us, ""));
    let sql = format!(
        "SELECT exec_id, order_id, side, trade_class, qty, CAST(px AS CHAR), transact_us FROM {FILL_TABLE} \
         WHERE full_account = ? AND market = ? AND symbol = ? AND transact_us >= ? AND transact_us < ? \
         AND (transact_us > ? OR (transact_us = ? AND exec_id > ?)) ORDER BY transact_us, exec_id LIMIT ?"
    );
    let account = q.full_account.to_string();
    let found = sqlx::query(AssertSqlSafe(sql))
        .bind(account.as_str())
        .bind(CNA_MARKET)
        .bind(q.symbol.as_str())
        .bind(q.from_us)
        .bind(q.to_us)
        .bind(cursor_us)
        .bind(cursor_us)
        .bind(cursor_id)
        .bind(i64::try_from(rows).unwrap_or(i64::MAX))
        .fetch_all(db.pool())
        .await?;
    found.iter().map(fill_of).collect()
}

/// One stored row as a fill.
fn fill_of(row: &AnyRow) -> Result<FillRecord, sqlx::Error> {
    let small =
        |i: usize| -> Result<u8, sqlx::Error> { Ok(u8::try_from(row.try_get::<i64, _>(i)?).unwrap_or(u8::MAX)) };
    Ok(FillRecord {
        exec_id: row.try_get(0)?,
        order_id: from_db_u64(row.try_get(1)?),
        side: small(2)?,
        trade_class: small(3)?,
        qty: u64::try_from(row.try_get::<i64, _>(4)?).unwrap_or(0),
        px: row.try_get(5)?,
        transact_us: row.try_get(6)?,
    })
}
