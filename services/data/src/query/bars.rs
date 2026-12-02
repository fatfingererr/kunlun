//! [`BarStore`]: where bar queries read kunlun-quote's 5-minute bars (`quote_cna_bar`), whether that
//! store is usable, and one keyset page of it.
//!
//! | `[bars] source` | Reads | Usable when |
//! |---|---|---|
//! | `none` | nothing | never: every query is `unavailable` |
//! | `mysql_cross_db` | `{database}.quote_cna_bar` through this service's own MySQL pool (a read-only grant on the quote database of the same instance) | this service's database is connected (`[database] backend = "mysql"`) and the quote schema is new enough |
//! | `sqlite_file` | kunlun-quote's SQLite file on this host, opened read-only with its own small pool (this service's single SQLite connection stays the writer's) | the file exists and its schema is new enough |
//!
//! # Schema check
//!
//! Before the first page, and again after any failure, the store reads the newest applied version
//! from kunlun-quote's migration bookkeeping table (`[bars] migrations_table`) and requires at
//! least `[bars] required_schema_version`. A failed check (missing file, no connection, no grant,
//! old schema) answers `unavailable` with the reason and is retried after [`RECHECK_INTERVAL`];
//! the change between usable and unavailable is logged once (an error when it becomes
//! unavailable). A failed page also makes the next query check again.
//!
//! # Page
//!
//! ```sql
//! SELECT bar_end_us, open_m, high_m, low_m, close_m, px_scale, volume, is_final, rev
//!   FROM quote_cna_bar
//!  WHERE symbol = ? AND period_s = ? AND bar_end_us > ?cursor AND bar_end_us >= ?from+period
//!    AND bar_end_us <= ?to [AND is_final = 1]
//!  ORDER BY bar_end_us LIMIT ?n+1
//! ```
//!
//! Every condition is on the primary key `(symbol, period_s, bar_end_us)`, so a page is one index
//! range however deep the cursor. `n` is the page's limit capped by the byte budget of a client
//! frame; the extra row only says whether more follow. A page without bars checks whether the
//! symbol ever had a bar (`SELECT 1 … LIMIT 1`): never is `unknown_symbol`, otherwise the range
//! is simply empty (`ok`). Prices are the stored mantissas at the row's scale.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, BARS_MAX_LIMIT, BARS_MAX_PAGE_BYTES, BAR_WIRE_LEN};
use kunlun_common::market::format_scaled;
use kunlun_common::quote::cna::{period_us, CnaBar};
use sqlx::any::AnyRow;
use sqlx::{AssertSqlSafe, Row};
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{error, info};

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

/// Most bars one page holds: the query limit's cap and the byte budget of a client frame.
pub const MAX_PAGE_BARS: usize = {
    let by_bytes = BARS_MAX_PAGE_BYTES / BAR_WIRE_LEN;
    let by_limit = BARS_MAX_LIMIT as usize;
    if by_bytes < by_limit {
        by_bytes
    } else {
        by_limit
    }
};

const BAR_TABLE: &str = "quote_cna_bar";
const PAGE_COLS: &str = "bar_end_us, open_m, high_m, low_m, close_m, px_scale, volume, is_final, rev";

/// Whether the store was found usable.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Health {
    /// Not checked yet, or a page failed since the last check.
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

/// The bar store of bar queries.
pub struct BarStore {
    source: BarsSource,
    backend: Backend,
    migrations_table: String,
    required: i64,
    health: Mutex<Health>,
    metrics: Arc<DataMetrics>,
}

impl std::fmt::Debug for BarStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BarStore")
            .field("source", &self.source)
            .field("health", &*self.lock())
            .finish_non_exhaustive()
    }
}

/// Usable state of the store, for logs and the administration interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStatus {
    /// Whether the last check passed (and no page failed since).
    pub ok: bool,
    /// The schema version found, when usable.
    pub version: Option<i64>,
    /// Why it is not usable, when known.
    pub reason: Option<String>,
}

impl BarStore {
    /// The store `[bars]` names. With `mysql_cross_db` the rows are read through `pool`, this
    /// service's own database pool.
    pub fn new(cfg: &DataConfig, pool: PoolHandle, metrics: Arc<DataMetrics>) -> Arc<Self> {
        let backend = match cfg.bars.source {
            BarsSource::None => Backend::None,
            BarsSource::MysqlCrossDb => Backend::Mysql {
                pool,
                own_backend: cfg.database.backend,
                database: cfg.bars.database.clone(),
            },
            BarsSource::SqliteFile => Backend::Sqlite {
                path: cfg.bars.sqlite_path.clone(),
                pool: tokio::sync::Mutex::new(None),
                max_connections: u32::try_from(cfg.query.max_concurrent).unwrap_or(u32::MAX).max(1),
                open_timeout: Duration::from_millis(cfg.database.acquire_timeout_ms.max(1)),
            },
        };
        Self::with_backend(
            cfg.bars.source,
            backend,
            cfg.bars.migrations_table.clone(),
            cfg.bars.required_schema_version,
            metrics,
        )
    }

    /// A store reading kunlun-quote's SQLite file at `path` (tests and tools).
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
            metrics,
        )
    }

    /// A store reading `{database}.quote_cna_bar` through `pool`, an open MySQL pool (tests and tools).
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
            metrics,
        )
    }

    fn with_backend(
        source: BarsSource,
        backend: Backend,
        migrations_table: String,
        required: i64,
        metrics: Arc<DataMetrics>,
    ) -> Arc<Self> {
        Arc::new(Self {
            source,
            backend,
            migrations_table,
            required,
            health: Mutex::new(Health::Unchecked),
            metrics,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Health> {
        self.health.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `[bars] source`.
    pub fn source(&self) -> BarsSource {
        self.source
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
            Backend::Mysql { database, .. } => format!("mysql_cross_db table={database}.{BAR_TABLE}"),
            Backend::Sqlite { path, .. } => format!("sqlite_file path=\"{}\"", path.display()),
        }
    }

    /// Fully qualified names of the bar table and the migration table.
    fn tables(&self) -> (String, String) {
        match &self.backend {
            Backend::Mysql { database, .. } => (
                format!("{database}.{BAR_TABLE}"),
                format!("{database}.{}", self.migrations_table),
            ),
            _ => (BAR_TABLE.to_string(), self.migrations_table.clone()),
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
                        "data.query: bars.source.ready source={} {} version={version} required={}",
                        self.source.as_str(),
                        self.describe(),
                        self.required
                    );
                }
                *h = Health::Ready(version);
                self.metrics.query.set_bars_source_ok(true);
            }
            Err(reason) => {
                if was_down.as_deref() != Some(reason.as_str()) {
                    error!(
                        "data.query: bars.source.unavailable source={} {} reason=\"{reason}\"",
                        self.source.as_str(),
                        self.describe()
                    );
                }
                *h = Health::Unavailable {
                    reason,
                    retry_at: Instant::now() + RECHECK_INTERVAL,
                };
                self.metrics.query.set_bars_source_ok(false);
            }
        }
    }

    /// A page failed: the next query checks the store again.
    async fn page_failed(&self, reason: &str) {
        error!(
            "data.query: bars.read.failed source={} {} err=\"{reason}\"",
            self.source.as_str(),
            self.describe()
        );
        *self.lock() = Health::Unchecked;
        self.metrics.query.set_bars_source_ok(false);
        if let Backend::Sqlite { pool, .. } = &self.backend {
            if let Some(p) = pool.lock().await.take() {
                p.close().await;
            }
        }
    }

    /// The pool to read with, connected (or opened) now.
    async fn pool(&self) -> Result<DbPool, String> {
        match &self.backend {
            Backend::None => Err("no bar store is configured ([bars] source = \"none\")".into()),
            Backend::Mysql {
                own_backend: DbBackend::Sqlite,
                ..
            } => Err(
                "[bars] source = \"mysql_cross_db\" reads the MySQL instance, but [database] backend is sqlite".into(),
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
        let (_, migrations) = self.tables();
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

    /// One page of bars for `q`, a query that passed [`BarsQuery::check`].
    pub async fn page(&self, q: &BarsQuery) -> BarsPage {
        let unavailable = |reason: String| BarsPage::empty(q.request_id, BarsResult::Unavailable, q.cursor_us, reason);
        let db = match self.usable().await {
            Ok(db) => db,
            Err(reason) => {
                return unavailable(reason);
            }
        };
        let limit = usize::from(q.effective_limit(BARS_MAX_LIMIT)).min(MAX_PAGE_BARS);
        let rows = match self.read(&db, q, limit + 1).await {
            Ok(rows) => rows,
            Err(e) => {
                let reason = format!("reading the bars failed: {e}");
                self.page_failed(&reason).await;
                return unavailable(reason);
            }
        };
        if rows.is_empty() {
            match self.ever_had_bars(&db, q).await {
                Ok(true) => {}
                Ok(false) => {
                    return BarsPage::empty(
                        q.request_id,
                        BarsResult::UnknownSymbol,
                        q.cursor_us,
                        format!("no bar of {} was ever stored", q.symbol),
                    );
                }
                Err(e) => {
                    let reason = format!("reading the bars failed: {e}");
                    self.page_failed(&reason).await;
                    return unavailable(reason);
                }
            }
        }
        BarsPage::from_rows(q, rows, u16::try_from(limit).unwrap_or(BARS_MAX_LIMIT))
    }

    async fn read(&self, db: &DbPool, q: &BarsQuery, rows: usize) -> Result<Vec<CnaBar>, sqlx::Error> {
        let (table, _) = self.tables();
        let finals = if q.include_forming { "" } else { " AND is_final = 1" };
        let sql = format!(
            "SELECT {PAGE_COLS} FROM {table} WHERE symbol = ? AND period_s = ? AND bar_end_us > ? AND bar_end_us >= ? AND bar_end_us <= ?{finals} ORDER BY bar_end_us LIMIT ?"
        );
        let start = q.from_us.saturating_add(period_us(q.period_s));
        let found = sqlx::query(AssertSqlSafe(sql))
            .bind(q.symbol.as_str())
            .bind(i64::from(q.period_s))
            .bind(q.cursor_us)
            .bind(start)
            .bind(q.to_us)
            .bind(i64::try_from(rows).unwrap_or(i64::MAX))
            .fetch_all(db.pool())
            .await?;
        found.iter().map(bar_of).collect()
    }

    async fn ever_had_bars(&self, db: &DbPool, q: &BarsQuery) -> Result<bool, sqlx::Error> {
        let (table, _) = self.tables();
        let sql = format!("SELECT 1 FROM {table} WHERE symbol = ? AND period_s = ? LIMIT 1");
        let found = sqlx::query(AssertSqlSafe(sql))
            .bind(q.symbol.as_str())
            .bind(i64::from(q.period_s))
            .fetch_optional(db.pool())
            .await?;
        Ok(found.is_some())
    }

    /// Check the store once at startup (for `mysql_cross_db`, once this service's database is
    /// ready), so the operator sees at boot whether bar queries can be answered.
    pub async fn check_at_start(self: Arc<Self>, mut db_ready: watch::Receiver<bool>) {
        match self.source {
            BarsSource::None => {
                info!("data.query: bars.source none hint=\"bar queries are answered as unavailable\"");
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

/// One stored row as a bar.
fn bar_of(row: &AnyRow) -> Result<CnaBar, sqlx::Error> {
    let scale = u8::try_from(row.try_get::<i64, _>(5)?).unwrap_or(0);
    let px = |i: usize| -> Result<String, sqlx::Error> { Ok(format_scaled(row.try_get::<i64, _>(i)?, scale)) };
    Ok(CnaBar {
        bar_end_us: row.try_get(0)?,
        open: px(1)?,
        high: px(2)?,
        low: px(3)?,
        close: px(4)?,
        volume: u64::try_from(row.try_get::<i64, _>(6)?).unwrap_or(0),
        is_final: row.try_get::<i64, _>(7)? != 0,
        rev: u32::try_from(row.try_get::<i64, _>(8)?).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_fits_one_client_frame() {
        assert_eq!(MAX_PAGE_BARS, 927);
        const { assert!(MAX_PAGE_BARS * BAR_WIRE_LEN <= BARS_MAX_PAGE_BYTES) };
    }
}
