//! Statements of the system store, built from the table catalog, the same for MySQL and SQLite.
//!
//! Every identifier is quoted with backticks, which both backends accept, because MySQL reserves
//! some column names of the catalog (`before`, `after`, `view`). Row values travel as JSON and
//! are bound by column type: integers and booleans (0/1) as `i64`, text, decimals and JSON as
//! strings. Rows are read back into JSON by the same types; decimals through
//! `CAST(col AS CHAR)` and then in their shortest form, so both backends answer the same text.
//!
//! | Write | Statement |
//! |---|---|
//! | insert | `INSERT INTO t (all columns) VALUES (…), (…)`; an absent nullable column is `NULL` |
//! | upsert | the insert plus the dialect's upsert suffix on the primary key, replacing every other column |
//! | delete | `DELETE FROM t WHERE k1 = ? AND …` |
//!
//! Inserts and upserts go out in multi-row statements of at most the dialect's batch size. In
//! the buffer a delete also records a tombstone and an upsert removes one, so that reads merging
//! the NAS and the buffer leave deleted keys out.

use kunlun_common::system_store::{Row, WriteSet};
use kunlun_db::dialect::Dialect;
use kunlun_system_schema::catalog::{table, Column, ColumnType, Table};
use kunlun_system_schema::normalize_decimal;
use serde_json::{Map, Value};
use sqlx::any::{AnyArguments, AnyRow};
use sqlx::query::Query;
use sqlx::{Any, AnyConnection, AssertSqlSafe, Row as _};

/// A statement with its bound values.
pub type Stmt<'q> = Query<'q, Any, AnyArguments>;

/// Quote an identifier.
pub fn q(name: &str) -> String {
    format!("`{name}`")
}

/// A value to bind.
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    /// An integer.
    Int(i64),
    /// Text.
    Text(String),
    /// `NULL` of an integer column.
    NullInt,
    /// `NULL` of a text column.
    NullText,
}

impl Bind {
    /// Add the value to `stmt`.
    pub fn bind_to(self, stmt: Stmt<'_>) -> Stmt<'_> {
        match self {
            Bind::Int(v) => stmt.bind(v),
            Bind::Text(v) => stmt.bind(v),
            Bind::NullInt => stmt.bind(None::<i64>),
            Bind::NullText => stmt.bind(None::<String>),
        }
    }
}

/// A statement of dynamic text with its binds.
pub fn stmt(sql: String, binds: Vec<Bind>) -> Stmt<'static> {
    let mut s = sqlx::query(AssertSqlSafe(sql));
    for b in binds {
        s = b.bind_to(s);
    }
    s
}

/// The bind of `v` for a column of type `ty` (`None` or JSON `null` binds `NULL`).
pub fn bind_of(ty: ColumnType, v: Option<&Value>) -> Bind {
    let v = v.filter(|v| !v.is_null());
    match ty {
        ColumnType::Int => v.and_then(Value::as_i64).map_or(Bind::NullInt, Bind::Int),
        ColumnType::Bool => v
            .and_then(Value::as_bool)
            .map_or(Bind::NullInt, |b| Bind::Int(i64::from(b))),
        ColumnType::Text(_) | ColumnType::Decimal | ColumnType::SignedDecimal => match v {
            Some(Value::String(s)) => Bind::Text(s.clone()),
            Some(other) => Bind::Text(other.to_string()),
            None => Bind::NullText,
        },
        ColumnType::Json => v.map_or(Bind::NullText, |v| Bind::Text(v.to_string())),
    }
}

/// Select list of every column of `t` (decimals cast to text), with an optional table alias.
pub fn select_list(t: &Table, alias: Option<&str>) -> String {
    select_columns(t.columns, alias)
}

/// Select list of `cols` (decimals cast to text), with an optional table alias.
pub fn select_columns(cols: &[Column], alias: Option<&str>) -> String {
    let prefix = alias.map(|a| format!("{a}.")).unwrap_or_default();
    cols.iter()
        .map(|c| match c.ty {
            ColumnType::Decimal | ColumnType::SignedDecimal => {
                format!("CAST({prefix}{} AS CHAR) AS {}", q(c.name), q(c.name))
            }
            _ => format!("{prefix}{}", q(c.name)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Read the columns of `t` from `row`, starting at index `first`, into a JSON object; `NULL`
/// columns are left out.
pub fn row_json(t: &Table, row: &AnyRow, first: usize) -> Result<Row, sqlx::Error> {
    columns_json(t, t.columns, row, first)
}

/// Read `cols` of `t` from `row`, starting at index `first`, into a JSON object; `NULL` columns
/// are left out.
pub fn columns_json(t: &Table, cols: &[Column], row: &AnyRow, first: usize) -> Result<Row, sqlx::Error> {
    let mut out = Map::new();
    for (i, c) in cols.iter().enumerate() {
        let i = first + i;
        let v = match c.ty {
            ColumnType::Int => row.try_get::<Option<i64>, _>(i)?.map(Value::from),
            ColumnType::Bool => row.try_get::<Option<i64>, _>(i)?.map(|v| Value::Bool(v != 0)),
            ColumnType::Text(_) => row.try_get::<Option<String>, _>(i)?.map(Value::String),
            ColumnType::Decimal | ColumnType::SignedDecimal => row
                .try_get::<Option<String>, _>(i)?
                .map(|s| Value::String(normalize_decimal(&s))),
            ColumnType::Json => match row.try_get::<Option<String>, _>(i)? {
                Some(s) => Some(
                    serde_json::from_str(&s)
                        .map_err(|e| sqlx::Error::Decode(format!("{}.{}: {e}", t.name, c.name).into()))?,
                ),
                None => None,
            },
        };
        if let Some(v) = v {
            out.insert(c.name.to_string(), v);
        }
    }
    Ok(out)
}

/// `INSERT INTO t (…) VALUES (…), …` for `n` rows, with `keyword` (`INSERT` or the dialect's
/// insert-ignore keyword).
fn insert_sql(t: &Table, n: usize, keyword: &str) -> String {
    let cols = t.columns.iter().map(|c| q(c.name)).collect::<Vec<_>>().join(", ");
    let one = format!("({})", vec!["?"; t.columns.len()].join(", "));
    format!(
        "{keyword} INTO {} ({cols}) VALUES {}",
        q(t.name),
        vec![one; n].join(", ")
    )
}

/// Upsert of `n` rows of `t` replacing every non-key column.
fn upsert_sql(d: &dyn Dialect, t: &Table, n: usize) -> String {
    let keys: Vec<String> = t.key.iter().map(|k| q(k)).collect();
    let update: Vec<String> = t
        .columns
        .iter()
        .filter(|c| !t.is_key(c.name))
        .map(|c| q(c.name))
        .collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let update: Vec<&str> = update.iter().map(String::as_str).collect();
    format!("{}{}", insert_sql(t, n, "INSERT"), d.upsert_suffix(&keys, &update))
}

/// `WHERE` clause matching the key of `t` (binds in key order).
fn key_where(t: &Table) -> String {
    t.key
        .iter()
        .map(|k| format!("{} = ?", q(k)))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Binds of the key values of `row`.
fn key_binds(t: &Table, row: &Row) -> Vec<Bind> {
    t.key_columns().iter().map(|c| bind_of(c.ty, row.get(c.name))).collect()
}

fn row_binds(t: &Table, row: &Row, out: &mut Vec<Bind>) {
    for c in t.columns {
        out.push(bind_of(c.ty, row.get(c.name)));
    }
}

/// Insert `rows` into `t` in multi-row statements.
pub async fn insert_rows(c: &mut AnyConnection, d: &dyn Dialect, t: &Table, rows: &[Row]) -> Result<(), sqlx::Error> {
    for chunk in rows.chunks(d.batch_rows(t.columns.len())) {
        let mut binds = Vec::with_capacity(chunk.len() * t.columns.len());
        for r in chunk {
            row_binds(t, r, &mut binds);
        }
        stmt(insert_sql(t, chunk.len(), "INSERT"), binds)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// Upsert `rows` into `t` in multi-row statements.
pub async fn upsert_rows(c: &mut AnyConnection, d: &dyn Dialect, t: &Table, rows: &[Row]) -> Result<(), sqlx::Error> {
    for chunk in rows.chunks(d.batch_rows(t.columns.len())) {
        let mut binds = Vec::with_capacity(chunk.len() * t.columns.len());
        for r in chunk {
            row_binds(t, r, &mut binds);
        }
        stmt(upsert_sql(d, t, chunk.len()), binds).execute(&mut *c).await?;
    }
    Ok(())
}

/// Delete the rows of `t` with the keys of `rows`.
pub async fn delete_rows(c: &mut AnyConnection, t: &Table, rows: &[Row]) -> Result<(), sqlx::Error> {
    let sql = format!("DELETE FROM {} WHERE {}", q(t.name), key_where(t));
    for r in rows {
        stmt(sql.clone(), key_binds(t, r)).execute(&mut *c).await?;
    }
    Ok(())
}

/// Where a write set is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The primary (NAS or local SQLite), directly or by the replay.
    Primary,
    /// The buffer: deletes also record tombstones and upserts remove them; `seq` is the write
    /// set's last sequence number.
    Buffer {
        /// `seq_to` of the write set.
        seq: u64,
    },
}

/// Apply the rows of `ws`: deletes first, then upserts, then inserts, each in catalog order.
pub async fn apply_rows(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    ws: &WriteSet,
    target: Target,
) -> Result<(), sqlx::Error> {
    for (name, rows) in &ws.deletes {
        let t = known(name)?;
        delete_rows(c, t, rows).await?;
        if let Target::Buffer { seq } = target {
            for r in rows {
                let key = t.key_text(r).map_err(sqlx::Error::Protocol)?;
                upsert_tombstone(c, d, t.name, &key, seq).await?;
            }
        }
    }
    for (name, rows) in &ws.upserts {
        let t = known(name)?;
        upsert_rows(c, d, t, rows).await?;
        if matches!(target, Target::Buffer { .. }) && t.deletable {
            for r in rows {
                let key = t.key_text(r).map_err(sqlx::Error::Protocol)?;
                delete_tombstone(c, t.name, &key).await?;
            }
        }
    }
    for (name, rows) in &ws.inserts {
        insert_rows(c, d, known(name)?, rows).await?;
    }
    Ok(())
}

fn known(name: &str) -> Result<&'static Table, sqlx::Error> {
    table(name).ok_or_else(|| sqlx::Error::Protocol(format!("table {name} is not in the catalog")))
}

/// The head row: writer epoch, head sequence, newest write set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Head {
    /// Writer epoch.
    pub epoch: u64,
    /// Newest committed sequence number.
    pub head_seq: u64,
    /// Newest committed write set.
    pub last_write_set_uid: Option<String>,
}

fn u(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn i(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// The head row, if written.
pub async fn read_head(c: &mut AnyConnection) -> Result<Option<Head>, sqlx::Error> {
    let row =
        sqlx::query("SELECT `writer_epoch`, `head_seq`, `last_write_set_uid` FROM `system_store_head` WHERE `id` = 1")
            .fetch_optional(&mut *c)
            .await?;
    Ok(match row {
        Some(r) => Some(Head {
            epoch: u(r.try_get(0)?),
            head_seq: u(r.try_get(1)?),
            last_write_set_uid: r.try_get(2)?,
        }),
        None => None,
    })
}

/// Write the head row.
pub async fn write_head(c: &mut AnyConnection, d: &dyn Dialect, head: &Head, now_us: i64) -> Result<(), sqlx::Error> {
    let sql = format!(
        "INSERT INTO `system_store_head` (`id`, `writer_epoch`, `head_seq`, `last_write_set_uid`, `updated_us`) VALUES (1, ?, ?, ?, ?){}",
        d.upsert_suffix(&["`id`"], &["`writer_epoch`", "`head_seq`", "`last_write_set_uid`", "`updated_us`"])
    );
    let uid = head.last_write_set_uid.clone().map_or(Bind::NullText, Bind::Text);
    stmt(
        sql,
        vec![
            Bind::Int(i(head.epoch)),
            Bind::Int(i(head.head_seq)),
            uid,
            Bind::Int(now_us),
        ],
    )
    .execute(&mut *c)
    .await?;
    Ok(())
}

/// Record a committed write set.
pub async fn insert_write_set(
    c: &mut AnyConnection,
    ws: &WriteSet,
    digest: &str,
    now_us: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO `system_write_set` (`write_set_uid`, `epoch`, `seq_from`, `seq_to`, `row_count`, `digest`, `committed_us`) VALUES (?, ?, ?, ?, ?, ?, ?)"
    )
        .bind(ws.write_set_uid.clone())
        .bind(i(ws.epoch))
        .bind(i(ws.seq_from))
        .bind(i(ws.seq_to))
        .bind(ws.row_count() as i64)
        .bind(digest.to_string())
        .bind(now_us)
        .execute(&mut *c).await?;
    Ok(())
}

/// `seq_from` and `seq_to` of the committed write set `uid`, if any.
pub async fn find_write_set(c: &mut AnyConnection, uid: &str) -> Result<Option<(u64, u64)>, sqlx::Error> {
    let row = sqlx::query("SELECT `seq_from`, `seq_to` FROM `system_write_set` WHERE `write_set_uid` = ?")
        .bind(uid.to_string())
        .fetch_optional(&mut *c)
        .await?;
    Ok(match row {
        Some(r) => Some((u(r.try_get(0)?), u(r.try_get(1)?))),
        None => None,
    })
}

/// The newest `limit` committed write sets: uid, `seq_from`, `seq_to`, newest first.
pub async fn recent_write_sets(c: &mut AnyConnection, limit: usize) -> Result<Vec<(String, u64, u64)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT `write_set_uid`, `seq_from`, `seq_to` FROM `system_write_set` ORDER BY `seq_to` DESC LIMIT ?",
    )
    .bind(limit as i64)
    .fetch_all(&mut *c)
    .await?;
    rows.iter()
        .map(|r| Ok((r.try_get(0)?, u(r.try_get(1)?), u(r.try_get(2)?))))
        .collect()
}

/// Newest stored publication generation (0 before the first).
pub async fn publication_head(c: &mut AnyConnection) -> Result<u64, sqlx::Error> {
    let v: Option<i64> = sqlx::query_scalar("SELECT MAX(`generation`) FROM `directory_publication`")
        .fetch_one(&mut *c)
        .await?;
    Ok(u(v.unwrap_or(0)))
}

/// Append a write set to the buffer's replay log.
pub async fn insert_buffer_log(
    c: &mut AnyConnection,
    ws: &WriteSet,
    body: &str,
    now_us: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO `system_buffer_log` (`write_set_uid`, `seq_from`, `seq_to`, `epoch`, `row_count`, `body`, `buffered_us`) VALUES (?, ?, ?, ?, ?, ?, ?)"
    )
        .bind(ws.write_set_uid.clone())
        .bind(i(ws.seq_from))
        .bind(i(ws.seq_to))
        .bind(i(ws.epoch))
        .bind(ws.row_count() as i64)
        .bind(body.to_string())
        .bind(now_us)
        .execute(&mut *c).await?;
    Ok(())
}

/// One write set of the buffer's replay log.
#[derive(Debug, Clone)]
pub struct Buffered {
    /// Write set uid.
    pub uid: String,
    /// First sequence number.
    pub seq_from: u64,
    /// Last sequence number.
    pub seq_to: u64,
    /// Rows.
    pub row_count: u64,
    /// JSON of the write set.
    pub body: String,
}

/// The oldest `limit` write sets of the buffer not replayed yet, in sequence order.
pub async fn pending_buffer_log(c: &mut AnyConnection, limit: usize) -> Result<Vec<Buffered>, sqlx::Error> {
    let rows = sqlx
        ::query("SELECT `write_set_uid`, `seq_from`, `seq_to`, `row_count`, `body` FROM `system_buffer_log` WHERE `replayed_us` IS NULL ORDER BY `seq_from` LIMIT ?")
        .bind(limit as i64)
        .fetch_all(&mut *c).await?;
    rows.iter()
        .map(|r| {
            Ok(Buffered {
                uid: r.try_get(0)?,
                seq_from: u(r.try_get(1)?),
                seq_to: u(r.try_get(2)?),
                row_count: u(r.try_get(3)?),
                body: r.try_get(4)?,
            })
        })
        .collect()
}

/// Mark the buffered write sets `uids` replayed at `now_us`.
pub async fn mark_replayed(c: &mut AnyConnection, uids: &[String], now_us: i64) -> Result<(), sqlx::Error> {
    for uid in uids {
        sqlx::query("UPDATE `system_buffer_log` SET `replayed_us` = ? WHERE `write_set_uid` = ?")
            .bind(now_us)
            .bind(uid.clone())
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// Whether the buffered write set `uid` was replayed; `None` when it is not in the log.
pub async fn buffer_log_replayed(c: &mut AnyConnection, uid: &str) -> Result<Option<bool>, sqlx::Error> {
    let row = sqlx::query("SELECT `replayed_us` FROM `system_buffer_log` WHERE `write_set_uid` = ?")
        .bind(uid.to_string())
        .fetch_optional(&mut *c)
        .await?;
    Ok(match row {
        Some(r) => Some(r.try_get::<Option<i64>, _>(0)?.is_some()),
        None => None,
    })
}

/// Write sets, rows and oldest buffering time of the buffer's log entries not replayed yet, and
/// the number of entries in all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BufferStats {
    /// Write sets waiting for the replay.
    pub sets: u64,
    /// Their rows.
    pub rows: u64,
    /// When the oldest of them was buffered.
    pub oldest_us: Option<i64>,
    /// Log entries, replayed ones included.
    pub entries: u64,
}

/// The buffer's statistics.
pub async fn buffer_stats(c: &mut AnyConnection) -> Result<BufferStats, sqlx::Error> {
    let r = sqlx
        ::query("SELECT COUNT(*), CAST(COALESCE(SUM(`row_count`), 0) AS SIGNED), MIN(`buffered_us`) FROM `system_buffer_log` WHERE `replayed_us` IS NULL")
        .fetch_one(&mut *c).await?;
    let entries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM `system_buffer_log`")
        .fetch_one(&mut *c)
        .await?;
    Ok(BufferStats {
        sets: u(r.try_get(0)?),
        rows: u(r.try_get(1)?),
        oldest_us: r.try_get(2)?,
        entries: u(entries),
    })
}

/// Empty every table of the buffer (after a replay checked out).
pub async fn clear_buffer(c: &mut AnyConnection) -> Result<(), sqlx::Error> {
    for t in kunlun_system_schema::TABLES {
        sqlx::query(AssertSqlSafe(format!("DELETE FROM {}", q(t.name))))
            .execute(&mut *c)
            .await?;
    }
    for t in kunlun_system_schema::STORE_TABLES {
        sqlx::query(AssertSqlSafe(format!("DELETE FROM {}", q(t))))
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// Record that the key `key` of `table` was deleted by the write set ending at `seq`.
pub async fn upsert_tombstone(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    table: &str,
    key: &str,
    seq: u64,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        "INSERT INTO `system_buffer_tombstone` (`tbl`, `key_text`, `seq`) VALUES (?, ?, ?){}",
        d.upsert_suffix(&["`tbl`", "`key_text`"], &["`seq`"])
    );
    stmt(
        sql,
        vec![
            Bind::Text(table.to_string()),
            Bind::Text(key.to_string()),
            Bind::Int(i(seq)),
        ],
    )
    .execute(&mut *c)
    .await?;
    Ok(())
}

/// Forget the deletion of `key` of `table` (the key was written again).
pub async fn delete_tombstone(c: &mut AnyConnection, table: &str, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM `system_buffer_tombstone` WHERE `tbl` = ? AND `key_text` = ?")
        .bind(table.to_string())
        .bind(key.to_string())
        .execute(&mut *c)
        .await?;
    Ok(())
}

/// Keys of `table` deleted while buffering.
pub async fn tombstones(c: &mut AnyConnection, table: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT `key_text` FROM `system_buffer_tombstone` WHERE `tbl` = ?")
        .bind(table.to_string())
        .fetch_all(&mut *c)
        .await
}

/// Outcome of the storage check of the primary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageCheck {
    /// Committed write sets.
    pub write_sets: u64,
    /// Write sets whose `seq_from` does not follow another write set's `seq_to`.
    pub gaps: u64,
    /// Whether the sequence numbers of the write sets cover `[min, max]` exactly once.
    pub contiguous: bool,
    /// Largest `seq_to`.
    pub max_seq: u64,
    /// Events whose postings of one asset do not add up to 0.
    pub unbalanced: u64,
    /// The head row.
    pub head: Option<Head>,
}

impl StorageCheck {
    /// Whether every check passed for the expected head `head_seq` and the watermark
    /// `confirmed_seq`; the reason otherwise.
    pub fn verdict(&self, head_seq: u64, confirmed_seq: u64) -> Result<(), String> {
        if self.gaps > 0 || !self.contiguous {
            return Err(format!(
                "the write sets are not consecutive ({} gaps over {} write sets)",
                self.gaps, self.write_sets
            ));
        }
        if self.unbalanced > 0 {
            return Err(format!(
                "{} events have postings that do not add up to 0",
                self.unbalanced
            ));
        }
        let stored = self.head.as_ref().map_or(0, |h| h.head_seq);
        if stored != head_seq || (self.write_sets > 0 && self.max_seq != head_seq) {
            return Err(format!(
                "the stored head is {stored} (write sets up to {}), the store's head is {head_seq}",
                self.max_seq
            ));
        }
        if stored < confirmed_seq {
            return Err(format!("the stored head {stored} is behind the watermark {confirmed_seq}: the database was restored or lost write sets"));
        }
        Ok(())
    }
}

/// Run the storage check: consecutive write sets, balanced postings, the head row.
pub async fn storage_check(c: &mut AnyConnection) -> Result<StorageCheck, sqlx::Error> {
    let r = sqlx
        ::query("SELECT COUNT(*), COALESCE(MIN(`seq_from`), 0), COALESCE(MAX(`seq_to`), 0), CAST(COALESCE(SUM(`seq_to` - `seq_from` + 1), 0) AS SIGNED) FROM `system_write_set`")
        .fetch_one(&mut *c).await?;
    let (count, min, max, covered) = (u(r.try_get(0)?), u(r.try_get(1)?), u(r.try_get(2)?), u(r.try_get(3)?));
    let gaps: i64 = sqlx
        ::query_scalar(
            "SELECT COUNT(*) FROM `system_write_set` a WHERE a.`seq_from` > (SELECT MIN(`seq_from`) FROM `system_write_set`) AND NOT EXISTS (SELECT 1 FROM `system_write_set` b WHERE b.`seq_to` = a.`seq_from` - 1)"
        )
        .fetch_one(&mut *c).await?;
    let unbalanced: i64 = sqlx
        ::query_scalar(
            "SELECT COUNT(*) FROM (SELECT `event_uid` FROM `ledger_posting` GROUP BY `event_uid`, `asset_kind`, `ccy`, `market`, `symbol` HAVING SUM(COALESCE(`delta_minor`, 0)) <> 0 OR SUM(COALESCE(`delta_qty`, 0)) <> 0) x"
        )
        .fetch_one(&mut *c).await?;
    let contiguous = count == 0 || covered == max - min + 1;
    Ok(StorageCheck {
        write_sets: count,
        gaps: u(gaps),
        contiguous,
        max_seq: max,
        unbalanced: u(unbalanced),
        head: read_head(c).await?,
    })
}

#[cfg(test)]
mod tests {
    use kunlun_db::dialect::{MySqlDialect, SqliteDialect};
    use serde_json::json;

    use super::*;

    #[test]
    fn statements_quote_every_identifier() {
        let t = table("sys_user_fund").unwrap();
        assert_eq!(
            upsert_sql(&MySqlDialect, t, 2),
            "INSERT INTO `sys_user_fund` (`user_id`, `fund_code`, `granted_us`, `granted_by`) VALUES (?, ?, ?, ?), (?, ?, ?, ?) AS new ON DUPLICATE KEY UPDATE `granted_us` = new.`granted_us`, `granted_by` = new.`granted_by`"
        );
        assert_eq!(
            upsert_sql(&SqliteDialect, t, 1),
            "INSERT INTO `sys_user_fund` (`user_id`, `fund_code`, `granted_us`, `granted_by`) VALUES (?, ?, ?, ?) ON CONFLICT (`user_id`, `fund_code`) DO UPDATE SET `granted_us` = excluded.`granted_us`, `granted_by` = excluded.`granted_by`"
        );
        assert_eq!(key_where(t), "`user_id` = ? AND `fund_code` = ?");
        let audit = table("audit_log").unwrap();
        let sql = insert_sql(audit, 1, "INSERT");
        assert!(sql.contains("`before`, `after`"), "{sql}");
        assert_eq!(sql.matches('?').count(), audit.columns.len());
        let lot = table("ledger_lot").unwrap();
        let list = select_list(lot, Some("l"));
        assert!(list.contains("CAST(l.`px` AS CHAR) AS `px`"), "{list}");
        assert!(list.starts_with("l.`lot_move_uid`"), "{list}");
        let list = select_list(table("ledger_event").unwrap(), Some("e"));
        assert!(
            list.contains("CAST(e.`transfer_pnl` AS CHAR) AS `transfer_pnl`"),
            "a signed decimal reads back as text: {list}"
        );
        assert!(select_list(table("ledger_txn").unwrap(), None).contains("CAST(`basis_px` AS CHAR) AS `basis_px`"));
    }

    #[test]
    fn values_bind_by_column_type() {
        assert_eq!(bind_of(ColumnType::Int, Some(&json!(7))), Bind::Int(7));
        assert_eq!(bind_of(ColumnType::Int, Some(&Value::Null)), Bind::NullInt);
        assert_eq!(bind_of(ColumnType::Int, None), Bind::NullInt);
        assert_eq!(bind_of(ColumnType::Bool, Some(&json!(true))), Bind::Int(1));
        assert_eq!(bind_of(ColumnType::Bool, Some(&json!(false))), Bind::Int(0));
        assert_eq!(
            bind_of(ColumnType::Text(4), Some(&json!("B001"))),
            Bind::Text("B001".into())
        );
        assert_eq!(
            bind_of(ColumnType::Decimal, Some(&json!("1500.00"))),
            Bind::Text("1500.00".into())
        );
        assert_eq!(
            bind_of(ColumnType::SignedDecimal, Some(&json!("-1250.5"))),
            Bind::Text("-1250.5".into())
        );
        assert_eq!(bind_of(ColumnType::SignedDecimal, None), Bind::NullText);
        assert_eq!(
            bind_of(ColumnType::Json, Some(&json!(["cna"]))),
            Bind::Text(r#"["cna"]"#.into())
        );
        assert_eq!(bind_of(ColumnType::Json, None), Bind::NullText);
    }

    #[test]
    fn the_storage_check_names_what_failed() {
        let head = |h: u64| {
            Some(Head {
                epoch: 1,
                head_seq: h,
                last_write_set_uid: None,
            })
        };
        let ok = StorageCheck {
            write_sets: 3,
            gaps: 0,
            contiguous: true,
            max_seq: 16,
            unbalanced: 0,
            head: head(16),
        };
        assert_eq!(ok.verdict(16, 16), Ok(()));
        assert!(StorageCheck { gaps: 1, ..ok.clone() }
            .verdict(16, 0)
            .unwrap_err()
            .contains("not consecutive"));
        assert!(StorageCheck {
            contiguous: false,
            ..ok.clone()
        }
        .verdict(16, 0)
        .unwrap_err()
        .contains("not consecutive"));
        assert!(StorageCheck {
            unbalanced: 2,
            ..ok.clone()
        }
        .verdict(16, 0)
        .unwrap_err()
        .contains("2 events"));
        assert!(ok.verdict(17, 0).unwrap_err().contains("the store's head is 17"));
        assert!(ok.verdict(16, 20).unwrap_err().contains("behind the watermark 20"));
        let empty = StorageCheck {
            write_sets: 0,
            gaps: 0,
            contiguous: true,
            max_seq: 0,
            unbalanced: 0,
            head: None,
        };
        assert_eq!(empty.verdict(0, 0), Ok(()));
    }
}
