//! The trading calendar's rows in the store (SQLite) and the calendar service on top of them:
//! migration 0003, insert-ignore writes, the read after a restart, rows buffered while the primary
//! is away and replayed, the import of the holiday file (once per year, never over an applied
//! version), the version across restarts, rows that cannot be read at start, `/admin/calendar`
//! and the calendar gauges. The "primary" of the buffer tests is a SQLite file behind a switch
//! that stands for a MySQL server going away and coming back.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use common::*;
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::trading_calendar::validate::Diff;
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{HolidayCalendar, Market, SwappableCalendar, TradingCalendar};
use kunlun_common::quote::admin::YearState;
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DbBackend, DbTarget};
use kunlun_quote::calendar::state::{RevisionStatus, StatusScope, ACTION_CREATE, ACTION_REVOKE};
use kunlun_quote::calendar::{CalendarParts, CalendarService};
use kunlun_quote::config::{QuoteConfig, QUOTE_DB};
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::rows::{CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow, WriteOp};
use kunlun_quote::store::{schema, sql, Primary, Store, StoreMode, StoreRuntime};
use tokio::sync::watch;

/// The holiday file of the development configuration: the 19 weekday holidays of 2026.
const FILE_2026: &str = include_str!("../../../configs/dev/quote/cna_holidays.txt");
/// The 17 weekday holidays of the fictional 2027 notice.
const FILE_2027: &str = "2027-01-01\n2027-02-08\n2027-02-09\n2027-02-10\n2027-02-11\n2027-02-12\n2027-04-05\n2027-05-03\n2027-05-04\n2027-05-05\n2027-06-14\n2027-09-15\n2027-10-01\n2027-10-04\n2027-10-05\n2027-10-06\n2027-10-07\n";

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// Monday 2026-11-09, 10:00 in Shanghai.
fn now() -> i64 {
    sh(2026, 11, 9, 10, 0, 0)
}

fn store_config(dir: &Path) -> QuoteConfig {
    let mut cfg = QuoteConfig::default();
    cfg.quote.data_dir = dir.join("data");
    cfg.database.sqlite_path = dir.join("quote.sqlite3");
    cfg.database.buffer.path = dir.join("quote-buffer.sqlite3");
    cfg.database.buffer.buffer_after_ms = 200;
    cfg
}

async fn open(cfg: &QuoteConfig, primary: Option<Primary>) -> (Store, StoreRuntime) {
    Store::open(&cfg.database, Arc::new(QuoteMetrics::default()), primary)
        .await
        .unwrap()
}

/// A migrated SQLite file standing for MySQL, and the switch that takes it away.
async fn primary(dir: &Path) -> (DbPool, watch::Sender<Option<DbPool>>, Primary) {
    let cfg = kunlun_db::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: dir.join("primary.sqlite3"),
        ..kunlun_db::DatabaseConfig::default()
    };
    let pool = DbPool::open(&DbTarget::from_config(&cfg).unwrap().with_names(&QUOTE_DB), &cfg)
        .await
        .unwrap();
    kunlun_db::migrate::prepare(
        pool.pool(),
        DbBackend::Sqlite,
        &schema::schema("_quote_migrations"),
        true,
    )
    .await
    .unwrap();
    let (tx, rx) = watch::channel(Some(pool.clone()));
    (pool, tx, Primary::Remote(PoolHandle::watching(rx)))
}

async fn raw_pool(cfg: &kunlun_db::DatabaseConfig) -> DbPool {
    DbPool::open_existing(&DbTarget::from_config(cfg).unwrap(), cfg)
        .await
        .unwrap()
}

async fn count(pool: &DbPool, table: &str) -> i64 {
    let mut c = pool.pool().acquire().await.unwrap();
    sql::count(&mut c, table).await.unwrap()
}

async fn eventually_sync(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn holidays(text: &str) -> HolidayCalendar {
    let mut c = HolidayCalendar::new();
    c.parse_into(Market::CnA, text).unwrap();
    c
}

fn revision(
    year: i32,
    revision: u32,
    status: RevisionStatus,
    source: &str,
    dates: Vec<NaiveDate>,
    version: u64,
    at: i64,
) -> CalendarRevisionRow {
    CalendarRevisionRow {
        market: "cna".into(),
        year,
        revision,
        status: status.as_str().into(),
        source: source.into(),
        source_url: "https://example.invalid/disclosure/announcement/general/c/c_20251222_10802507.shtml".into(),
        notice_title: "关于上海证券交易所2026年部分节假日休市安排的通知".into(),
        notice_date: 20251222,
        content_sha256: "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
        weekend_closures: vec![d(2026, 1, 4)],
        cross_check: "szse_match".into(),
        diff: Diff {
            added: dates.clone(),
            removed: vec![],
        },
        replaced_source: String::new(),
        reason: "auto_apply".into(),
        decided_by: "auto".into(),
        calendar_version: version,
        created_us: at,
        decided_us: at,
        holidays: dates,
    }
}

fn override_row(id: i64, action: &str, day: NaiveDate, at: i64) -> CalendarOverrideRow {
    CalendarOverrideRow {
        id,
        action: action.into(),
        market: "cna".into(),
        day,
        closed: true,
        reason: "typhoon".into(),
        actor: "ops".into(),
        calendar_version: 0,
        at_us: at,
    }
}

fn fetch_row(at: i64, kind: &str) -> CalendarFetchRow {
    CalendarFetchRow {
        fetched_us: at,
        kind: kind.into(),
        url: "https://example.invalid/disclosure/dealinstruc/closed/list/".into(),
        http_status: 200,
        bytes: 31_000,
        content_sha256: "sha256:1111111111111111111111111111111111111111111111111111111111111111".into(),
        outcome: "ok".into(),
        detail: String::new(),
    }
}

/// The weekday holidays of a holiday-file text.
fn dates_of(text: &str) -> Vec<NaiveDate> {
    holidays(text).dates(Market::CnA)
}

/// The calendar service of `cfg` on `store` at the time `clock` reads, with the holiday file
/// `file`; the swappable calendar it serves starts as the file, as in the service.
async fn calendar(
    cfg: &QuoteConfig,
    store: &Store,
    clock: &Clock,
    file: &str,
) -> (Arc<CalendarService>, SwappableCalendar) {
    let served = SwappableCalendar::new(holidays(file));
    let parts = CalendarParts {
        cfg: cfg.calendar.clone(),
        tz: tz(),
        store: store.clone(),
        clock: clock.clone(),
        calendar: served.clone(),
        fallback: holidays(file),
        dir: cfg.calendar_dir(),
        metrics: Arc::new(QuoteMetrics::default()),
    };
    (CalendarService::start(parts).await, served)
}

/// Migration 0003 creates the three tables; each write is an insert-ignore, so writing a row
/// twice stores it once; the rows read back the same after a restart.
#[tokio::test]
async fn calendar_rows_are_written_once_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = store_config(dir.path());
    let (store, rt) = open(&cfg, None).await;
    let pool = raw_pool(&cfg.database.connection()).await;
    assert_eq!(count(&pool, "_quote_migrations").await, 4);
    for t in [
        "quote_calendar_fetch",
        "quote_calendar_revision",
        "quote_calendar_override",
    ] {
        assert_eq!(count(&pool, t).await, 0, "{t}");
    }
    // Migration 0003 runs again without error (a redeploy after its bookkeeping row was removed).
    sqlx::raw_sql(include_str!("../migrations/sqlite/0003_quote_calendar.sql"))
        .execute(pool.pool())
        .await
        .unwrap();
    let applied = revision(2026, 1, RevisionStatus::Applied, "sse", dates_of(FILE_2026), 3, now());
    let pending = CalendarRevisionRow {
        reason: "x".repeat(300),
        decided_by: String::new(),
        ..revision(
            2026,
            2,
            RevisionStatus::Pending,
            "sse",
            vec![d(2026, 12, 31)],
            0,
            now() + 1,
        )
    };
    let create = override_row(now() + 2, ACTION_CREATE, d(2026, 11, 20), now() + 2);
    let revoke = override_row(now() + 2, ACTION_REVOKE, d(2026, 11, 20), now() + 3);
    for _ in 0..2 {
        store.calendar_revision(applied.clone());
        store.calendar_revision(pending.clone());
        store.calendar_override(create.clone());
        store.calendar_override(revoke.clone());
        store.calendar_fetch(fetch_row(now(), "sse_list"));
        store.write(WriteOp::CalendarFetch(fetch_row(now(), "szse_month")));
    }
    assert!(store.flush(WAIT).await);
    for (t, n) in [
        ("quote_calendar_revision", 2),
        ("quote_calendar_override", 2),
        ("quote_calendar_fetch", 2),
    ] {
        assert_eq!(count(&pool, t).await, n, "{t}: a second write of a row is ignored");
    }
    {
        let mut c = pool.pool().acquire().await.unwrap();
        assert_eq!(
            sql::insert_calendar_revision(&mut c, pool.dialect(), &applied)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sql::insert_calendar_override(&mut c, pool.dialect(), &create)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sql::insert_calendar_fetch(&mut c, pool.dialect(), &fetch_row(now(), "sse_list"))
                .await
                .unwrap(),
            0
        );
        // A new status of the same version is a new row.
        let superseded = revision(
            2026,
            1,
            RevisionStatus::Superseded,
            "sse",
            dates_of(FILE_2026),
            0,
            now() + 9,
        );
        assert_eq!(
            sql::insert_calendar_revision(&mut c, pool.dialect(), &superseded)
                .await
                .unwrap(),
            1
        );
        sqlx::query("DELETE FROM quote_calendar_revision WHERE status = 'superseded'")
            .execute(&mut *c)
            .await
            .unwrap();
    }
    let rows = store.calendar_rows(20).await.unwrap();
    assert_eq!(
        rows.revisions,
        vec![
            applied.clone(),
            CalendarRevisionRow {
                reason: "x".repeat(256),
                ..pending.clone()
            }
        ],
        "the reason is clipped to its column"
    );
    assert_eq!(rows.overrides, vec![create.clone(), revoke.clone()]);
    assert_eq!(
        rows.fetches.iter().map(|f| f.kind.as_str()).collect::<Vec<_>>(),
        ["sse_list", "szse_month"]
    );
    assert_eq!(rows.fetches[0], fetch_row(now(), "sse_list"));
    assert_eq!(
        store.calendar_rows(1).await.unwrap().fetches.len(),
        1,
        "only the newest requests"
    );
    pool.close().await;
    assert!(rt.close(&store, WAIT).await);

    let (store, rt) = open(&cfg, None).await;
    assert_eq!(
        store.calendar_rows(20).await.unwrap(),
        rows,
        "the same rows after a restart"
    );
    rt.close(&store, WAIT).await;
}

/// The primary goes away: calendar rows go to the buffer, a read of the rows fails (they would be
/// incomplete), and the replay copies them to the primary; rows in both are read once.
#[tokio::test]
async fn calendar_rows_are_buffered_and_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = store_config(dir.path());
    let (pool, switch, primary) = primary(dir.path()).await;
    let (store, rt) = open(&cfg, Some(primary)).await;
    assert_eq!(store.mode(), StoreMode::Mysql);
    let first = revision(2026, 1, RevisionStatus::Applied, "file", dates_of(FILE_2026), 1, now());
    store.calendar_revision(first.clone());
    assert!(store.flush(WAIT).await);

    switch.send_replace(None);
    let later = revision(
        2027,
        1,
        RevisionStatus::Applied,
        "sse",
        dates_of(FILE_2027),
        2,
        now() + 10,
    );
    let change = override_row(now() + 20, ACTION_CREATE, d(2026, 11, 20), now() + 20);
    store.calendar_revision(later.clone());
    store.calendar_override(change.clone());
    store.calendar_fetch(fetch_row(now() + 30, "sse_notice"));
    let s = store.clone();
    eventually_sync("buffer mode", move || s.mode() == StoreMode::Buffer).await;
    assert!(store.flush(WAIT).await);
    assert_eq!(
        count(&pool, "quote_calendar_revision").await,
        1,
        "nothing reached the primary"
    );
    assert!(
        store.calendar_rows(20).await.unwrap_err().contains("primary"),
        "the rows would be incomplete"
    );

    switch.send_replace(Some(pool.clone()));
    let s = store.clone();
    eventually_sync("the replay", move || {
        s.mode() == StoreMode::Mysql && s.state().buffer_rows() == 0
    })
    .await;
    let rows = store.calendar_rows(20).await.unwrap();
    assert_eq!(rows.revisions, vec![first.clone(), later.clone()]);
    assert_eq!(rows.overrides, vec![change.clone()]);
    assert_eq!(rows.fetches, vec![fetch_row(now() + 30, "sse_notice")]);
    let buffer = raw_pool(&cfg.database.buffer_connection()).await;
    for t in [
        "quote_calendar_fetch",
        "quote_calendar_revision",
        "quote_calendar_override",
    ] {
        assert_eq!(count(&buffer, t).await, 0, "{t} emptied by the replay");
    }

    // A row both in the buffer and in the primary is read once (the union is by key).
    {
        let mut c = buffer.pool().acquire().await.unwrap();
        sql::insert_calendar_revision(&mut c, buffer.dialect(), &first)
            .await
            .unwrap();
    }
    let rows = store.calendar_rows(20).await.unwrap();
    assert_eq!(rows.revisions, vec![first.clone(), later.clone()]);
    buffer.close().await;
    assert!(rt.close(&store, WAIT).await);
    pool.close().await;
}

/// The holiday file of 2026 alone: 2026 is applied from the file, 2027 has only its provisional
/// 1 January; a restart imports nothing again and keeps the version.
#[tokio::test]
async fn the_holiday_file_is_imported_once() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = store_config(dir.path());
    let clock = Clock::from_fn(now);
    let (store, rt) = open(&cfg, None).await;
    let (cal, served) = calendar(&cfg, &store, &clock, FILE_2026).await;
    assert!(cal.loaded());
    let snap = cal.snapshot();
    snap.validate().unwrap();
    assert_eq!(
        (
            snap.version,
            snap.years.clone(),
            snap.holidays.len(),
            snap.provisional.clone()
        ),
        (1, vec![2026], 19, vec![d(2027, 1, 1)])
    );
    assert_eq!(snap.as_of_us, now());
    let status = cal.status(StatusScope::All);
    let years: Vec<(i32, YearState)> = status.years.iter().map(|y| (y.year, y.state)).collect();
    assert_eq!(
        years,
        [
            (2025, YearState::Missing),
            (2026, YearState::Applied),
            (2027, YearState::Missing)
        ]
    );
    let y2026 = &status.years[1];
    assert_eq!(
        (
            y2026.revision,
            y2026.holiday_count,
            y2026.source.as_deref(),
            y2026.decided_by.as_deref()
        ),
        (Some(1), Some(19), Some("file"), Some("auto"))
    );
    assert_eq!(y2026.cross_check.as_deref(), Some("skipped"));
    assert_eq!(status.years[2].provisional, vec![d(2027, 1, 1)]);
    assert_eq!(status.upcoming_holidays, vec![d(2027, 1, 1)]);
    // The served calendar: the 2026 holidays and the provisional day.
    assert!(!served.is_trading_day(Market::CnA, d(2026, 10, 1)));
    assert!(!served.is_trading_day(Market::CnA, d(2027, 1, 1)));
    assert!(served.is_trading_day(Market::CnA, d(2026, 10, 8)));
    // The snapshot files.
    let files = CalendarCache::new(cfg.calendar_dir());
    assert_eq!(files.read().unwrap(), Some(snap.clone()));
    let text = std::fs::read_to_string(files.generated_path()).unwrap();
    assert!(
        text.contains("2027-01-01  # provisional") && text.contains("version: 1"),
        "{text}"
    );
    // The stored version: applied from the file, recording version 1.
    assert!(store.flush(WAIT).await);
    let rows = store.calendar_rows(20).await.unwrap();
    assert_eq!(rows.revisions.len(), 1);
    let r = &rows.revisions[0];
    assert_eq!(
        (
            r.year,
            r.revision,
            r.status.as_str(),
            r.source.as_str(),
            r.reason.as_str(),
            r.decided_by.as_str(),
            r.calendar_version
        ),
        (2026, 1, "applied", "file", "bootstrap", "auto", 1)
    );
    assert_eq!(
        (r.cross_check.as_str(), r.diff.added.len(), r.holidays.len()),
        ("skipped", 19, 19)
    );
    drop(cal);
    rt.close(&store, WAIT).await;

    // Started again later: nothing is imported again, the version and its time stay.
    let later = Clock::from_fn(|| now() + 3_600_000_000);
    let (store, rt) = open(&cfg, None).await;
    let (cal, _) = calendar(&cfg, &store, &later, FILE_2026).await;
    assert_eq!(cal.snapshot(), snap);
    assert!(store.flush(WAIT).await);
    assert_eq!(store.calendar_rows(20).await.unwrap().revisions.len(), 1);
    rt.close(&store, WAIT).await;
}

/// A holiday file with 2027 added by hand: both years are applied from the file. Taken out of the
/// file again, 2027 stays applied (the store decides the years it covers).
#[tokio::test]
async fn every_year_of_the_holiday_file_is_imported() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = store_config(dir.path());
    let clock = Clock::from_fn(now);
    let both = format!("{FILE_2026}\n# 2027\n{FILE_2027}");
    let (store, rt) = open(&cfg, None).await;
    let (cal, served) = calendar(&cfg, &store, &clock, &both).await;
    let snap = cal.snapshot();
    assert_eq!(
        (
            snap.version,
            snap.years.clone(),
            snap.holidays.len(),
            snap.provisional.clone()
        ),
        (1, vec![2026, 2027], 36, vec![])
    );
    let states: Vec<YearState> = cal.status(StatusScope::All).years.iter().map(|y| y.state).collect();
    assert_eq!(states, [YearState::Missing, YearState::Applied, YearState::Applied]);
    assert!(!served.is_trading_day(Market::CnA, d(2027, 2, 8)));
    drop(cal);
    rt.close(&store, WAIT).await;

    let (store, rt) = open(&cfg, None).await;
    let (cal, served) = calendar(&cfg, &store, &clock, FILE_2026).await;
    assert_eq!(cal.snapshot(), snap, "nothing changed");
    assert!(
        !served.is_trading_day(Market::CnA, d(2027, 2, 8)),
        "2027 comes from the store"
    );
    assert!(store.flush(WAIT).await);
    assert_eq!(store.calendar_rows(20).await.unwrap().revisions.len(), 2);
    rt.close(&store, WAIT).await;
}

/// A year with an applied version in the store is not imported from the file, even when the
/// file differs; the store's version is served.
#[tokio::test]
async fn an_applied_year_is_never_imported_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = store_config(dir.path());
    let clock = Clock::from_fn(now);
    let (store, rt) = open(&cfg, None).await;
    let mut from_sse = dates_of(FILE_2026);
    from_sse.retain(|x| *x != d(2026, 10, 7));
    store.calendar_revision(revision(
        2026,
        1,
        RevisionStatus::Applied,
        "sse",
        from_sse,
        5,
        now() - 1_000,
    ));
    assert!(store.flush(WAIT).await);
    let (cal, served) = calendar(&cfg, &store, &clock, FILE_2026).await;
    let snap = cal.snapshot();
    assert_eq!(
        (snap.version, snap.years.clone(), snap.holidays.len(), snap.as_of_us),
        (5, vec![2026], 18, now() - 1_000)
    );
    assert!(
        served.is_trading_day(Market::CnA, d(2026, 10, 7)),
        "the stored version wins over the file"
    );
    let y2026 = cal
        .status(StatusScope::All)
        .years
        .into_iter()
        .find(|y| y.year == 2026)
        .unwrap();
    assert_eq!(
        (y2026.source.as_deref(), y2026.notice_date),
        (Some("sse"), Some(d(2025, 12, 22)))
    );
    assert!(store.flush(WAIT).await);
    assert_eq!(
        store.calendar_rows(20).await.unwrap().revisions.len(),
        1,
        "no version from the file"
    );
    rt.close(&store, WAIT).await;
}

/// The version: a recorded change raises it and the rows keep it across a restart; a change no
/// row records (here the provisional days turned off) raises it too and the snapshot file keeps
/// it; a new day that shifts the provisional days raises it once.
#[tokio::test]
async fn the_version_follows_every_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = store_config(dir.path());
    let at = Arc::new(AtomicI64::new(now()));
    let t = at.clone();
    let clock = Clock::from_fn(move || t.load(Ordering::Relaxed));
    let (store, rt) = open(&cfg, None).await;
    let (cal, served) = calendar(&cfg, &store, &clock, FILE_2026).await;
    assert_eq!(cal.snapshot().version, 1);
    // An emergency closure.
    let closure = override_row(now() + 5, ACTION_CREATE, d(2026, 11, 20), now() + 5);
    assert_eq!(cal.commit(vec![], vec![closure.clone()], "test"), Ok(true));
    assert!(!served.is_trading_day(Market::CnA, d(2026, 11, 20)));
    let snap = cal.snapshot();
    assert_eq!((snap.version, snap.overrides.len()), (2, 1));
    // A row that changes nothing records version 0.
    assert_eq!(
        cal.commit(
            vec![revision(2026, 2, RevisionStatus::Rejected, "sse", vec![], 9, now() + 6)],
            vec![],
            "test"
        ),
        Ok(false)
    );
    assert_eq!(cal.snapshot().version, 2);
    assert!(store.flush(WAIT).await);
    let rows = store.calendar_rows(20).await.unwrap();
    assert_eq!(rows.overrides[0].calendar_version, 2);
    assert_eq!(
        rows.revisions
            .iter()
            .map(|r| (r.revision, r.calendar_version))
            .collect::<Vec<_>>(),
        [(1, 1), (2, 0)]
    );
    drop(cal);
    rt.close(&store, WAIT).await;

    // Restarted: the rows' version.
    let (store, rt) = open(&cfg, None).await;
    let (cal, _) = calendar(&cfg, &store, &clock, FILE_2026).await;
    assert_eq!(cal.snapshot(), snap);
    drop(cal);
    rt.close(&store, WAIT).await;

    // Restarted without provisional days: a change that no row records, kept by the snapshot file.
    cfg.calendar.provisional_new_year = false;
    for expected in [3, 3] {
        let (store, rt) = open(&cfg, None).await;
        let (cal, served) = calendar(&cfg, &store, &clock, FILE_2026).await;
        let s = cal.snapshot();
        assert_eq!((s.version, s.provisional.clone()), (expected, vec![]));
        assert!(served.is_trading_day(Market::CnA, d(2027, 1, 1)));
        assert_eq!(
            CalendarCache::new(cfg.calendar_dir())
                .read()
                .unwrap()
                .map(|c| c.version),
            Some(3)
        );
        drop(cal);
        rt.close(&store, WAIT).await;
    }

    // A new day: on 2028-01-01 the provisional day of 2029 (a Monday) comes in.
    cfg.calendar.provisional_new_year = true;
    at.store(sh(2027, 12, 31, 12, 0, 0), Ordering::Relaxed);
    let (store, rt) = open(&cfg, None).await;
    let (cal, served) = calendar(&cfg, &store, &clock, FILE_2026).await;
    let s = cal.snapshot();
    assert_eq!(
        (s.version, s.provisional.clone()),
        (4, vec![d(2027, 1, 1)]),
        "back to the provisional days: a change"
    );
    assert!(!cal.refresh(), "the same day");
    at.store(sh(2028, 1, 1, 0, 0, 5), Ordering::Relaxed);
    assert!(cal.refresh());
    let s = cal.snapshot();
    assert_eq!(
        (s.version, s.provisional.clone(), s.as_of_us),
        (5, vec![d(2029, 1, 1)], sh(2028, 1, 1, 0, 0, 5))
    );
    assert!(!served.is_trading_day(Market::CnA, d(2029, 1, 1)));
    assert!(
        served.is_trading_day(Market::CnA, d(2027, 1, 1)),
        "2027 is no longer this year or next year"
    );
    assert!(!cal.refresh());
    rt.close(&store, WAIT).await;
}

/// The rows cannot be read at start (MySQL away): the snapshot file is served (with the holiday
/// file for the years it does not cover), nothing is recorded; once the primary answers, the rows
/// are loaded and the holiday file is imported.
#[tokio::test]
async fn unreadable_rows_serve_the_snapshot_file_until_the_store_answers() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = store_config(dir.path());
    let clock = Clock::from_fn(now);
    let (pool, switch, primary_handle) = primary(dir.path()).await;
    let (store, rt) = open(&cfg, Some(primary_handle.clone())).await;
    let (cal, _) = calendar(&cfg, &store, &clock, FILE_2026).await;
    let first: CalendarSnapshot = cal.snapshot();
    assert_eq!(first.version, 1);
    drop(cal);
    assert!(rt.close(&store, WAIT).await);

    switch.send_replace(None);
    let both = format!("{FILE_2026}\n{FILE_2027}");
    let (store, rt) = open(&cfg, Some(primary_handle)).await;
    assert_eq!(store.mode(), StoreMode::Buffer);
    let (cal, served) = calendar(&cfg, &store, &clock, &both).await;
    assert!(!cal.loaded());
    assert_eq!(cal.snapshot(), first, "the snapshot file");
    assert!(
        !served.is_trading_day(Market::CnA, d(2027, 2, 8)),
        "2027 from the holiday file"
    );
    assert!(cal
        .commit(vec![], vec![override_row(1, ACTION_CREATE, d(2026, 11, 20), 1)], "test")
        .unwrap_err()
        .contains("not loaded"));
    let view = cal.admin_view();
    assert_eq!(
        (view["loaded"].clone(), view["calendar_version"].clone()),
        (serde_json::json!(false), serde_json::json!(1))
    );
    assert!(view["load_error"].as_str().unwrap().contains("primary"), "{view}");
    assert!(cal.reload().await.is_err(), "still away");

    switch.send_replace(Some(pool.clone()));
    let s = store.clone();
    eventually_sync("the primary to be read again", move || s.mode() == StoreMode::Mysql).await;
    assert_eq!(cal.reload().await, Ok(true));
    assert!(cal.loaded());
    assert_eq!(cal.reload().await, Ok(false));
    let s = cal.snapshot();
    assert_eq!(
        (s.version, s.years.clone()),
        (2, vec![2026, 2027]),
        "2027 imported once the rows are read"
    );
    assert!(store.flush(WAIT).await);
    assert_eq!(count(&pool, "quote_calendar_revision").await, 2);
    rt.close(&store, WAIT).await;
    pool.close().await;
}

/// `/admin/calendar` and the calendar gauges of a running service; with the calendar off the path
/// answers 404 and the service reads the holiday file alone.
#[tokio::test]
async fn the_admin_view_and_the_gauges() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    std::fs::write(dir.path().join("cna_holidays.txt"), FILE_2026).unwrap();
    cfg.markets.cna.holidays_file = "cna_holidays.txt".into();
    cfg.calendar.enabled = true;
    let clock = Clock::starting_at(now());
    let svc = start(
        cfg.clone(),
        clock.clone(),
        Arc::new(ScriptedBars::new(clock.clone(), synthetic)),
    )
    .await;
    let v = get_json(svc.admin, "/admin/calendar").await;
    assert_eq!(
        (
            v["market"].clone(),
            v["enabled"].clone(),
            v["calendar_version"].clone(),
            v["loaded"].clone()
        ),
        (
            serde_json::json!("cna"),
            serde_json::json!(true),
            serde_json::json!(1),
            serde_json::json!(true),
        )
    );
    let years: Vec<(i64, String)> = v["years"]
        .as_array()
        .unwrap()
        .iter()
        .map(|y| (y["year"].as_i64().unwrap(), y["state"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(
        years,
        [
            (2025, "missing".to_string()),
            (2026, "applied".to_string()),
            (2027, "missing".to_string())
        ]
    );
    assert_eq!(v["years"][2]["provisional"], serde_json::json!(["2027-01-01"]));
    assert_eq!(
        (v["fetches"].clone(), v["pending"].clone(), v["last_run"].clone()),
        (serde_json::json!([]), serde_json::json!([]), serde_json::Value::Null)
    );
    assert_eq!(v["upcoming_holidays"], serde_json::json!(["2027-01-01"]));
    assert_eq!(get(svc.admin, "/admin/calendar/other").await.0, 404);
    let (_, metrics) = get(svc.admin, "/metrics").await;
    for line in [
        "kunlun_quote_calendar_version 1",
        "kunlun_quote_calendar_year_applied{year=\"2025\"} 0",
        "kunlun_quote_calendar_year_applied{year=\"2026\"} 1",
        "kunlun_quote_calendar_year_applied{year=\"2027\"} 0",
        "kunlun_quote_calendar_next_year_applied 0",
        "kunlun_quote_calendar_pending 0",
    ] {
        assert!(metrics.contains(line), "{line}\n{metrics}");
    }
    let a = svc.admin;
    eventually("the bootstrap row to be stored", || async move {
        get(a, "/metrics")
            .await
            .1
            .contains("kunlun_quote_db_writes_total{kind=\"calendar\",target=\"primary\"} 1")
    })
    .await;
    assert!(
        cfg.calendar_dir().join("cna.json").is_file()
            && cfg.calendar_dir().join("cna_holidays.generated.txt").is_file()
    );
    svc.stop().await;

    // The calendar off: no calendar path, no calendar gauge.
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    std::fs::write(dir.path().join("cna_holidays.txt"), FILE_2026).unwrap();
    cfg.markets.cna.holidays_file = "cna_holidays.txt".into();
    let svc = start(
        cfg.clone(),
        clock.clone(),
        Arc::new(ScriptedBars::new(clock.clone(), synthetic)),
    )
    .await;
    let (status, body) = get(svc.admin, "/admin/calendar").await;
    assert_eq!(status, 404);
    assert!(body.contains("calendar disabled"), "{body}");
    assert!(!get(svc.admin, "/metrics")
        .await
        .1
        .contains("kunlun_quote_calendar_version"));
    assert!(!cfg.calendar_dir().exists(), "no snapshot files");
    svc.stop().await;
}
