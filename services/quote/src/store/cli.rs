//! Store subcommands; they work while the service is stopped.
//!
//! | Command | Effect | Exit code |
//! |---|---|---|
//! | `subs list [--subscriber X]` | Every subscription (primary and buffer merged) and each subscriber's last session | 0, 6 when the store cannot be read |
//! | `subs remove --subscriber X [--symbol Y] [--market cna]` | An operator's removal, written to the primary (and to the buffer when it holds the subscription) | 0, 6 |
//! | `db-check` | The `db-check` report of the primary against the quote migrations, and the buffer's state | 0 when the service could run, 6 otherwise |
//! | `db-copy [--from <file>]` | Copy a local SQLite store (default `[database] sqlite_path`) into MySQL with the conditional upserts; repeatable | 0, 2 without `backend = "mysql"`, 6 |
//! | `bars-reset [--symbol Y] --yes` | Delete the stored bars (of one symbol, or all) from the primary and the buffer, so that the next start fetches each active symbol's history again from the source in use | 0, 2 without `--yes` (it then only counts), 4 while the service runs, 6 |
//! | `bars-refetch [...] --dry-run\|--yes` | Fetch the bars of past days again from one source and rewrite the stored bars other sources gave ([`super::refetch`]) | 0, 2 without either flag (it then only lists the symbols), 4 while the service runs, 5 when a symbol's request failed, 6 |
//!
//! A removal while the service runs takes effect at its next start; use
//! `POST /admin/subscriptions/remove` for a running service. `db-copy` copies subscriptions,
//! subscribers, bars and the trading calendar's rows (requests, versions, emergency changes; a
//! row already in MySQL is skipped); the fetch log stays behind. `db-check` counts every table,
//! the calendar's included, among the rows waiting in the buffer.
//!
//! `bars-reset` is for a change of data source: bars stored from another source would otherwise
//! stay (the history comparison counts them as covered, and seeding loads them). It refuses to run
//! while the service's admin address is in use (a running service keeps its bars in memory and
//! writes them again) and while a MySQL primary is unreachable (its bars would stay). The history
//! comparison only counts stored bars, so nothing else is deleted; subscriptions, subscribers and
//! the fetch log stay.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::DateTime;
use kunlun_common::market::Market;
use kunlun_db::migrate::{self, Schema};
use kunlun_db::pool::DbPool;
use kunlun_db::{DbBackend, DbTarget};

use super::rows::{SubRow, SubscriberRow, Tombstone};
use super::sql;
use crate::app::QuoteError;
use crate::config::{QuoteConfig, QUOTE_DB};

/// Rows per page of `db-copy`.
pub const COPY_PAGE: i64 = 1_000;
/// Bars deleted per statement of `bars-reset` (every symbol).
pub const RESET_BATCH: i64 = 10_000;

/// Output lines and exit code of a subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Lines for stdout.
    pub lines: Vec<String>,
    /// Process exit code.
    pub code: i32,
}

fn time(us: i64) -> String {
    DateTime::from_timestamp_micros(us).map_or_else(|| "-".into(), |t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn market_name(m: u8) -> &'static str {
    match Market::from_u8(m) {
        Some(Market::CnA) => "cna",
        Some(Market::Fx) => "fx",
        _ => "?",
    }
}

/// An existing database of the store, migrated to the quote schema.
async fn open_existing(
    target: &DbTarget,
    cfg: &kunlun_db::DatabaseConfig,
    schema: &Schema,
) -> Result<DbPool, QuoteError> {
    let pool = DbPool::open_existing(target, cfg)
        .await
        .map_err(|e| QuoteError::Db(target.describe(&e)))?;
    let status = migrate::status(pool.pool(), target.backend(), schema)
        .await
        .map_err(|e| QuoteError::Db(e.to_string()))?;
    if !status.is_current() {
        pool.close().await;
        return Err(QuoteError::Db(format!(
            "{}: the schema is not current ({}); start kunlun-quote once",
            target.redacted(),
            status.summary()
        )));
    }
    Ok(pool)
}

/// The primary store and the MySQL buffer as the subcommands open them, with notes on what could
/// not be opened.
pub(super) struct Stores {
    pub(super) primary: Option<DbPool>,
    pub(super) buffer: Option<DbPool>,
    pub(super) notes: Vec<String>,
}

pub(super) async fn open_stores(cfg: &QuoteConfig) -> Result<Stores, QuoteError> {
    let db = &cfg.database;
    let schema = schema_of(cfg);
    let conn = db.connection();
    let target = DbTarget::from_config(&conn)
        .map_err(|e| QuoteError::Db(e.to_string()))?
        .with_names(&QUOTE_DB);
    let mut notes = Vec::new();
    let primary = match open_existing(&target, &conn, &schema).await {
        Ok(p) => Some(p),
        Err(e) if db.backend == DbBackend::Sqlite => {
            return Err(e);
        }
        Err(e) => {
            notes.push(format!("primary unreachable: {e}"));
            None
        }
    };
    let buffer = if db.buffered() && db.buffer.path.is_file() {
        let bcfg = db.buffer_connection();
        let t = DbTarget::from_config(&bcfg)
            .map_err(|e| QuoteError::Db(e.to_string()))?
            .with_names(&QUOTE_DB);
        match open_existing(&t, &bcfg, &schema).await {
            Ok(p) => Some(p),
            Err(e) => {
                notes.push(format!("buffer unreadable: {e}"));
                None
            }
        }
    } else {
        None
    };
    if primary.is_none() && buffer.is_none() {
        return Err(QuoteError::Db(notes.join("; ")));
    }
    Ok(Stores { primary, buffer, notes })
}

fn schema_of(cfg: &QuoteConfig) -> Schema {
    super::schema::schema(&cfg.database.migrations_table)
}

async fn read_all(pool: &DbPool) -> Result<(Vec<SubRow>, Vec<SubscriberRow>, Vec<Tombstone>), QuoteError> {
    let mut c = pool.pool().acquire().await.map_err(|e| QuoteError::Db(e.to_string()))?;
    let subs = sql::subscriptions(&mut c)
        .await
        .map_err(|e| QuoteError::Db(e.to_string()))?;
    let people = sql::subscribers(&mut c)
        .await
        .map_err(|e| QuoteError::Db(e.to_string()))?;
    let tombs = sql::tombstones(&mut c)
        .await
        .map_err(|e| QuoteError::Db(e.to_string()))?;
    Ok((subs, people, tombs))
}

/// `subs list`.
pub async fn subs_list(cfg: &QuoteConfig, subscriber: Option<&str>) -> Result<Outcome, QuoteError> {
    let stores = open_stores(cfg).await?;
    let mut subs: std::collections::BTreeMap<(String, u8, String), (SubRow, &'static str)> = Default::default();
    let mut people: std::collections::BTreeMap<String, SubscriberRow> = Default::default();
    for (label, pool) in [("primary", &stores.primary), ("buffer", &stores.buffer)] {
        let Some(pool) = pool else {
            continue;
        };
        let (s, p, t) = read_all(pool).await?;
        for r in s {
            let key = (r.subscriber.clone(), r.market, r.symbol.clone());
            if subs.get(&key).is_none_or(|(old, _)| r.updated_us > old.updated_us) {
                subs.insert(key, (r, label));
            }
        }
        for r in p {
            if people
                .get(&r.subscriber)
                .is_none_or(|old| r.updated_us > old.updated_us)
            {
                people.insert(r.subscriber.clone(), r);
            }
        }
        for t in t {
            let key = (t.subscriber.clone(), t.market, t.symbol.clone());
            if subs.get(&key).is_some_and(|(r, _)| r.updated_us <= t.removed_us) {
                subs.remove(&key);
            }
        }
    }
    let mut lines: Vec<String> = stores.notes.iter().map(|n| format!("# {n}")).collect();
    lines.push(format!(
        "{:<12} {:<6} {:<8} {:<20} {:<20} {}",
        "subscriber", "market", "symbol", "created", "updated", "store"
    ));
    let mut n = 0;
    for (r, label) in subs
        .values()
        .filter(|(r, _)| subscriber.is_none_or(|s| s == r.subscriber))
    {
        n += 1;
        lines.push(format!(
            "{:<12} {:<6} {:<8} {:<20} {:<20} {label}",
            r.subscriber,
            market_name(r.market),
            r.symbol,
            time(r.created_us),
            time(r.updated_us)
        ));
    }
    lines.push(format!("# {n} subscriptions"));
    lines.push(format!(
        "{:<12} {:<10} {:<20} {:<20}",
        "subscriber", "symbols", "last_seen", "last_sync"
    ));
    for p in people.values().filter(|p| subscriber.is_none_or(|s| s == p.subscriber)) {
        let count = subs.values().filter(|(r, _)| r.subscriber == p.subscriber).count();
        lines.push(format!(
            "{:<12} {:<10} {:<20} {:<20}",
            p.subscriber,
            count,
            time(p.last_seen_us),
            time(p.last_sync_us)
        ));
    }
    close(stores).await;
    Ok(Outcome { lines, code: 0 })
}

pub(super) async fn close(stores: Stores) {
    for p in [stores.primary, stores.buffer].into_iter().flatten() {
        p.close().await;
    }
}

/// `subs remove`.
pub async fn subs_remove(
    cfg: &QuoteConfig,
    subscriber: &str,
    symbol: Option<(u8, String)>,
) -> Result<Outcome, QuoteError> {
    let stores = open_stores(cfg).await?;
    let now = crate::core::clock::system_now_us();
    let mut lines: Vec<String> = stores.notes.iter().map(|n| format!("# {n}")).collect();
    let mut removed = std::collections::BTreeSet::new();
    let wanted = |r: &SubRow| {
        r.subscriber == subscriber && symbol.as_ref().is_none_or(|(m, s)| *m == r.market && *s == r.symbol)
    };
    let db = |e: sqlx::Error| QuoteError::Db(e.to_string());
    if let Some(pool) = &stores.primary {
        let (subs, _, _) = read_all(pool).await?;
        let mut tx = pool.pool().begin().await.map_err(db)?;
        for r in subs.iter().filter(|r| wanted(r)) {
            sql::delete_subscription(&mut tx, &r.subscriber, r.market, &r.symbol)
                .await
                .map_err(db)?;
            removed.insert((r.market, r.symbol.clone()));
        }
        tx.commit().await.map_err(db)?;
    }
    if let Some(pool) = &stores.buffer {
        let (subs, _, _) = read_all(pool).await?;
        let d = pool.dialect();
        let mut tx = pool.pool().begin().await.map_err(db)?;
        for r in subs.iter().filter(|r| wanted(r)) {
            sql::delete_subscription(&mut tx, &r.subscriber, r.market, &r.symbol)
                .await
                .map_err(db)?;
            removed.insert((r.market, r.symbol.clone()));
        }
        if stores.primary.is_none() {
            // The primary is unreachable: the replay deletes its rows later.
            if let Some((m, s)) = &symbol {
                removed.insert((*m, s.clone()));
            }
            for (m, s) in &removed {
                let t = Tombstone {
                    subscriber: subscriber.to_string(),
                    market: *m,
                    symbol: s.clone(),
                    removed_us: now,
                };
                sql::upsert_tombstone(&mut tx, d, &t).await.map_err(db)?;
            }
            lines.push("# recorded in the buffer; applied to MySQL when the service replays it".into());
        }
        tx.commit().await.map_err(db)?;
    }
    for (m, s) in &removed {
        lines.push(format!(
            "removed subscriber={subscriber} market={} symbol={s}",
            market_name(*m)
        ));
    }
    lines.push(format!("# {} subscriptions removed; a running service keeps them until its next start (use POST /admin/subscriptions/remove instead)", removed.len()));
    close(stores).await;
    Ok(Outcome { lines, code: 0 })
}

/// `db-check`.
pub async fn db_check(cfg: &QuoteConfig) -> Outcome {
    let schema = schema_of(cfg);
    let conn = cfg.database.connection();
    let limit = kunlun_db::check::overall_timeout(&conn);
    let mut report = match tokio::time::timeout(limit, kunlun_db::check::run(&conn, &schema)).await {
        Ok(r) => r,
        Err(_) => {
            return Outcome {
                lines: vec![format!("db-check did not finish within {} ms", limit.as_millis())],
                code: 6,
            };
        }
    };
    report.push("migrations_table", cfg.database.migrations_table.clone());
    if cfg.database.buffered() {
        let path = &cfg.database.buffer.path;
        if path.is_file() {
            let bcfg = cfg.database.buffer_connection();
            let rows = match DbTarget::from_config(&bcfg) {
                Ok(t) => match open_existing(&t.with_names(&QUOTE_DB), &bcfg, &schema).await {
                    Ok(pool) => {
                        let mut n = 0;
                        if let Ok(mut c) = pool.pool().acquire().await {
                            for t in sql::TABLES {
                                n += sql::count(&mut c, t).await.unwrap_or(0);
                            }
                        }
                        pool.close().await;
                        format!("{} ({n} rows waiting for replay)", path.display())
                    }
                    Err(e) => format!("{} (unreadable: {e})", path.display()),
                },
                Err(e) => format!("{} ({e})", path.display()),
            };
            report.push("buffer", rows);
        } else {
            report.push(
                "buffer",
                format!("{} (not created: no write has needed it)", path.display()),
            );
        }
    }
    Outcome {
        lines: report.render().lines().map(str::to_string).collect(),
        code: report.exit_code(),
    }
}

/// `db-copy`: copy the local SQLite store at `from` (default `[database] sqlite_path`) into the
/// configured MySQL database.
pub async fn db_copy(cfg: &QuoteConfig, from: Option<&Path>) -> Result<Outcome, QuoteError> {
    if cfg.database.backend != DbBackend::MySql {
        return Ok(Outcome {
            lines: vec!["db-copy copies the local SQLite store into MySQL; set KUNLUN_QUOTE_DB_BACKEND=mysql (and the other KUNLUN_QUOTE_DB_* values) first".into()],
            code: 2,
        });
    }
    let schema = Arc::new(schema_of(cfg));
    let src_path: PathBuf = from.map_or_else(|| cfg.database.sqlite_path.clone(), Path::to_path_buf);
    let src_cfg = kunlun_db::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: src_path.clone(),
        ..cfg.database.connection()
    };
    let src_target = DbTarget::from_config(&src_cfg)
        .map_err(|e| QuoteError::Db(e.to_string()))?
        .with_names(&QUOTE_DB);
    let src = open_existing(&src_target, &src_cfg, &schema).await?;
    let conn = cfg.database.connection();
    let dst_target = DbTarget::from_config(&conn)
        .map_err(|e| QuoteError::Db(e.to_string()))?
        .with_names(&QUOTE_DB);
    let dst = DbPool::open(&dst_target, &conn)
        .await
        .map_err(|e| QuoteError::Db(dst_target.describe(&e)))?;
    migrate::prepare(dst.pool(), DbBackend::MySql, &schema, conn.run_migrations)
        .await
        .map_err(|e| QuoteError::Db(e.to_string()))?;
    let result = match copy(&src, &dst).await {
        Ok(counts) => copy_calendar(&src, &dst).await.map(|calendar| (counts, calendar)),
        Err(e) => Err(e),
    };
    src.close().await;
    dst.close().await;
    let ((subs, people, bars), calendar) = result.map_err(|e| QuoteError::Db(e.to_string()))?;
    Ok(Outcome {
        lines: vec![
            format!("from {} to {}", src_path.display(), dst_target.redacted()),
            format!("subscriptions read={} written={}", subs.0, subs.1),
            format!("subscribers read={} written={}", people.0, people.1),
            format!("bars read={} written={}", bars.0, bars.1),
            format!("calendar rows read={} written={}", calendar.0, calendar.1),
            "# rows are written only when newer than the stored ones (calendar rows only when missing); running the copy again changes nothing".into(),
        ],
        code: 0,
    })
}

/// Whether the service of `cfg` seems to run: its admin address is in use.
pub(super) fn admin_in_use(cfg: &QuoteConfig) -> bool {
    matches!(std::net::TcpListener::bind(&cfg.admin.bind), Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
}

/// Delete the bars of `symbol` (all bars when `None`) from `pool`; returns the rows deleted. Pages
/// a SQLite file keeps after the delete are given back.
async fn delete_bars(pool: &DbPool, symbol: Option<&str>) -> Result<u64, sqlx::Error> {
    let d = pool.dialect();
    let mut c = pool.pool().acquire().await?;
    let mut deleted = 0;
    match symbol {
        Some(s) => deleted = sql::delete_bars_of(&mut c, s).await?,
        None => loop {
            let n = sql::purge_bars(&mut c, d, i64::MAX, RESET_BATCH).await?;
            deleted += n;
            if n < RESET_BATCH as u64 {
                break;
            }
        },
    }
    drop(c);
    if deleted > 0 {
        if let Ok(Some(free)) = pool.free_pages().await {
            let _ = pool.reclaim_pages(u32::try_from(free).unwrap_or(u32::MAX)).await;
        }
    }
    Ok(deleted)
}

/// `bars-reset`: count the stored bars of `symbol` (all when `None`) in the primary and the
/// buffer; with `yes`, delete them.
pub async fn bars_reset(cfg: &QuoteConfig, symbol: Option<&str>, yes: bool) -> Result<Outcome, QuoteError> {
    if let Some(s) = symbol {
        if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(QuoteError::Config(format!(
                "--symbol {s:?} is not an A-share symbol (six digits)"
            )));
        }
    }
    if admin_in_use(cfg) {
        return Ok(Outcome {
            lines: vec![format!(
                "the admin address {} is in use: stop kunlun-quote first; bars-reset works on a stopped service",
                cfg.admin.bind
            )],
            code: 4,
        });
    }
    let stores = open_stores(cfg).await?;
    if stores.primary.is_none() {
        let notes = stores.notes.join("; ");
        close(stores).await;
        return Err(QuoteError::Db(format!("bars-reset needs the primary store: {notes}")));
    }
    let what = symbol.map_or_else(|| "every symbol".to_string(), |s| format!("symbol {s}"));
    let db = |e: sqlx::Error| QuoteError::Db(e.to_string());
    let mut lines: Vec<String> = stores.notes.iter().map(|n| format!("# {n}")).collect();
    let mut found = 0;
    for (label, pool) in [("primary", &stores.primary), ("buffer", &stores.buffer)] {
        let Some(pool) = pool else {
            continue;
        };
        let mut c = pool.pool().acquire().await.map_err(db)?;
        let n = sql::count_bars(&mut c, symbol).await.map_err(db)?;
        drop(c);
        found += n;
        if yes {
            let deleted = delete_bars(pool, symbol).await.map_err(db)?;
            lines.push(format!("deleted store={label} bars={deleted} ({what})"));
        } else {
            lines.push(format!("found store={label} bars={n} ({what})"));
        }
    }
    close(stores).await;
    if !yes {
        lines.push(format!(
            "# {found} stored bars would be deleted; run again with --yes (with the service stopped) to delete them"
        ));
        return Ok(Outcome { lines, code: 2 });
    }
    lines.push("# the next start compares each active symbol with the store again and fetches its history from the source in use".into());
    Ok(Outcome { lines, code: 0 })
}

type Counts = (u64, u64);

/// Copy subscriptions, subscribers and bars from `src` to `dst`; `(read, written)` per table, where
/// written counts the rows the target reported as changed (MySQL also counts a row that matched
/// and stayed as it was).
pub async fn copy(src: &DbPool, dst: &DbPool) -> Result<(Counts, Counts, Counts), sqlx::Error> {
    let d = dst.dialect();
    let mut s = src.pool().acquire().await?;
    let subs = sql::subscriptions(&mut s).await?;
    let people = sql::subscribers(&mut s).await?;
    let mut tx = dst.pool().begin().await?;
    let mut changed = (0, 0);
    for r in &subs {
        changed.0 += u64::from(sql::upsert_subscription(&mut tx, d, r).await? > 0);
    }
    for r in &people {
        changed.1 += u64::from(sql::upsert_subscriber(&mut tx, d, r).await? > 0);
    }
    tx.commit().await?;
    let mut bars = (0_u64, 0_u64);
    let mut after: Option<(String, u32, i64)> = None;
    loop {
        let page = sql::bars_page(&mut s, after.as_ref().map(|(a, b, c)| (a.as_str(), *b, *c)), COPY_PAGE).await?;
        if page.is_empty() {
            break;
        }
        let mut tx = dst.pool().begin().await?;
        for r in &page {
            bars.1 += u64::from(sql::upsert_bar(&mut tx, d, r).await? > 0);
        }
        tx.commit().await?;
        bars.0 += page.len() as u64;
        let last = &page[page.len() - 1];
        after = Some((last.symbol.clone(), last.period_s, last.bar.bar_end_us));
    }
    Ok(((subs.len() as u64, changed.0), (people.len() as u64, changed.1), bars))
}

/// Copy the trading calendar's rows (versions, emergency changes, requests) from `src` to `dst`
/// in one transaction; `(read, written)`, where written counts the rows `dst` did not hold.
pub async fn copy_calendar(src: &DbPool, dst: &DbPool) -> Result<Counts, sqlx::Error> {
    let d = dst.dialect();
    let mut s = src.pool().acquire().await?;
    let revisions = sql::calendar_revisions(&mut s).await?;
    let overrides = sql::calendar_overrides(&mut s).await?;
    let fetches = sql::calendar_fetches(&mut s).await?;
    drop(s);
    let mut tx = dst.pool().begin().await?;
    let mut written = 0_u64;
    for r in &revisions {
        written += u64::from(sql::insert_calendar_revision(&mut tx, d, r).await? > 0);
    }
    for r in &overrides {
        written += u64::from(sql::insert_calendar_override(&mut tx, d, r).await? > 0);
    }
    for r in &fetches {
        written += u64::from(sql::insert_calendar_fetch(&mut tx, d, r).await? > 0);
    }
    tx.commit().await?;
    Ok(((revisions.len() + overrides.len() + fetches.len()) as u64, written))
}
