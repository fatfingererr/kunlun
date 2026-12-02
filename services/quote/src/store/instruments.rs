//! The daily instrument master in the quote store: one header per (market, trading day) in
//! `quote_instrument_day` and the A-share rows of the ready days in `quote_cna_instrument`
//! (migration 4, [`kunlun_common::instrument`]).
//!
//! | Write | When | Statement |
//! |---|---|---|
//! | day start ([`Store::instrument_day_start`]) | the market's day starts (and at startup) | insert-ignore of a `pending` or `non_trading` header: an existing header is never touched |
//! | attempt ([`Store::instrument_attempt`]) | a fetch attempt starts | `attempts + 1`, `started_us` (the header is created `pending` when missing) |
//! | failure ([`Store::instrument_failure`]) | a fetch attempt fails | `last_error`; giving up turns a day without a version `failed` (a ready day stays ready) |
//! | publication ([`Store::instrument_publish`]) | a version is complete | one transaction: the next `rev`, delete the day's rows, insert the new ones, the header `ready` with the version's counts and digest |
//! | retention ([`Store::instrument_retain`]) | after a publication | delete the rows and headers older than the `keep_days`-th newest ready day |
//!
//! **Primary only.** Unlike the other writes of the store, these go straight to the primary
//! database and never to the local buffer: kunlun-data reads the master from the primary, so a
//! buffered version would serve nobody. While the store buffers (MySQL unreachable) every call
//! fails, and the job retries later.
//!
//! **Readers** read the header first and then page the rows `WHERE trading_day = ? AND rev = ?`
//! by code: the publication replaces rows and header together, so a reader never sees a mixture.
//!
//! **Retention** counts ready days only: a failed or non-trading day neither counts nor triggers
//! a deletion, and nothing is deleted before a new day is published, so the newest `keep_days`
//! ready days always stay.

use std::collections::BTreeMap;
use std::time::Duration;

use kunlun_common::instrument::gb2312::outside_gb2312;
use kunlun_common::instrument::{
    rows_digest, Board, DayStatus, InstrumentDay, InstrumentPhase, InstrumentRow, LimitSource, MAX_INDUSTRY_CHARS,
    MAX_NAME_CHARS,
};
use kunlun_db::dialect::Dialect;
use kunlun_db::pool::DbPool;
use sqlx::any::AnyRow;
use sqlx::{AnyConnection, AssertSqlSafe, Row};

use super::rows::clip_chars;
use super::{Store, StoreMode};

/// Longest wait for one read of the master.
pub const INSTRUMENT_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest wait for one publication (thousands of rows in one transaction).
pub const INSTRUMENT_PUBLISH_TIMEOUT: Duration = Duration::from_secs(120);
/// Longest `last_error` stored (characters).
pub const MAX_LAST_ERROR_CHARS: usize = 255;
/// Rows deleted per statement by the retention.
const RETAIN_BATCH: i64 = 10_000;

const DAY_COLS: &str =
    "market, trading_day, status, rev, phase, row_count, board_counts, digest, source, limit_computed, mismatch_count, name_outside_gb2312, attempts, last_error, started_us, published_us, updated_us";
const ROW_COLS: &str =
    "trading_day, symbol, rev, exchange, board, name, status, flags, px_scale, prev_close_m, limit_up_m, limit_down_m, limit_source, limit_pct, min_qty, qty_step, list_date, total_shares, float_shares, industry, source, updated_us";
const ROW_COL_COUNT: usize = 22;

fn sql(s: String) -> AssertSqlSafe<String> {
    AssertSqlSafe(s)
}

/// One header row of `quote_instrument_day`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayRow {
    /// Market code.
    pub market: u8,
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// State of the day.
    pub status: DayStatus,
    /// Revision of the rows; 0 while none.
    pub rev: u32,
    /// Phase of the revision.
    pub phase: Option<InstrumentPhase>,
    /// Rows of the revision.
    pub row_count: u32,
    /// Rows per board name.
    pub board_counts: BTreeMap<String, u32>,
    /// Digest of the rows.
    pub digest: Option<String>,
    /// Source of the rows.
    pub source: Option<String>,
    /// Rows whose limits kunlun computed.
    pub limit_computed: u32,
    /// Differences the last confirmation found.
    pub mismatch_count: u32,
    /// Rows whose name has a character outside GB2312.
    pub name_outside_gb2312: u32,
    /// Fetch attempts of the day.
    pub attempts: u32,
    /// Error of the last failed attempt.
    pub last_error: Option<String>,
    /// Start of the latest attempt.
    pub started_us: Option<i64>,
    /// Publication of the revision.
    pub published_us: Option<i64>,
    /// Last change.
    pub updated_us: i64,
}

impl DayRow {
    /// A header of `day` without rows.
    pub fn empty(market: u8, trading_day: u32, status: DayStatus, at_us: i64) -> Self {
        Self {
            market,
            trading_day,
            status,
            rev: 0,
            phase: None,
            row_count: 0,
            board_counts: BTreeMap::new(),
            digest: None,
            source: None,
            limit_computed: 0,
            mismatch_count: 0,
            name_outside_gb2312: 0,
            attempts: 0,
            last_error: None,
            started_us: None,
            published_us: None,
            updated_us: at_us,
        }
    }

    /// The header as kunlun-data answers it.
    pub fn view(&self) -> InstrumentDay {
        InstrumentDay {
            trading_day: self.trading_day,
            status: self.status,
            rev: self.rev,
            phase: self.phase,
            rows: self.row_count,
            board_counts: self.board_counts.clone(),
            digest: self.digest.clone(),
            source: self.source.clone(),
            limit_computed: self.limit_computed,
            mismatch: self.mismatch_count,
            name_outside_gb2312: self.name_outside_gb2312,
            attempts: self.attempts,
            last_error: self.last_error.clone(),
            started_us: self.started_us,
            published_us: self.published_us,
            updated_us: self.updated_us,
        }
    }
}

/// One row of `quote_cna_instrument`: the row of the master with its price scale and source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentRecord {
    /// The row.
    pub row: InstrumentRow,
    /// Scale of its prices.
    pub px_scale: u8,
    /// Source of the row (`eastmoney`, `sina`, `file`).
    pub source: String,
}

/// A version to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    /// Market code.
    pub market: u8,
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Phase of the version.
    pub phase: InstrumentPhase,
    /// Source of the version.
    pub source: String,
    /// Rows (any order; stored by code).
    pub rows: Vec<InstrumentRecord>,
    /// Differences found against the version it replaces (confirmations).
    pub mismatch: u32,
    /// Time of the publication.
    pub at_us: i64,
}

impl Publication {
    /// Rows per board name.
    pub fn board_counts(&self) -> BTreeMap<String, u32> {
        let mut out = BTreeMap::new();
        for r in &self.rows {
            let name = Board::from_u8(r.row.board)
                .map_or_else(|| format!("board_{}", r.row.board), |b| b.as_str().to_string());
            *out.entry(name).or_insert(0u32) += 1;
        }
        out
    }

    /// Rows whose limits kunlun computed.
    pub fn limit_computed(&self) -> u32 {
        count(
            self.rows
                .iter()
                .filter(|r| r.row.limit_source == LimitSource::Computed.as_u8()),
        )
    }

    /// Rows whose name has a character outside GB2312.
    pub fn name_outside_gb2312(&self) -> u32 {
        count(self.rows.iter().filter(|r| outside_gb2312(&r.row.name)))
    }

    /// [`rows_digest`] of the rows.
    pub fn digest(&self) -> String {
        let rows: Vec<InstrumentRow> = self.rows.iter().map(|r| r.row.clone()).collect();
        rows_digest(&rows)
    }
}

fn count<I: Iterator>(it: I) -> u32 {
    u32::try_from(it.count()).unwrap_or(u32::MAX)
}

/// What a retention deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetainReport {
    /// Oldest day kept (the `keep_days`-th newest ready day); `None` while fewer are ready.
    pub kept_from: Option<u32>,
    /// Rows deleted.
    pub rows: u64,
    /// Headers deleted.
    pub days: u64,
}

fn u32_of(row: &AnyRow, i: usize) -> Result<u32, sqlx::Error> {
    Ok(u32::try_from(row.try_get::<i64, _>(i)?).unwrap_or(0))
}

fn opt_u32_of(row: &AnyRow, i: usize) -> Result<Option<u32>, sqlx::Error> {
    Ok(row.try_get::<Option<i64>, _>(i)?.and_then(|v| u32::try_from(v).ok()))
}

fn day_row(row: &AnyRow) -> Result<DayRow, sqlx::Error> {
    let status_code = u8::try_from(row.try_get::<i64, _>(2)?).unwrap_or(0);
    let status = DayStatus::from_u8(status_code)
        .ok_or_else(|| sqlx::Error::Decode(format!("unknown day status {status_code}").into()))?;
    let counts: String = row.try_get(6)?;
    Ok(DayRow {
        market: u8::try_from(row.try_get::<i64, _>(0)?).unwrap_or(0),
        trading_day: u32_of(row, 1)?,
        status,
        rev: u32_of(row, 3)?,
        phase: InstrumentPhase::from_u8(u8::try_from(row.try_get::<i64, _>(4)?).unwrap_or(0)),
        row_count: u32_of(row, 5)?,
        board_counts: serde_json::from_str(&counts).unwrap_or_default(),
        digest: row.try_get(7)?,
        source: row.try_get(8)?,
        limit_computed: u32_of(row, 9)?,
        mismatch_count: u32_of(row, 10)?,
        name_outside_gb2312: u32_of(row, 11)?,
        attempts: u32_of(row, 12)?,
        last_error: row.try_get(13)?,
        started_us: row.try_get(14)?,
        published_us: row.try_get(15)?,
        updated_us: row.try_get(16)?,
    })
}

fn instrument_row(row: &AnyRow) -> Result<InstrumentRecord, sqlx::Error> {
    let small = |i: usize| -> Result<u8, sqlx::Error> { Ok(u8::try_from(row.try_get::<i64, _>(i)?).unwrap_or(0)) };
    Ok(InstrumentRecord {
        row: InstrumentRow {
            symbol: row.try_get(1)?,
            exchange: small(3)?,
            board: small(4)?,
            name: row.try_get(5)?,
            status: small(6)?,
            flags: kunlun_common::instrument::Flags(u16::try_from(row.try_get::<i64, _>(7)?).unwrap_or(0)),
            prev_close_m: row.try_get(9)?,
            limit_up_m: row.try_get(10)?,
            limit_down_m: row.try_get(11)?,
            limit_source: small(12)?,
            limit_pct: row.try_get::<Option<i64>, _>(13)?.and_then(|v| u8::try_from(v).ok()),
            min_qty: u32_of(row, 14)?,
            qty_step: u32_of(row, 15)?,
            list_date: opt_u32_of(row, 16)?,
            total_shares: row.try_get(17)?,
            float_shares: row.try_get(18)?,
            industry: row.try_get(19)?,
        },
        px_scale: small(8)?,
        source: row.try_get(20)?,
    })
}

/// Insert the header `r` unless the day has one; returns whether it was inserted.
pub async fn insert_day_if_missing(c: &mut AnyConnection, d: &dyn Dialect, r: &DayRow) -> Result<bool, sqlx::Error> {
    let q = format!(
        "{} INTO quote_instrument_day ({DAY_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        d.insert_ignore()
    );
    let done = sqlx::query(sql(q))
        .bind(i64::from(r.market))
        .bind(i64::from(r.trading_day))
        .bind(i64::from(r.status.as_u8()))
        .bind(i64::from(r.rev))
        .bind(i64::from(r.phase.map_or(0, InstrumentPhase::as_u8)))
        .bind(i64::from(r.row_count))
        .bind(serde_json::to_string(&r.board_counts).unwrap_or_else(|_| "{}".into()))
        .bind(r.digest.as_deref())
        .bind(r.source.as_deref())
        .bind(i64::from(r.limit_computed))
        .bind(i64::from(r.mismatch_count))
        .bind(i64::from(r.name_outside_gb2312))
        .bind(i64::from(r.attempts))
        .bind(r.last_error.as_deref().map(|e| clip_chars(e, MAX_LAST_ERROR_CHARS)))
        .bind(r.started_us)
        .bind(r.published_us)
        .bind(r.updated_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// The header of `day`.
pub async fn day(c: &mut AnyConnection, market: u8, day: u32) -> Result<Option<DayRow>, sqlx::Error> {
    let q = format!("SELECT {DAY_COLS} FROM quote_instrument_day WHERE market = ? AND trading_day = ?");
    let row = sqlx::query(sql(q))
        .bind(i64::from(market))
        .bind(i64::from(day))
        .fetch_optional(c)
        .await?;
    row.as_ref().map(day_row).transpose()
}

/// The newest `limit` headers of `market`, newest first.
pub async fn days(c: &mut AnyConnection, market: u8, limit: i64) -> Result<Vec<DayRow>, sqlx::Error> {
    let q = format!("SELECT {DAY_COLS} FROM quote_instrument_day WHERE market = ? ORDER BY trading_day DESC LIMIT ?");
    let rows = sqlx::query(sql(q))
        .bind(i64::from(market))
        .bind(limit)
        .fetch_all(c)
        .await?;
    rows.iter().map(day_row).collect()
}

/// Count one more attempt of `day` started at `started_us`.
pub async fn record_attempt(c: &mut AnyConnection, market: u8, day: u32, started_us: i64) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("UPDATE quote_instrument_day SET attempts = attempts + 1, started_us = ?, updated_us = ? WHERE market = ? AND trading_day = ?")
        .bind(started_us)
        .bind(started_us)
        .bind(i64::from(market))
        .bind(i64::from(day))
        .execute(c).await?;
    Ok(done.rows_affected())
}

/// Record the error of a failed attempt; `give_up` turns a day without a version `failed`.
pub async fn record_failure(
    c: &mut AnyConnection,
    market: u8,
    day: u32,
    error: &str,
    give_up: bool,
    at_us: i64,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("UPDATE quote_instrument_day SET last_error = ?, updated_us = ?, status = CASE WHEN ? = 1 AND status <> 2 THEN 3 ELSE status END WHERE market = ? AND trading_day = ?")
        .bind(clip_chars(error, MAX_LAST_ERROR_CHARS))
        .bind(at_us)
        .bind(i64::from(give_up))
        .bind(i64::from(market))
        .bind(i64::from(day))
        .execute(c).await?;
    Ok(done.rows_affected())
}

async fn insert_rows(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    day: u32,
    rev: u32,
    at_us: i64,
    rows: &[InstrumentRecord],
) -> Result<(), sqlx::Error> {
    let per = d.batch_rows(ROW_COL_COUNT);
    for chunk in rows.chunks(per.max(1)) {
        let one = format!("({})", vec!["?"; ROW_COL_COUNT].join(", "));
        let q = format!(
            "INSERT INTO quote_cna_instrument ({ROW_COLS}) VALUES {}",
            vec![one; chunk.len()].join(", ")
        );
        let mut query = sqlx::query(sql(q));
        for r in chunk {
            let x = &r.row;
            query = query
                .bind(i64::from(day))
                .bind(x.symbol.clone())
                .bind(i64::from(rev))
                .bind(i64::from(x.exchange))
                .bind(i64::from(x.board))
                .bind(clip_chars(&x.name, MAX_NAME_CHARS))
                .bind(i64::from(x.status))
                .bind(i64::from(x.flags.bits()))
                .bind(i64::from(r.px_scale))
                .bind(x.prev_close_m)
                .bind(x.limit_up_m)
                .bind(x.limit_down_m)
                .bind(i64::from(x.limit_source))
                .bind(x.limit_pct.map(i64::from))
                .bind(i64::from(x.min_qty))
                .bind(i64::from(x.qty_step))
                .bind(x.list_date.map(i64::from))
                .bind(x.total_shares)
                .bind(x.float_shares)
                .bind(x.industry.as_deref().map(|s| clip_chars(s, MAX_INDUSTRY_CHARS)))
                .bind(r.source.clone())
                .bind(at_us);
        }
        query.execute(&mut *c).await?;
    }
    Ok(())
}

/// Publish `p` inside the transaction `c`: the next revision of the day, its rows replacing the
/// day's rows, its header `ready`. Returns the header as written.
pub async fn publish(c: &mut AnyConnection, d: &dyn Dialect, p: &Publication) -> Result<DayRow, sqlx::Error> {
    let before = day(c, p.market, p.trading_day).await?;
    let rev = before.as_ref().map_or(0, |b| b.rev) + 1;
    sqlx::query("DELETE FROM quote_cna_instrument WHERE trading_day = ?")
        .bind(i64::from(p.trading_day))
        .execute(&mut *c)
        .await?;
    let mut rows = p.rows.clone();
    rows.sort_by(|a, b| a.row.symbol.cmp(&b.row.symbol));
    insert_rows(c, d, p.trading_day, rev, p.at_us, &rows).await?;
    let header = DayRow {
        market: p.market,
        trading_day: p.trading_day,
        status: DayStatus::Ready,
        rev,
        phase: Some(p.phase),
        row_count: u32::try_from(rows.len()).unwrap_or(u32::MAX),
        board_counts: p.board_counts(),
        digest: Some(p.digest()),
        source: Some(p.source.clone()),
        limit_computed: p.limit_computed(),
        mismatch_count: p.mismatch,
        name_outside_gb2312: p.name_outside_gb2312(),
        attempts: before.as_ref().map_or(0, |b| b.attempts),
        last_error: None,
        started_us: before.as_ref().and_then(|b| b.started_us),
        published_us: Some(p.at_us),
        updated_us: p.at_us,
    };
    let q = format!(
        "INSERT INTO quote_instrument_day ({DAY_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?){}",
        d.upsert_suffix(
            &["market", "trading_day"],
            &[
                "status",
                "rev",
                "phase",
                "row_count",
                "board_counts",
                "digest",
                "source",
                "limit_computed",
                "mismatch_count",
                "name_outside_gb2312",
                "last_error",
                "published_us",
                "updated_us"
            ]
        )
    );
    sqlx::query(sql(q))
        .bind(i64::from(header.market))
        .bind(i64::from(header.trading_day))
        .bind(i64::from(header.status.as_u8()))
        .bind(i64::from(header.rev))
        .bind(i64::from(p.phase.as_u8()))
        .bind(i64::from(header.row_count))
        .bind(serde_json::to_string(&header.board_counts).unwrap_or_else(|_| "{}".into()))
        .bind(header.digest.clone())
        .bind(header.source.clone())
        .bind(i64::from(header.limit_computed))
        .bind(i64::from(header.mismatch_count))
        .bind(i64::from(header.name_outside_gb2312))
        .bind(i64::from(header.attempts))
        .bind(None::<String>)
        .bind(header.started_us)
        .bind(header.published_us)
        .bind(header.updated_us)
        .execute(&mut *c)
        .await?;
    Ok(header)
}

/// Delete the rows and headers of `market` older than its `keep_days`-th newest ready day.
pub async fn retain(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    market: u8,
    keep_days: u32,
) -> Result<RetainReport, sqlx::Error> {
    let offset = i64::from(keep_days.max(1) - 1);
    let kept_from: Option<i64> = sqlx::query_scalar("SELECT trading_day FROM quote_instrument_day WHERE market = ? AND status = 2 ORDER BY trading_day DESC LIMIT 1 OFFSET ?")
        .bind(i64::from(market))
        .bind(offset)
        .fetch_optional(&mut *c).await?;
    let Some(cut) = kept_from else {
        return Ok(RetainReport::default());
    };
    let mut rows = 0;
    loop {
        let n = sqlx::query(sql(d.purge_sql_unordered("quote_cna_instrument", "trading_day")))
            .bind(cut)
            .bind(RETAIN_BATCH)
            .execute(&mut *c)
            .await?
            .rows_affected();
        rows += n;
        if n < RETAIN_BATCH as u64 {
            break;
        }
    }
    let days = sqlx::query("DELETE FROM quote_instrument_day WHERE market = ? AND trading_day < ?")
        .bind(i64::from(market))
        .bind(cut)
        .execute(&mut *c)
        .await?
        .rows_affected();
    Ok(RetainReport {
        kept_from: u32::try_from(cut).ok(),
        rows,
        days,
    })
}

/// Rows of `day` (revision `rev` when given) after `after` by code, at most `limit`.
pub async fn rows(
    c: &mut AnyConnection,
    day: u32,
    rev: Option<u32>,
    after: &str,
    limit: i64,
) -> Result<Vec<InstrumentRecord>, sqlx::Error> {
    let rows = match rev {
        Some(r) => {
            let q = format!("SELECT {ROW_COLS} FROM quote_cna_instrument WHERE trading_day = ? AND rev = ? AND symbol > ? ORDER BY symbol LIMIT ?");
            sqlx::query(sql(q))
                .bind(i64::from(day))
                .bind(i64::from(r))
                .bind(after)
                .bind(limit)
                .fetch_all(c)
                .await?
        }
        None => {
            let q = format!("SELECT {ROW_COLS} FROM quote_cna_instrument WHERE trading_day = ? AND symbol > ? ORDER BY symbol LIMIT ?");
            sqlx::query(sql(q))
                .bind(i64::from(day))
                .bind(after)
                .bind(limit)
                .fetch_all(c)
                .await?
        }
    };
    rows.iter().map(instrument_row).collect()
}

/// The row of `symbol` on `day`.
pub async fn row(c: &mut AnyConnection, day: u32, symbol: &str) -> Result<Option<InstrumentRecord>, sqlx::Error> {
    let q = format!("SELECT {ROW_COLS} FROM quote_cna_instrument WHERE trading_day = ? AND symbol = ?");
    let row = sqlx::query(sql(q))
        .bind(i64::from(day))
        .bind(symbol)
        .fetch_optional(c)
        .await?;
    row.as_ref().map(instrument_row).transpose()
}

fn db_error(what: &str, e: sqlx::Error) -> String {
    format!("{what}: {e}")
}

impl Store {
    /// The primary pool for the instrument master; an error while the store buffers or the
    /// primary is not ready.
    fn instrument_pool(&self) -> Result<DbPool, String> {
        if self.mode() == StoreMode::Buffer {
            return Err("the primary database is unreachable (the store is buffering)".into());
        }
        self.inner
            .primary
            .get()
            .ok_or_else(|| "the primary database is not ready".to_string())
    }

    async fn with_primary<T, F>(&self, what: &str, timeout: Duration, f: F) -> Result<T, String>
    where
        F: for<'c> FnOnce(
            &'c DbPool,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, sqlx::Error>> + Send + 'c>>,
    {
        let pool = self.instrument_pool()?;
        match tokio::time::timeout(timeout, f(&pool)).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(db_error(what, e)),
            Err(_) => Err(format!("{what}: no answer within {} s", timeout.as_secs())),
        }
    }

    /// Write the header of a day that starts with `status` (`pending` or `non_trading`) unless the
    /// day has one; returns whether it was written.
    pub async fn instrument_day_start(
        &self,
        market: u8,
        trading_day: u32,
        status: DayStatus,
        at_us: i64,
    ) -> Result<bool, String> {
        let row = DayRow::empty(market, trading_day, status, at_us);
        self.with_primary("instrument day start", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                insert_day_if_missing(&mut c, pool.dialect(), &row).await
            })
        })
        .await
    }

    /// Count an attempt of `trading_day` starting at `started_us` (the header is created
    /// `pending` when missing); returns the header after it.
    pub async fn instrument_attempt(&self, market: u8, trading_day: u32, started_us: i64) -> Result<DayRow, String> {
        let row = DayRow::empty(market, trading_day, DayStatus::Pending, started_us);
        self.with_primary("instrument attempt", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut tx = pool.pool().begin().await?;
                insert_day_if_missing(&mut tx, pool.dialect(), &row).await?;
                record_attempt(&mut tx, market, trading_day, started_us).await?;
                let header = day(&mut tx, market, trading_day).await?;
                tx.commit().await?;
                header.ok_or(sqlx::Error::RowNotFound)
            })
        })
        .await
    }

    /// Record a failed attempt of `trading_day`; `give_up` turns a day without a version
    /// `failed`.
    pub async fn instrument_failure(
        &self,
        market: u8,
        trading_day: u32,
        error: &str,
        give_up: bool,
        at_us: i64,
    ) -> Result<(), String> {
        let error = error.to_string();
        self.with_primary("instrument failure", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                record_failure(&mut c, market, trading_day, &error, give_up, at_us)
                    .await
                    .map(|_| ())
            })
        })
        .await
    }

    /// Publish a version in one transaction; returns its header.
    pub async fn instrument_publish(&self, p: &Publication) -> Result<DayRow, String> {
        let p = p.clone();
        self.with_primary("instrument publication", INSTRUMENT_PUBLISH_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut tx = pool.pool().begin().await?;
                let header = publish(&mut tx, pool.dialect(), &p).await?;
                tx.commit().await?;
                Ok(header)
            })
        })
        .await
    }

    /// Delete what is older than the `keep_days`-th newest ready day of `market`.
    pub async fn instrument_retain(&self, market: u8, keep_days: u32) -> Result<RetainReport, String> {
        self.with_primary("instrument retention", INSTRUMENT_PUBLISH_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                retain(&mut c, pool.dialect(), market, keep_days).await
            })
        })
        .await
    }

    /// The newest `limit` headers of `market`, newest first.
    pub async fn instrument_days(&self, market: u8, limit: usize) -> Result<Vec<DayRow>, String> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_primary("instrument days", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                days(&mut c, market, limit).await
            })
        })
        .await
    }

    /// The header of `trading_day`.
    pub async fn instrument_day(&self, market: u8, trading_day: u32) -> Result<Option<DayRow>, String> {
        self.with_primary("instrument day", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                day(&mut c, market, trading_day).await
            })
        })
        .await
    }

    /// Rows of `trading_day` (revision `rev` when given) after `after`, at most `limit`.
    pub async fn instrument_rows(
        &self,
        trading_day: u32,
        rev: Option<u32>,
        after: &str,
        limit: usize,
    ) -> Result<Vec<InstrumentRecord>, String> {
        let after = after.to_string();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_primary("instrument rows", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                rows(&mut c, trading_day, rev, &after, limit).await
            })
        })
        .await
    }

    /// The row of `symbol` on `trading_day`.
    pub async fn instrument_row(&self, trading_day: u32, symbol: &str) -> Result<Option<InstrumentRecord>, String> {
        let symbol = symbol.to_string();
        self.with_primary("instrument row", INSTRUMENT_READ_TIMEOUT, |pool| {
            Box::pin(async move {
                let mut c = pool.pool().acquire().await?;
                row(&mut c, trading_day, &symbol).await
            })
        })
        .await
    }
}
