//! [`InstrumentStore`]: where the instrument master queries read kunlun-quote's daily A-share
//! instrument master (`quote_instrument_day`, `quote_cna_instrument`), whether that store is usable,
//! the stored days, and one keyset page of a day's rows.
//!
//! | `[instruments] source` | Reads | Usable when |
//! |---|---|---|
//! | `none` | nothing | never: every query is `unavailable` |
//! | `mysql_cross_db` | `{database}.quote_instrument_day` and `{database}.quote_cna_instrument` through this service's own MySQL pool (a read-only grant on the quote database of the same instance) | this service's database is connected (`[database] backend = "mysql"`) and the quote schema is new enough |
//! | `sqlite_file` | kunlun-quote's SQLite file on this host, opened read-only with its own small pool | the file exists and its schema is new enough |
//!
//! # Schema check
//!
//! As for the bar store ([`super::bars`]): before the first query, and again after any failure,
//! the store reads the newest applied version from kunlun-quote's migration bookkeeping table
//! (`[instruments] migrations_table`) and requires at least `[instruments]
//! required_schema_version` (4: the version that creates the instrument tables). A failed check
//! answers `unavailable` with the reason and is retried after [`RECHECK_INTERVAL`]; the change
//! between usable and unavailable is logged once.
//!
//! # Days
//!
//! ```sql
//! SELECT … FROM quote_instrument_day WHERE market = 2 ORDER BY trading_day DESC LIMIT 31
//! ```
//!
//! The newest [`MAX_DAYS`] headers, newest first; `latest_day` and `latest_status` are those of the
//! first one.
//!
//! # Page
//!
//! One read transaction, so the header and the rows always belong together even while
//! kunlun-quote publishes a new revision (it replaces the rows and the header in one transaction):
//!
//! ```sql
//! SELECT … FROM quote_instrument_day WHERE market = 2 ORDER BY trading_day DESC LIMIT 1       -- latest
//! SELECT … FROM quote_instrument_day WHERE market = 2 AND status = 2
//!  ORDER BY trading_day DESC LIMIT 1                                -- trading_day 0: newest ready
//! SELECT … FROM quote_instrument_day WHERE market = 2 AND trading_day = ?    -- a day asked for
//! SELECT … FROM quote_cna_instrument WHERE trading_day = ? AND rev = ? AND symbol > ?cursor
//!  ORDER BY symbol LIMIT ?n+1
//! ```
//!
//! | Situation | Answer |
//! |---|---|
//! | the asked day has no header or is not `ready`, or no day is ready | `not_found` (with `latest_day`, `latest_status`) |
//! | `rev` set and the day's revision is another one | `changed`, carrying the current revision |
//! | otherwise | `ok`: rows after the cursor in code order, at most the query's limit (capped by `[instruments] max_rows`) and its byte budget ([`InstrumentsPage::from_rows`]) |
//!
//! The row query is a range of the primary key `(trading_day, symbol)`. Prices are mantissas at
//! the master's scale ([`CNA_PX_SCALE`]); a row stored at another scale is converted.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kunlun_common::data_query::instrument::{
    InstrumentDays, InstrumentDaysQuery, InstrumentsPage, InstrumentsQuery, InstrumentsResult, PageHead,
    INSTRUMENTS_MAX_LIMIT,
};
use kunlun_common::instrument::{
    round_half_up_div, DayStatus, Flags, InstrumentDay, InstrumentPhase, InstrumentRow, CNA_PX_SCALE, INSTRUMENT_MARKET,
};
use sqlx::any::AnyRow;
use sqlx::{AnyConnection, AssertSqlSafe, Row};
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{error, info};

use super::bars::StoreStatus;
use crate::config::{BarsSource, DataConfig, DbBackend};
use crate::db::pool::{DbPool, PoolHandle};
use crate::db::DbNames;
use crate::metrics::DataMetrics;

/// kunlun-quote's database as operators see it: hints name its variables and program.
const QUOTE_DB: DbNames = DbNames {
    log: "data.query",
    env: "KUNLUN_QUOTE_DB",
    program: "kunlun-quote",
};

/// Time after a failed schema check before the next query checks again.
pub const RECHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Headers a `cna_instrument_days` answer holds at most (newest first).
pub const MAX_DAYS: i64 = 31;

const DAY_TABLE: &str = "quote_instrument_day";
const ROW_TABLE: &str = "quote_cna_instrument";
const DAY_COLS: &str =
    "trading_day, status, rev, phase, row_count, board_counts, digest, source, limit_computed, mismatch_count, name_outside_gb2312, attempts, last_error, started_us, published_us, updated_us";
const ROW_COLS: &str =
    "symbol, exchange, board, name, status, flags, px_scale, prev_close_m, limit_up_m, limit_down_m, limit_source, limit_pct, min_qty, qty_step, list_date, total_shares, float_shares, industry";

/// Whether the store was found usable.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Health {
    /// Not checked yet, or a query failed since the last check.
    Unchecked,
    /// The schema check passed with this version.
    Ready(i64),
    /// The last check failed; checked again from `retry_at`.
    Unavailable { reason: String, retry_at: Instant },
}

/// Where the rows are read.
enum Backend {
    None,
    Mysql {
        pool: PoolHandle,
        own_backend: DbBackend,
        database: String,
    },
    Sqlite {
        path: PathBuf,
        pool: tokio::sync::Mutex<Option<DbPool>>,
        max_connections: u32,
        open_timeout: Duration,
    },
}

/// The store of the instrument master queries.
pub struct InstrumentStore {
    source: BarsSource,
    backend: Backend,
    migrations_table: String,
    required: i64,
    max_rows: u32,
    health: Mutex<Health>,
    metrics: Arc<DataMetrics>,
}

impl std::fmt::Debug for InstrumentStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstrumentStore")
            .field("source", &self.source)
            .field("health", &*self.lock())
            .finish_non_exhaustive()
    }
}

fn small(row: &AnyRow, i: usize) -> Result<u8, sqlx::Error> {
    Ok(u8::try_from(row.try_get::<i64, _>(i)?).unwrap_or(0))
}

fn u32_of(row: &AnyRow, i: usize) -> Result<u32, sqlx::Error> {
    Ok(u32::try_from(row.try_get::<i64, _>(i)?).unwrap_or(0))
}

fn opt_u32_of(row: &AnyRow, i: usize) -> Result<Option<u32>, sqlx::Error> {
    Ok(row.try_get::<Option<i64>, _>(i)?.and_then(|v| u32::try_from(v).ok()))
}

/// One stored header as the answer's day.
fn day_of(row: &AnyRow) -> Result<InstrumentDay, sqlx::Error> {
    let code = small(row, 1)?;
    let status =
        DayStatus::from_u8(code).ok_or_else(|| sqlx::Error::Decode(format!("unknown day status {code}").into()))?;
    let counts: String = row.try_get(5)?;
    Ok(InstrumentDay {
        trading_day: u32_of(row, 0)?,
        status,
        rev: u32_of(row, 2)?,
        phase: InstrumentPhase::from_u8(small(row, 3)?),
        rows: u32_of(row, 4)?,
        board_counts: serde_json::from_str(&counts).unwrap_or_default(),
        digest: row.try_get(6)?,
        source: row.try_get(7)?,
        limit_computed: u32_of(row, 8)?,
        mismatch: u32_of(row, 9)?,
        name_outside_gb2312: u32_of(row, 10)?,
        attempts: u32_of(row, 11)?,
        last_error: row.try_get(12)?,
        started_us: row.try_get(13)?,
        published_us: row.try_get(14)?,
        updated_us: row.try_get(15)?,
    })
}

/// A mantissa at scale `from` as a mantissa at the master's scale.
fn rescale(m: i64, from: u8) -> i64 {
    match from.cmp(&CNA_PX_SCALE) {
        std::cmp::Ordering::Equal => m,
        std::cmp::Ordering::Less => m.saturating_mul(10i64.saturating_pow(u32::from(CNA_PX_SCALE - from))),
        std::cmp::Ordering::Greater => i64::try_from(round_half_up_div(
            i128::from(m),
            10i128.saturating_pow(u32::from(from - CNA_PX_SCALE)),
        ))
        .unwrap_or(m),
    }
}

/// One stored row as the answer's row.
fn row_of(row: &AnyRow) -> Result<InstrumentRow, sqlx::Error> {
    let scale = small(row, 6)?;
    let px = |i: usize| -> Result<Option<i64>, sqlx::Error> {
        Ok(row.try_get::<Option<i64>, _>(i)?.map(|m| rescale(m, scale)))
    };
    Ok(InstrumentRow {
        symbol: row.try_get(0)?,
        exchange: small(row, 1)?,
        board: small(row, 2)?,
        name: row.try_get(3)?,
        status: small(row, 4)?,
        flags: Flags(u16::try_from(row.try_get::<i64, _>(5)?).unwrap_or(0)),
        prev_close_m: px(7)?,
        limit_up_m: px(8)?,
        limit_down_m: px(9)?,
        limit_source: small(row, 10)?,
        limit_pct: row.try_get::<Option<i64>, _>(11)?.and_then(|v| u8::try_from(v).ok()),
        min_qty: u32_of(row, 12)?,
        qty_step: u32_of(row, 13)?,
        list_date: opt_u32_of(row, 14)?,
        total_shares: row.try_get(15)?,
        float_shares: row.try_get(16)?,
        industry: row.try_get(17)?,
    })
}

/// What a page read found.
enum Found {
    /// No ready day matches; the newest header when there is one, and why.
    Missing(Option<InstrumentDay>, String),
    /// The day's revision is not the asked one.
    Changed(PageHead),
    /// The rows after the cursor, read with the limit plus one.
    Rows(PageHead, Vec<InstrumentRow>),
}

impl InstrumentStore {
    /// The store `[instruments]` names. With `mysql_cross_db` the tables are read through `pool`,
    /// this service's own database pool.
    pub fn new(cfg: &DataConfig, pool: PoolHandle, metrics: Arc<DataMetrics>) -> Arc<Self> {
        let c = &cfg.instruments;
        let backend = match c.source {
            BarsSource::None => Backend::None,
            BarsSource::MysqlCrossDb => Backend::Mysql {
                pool,
                own_backend: cfg.database.backend,
                database: c.database.clone(),
            },
            BarsSource::SqliteFile => Backend::Sqlite {
                path: c.sqlite_path.clone(),
                pool: tokio::sync::Mutex::new(None),
                max_connections: u32::try_from(cfg.query.max_concurrent).unwrap_or(u32::MAX).max(1),
                open_timeout: Duration::from_millis(cfg.database.acquire_timeout_ms.max(1)),
            },
        };
        Self::with_backend(
            c.source,
            backend,
            c.migrations_table.clone(),
            c.required_schema_version,
            c.max_rows,
            metrics,
        )
    }

    /// A store reading kunlun-quote's SQLite file at `path` (tests and tools), with pages of at
    /// most [`INSTRUMENTS_MAX_LIMIT`] rows.
    pub fn sqlite_file(path: PathBuf, migrations_table: &str, required: i64, metrics: Arc<DataMetrics>) -> Arc<Self> {
        let backend = Backend::Sqlite {
            path,
            pool: tokio::sync::Mutex::new(None),
            max_connections: 2,
            open_timeout: Duration::from_secs(3),
        };
        Self::with_backend(
            BarsSource::SqliteFile,
            backend,
            migrations_table.to_string(),
            required,
            INSTRUMENTS_MAX_LIMIT,
            metrics,
        )
    }

    /// A store reading the tables of `database` through `pool`, an open MySQL pool (tests and tools).
    pub fn mysql_cross_db(
        pool: PoolHandle,
        database: &str,
        migrations_table: &str,
        required: i64,
        metrics: Arc<DataMetrics>,
    ) -> Arc<Self> {
        let backend = Backend::Mysql {
            pool,
            own_backend: DbBackend::MySql,
            database: database.to_string(),
        };
        Self::with_backend(
            BarsSource::MysqlCrossDb,
            backend,
            migrations_table.to_string(),
            required,
            INSTRUMENTS_MAX_LIMIT,
            metrics,
        )
    }

    fn with_backend(
        source: BarsSource,
        backend: Backend,
        migrations_table: String,
        required: i64,
        max_rows: u32,
        metrics: Arc<DataMetrics>,
    ) -> Arc<Self> {
        Arc::new(Self {
            source,
            backend,
            migrations_table,
            required,
            max_rows: max_rows.clamp(1, INSTRUMENTS_MAX_LIMIT),
            health: Mutex::new(Health::Unchecked),
            metrics,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Health> {
        self.health.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `[instruments] source`.
    pub fn source(&self) -> BarsSource {
        self.source
    }

    /// Most rows of one page (`[instruments] max_rows`).
    pub fn max_rows(&self) -> u32 {
        self.max_rows
    }

    /// Whether the store was last found usable, and why not.
    pub fn status(&self) -> StoreStatus {
        match &*self.lock() {
            Health::Ready(v) => StoreStatus {
                ok: true,
                version: Some(*v),
                reason: None,
            },
            Health::Unavailable { reason, .. } => StoreStatus {
                ok: false,
                version: None,
                reason: Some(reason.clone()),
            },
            Health::Unchecked => StoreStatus {
                ok: false,
                version: None,
                reason: None,
            },
        }
    }

    /// Where the store reads, for logs.
    pub fn describe(&self) -> String {
        match &self.backend {
            Backend::None => "none".to_string(),
            Backend::Mysql { database, .. } => {
                format!("mysql_cross_db tables={database}.{DAY_TABLE},{database}.{ROW_TABLE}")
            }
            Backend::Sqlite { path, .. } => format!("sqlite_file path=\"{}\"", path.display()),
        }
    }

    /// Fully qualified names of the header table, the row table and the migration table.
    fn tables(&self) -> (String, String, String) {
        match &self.backend {
            Backend::Mysql { database, .. } => (
                format!("{database}.{DAY_TABLE}"),
                format!("{database}.{ROW_TABLE}"),
                format!("{database}.{}", self.migrations_table),
            ),
            _ => (
                DAY_TABLE.to_string(),
                ROW_TABLE.to_string(),
                self.migrations_table.clone(),
            ),
        }
    }

    /// Record a check outcome; logs the change between usable and unavailable.
    fn settle(&self, outcome: Result<i64, String>) {
        let mut h = self.lock();
        let was_ok = matches!(*h, Health::Ready(_));
        let was_down = match &*h {
            Health::Unavailable { reason, .. } => Some(reason.clone()),
            _ => None,
        };
        match outcome {
            Ok(version) => {
                if !was_ok {
                    info!(
                        "data.query: instruments.source.ready source={} {} version={version} required={}",
                        self.source.as_str(),
                        self.describe(),
                        self.required
                    );
                }
                *h = Health::Ready(version);
                self.metrics.query.set_instruments_source_ok(true);
            }
            Err(reason) => {
                if was_down.as_deref() != Some(reason.as_str()) {
                    error!(
                        "data.query: instruments.source.unavailable source={} {} reason=\"{reason}\"",
                        self.source.as_str(),
                        self.describe()
                    );
                }
                *h = Health::Unavailable {
                    reason,
                    retry_at: Instant::now() + RECHECK_INTERVAL,
                };
                self.metrics.query.set_instruments_source_ok(false);
            }
        }
    }

    /// A read failed: the next query checks the store again.
    async fn read_failed(&self, reason: &str) {
        error!(
            "data.query: instruments.read.failed source={} {} err=\"{reason}\"",
            self.source.as_str(),
            self.describe()
        );
        *self.lock() = Health::Unchecked;
        self.metrics.query.set_instruments_source_ok(false);
        if let Backend::Sqlite { pool, .. } = &self.backend {
            if let Some(p) = pool.lock().await.take() {
                p.close().await;
            }
        }
    }

    /// The pool to read with, connected (or opened) now.
    async fn pool(&self) -> Result<DbPool, String> {
        match &self.backend {
            Backend::None => Err("no instrument store is configured ([instruments] source = \"none\")".into()),
            Backend::Mysql {
                own_backend: DbBackend::Sqlite,
                ..
            } => Err(
                "[instruments] source = \"mysql_cross_db\" reads the MySQL instance, but [database] backend is sqlite"
                    .into(),
            ),
            Backend::Mysql { pool, .. } => pool
                .get()
                .ok_or_else(|| "the database of kunlun-data is not connected".to_string()),
            Backend::Sqlite {
                path,
                pool,
                max_connections,
                open_timeout,
            } => {
                let mut slot = pool.lock().await;
                if let Some(p) = slot.as_ref() {
                    return Ok(p.clone());
                }
                let p = kunlun_db::pool::open_sqlite_read_only(path, *max_connections, *open_timeout)
                    .await
                    .map_err(|e| {
                        format!(
                            "cannot open kunlun-quote's SQLite file: {}",
                            e.describe_for(DbBackend::Sqlite, &QUOTE_DB)
                        )
                    })?;
                *slot = Some(p.clone());
                Ok(p)
            }
        }
    }

    /// Check the store now, whatever its state; returns the schema version found.
    pub async fn check(&self) -> Result<i64, String> {
        let outcome = match self.pool().await {
            Ok(db) => self.schema_version(&db).await,
            Err(e) => Err(e),
        };
        self.settle(outcome.clone());
        outcome
    }

    async fn schema_version(&self, db: &DbPool) -> Result<i64, String> {
        let (_, _, migrations) = self.tables();
        let sql = format!("SELECT MAX(version) FROM {migrations} WHERE success = TRUE");
        let row = sqlx::query(AssertSqlSafe(sql))
            .fetch_one(db.pool())
            .await
            .map_err(|e| format!("cannot read kunlun-quote's schema version from {migrations}: {e}"))?;
        let version: Option<i64> = row
            .try_get(0)
            .map_err(|e| format!("cannot read kunlun-quote's schema version: {e}"))?;
        match version {
            Some(v) if v >= self.required => Ok(v),
            Some(v) => Err(format!(
                "kunlun-quote's schema version {v} is older than the required {}",
                self.required
            )),
            None => Err(format!("kunlun-quote has applied no migration ({migrations} is empty)")),
        }
    }

    /// The pool, once the store is known to be usable.
    async fn usable(&self) -> Result<DbPool, String> {
        let pending = match &*self.lock() {
            Health::Ready(_) => None,
            Health::Unavailable { reason, retry_at } if Instant::now() < *retry_at => {
                return Err(reason.clone());
            }
            _ => Some(()),
        };
        if pending.is_some() {
            self.check().await?;
        }
        self.pool().await
    }

    /// The stored days, newest first ([`MAX_DAYS`] at most).
    pub async fn days(&self, q: &InstrumentDaysQuery) -> InstrumentDays {
        let db = match self.usable().await {
            Ok(db) => db,
            Err(reason) => {
                return InstrumentDays::empty(q.request_id, InstrumentsResult::Unavailable, reason);
            }
        };
        let (days, _, _) = self.tables();
        let sql = format!("SELECT {DAY_COLS} FROM {days} WHERE market = ? ORDER BY trading_day DESC LIMIT ?");
        let found = sqlx::query(AssertSqlSafe(sql))
            .bind(i64::from(INSTRUMENT_MARKET))
            .bind(MAX_DAYS)
            .fetch_all(db.pool())
            .await;
        match found.and_then(|rows| rows.iter().map(day_of).collect::<Result<Vec<_>, _>>()) {
            Ok(days) => InstrumentDays::ok(q.request_id, days),
            Err(e) => {
                let reason = format!("reading the instrument days failed: {e}");
                self.read_failed(&reason).await;
                InstrumentDays::empty(q.request_id, InstrumentsResult::Unavailable, reason)
            }
        }
    }

    /// One page of rows for `q`, a query that passed [`InstrumentsQuery::check`].
    pub async fn page(&self, q: &InstrumentsQuery) -> InstrumentsPage {
        let unavailable = |reason: String| {
            InstrumentsPage::empty(q.request_id, InstrumentsResult::Unavailable, None, &q.cursor, reason)
        };
        let db = match self.usable().await {
            Ok(db) => db,
            Err(reason) => {
                return unavailable(reason);
            }
        };
        let limit = q.effective_limit(self.max_rows);
        match self.read_page(&db, q, limit).await {
            Ok(Found::Rows(head, rows)) => InstrumentsPage::from_rows(q, &head, rows, limit),
            Ok(Found::Changed(head)) => InstrumentsPage::empty(
                q.request_id,
                InstrumentsResult::Changed,
                Some(&head),
                "",
                format!("day {} is at revision {}, not {}", head.trading_day, head.rev, q.rev),
            ),
            Ok(Found::Missing(latest, detail)) => {
                let mut page =
                    InstrumentsPage::empty(q.request_id, InstrumentsResult::NotFound, None, &q.cursor, detail);
                if let Some(l) = latest {
                    page.latest_day = l.trading_day;
                    page.latest_status = Some(l.status);
                }
                page
            }
            Err(e) => {
                let reason = format!("reading the instrument master failed: {e}");
                self.read_failed(&reason).await;
                unavailable(reason)
            }
        }
    }

    /// The header and the rows of one page, read in one transaction.
    async fn read_page(&self, db: &DbPool, q: &InstrumentsQuery, limit: u32) -> Result<Found, sqlx::Error> {
        let mut tx = db.pool().begin().await?;
        let found = self.read_in(&mut tx, q, limit).await;
        let _ = tx.commit().await;
        found
    }

    async fn read_in(&self, c: &mut AnyConnection, q: &InstrumentsQuery, limit: u32) -> Result<Found, sqlx::Error> {
        let (days, rows, _) = self.tables();
        let market = i64::from(INSTRUMENT_MARKET);
        let newest = format!("SELECT {DAY_COLS} FROM {days} WHERE market = ? ORDER BY trading_day DESC LIMIT 1");
        let latest = sqlx::query(AssertSqlSafe(newest))
            .bind(market)
            .fetch_optional(&mut *c)
            .await?
            .as_ref()
            .map(day_of)
            .transpose()?;
        let day = if q.trading_day == 0 {
            let sql = format!(
                "SELECT {DAY_COLS} FROM {days} WHERE market = ? AND status = ? ORDER BY trading_day DESC LIMIT 1"
            );
            let found = sqlx::query(AssertSqlSafe(sql))
                .bind(market)
                .bind(i64::from(DayStatus::Ready.as_u8()))
                .fetch_optional(&mut *c)
                .await?;
            match found.as_ref().map(day_of).transpose()? {
                Some(d) => d,
                None => {
                    return Ok(Found::Missing(
                        latest,
                        "no day of the instrument master is ready".into(),
                    ));
                }
            }
        } else {
            let sql = format!("SELECT {DAY_COLS} FROM {days} WHERE market = ? AND trading_day = ?");
            let found = sqlx::query(AssertSqlSafe(sql))
                .bind(market)
                .bind(i64::from(q.trading_day))
                .fetch_optional(&mut *c)
                .await?;
            match found.as_ref().map(day_of).transpose()? {
                Some(d) if d.status == DayStatus::Ready => d,
                Some(d) => {
                    return Ok(Found::Missing(latest, format!("day {} is {}", d.trading_day, d.status)));
                }
                None => {
                    return Ok(Found::Missing(latest, format!("day {} is not stored", q.trading_day)));
                }
            }
        };
        let head = PageHead::of(&day, latest.as_ref());
        if q.rev != 0 && q.rev != day.rev {
            return Ok(Found::Changed(head));
        }
        let sql = format!(
            "SELECT {ROW_COLS} FROM {rows} WHERE trading_day = ? AND rev = ? AND symbol > ? ORDER BY symbol LIMIT ?"
        );
        let found = sqlx::query(AssertSqlSafe(sql))
            .bind(i64::from(day.trading_day))
            .bind(i64::from(day.rev))
            .bind(q.cursor.as_str())
            .bind(i64::from(limit) + 1)
            .fetch_all(&mut *c)
            .await?;
        let rows = found.iter().map(row_of).collect::<Result<Vec<_>, _>>()?;
        Ok(Found::Rows(head, rows))
    }

    /// Check the store once at startup (for `mysql_cross_db`, once this service's database is
    /// ready), so the operator sees at boot whether instrument queries can be answered.
    pub async fn check_at_start(self: Arc<Self>, mut db_ready: watch::Receiver<bool>) {
        match self.source {
            BarsSource::None => {
                info!("data.query: instruments.source none hint=\"instrument master queries are answered as unavailable\"");
                return;
            }
            BarsSource::MysqlCrossDb
                if matches!(
                    &self.backend,
                    Backend::Mysql {
                        own_backend: DbBackend::MySql,
                        ..
                    }
                ) =>
            {
                let Ok(_) = db_ready.wait_for(|r| *r).await else {
                    return;
                };
            }
            _ => {}
        }
        let _ = self.check().await;
    }

    /// Close the store's own pool (`sqlite_file`).
    pub async fn close(&self) {
        if let Backend::Sqlite { pool, .. } = &self.backend {
            if let Some(p) = pool.lock().await.take() {
                p.close().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_of_another_scale_are_converted() {
        assert_eq!(rescale(1171, 2), 1171);
        assert_eq!(rescale(117, 1), 1170);
        assert_eq!(rescale(11_715, 3), 1172, "half up");
        assert_eq!(rescale(11_714, 3), 1171);
        assert_eq!(rescale(-11_715, 3), -1171);
    }
}
