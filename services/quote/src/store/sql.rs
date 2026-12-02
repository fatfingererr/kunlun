//! Statements of the quote store. The primary and the buffer run the same statements; only the
//! dialect fragments differ ([`Dialect`]).
//!
//! | Write | Statement |
//! |---|---|
//! | subscription added or renewed | upsert that replaces a row only with a newer `updated_us` |
//! | subscription removed | `DELETE` by key; in the buffer also a tombstone (newer `removed_us` wins) |
//! | subscriber state | upsert that replaces a row only with a newer `updated_us` |
//! | bar | upsert that replaces a row only with a higher `rev`; `first_seen_us` is never updated |
//! | fetch log | `INSERT` |
//! | calendar request, version status, emergency change | insert-ignore on the row's natural key ([`Dialect::insert_ignore`]) |
//!
//! Every write is idempotent except the fetch log, so a resend, a refetch, a replay of the buffer
//! or a copy between databases can repeat it.

use kunlun_common::quote::cna::CnaBar;
use kunlun_db::dialect::Dialect;
use sqlx::any::AnyRow;
use sqlx::{AnyConnection, AssertSqlSafe, Row};

use super::rows::{
    clip_chars, day_number, day_of_number, decode_dates, decode_diff, decode_price, encode_dates, encode_diff,
    encode_prices, BarRow, CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow, FetchLogRow, SubRow,
    SubscriberRow, Tombstone, MAX_CALENDAR_ACTOR_CHARS, MAX_CALENDAR_TEXT_CHARS, MAX_CALENDAR_URL_CHARS,
};

/// Tables of the quote store.
pub const TABLES: [&str; 8] = [
    "quote_subscription",
    "quote_subscriber",
    "quote_fetch_log",
    "quote_subscription_tombstone",
    "quote_cna_bar",
    "quote_calendar_fetch",
    "quote_calendar_revision",
    "quote_calendar_override",
];

const SUB_KEY: [&str; 3] = ["subscriber", "market", "symbol"];
const BAR_KEY: [&str; 3] = ["symbol", "period_s", "bar_end_us"];
const BAR_COLS: &str =
    "symbol, period_s, bar_end_us, trading_day, open_m, high_m, low_m, close_m, px_scale, volume, is_final, rev, source, first_seen_us, updated_us";
const FETCH_COLS: &str = "market, symbol, source, started_us, elapsed_ms, http_status, outcome, bars_returned, bars_new, bars_changed, detail";
const CAL_FETCH_COLS: &str = "fetched_us, kind, url, http_status, bytes, content_sha256, outcome, detail";
const CAL_REVISION_COLS: &str =
    "market, year, revision, status, source, source_url, notice_title, notice_date, content_sha256, holidays, weekend_closures, cross_check, diff, replaced_source, reason, decided_by, calendar_version, created_us, decided_us";
const CAL_OVERRIDE_COLS: &str = "id, action, market, day, closed, reason, actor, calendar_version, at_us";

fn sql(s: String) -> AssertSqlSafe<String> {
    AssertSqlSafe(s)
}

/// Add or renew a subscription; returns the rows changed.
pub async fn upsert_subscription(c: &mut AnyConnection, d: &dyn Dialect, r: &SubRow) -> Result<u64, sqlx::Error> {
    let q = format!(
        "INSERT INTO quote_subscription (subscriber, market, symbol, created_us, updated_us) VALUES (?, ?, ?, ?, ?){}",
        d.upsert_if_newer_suffix("quote_subscription", &SUB_KEY, &["created_us"], "updated_us")
    );
    let done = sqlx::query(sql(q))
        .bind(&r.subscriber)
        .bind(i64::from(r.market))
        .bind(&r.symbol)
        .bind(r.created_us)
        .bind(r.updated_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Remove a subscription.
pub async fn delete_subscription(
    c: &mut AnyConnection,
    subscriber: &str,
    market: u8,
    symbol: &str,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("DELETE FROM quote_subscription WHERE subscriber = ? AND market = ? AND symbol = ?")
        .bind(subscriber)
        .bind(i64::from(market))
        .bind(symbol)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Remove a subscription unless it was written after `removed_us` (the replay of a tombstone).
pub async fn delete_subscription_before(c: &mut AnyConnection, t: &Tombstone) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "DELETE FROM quote_subscription WHERE subscriber = ? AND market = ? AND symbol = ? AND updated_us <= ?",
    )
    .bind(&t.subscriber)
    .bind(i64::from(t.market))
    .bind(&t.symbol)
    .bind(t.removed_us)
    .execute(c)
    .await?;
    Ok(done.rows_affected())
}

/// Remove the replayed buffer row of a subscription (unless rewritten since).
pub async fn delete_subscription_replayed(c: &mut AnyConnection, r: &SubRow) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "DELETE FROM quote_subscription WHERE subscriber = ? AND market = ? AND symbol = ? AND updated_us <= ?",
    )
    .bind(&r.subscriber)
    .bind(i64::from(r.market))
    .bind(&r.symbol)
    .bind(r.updated_us)
    .execute(c)
    .await?;
    Ok(done.rows_affected())
}

fn sub_row(row: &AnyRow) -> Result<SubRow, sqlx::Error> {
    Ok(SubRow {
        subscriber: row.try_get(0)?,
        market: u8::try_from(row.try_get::<i64, _>(1)?).unwrap_or(0),
        symbol: row.try_get(2)?,
        created_us: row.try_get(3)?,
        updated_us: row.try_get(4)?,
    })
}

/// Every subscription, by subscriber and symbol.
pub async fn subscriptions(c: &mut AnyConnection) -> Result<Vec<SubRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT subscriber, market, symbol, created_us, updated_us FROM quote_subscription ORDER BY subscriber, market, symbol").fetch_all(c).await?;
    rows.iter().map(sub_row).collect()
}

/// The oldest `limit` subscription rows (by `updated_us`).
pub async fn subscriptions_oldest(c: &mut AnyConnection, limit: i64) -> Result<Vec<SubRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT subscriber, market, symbol, created_us, updated_us FROM quote_subscription ORDER BY updated_us LIMIT ?",
    )
    .bind(limit)
    .fetch_all(c)
    .await?;
    rows.iter().map(sub_row).collect()
}

/// Record a removal in the buffer; returns the rows changed.
pub async fn upsert_tombstone(c: &mut AnyConnection, d: &dyn Dialect, t: &Tombstone) -> Result<u64, sqlx::Error> {
    let q = format!(
        "INSERT INTO quote_subscription_tombstone (subscriber, market, symbol, removed_us) VALUES (?, ?, ?, ?){}",
        d.upsert_if_newer_suffix("quote_subscription_tombstone", &SUB_KEY, &[], "removed_us")
    );
    let done = sqlx::query(sql(q))
        .bind(&t.subscriber)
        .bind(i64::from(t.market))
        .bind(&t.symbol)
        .bind(t.removed_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Drop the tombstone of a subscription that was added again.
pub async fn delete_tombstone(
    c: &mut AnyConnection,
    subscriber: &str,
    market: u8,
    symbol: &str,
) -> Result<u64, sqlx::Error> {
    let done =
        sqlx::query("DELETE FROM quote_subscription_tombstone WHERE subscriber = ? AND market = ? AND symbol = ?")
            .bind(subscriber)
            .bind(i64::from(market))
            .bind(symbol)
            .execute(c)
            .await?;
    Ok(done.rows_affected())
}

/// Remove a replayed tombstone (unless renewed since).
pub async fn delete_tombstone_replayed(c: &mut AnyConnection, t: &Tombstone) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("DELETE FROM quote_subscription_tombstone WHERE subscriber = ? AND market = ? AND symbol = ? AND removed_us <= ?")
        .bind(&t.subscriber)
        .bind(i64::from(t.market))
        .bind(&t.symbol)
        .bind(t.removed_us)
        .execute(c).await?;
    Ok(done.rows_affected())
}

fn tombstone_row(row: &AnyRow) -> Result<Tombstone, sqlx::Error> {
    Ok(Tombstone {
        subscriber: row.try_get(0)?,
        market: u8::try_from(row.try_get::<i64, _>(1)?).unwrap_or(0),
        symbol: row.try_get(2)?,
        removed_us: row.try_get(3)?,
    })
}

/// Every tombstone.
pub async fn tombstones(c: &mut AnyConnection) -> Result<Vec<Tombstone>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT subscriber, market, symbol, removed_us FROM quote_subscription_tombstone ORDER BY removed_us",
    )
    .fetch_all(c)
    .await?;
    rows.iter().map(tombstone_row).collect()
}

/// The oldest `limit` tombstones.
pub async fn tombstones_oldest(c: &mut AnyConnection, limit: i64) -> Result<Vec<Tombstone>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT subscriber, market, symbol, removed_us FROM quote_subscription_tombstone ORDER BY removed_us LIMIT ?",
    )
    .bind(limit)
    .fetch_all(c)
    .await?;
    rows.iter().map(tombstone_row).collect()
}

/// Write a subscriber's state; returns the rows changed.
pub async fn upsert_subscriber(c: &mut AnyConnection, d: &dyn Dialect, r: &SubscriberRow) -> Result<u64, sqlx::Error> {
    let q = format!(
        "INSERT INTO quote_subscriber (subscriber, instance, last_seen_us, last_sync_us, updated_us) VALUES (?, ?, ?, ?, ?){}",
        d.upsert_if_newer_suffix("quote_subscriber", &["subscriber"], &["instance", "last_seen_us", "last_sync_us"], "updated_us")
    );
    let done = sqlx::query(sql(q))
        .bind(&r.subscriber)
        .bind(r.instance.map(|i| i as i64))
        .bind(r.last_seen_us)
        .bind(r.last_sync_us)
        .bind(r.updated_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Remove the replayed buffer row of a subscriber (unless rewritten since).
pub async fn delete_subscriber_replayed(c: &mut AnyConnection, r: &SubscriberRow) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("DELETE FROM quote_subscriber WHERE subscriber = ? AND updated_us <= ?")
        .bind(&r.subscriber)
        .bind(r.updated_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

fn subscriber_row(row: &AnyRow) -> Result<SubscriberRow, sqlx::Error> {
    Ok(SubscriberRow {
        subscriber: row.try_get(0)?,
        instance: row.try_get::<Option<i64>, _>(1)?.map(|i| i as u64),
        last_seen_us: row.try_get(2)?,
        last_sync_us: row.try_get(3)?,
        updated_us: row.try_get(4)?,
    })
}

/// Every subscriber.
pub async fn subscribers(c: &mut AnyConnection) -> Result<Vec<SubscriberRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT subscriber, instance, last_seen_us, last_sync_us, updated_us FROM quote_subscriber ORDER BY subscriber",
    )
    .fetch_all(c)
    .await?;
    rows.iter().map(subscriber_row).collect()
}

/// The oldest `limit` subscriber rows.
pub async fn subscribers_oldest(c: &mut AnyConnection, limit: i64) -> Result<Vec<SubscriberRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT subscriber, instance, last_seen_us, last_sync_us, updated_us FROM quote_subscriber ORDER BY updated_us LIMIT ?").bind(limit).fetch_all(c).await?;
    rows.iter().map(subscriber_row).collect()
}

/// Write one bar; returns the rows changed (0 when the stored revision is not older).
pub async fn upsert_bar(c: &mut AnyConnection, d: &dyn Dialect, r: &BarRow) -> Result<u64, sqlx::Error> {
    let (m, scale) = encode_prices(&r.bar).map_err(|e| sqlx::Error::Encode(e.into()))?;
    let q = format!(
        "INSERT INTO quote_cna_bar ({BAR_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?){}",
        d.upsert_if_newer_suffix(
            "quote_cna_bar",
            &BAR_KEY,
            &[
                "trading_day",
                "open_m",
                "high_m",
                "low_m",
                "close_m",
                "px_scale",
                "volume",
                "is_final",
                "source",
                "updated_us"
            ],
            "rev"
        )
    );
    let done = sqlx::query(sql(q))
        .bind(&r.symbol)
        .bind(i64::from(r.period_s))
        .bind(r.bar.bar_end_us)
        .bind(i64::from(r.trading_day))
        .bind(m[0])
        .bind(m[1])
        .bind(m[2])
        .bind(m[3])
        .bind(i64::from(scale))
        .bind(i64::try_from(r.bar.volume).unwrap_or(i64::MAX))
        .bind(i64::from(r.bar.is_final))
        .bind(i64::from(r.bar.rev))
        .bind(&r.source)
        .bind(r.first_seen_us)
        .bind(r.updated_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Remove the replayed buffer row of a bar (unless a newer revision was buffered since).
pub async fn delete_bar_replayed(c: &mut AnyConnection, r: &BarRow) -> Result<u64, sqlx::Error> {
    let done =
        sqlx::query("DELETE FROM quote_cna_bar WHERE symbol = ? AND period_s = ? AND bar_end_us = ? AND rev <= ?")
            .bind(&r.symbol)
            .bind(i64::from(r.period_s))
            .bind(r.bar.bar_end_us)
            .bind(i64::from(r.bar.rev))
            .execute(c)
            .await?;
    Ok(done.rows_affected())
}

fn bar_row(row: &AnyRow) -> Result<BarRow, sqlx::Error> {
    let scale = u8::try_from(row.try_get::<i64, _>(8)?).unwrap_or(0);
    let px = |i: usize| -> Result<String, sqlx::Error> { Ok(decode_price(row.try_get(i)?, scale)) };
    Ok(BarRow {
        symbol: row.try_get(0)?,
        period_s: u32::try_from(row.try_get::<i64, _>(1)?).unwrap_or(0),
        trading_day: u32::try_from(row.try_get::<i64, _>(3)?).unwrap_or(0),
        bar: CnaBar {
            bar_end_us: row.try_get(2)?,
            open: px(4)?,
            high: px(5)?,
            low: px(6)?,
            close: px(7)?,
            volume: u64::try_from(row.try_get::<i64, _>(9)?).unwrap_or(0),
            is_final: row.try_get::<i64, _>(10)? != 0,
            rev: u32::try_from(row.try_get::<i64, _>(11)?).unwrap_or(0),
        },
        source: row.try_get(12)?,
        first_seen_us: row.try_get(13)?,
        updated_us: row.try_get(14)?,
    })
}

/// Bars of `symbol` ending after `after_us` and before `before_us` (both exclusive), oldest
/// first, at most `limit`.
pub async fn bars_between(
    c: &mut AnyConnection,
    symbol: &str,
    period_s: u32,
    after_us: i64,
    before_us: i64,
    limit: i64,
) -> Result<Vec<BarRow>, sqlx::Error> {
    let q = format!("SELECT {BAR_COLS} FROM quote_cna_bar WHERE symbol = ? AND period_s = ? AND bar_end_us > ? AND bar_end_us < ? ORDER BY bar_end_us LIMIT ?");
    let rows = sqlx::query(sql(q))
        .bind(symbol)
        .bind(i64::from(period_s))
        .bind(after_us)
        .bind(before_us)
        .bind(limit)
        .fetch_all(c)
        .await?;
    rows.iter().map(bar_row).collect()
}

/// Ends of the bars of `symbol` ending after `after_us` and before `before_us` (both exclusive),
/// oldest first.
pub async fn bar_ends_between(
    c: &mut AnyConnection,
    symbol: &str,
    period_s: u32,
    after_us: i64,
    before_us: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT bar_end_us FROM quote_cna_bar WHERE symbol = ? AND period_s = ? AND bar_end_us > ? AND bar_end_us < ? ORDER BY bar_end_us")
        .bind(symbol)
        .bind(i64::from(period_s))
        .bind(after_us)
        .bind(before_us)
        .fetch_all(c).await
}

/// Bars of `symbol` of trading day `from_day` and later, oldest first.
pub async fn bars_from_day(
    c: &mut AnyConnection,
    symbol: &str,
    period_s: u32,
    from_day: u32,
) -> Result<Vec<BarRow>, sqlx::Error> {
    let q = format!("SELECT {BAR_COLS} FROM quote_cna_bar WHERE symbol = ? AND period_s = ? AND trading_day >= ? ORDER BY bar_end_us");
    let rows = sqlx::query(sql(q))
        .bind(symbol)
        .bind(i64::from(period_s))
        .bind(i64::from(from_day))
        .fetch_all(c)
        .await?;
    rows.iter().map(bar_row).collect()
}

/// Bars of `symbol` of the trading days `from_day` to `to_day` (both inclusive), oldest first.
pub async fn bars_of_days(
    c: &mut AnyConnection,
    symbol: &str,
    period_s: u32,
    from_day: u32,
    to_day: u32,
) -> Result<Vec<BarRow>, sqlx::Error> {
    let q = format!("SELECT {BAR_COLS} FROM quote_cna_bar WHERE symbol = ? AND period_s = ? AND trading_day >= ? AND trading_day <= ? ORDER BY bar_end_us");
    let rows = sqlx::query(sql(q))
        .bind(symbol)
        .bind(i64::from(period_s))
        .bind(i64::from(from_day))
        .bind(i64::from(to_day))
        .fetch_all(c)
        .await?;
    rows.iter().map(bar_row).collect()
}

/// Symbols with bars of the trading days `from_day` to `to_day` (both inclusive), by symbol.
pub async fn bar_symbols_of_days(
    c: &mut AnyConnection,
    period_s: u32,
    from_day: u32,
    to_day: u32,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT symbol FROM quote_cna_bar WHERE period_s = ? AND trading_day >= ? AND trading_day <= ? ORDER BY symbol")
        .bind(i64::from(period_s))
        .bind(i64::from(from_day))
        .bind(i64::from(to_day))
        .fetch_all(c).await
}

/// The newest `limit` bars of `symbol`, oldest first.
pub async fn bars_newest(
    c: &mut AnyConnection,
    symbol: &str,
    period_s: u32,
    limit: i64,
) -> Result<Vec<BarRow>, sqlx::Error> {
    let q = format!(
        "SELECT {BAR_COLS} FROM quote_cna_bar WHERE symbol = ? AND period_s = ? ORDER BY bar_end_us DESC LIMIT ?"
    );
    let rows = sqlx::query(sql(q))
        .bind(symbol)
        .bind(i64::from(period_s))
        .bind(limit)
        .fetch_all(c)
        .await?;
    let mut out: Vec<BarRow> = rows.iter().map(bar_row).collect::<Result<_, _>>()?;
    out.reverse();
    Ok(out)
}

/// The oldest `limit` bar rows (by `updated_us`).
pub async fn bars_oldest(c: &mut AnyConnection, limit: i64) -> Result<Vec<BarRow>, sqlx::Error> {
    let q = format!("SELECT {BAR_COLS} FROM quote_cna_bar ORDER BY updated_us LIMIT ?");
    let rows = sqlx::query(sql(q)).bind(limit).fetch_all(c).await?;
    rows.iter().map(bar_row).collect()
}

/// Bars written after `after` (by key order: symbol, period, bar end), at most `limit`; for
/// copying a whole table in pages.
pub async fn bars_page(
    c: &mut AnyConnection,
    after: Option<(&str, u32, i64)>,
    limit: i64,
) -> Result<Vec<BarRow>, sqlx::Error> {
    let rows = match after {
        None => {
            let q = format!("SELECT {BAR_COLS} FROM quote_cna_bar ORDER BY symbol, period_s, bar_end_us LIMIT ?");
            sqlx::query(sql(q)).bind(limit).fetch_all(c).await?
        }
        Some((symbol, period, end)) => {
            let q = format!(
                "SELECT {BAR_COLS} FROM quote_cna_bar WHERE symbol > ? OR (symbol = ? AND (period_s > ? OR (period_s = ? AND bar_end_us > ?))) ORDER BY symbol, period_s, bar_end_us LIMIT ?"
            );
            sqlx::query(sql(q))
                .bind(symbol)
                .bind(symbol)
                .bind(i64::from(period))
                .bind(i64::from(period))
                .bind(end)
                .bind(limit)
                .fetch_all(c)
                .await?
        }
    };
    rows.iter().map(bar_row).collect()
}

/// Add one fetch-log row.
pub async fn insert_fetch_log(c: &mut AnyConnection, r: &FetchLogRow) -> Result<u64, sqlx::Error> {
    let q = format!("INSERT INTO quote_fetch_log ({FETCH_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)");
    let done = sqlx::query(sql(q))
        .bind(i64::from(r.market))
        .bind(&r.symbol)
        .bind(&r.source)
        .bind(r.started_us)
        .bind(i64::from(r.elapsed_ms))
        .bind(i64::from(r.http_status))
        .bind(&r.outcome)
        .bind(i64::from(r.bars_returned))
        .bind(i64::from(r.bars_new))
        .bind(i64::from(r.bars_changed))
        .bind(r.detail.as_deref())
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// The oldest `limit` fetch-log rows with their ids.
pub async fn fetch_log_oldest(c: &mut AnyConnection, limit: i64) -> Result<Vec<(i64, FetchLogRow)>, sqlx::Error> {
    let q = format!("SELECT id, {FETCH_COLS} FROM quote_fetch_log ORDER BY id LIMIT ?");
    let rows = sqlx::query(sql(q)).bind(limit).fetch_all(c).await?;
    rows.iter()
        .map(|row| {
            let n =
                |i: usize| -> Result<u32, sqlx::Error> { Ok(u32::try_from(row.try_get::<i64, _>(i)?).unwrap_or(0)) };
            Ok((
                row.try_get(0)?,
                FetchLogRow {
                    market: u8::try_from(row.try_get::<i64, _>(1)?).unwrap_or(0),
                    symbol: row.try_get(2)?,
                    source: row.try_get(3)?,
                    started_us: row.try_get(4)?,
                    elapsed_ms: n(5)?,
                    http_status: u16::try_from(row.try_get::<i64, _>(6)?).unwrap_or(0),
                    outcome: row.try_get(7)?,
                    bars_returned: n(8)?,
                    bars_new: n(9)?,
                    bars_changed: n(10)?,
                    detail: row.try_get(11)?,
                },
            ))
        })
        .collect()
}

/// Remove one fetch-log row.
pub async fn delete_fetch_log(c: &mut AnyConnection, id: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM quote_fetch_log WHERE id = ?")
        .bind(id)
        .execute(c)
        .await?
        .rows_affected())
}

/// Remove every fetch-log row.
pub async fn clear_fetch_log(c: &mut AnyConnection) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM quote_fetch_log")
        .execute(c)
        .await?
        .rows_affected())
}

/// Rows of `table`.
pub async fn count(c: &mut AnyConnection, table: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sql(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(c)
        .await
}

/// Delete at most `batch` fetch-log rows started before `before_us`.
pub async fn purge_fetch_log(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    before_us: i64,
    batch: i64,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(sql(d.purge_sql_on("quote_fetch_log", "started_us")))
        .bind(before_us)
        .bind(batch)
        .execute(c)
        .await?
        .rows_affected())
}

/// Delete at most `batch` bars that ended before `before_us`.
pub async fn purge_bars(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    before_us: i64,
    batch: i64,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(sql(d.purge_sql_unordered("quote_cna_bar", "bar_end_us")))
        .bind(before_us)
        .bind(batch)
        .execute(c)
        .await?
        .rows_affected())
}

/// Stored bars of `symbol`, or of every symbol.
pub async fn count_bars(c: &mut AnyConnection, symbol: Option<&str>) -> Result<i64, sqlx::Error> {
    match symbol {
        Some(s) => {
            sqlx::query_scalar("SELECT COUNT(*) FROM quote_cna_bar WHERE symbol = ?")
                .bind(s)
                .fetch_one(c)
                .await
        }
        None => count(c, "quote_cna_bar").await,
    }
}

/// Delete every stored bar of `symbol` (a few thousand rows at most).
pub async fn delete_bars_of(c: &mut AnyConnection, symbol: &str) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM quote_cna_bar WHERE symbol = ?")
        .bind(symbol)
        .execute(c)
        .await?
        .rows_affected())
}

fn decode_error(e: String) -> sqlx::Error {
    sqlx::Error::Decode(e.into())
}

/// Add one calendar request; returns the rows added (0 when the row is stored already).
pub async fn insert_calendar_fetch(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    r: &CalendarFetchRow,
) -> Result<u64, sqlx::Error> {
    let q = format!(
        "{} INTO quote_calendar_fetch ({CAL_FETCH_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        d.insert_ignore()
    );
    let done = sqlx::query(sql(q))
        .bind(r.fetched_us)
        .bind(&r.kind)
        .bind(clip_chars(&r.url, MAX_CALENDAR_URL_CHARS))
        .bind(i64::from(r.http_status))
        .bind(i64::try_from(r.bytes).unwrap_or(i64::MAX))
        .bind(&r.content_sha256)
        .bind(&r.outcome)
        .bind(clip_chars(&r.detail, MAX_CALENDAR_URL_CHARS))
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Add one status of a calendar version; returns the rows added (0 when the row is stored
/// already).
pub async fn insert_calendar_revision(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    r: &CalendarRevisionRow,
) -> Result<u64, sqlx::Error> {
    let q = format!(
        "{} INTO quote_calendar_revision ({CAL_REVISION_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        d.insert_ignore()
    );
    let done = sqlx::query(sql(q))
        .bind(&r.market)
        .bind(i64::from(r.year))
        .bind(i64::from(r.revision))
        .bind(&r.status)
        .bind(&r.source)
        .bind(clip_chars(&r.source_url, MAX_CALENDAR_URL_CHARS))
        .bind(clip_chars(&r.notice_title, MAX_CALENDAR_TEXT_CHARS))
        .bind(i64::from(r.notice_date))
        .bind(&r.content_sha256)
        .bind(encode_dates(&r.holidays))
        .bind(encode_dates(&r.weekend_closures))
        .bind(&r.cross_check)
        .bind(encode_diff(&r.diff))
        .bind(&r.replaced_source)
        .bind(clip_chars(&r.reason, MAX_CALENDAR_TEXT_CHARS))
        .bind(clip_chars(&r.decided_by, MAX_CALENDAR_ACTOR_CHARS))
        .bind(i64::try_from(r.calendar_version).unwrap_or(i64::MAX))
        .bind(r.created_us)
        .bind(r.decided_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Add one emergency change or revocation; returns the rows added (0 when the row is stored
/// already).
pub async fn insert_calendar_override(
    c: &mut AnyConnection,
    d: &dyn Dialect,
    r: &CalendarOverrideRow,
) -> Result<u64, sqlx::Error> {
    let q = format!(
        "{} INTO quote_calendar_override ({CAL_OVERRIDE_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        d.insert_ignore()
    );
    let done = sqlx::query(sql(q))
        .bind(r.id)
        .bind(&r.action)
        .bind(&r.market)
        .bind(i64::from(day_number(r.day)))
        .bind(i64::from(r.closed))
        .bind(clip_chars(&r.reason, MAX_CALENDAR_TEXT_CHARS))
        .bind(clip_chars(&r.actor, MAX_CALENDAR_ACTOR_CHARS))
        .bind(i64::try_from(r.calendar_version).unwrap_or(i64::MAX))
        .bind(r.at_us)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

fn calendar_fetch_row(row: &AnyRow) -> Result<CalendarFetchRow, sqlx::Error> {
    Ok(CalendarFetchRow {
        fetched_us: row.try_get(0)?,
        kind: row.try_get(1)?,
        url: row.try_get(2)?,
        http_status: u16::try_from(row.try_get::<i64, _>(3)?).unwrap_or(0),
        bytes: u64::try_from(row.try_get::<i64, _>(4)?).unwrap_or(0),
        content_sha256: row.try_get(5)?,
        outcome: row.try_get(6)?,
        detail: row.try_get(7)?,
    })
}

fn calendar_revision_row(row: &AnyRow) -> Result<CalendarRevisionRow, sqlx::Error> {
    let dates =
        |i: usize| -> Result<_, sqlx::Error> { decode_dates(&row.try_get::<String, _>(i)?).map_err(decode_error) };
    Ok(CalendarRevisionRow {
        market: row.try_get(0)?,
        year: i32::try_from(row.try_get::<i64, _>(1)?).unwrap_or(0),
        revision: u32::try_from(row.try_get::<i64, _>(2)?).unwrap_or(0),
        status: row.try_get(3)?,
        source: row.try_get(4)?,
        source_url: row.try_get(5)?,
        notice_title: row.try_get(6)?,
        notice_date: u32::try_from(row.try_get::<i64, _>(7)?).unwrap_or(0),
        content_sha256: row.try_get(8)?,
        holidays: dates(9)?,
        weekend_closures: dates(10)?,
        cross_check: row.try_get(11)?,
        diff: decode_diff(&row.try_get::<String, _>(12)?).map_err(decode_error)?,
        replaced_source: row.try_get(13)?,
        reason: row.try_get(14)?,
        decided_by: row.try_get(15)?,
        calendar_version: u64::try_from(row.try_get::<i64, _>(16)?).unwrap_or(0),
        created_us: row.try_get(17)?,
        decided_us: row.try_get(18)?,
    })
}

fn calendar_override_row(row: &AnyRow) -> Result<CalendarOverrideRow, sqlx::Error> {
    let day = row.try_get::<i64, _>(3)?;
    Ok(CalendarOverrideRow {
        id: row.try_get(0)?,
        action: row.try_get(1)?,
        market: row.try_get(2)?,
        day: u32::try_from(day)
            .ok()
            .and_then(day_of_number)
            .ok_or_else(|| decode_error(format!("override day {day} is not a YYYYMMDD date")))?,
        closed: row.try_get::<i64, _>(4)? != 0,
        reason: row.try_get(5)?,
        actor: row.try_get(6)?,
        calendar_version: u64::try_from(row.try_get::<i64, _>(7)?).unwrap_or(0),
        at_us: row.try_get(8)?,
    })
}

/// Every status row of every calendar version.
pub async fn calendar_revisions(c: &mut AnyConnection) -> Result<Vec<CalendarRevisionRow>, sqlx::Error> {
    let q =
        format!("SELECT {CAL_REVISION_COLS} FROM quote_calendar_revision ORDER BY market, year, revision, decided_us");
    let rows = sqlx::query(sql(q)).fetch_all(c).await?;
    rows.iter().map(calendar_revision_row).collect()
}

/// Every emergency change and revocation.
pub async fn calendar_overrides(c: &mut AnyConnection) -> Result<Vec<CalendarOverrideRow>, sqlx::Error> {
    let q = format!("SELECT {CAL_OVERRIDE_COLS} FROM quote_calendar_override ORDER BY id, action");
    let rows = sqlx::query(sql(q)).fetch_all(c).await?;
    rows.iter().map(calendar_override_row).collect()
}

/// Every calendar request, oldest first.
pub async fn calendar_fetches(c: &mut AnyConnection) -> Result<Vec<CalendarFetchRow>, sqlx::Error> {
    let q = format!("SELECT {CAL_FETCH_COLS} FROM quote_calendar_fetch ORDER BY fetched_us, kind");
    let rows = sqlx::query(sql(q)).fetch_all(c).await?;
    rows.iter().map(calendar_fetch_row).collect()
}

/// The newest `limit` calendar requests, oldest first.
pub async fn calendar_fetches_newest(c: &mut AnyConnection, limit: i64) -> Result<Vec<CalendarFetchRow>, sqlx::Error> {
    let q = format!("SELECT {CAL_FETCH_COLS} FROM quote_calendar_fetch ORDER BY fetched_us DESC, kind DESC LIMIT ?");
    let rows = sqlx::query(sql(q)).bind(limit).fetch_all(c).await?;
    let mut out: Vec<CalendarFetchRow> = rows.iter().map(calendar_fetch_row).collect::<Result<_, _>>()?;
    out.reverse();
    Ok(out)
}

/// The oldest `limit` calendar requests (for the replay).
pub async fn calendar_fetches_oldest(c: &mut AnyConnection, limit: i64) -> Result<Vec<CalendarFetchRow>, sqlx::Error> {
    let q = format!("SELECT {CAL_FETCH_COLS} FROM quote_calendar_fetch ORDER BY fetched_us, kind LIMIT ?");
    let rows = sqlx::query(sql(q)).bind(limit).fetch_all(c).await?;
    rows.iter().map(calendar_fetch_row).collect()
}

/// The oldest `limit` calendar version rows, by `decided_us` (for the replay).
pub async fn calendar_revisions_oldest(
    c: &mut AnyConnection,
    limit: i64,
) -> Result<Vec<CalendarRevisionRow>, sqlx::Error> {
    let q = format!("SELECT {CAL_REVISION_COLS} FROM quote_calendar_revision ORDER BY decided_us LIMIT ?");
    let rows = sqlx::query(sql(q)).bind(limit).fetch_all(c).await?;
    rows.iter().map(calendar_revision_row).collect()
}

/// The oldest `limit` emergency change rows, by `at_us` (for the replay).
pub async fn calendar_overrides_oldest(
    c: &mut AnyConnection,
    limit: i64,
) -> Result<Vec<CalendarOverrideRow>, sqlx::Error> {
    let q = format!("SELECT {CAL_OVERRIDE_COLS} FROM quote_calendar_override ORDER BY at_us LIMIT ?");
    let rows = sqlx::query(sql(q)).bind(limit).fetch_all(c).await?;
    rows.iter().map(calendar_override_row).collect()
}

/// Remove a replayed calendar request from the buffer.
pub async fn delete_calendar_fetch(c: &mut AnyConnection, r: &CalendarFetchRow) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("DELETE FROM quote_calendar_fetch WHERE fetched_us = ? AND kind = ?")
        .bind(r.fetched_us)
        .bind(&r.kind)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}

/// Remove a replayed calendar version row from the buffer.
pub async fn delete_calendar_revision(c: &mut AnyConnection, r: &CalendarRevisionRow) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "DELETE FROM quote_calendar_revision WHERE market = ? AND year = ? AND revision = ? AND status = ?",
    )
    .bind(&r.market)
    .bind(i64::from(r.year))
    .bind(i64::from(r.revision))
    .bind(&r.status)
    .execute(c)
    .await?;
    Ok(done.rows_affected())
}

/// Remove a replayed emergency change row from the buffer.
pub async fn delete_calendar_override(c: &mut AnyConnection, r: &CalendarOverrideRow) -> Result<u64, sqlx::Error> {
    let done = sqlx::query("DELETE FROM quote_calendar_override WHERE id = ? AND action = ?")
        .bind(r.id)
        .bind(&r.action)
        .execute(c)
        .await?;
    Ok(done.rows_affected())
}
