//! The instrument master in the quote store on SQLite: migration 4 on both backends' files, the
//! day headers (insert-ignore at the day start, attempts, failures, giving up), the publication
//! in one transaction (revisions, rows replaced, counts and digest), the reads by revision, the
//! retention of the newest ready days (failed and non-trading days never delete anything), and the
//! refusal of every call while the store buffers.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::instrument::{
    order_sizes, rows_digest, Board, DayStatus, Flags, InstrumentPhase, InstrumentRow, InstrumentStatus, LimitSource,
};
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DbBackend, DbTarget};
use kunlun_quote::config::{QuoteConfig, QUOTE_DB};
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::instruments::{DayRow, InstrumentRecord, Publication};
use kunlun_quote::store::{schema, sql, Primary, Store, StoreMode, StoreRuntime};
use tokio::sync::watch;

const T: i64 = 1_794_441_600_000_000;
const WAIT: Duration = Duration::from_secs(15);
const CNA: u8 = 2;

fn config(dir: &Path) -> QuoteConfig {
    let mut cfg = QuoteConfig::default();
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

fn record(symbol: &str, name: &str, base: i64) -> InstrumentRecord {
    let board = kunlun_common::instrument::board_of(symbol).unwrap();
    let (min_qty, qty_step) = order_sizes(board);
    InstrumentRecord {
        row: InstrumentRow {
            symbol: symbol.into(),
            exchange: board.exchange().as_u8(),
            board: board.as_u8(),
            name: name.into(),
            status: InstrumentStatus::Normal.as_u8(),
            flags: kunlun_common::instrument::flags_from_name(name),
            prev_close_m: Some(base),
            limit_up_m: Some(base * 11 / 10),
            limit_down_m: Some(base * 9 / 10),
            limit_source: LimitSource::Computed.as_u8(),
            limit_pct: Some(10),
            min_qty,
            qty_step,
            list_date: Some(19910403),
            total_shares: Some(19_405_918_198),
            float_shares: None,
            industry: Some("银行Ⅱ".into()),
        },
        px_scale: 2,
        source: "eastmoney".into(),
    }
}

fn publication(day: u32, phase: InstrumentPhase, rows: Vec<InstrumentRecord>, at: i64) -> Publication {
    Publication {
        market: CNA,
        trading_day: day,
        phase,
        source: "eastmoney".into(),
        rows,
        mismatch: 0,
        at_us: at,
    }
}

fn day_rows() -> Vec<InstrumentRecord> {
    vec![
        record("600519", "贵州茅台", 170_000),
        record("000002", "万  科Ａ", 320),
        record("688827", "C钶锐", 10_810),
        record("300750", "宁德时代", 24_666),
        record("000010", "*ST美丽", 112),
    ]
}

/// The header of a day is written once at the day start; attempts and failures update it; a
/// failure gives up only a day without a version.
#[tokio::test]
async fn day_headers() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = open(&config(dir.path()), None).await;
    assert_eq!(store.mode(), StoreMode::Sqlite);
    assert!(store
        .instrument_day_start(CNA, 20261112, DayStatus::Pending, T)
        .await
        .unwrap());
    assert!(
        !store
            .instrument_day_start(CNA, 20261112, DayStatus::NonTrading, T + 1)
            .await
            .unwrap(),
        "an existing header is kept"
    );
    assert!(store
        .instrument_day_start(CNA, 20261114, DayStatus::NonTrading, T)
        .await
        .unwrap());
    let h = store.instrument_day(CNA, 20261112).await.unwrap().unwrap();
    assert_eq!(
        (h.status, h.rev, h.phase, h.attempts, h.updated_us),
        (DayStatus::Pending, 0, None, 0, T)
    );
    let h = store.instrument_attempt(CNA, 20261112, T + 10).await.unwrap();
    assert_eq!(
        (h.attempts, h.started_us, h.status),
        (1, Some(T + 10), DayStatus::Pending)
    );
    store
        .instrument_failure(CNA, 20261112, "eastmoney: http 502", false, T + 11)
        .await
        .unwrap();
    let h = store.instrument_attempt(CNA, 20261112, T + 20).await.unwrap();
    assert_eq!(
        (h.attempts, h.last_error.as_deref(), h.status),
        (2, Some("eastmoney: http 502"), DayStatus::Pending)
    );
    // An attempt of a day without a header creates it pending.
    let h = store.instrument_attempt(CNA, 20261113, T + 30).await.unwrap();
    assert_eq!((h.trading_day, h.status, h.attempts), (20261113, DayStatus::Pending, 1));
    // Giving up turns a day without a version failed; the error is clipped to its column.
    store
        .instrument_failure(CNA, 20261113, &"x".repeat(400), true, T + 40)
        .await
        .unwrap();
    let h = store.instrument_day(CNA, 20261113).await.unwrap().unwrap();
    assert_eq!(
        (h.status, h.last_error.as_ref().map(|e| e.chars().count())),
        (DayStatus::Failed, Some(255))
    );
    // A ready day stays ready when its confirmation gives up.
    store
        .instrument_publish(&publication(20261112, InstrumentPhase::Preopen, day_rows(), T + 50))
        .await
        .unwrap();
    store
        .instrument_failure(CNA, 20261112, "confirmation gave up", true, T + 60)
        .await
        .unwrap();
    let h = store.instrument_day(CNA, 20261112).await.unwrap().unwrap();
    assert_eq!(
        (h.status, h.rev, h.last_error.as_deref()),
        (DayStatus::Ready, 1, Some("confirmation gave up"))
    );
    let days = store.instrument_days(CNA, 10).await.unwrap();
    assert_eq!(
        days.iter().map(|d| (d.trading_day, d.status)).collect::<Vec<_>>(),
        [
            (20261114, DayStatus::NonTrading),
            (20261113, DayStatus::Failed),
            (20261112, DayStatus::Ready),
        ]
    );
    assert!(store.instrument_days(1, 10).await.unwrap().is_empty(), "per market");
    rt.close(&store, WAIT).await;
}

/// A publication replaces the day's rows and header together; revisions count up; reads page by
/// revision and code.
#[tokio::test]
async fn publications_replace_the_day() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = open(&config(dir.path()), None).await;
    store
        .instrument_day_start(CNA, 20261112, DayStatus::Pending, T)
        .await
        .unwrap();
    store.instrument_attempt(CNA, 20261112, T + 1).await.unwrap();
    let p = publication(20261112, InstrumentPhase::Preopen, day_rows(), T + 100);
    let h = store.instrument_publish(&p).await.unwrap();
    assert_eq!(
        (h.status, h.rev, h.phase, h.row_count, h.attempts, h.started_us),
        (DayStatus::Ready, 1, Some(InstrumentPhase::Preopen), 5, 1, Some(T + 1))
    );
    assert_eq!(
        h.board_counts.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(),
        [("chinext", 1), ("sse_main", 1), ("star", 1), ("szse_main", 2)]
    );
    assert_eq!(
        (h.limit_computed, h.name_outside_gb2312, h.published_us),
        (5, 0, Some(T + 100))
    );
    assert_eq!(h.digest.as_deref(), Some(p.digest().as_str()));
    let stored = store.instrument_day(CNA, 20261112).await.unwrap().unwrap();
    assert_eq!(stored, h, "the header as written");
    // Rows come back by code with every field.
    let rows = store.instrument_rows(20261112, Some(1), "", 100).await.unwrap();
    assert_eq!(
        rows.iter().map(|r| r.row.symbol.as_str()).collect::<Vec<_>>(),
        ["000002", "000010", "300750", "600519", "688827"]
    );
    let mut want: Vec<InstrumentRecord> = day_rows();
    want.sort_by(|a, b| a.row.symbol.cmp(&b.row.symbol));
    assert_eq!(rows, want);
    assert_eq!(rows[0].row.name, "万  科Ａ", "the name as the source gave it");
    assert_eq!(rows[1].row.flags, Flags::RISK_WARNING | Flags::DELISTING_RISK);
    assert_eq!(
        rows_digest(&rows.iter().map(|r| r.row.clone()).collect::<Vec<_>>()),
        h.digest.clone().unwrap()
    );
    let page = store.instrument_rows(20261112, Some(1), "000010", 2).await.unwrap();
    assert_eq!(
        page.iter().map(|r| r.row.symbol.as_str()).collect::<Vec<_>>(),
        ["300750", "600519"]
    );
    assert_eq!(
        store
            .instrument_row(20261112, "688827")
            .await
            .unwrap()
            .map(|r| r.row.min_qty),
        Some(200)
    );
    assert_eq!(store.instrument_row(20261112, "600000").await.unwrap(), None);
    // The confirmation: revision 2 with other rows; nothing of revision 1 is left.
    let mut confirmed = day_rows();
    confirmed.retain(|r| r.row.symbol != "000010");
    confirmed.push(record("001381", "皇冠新材", 4_142));
    for r in &mut confirmed {
        r.row.limit_source = LimitSource::Source.as_u8();
    }
    let p2 = Publication {
        mismatch: 3,
        ..publication(20261112, InstrumentPhase::Confirmed, confirmed, T + 200)
    };
    let h2 = store.instrument_publish(&p2).await.unwrap();
    assert_eq!(
        (
            h2.rev,
            h2.phase,
            h2.row_count,
            h2.limit_computed,
            h2.mismatch_count,
            h2.attempts
        ),
        (2, Some(InstrumentPhase::Confirmed), 5, 0, 3, 1)
    );
    assert!(
        store
            .instrument_rows(20261112, Some(1), "", 100)
            .await
            .unwrap()
            .is_empty(),
        "the old revision is gone"
    );
    let rows = store.instrument_rows(20261112, None, "", 100).await.unwrap();
    assert_eq!(
        rows.iter().map(|r| r.row.symbol.as_str()).collect::<Vec<_>>(),
        ["000002", "001381", "300750", "600519", "688827"]
    );
    assert!(rows.iter().all(|r| r.row.limit_source == 2));
    // A day without a header gets one with the publication.
    let h3 = store
        .instrument_publish(&publication(20261113, InstrumentPhase::Manual, day_rows(), T + 300))
        .await
        .unwrap();
    assert_eq!((h3.rev, h3.attempts, h3.phase), (1, 0, Some(InstrumentPhase::Manual)));
    rt.close(&store, WAIT).await;
}

/// A publication is one transaction: one that fails leaves the previous version whole.
#[tokio::test]
async fn a_failed_publication_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = open(&config(dir.path()), None).await;
    store
        .instrument_publish(&publication(20261112, InstrumentPhase::Preopen, day_rows(), T))
        .await
        .unwrap();
    // Two rows with one code break the key in the middle of the inserts.
    let mut broken = day_rows();
    broken.push(record("600519", "贵州茅台", 170_100));
    let err = store
        .instrument_publish(&publication(20261112, InstrumentPhase::Confirmed, broken, T + 1))
        .await
        .unwrap_err();
    assert!(err.contains("instrument publication"), "{err}");
    let h = store.instrument_day(CNA, 20261112).await.unwrap().unwrap();
    assert_eq!((h.rev, h.phase, h.row_count), (1, Some(InstrumentPhase::Preopen), 5));
    assert_eq!(
        store.instrument_rows(20261112, Some(1), "", 100).await.unwrap().len(),
        5
    );
    rt.close(&store, WAIT).await;
}

/// The newest `keep_days` ready days stay; failed and non-trading days neither count nor delete.
#[tokio::test]
async fn retention_keeps_the_newest_ready_days() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = open(&config(dir.path()), None).await;
    let days = [20261105, 20261106, 20261109, 20261110, 20261111];
    for (i, d) in days.iter().enumerate() {
        let at = T + i64::try_from(i).unwrap();
        store
            .instrument_publish(&publication(*d, InstrumentPhase::Preopen, day_rows(), at))
            .await
            .unwrap();
    }
    // Weekend and failed days in between.
    store
        .instrument_day_start(CNA, 20261107, DayStatus::NonTrading, T)
        .await
        .unwrap();
    store
        .instrument_day_start(CNA, 20261112, DayStatus::Pending, T)
        .await
        .unwrap();
    store
        .instrument_failure(CNA, 20261112, "gave up", true, T)
        .await
        .unwrap();
    let r = store.instrument_retain(CNA, 3).await.unwrap();
    assert_eq!(
        (r.kept_from, r.rows, r.days),
        (Some(20261109), 10, 3),
        "two ready days and the weekend header before the third newest"
    );
    let left: Vec<(u32, DayStatus)> = store
        .instrument_days(CNA, 10)
        .await
        .unwrap()
        .iter()
        .map(|d| (d.trading_day, d.status))
        .collect();
    assert_eq!(
        left,
        [
            (20261112, DayStatus::Failed),
            (20261111, DayStatus::Ready),
            (20261110, DayStatus::Ready),
            (20261109, DayStatus::Ready)
        ]
    );
    for d in [20261105, 20261106] {
        assert!(store.instrument_rows(d, None, "", 10).await.unwrap().is_empty());
    }
    assert_eq!(store.instrument_rows(20261109, None, "", 10).await.unwrap().len(), 5);
    // Days that keep failing never delete history.
    for d in [20261113, 20261116, 20261117] {
        store.instrument_day_start(CNA, d, DayStatus::Pending, T).await.unwrap();
        store.instrument_failure(CNA, d, "gave up", true, T).await.unwrap();
    }
    assert_eq!(
        store.instrument_retain(CNA, 3).await.unwrap(),
        kunlun_quote::store::instruments::RetainReport {
            kept_from: Some(20261109),
            rows: 0,
            days: 0
        }
    );
    assert_eq!(
        store.instrument_rows(20261109, None, "", 10).await.unwrap().len(),
        5,
        "the three ready days stay"
    );
    // The next ready day moves the window by one.
    store
        .instrument_publish(&publication(20261118, InstrumentPhase::Preopen, day_rows(), T))
        .await
        .unwrap();
    let r = store.instrument_retain(CNA, 3).await.unwrap();
    assert_eq!((r.kept_from, r.rows), (Some(20261110), 5));
    let ready: Vec<u32> = store
        .instrument_days(CNA, 20)
        .await
        .unwrap()
        .iter()
        .filter(|d| d.status == DayStatus::Ready)
        .map(|d| d.trading_day)
        .collect();
    assert_eq!(ready, [20261118, 20261111, 20261110]);
    // Fewer ready days than kept: nothing to delete.
    let dir2 = tempfile::tempdir().unwrap();
    let (other, rt2) = open(&config(dir2.path()), None).await;
    other
        .instrument_publish(&publication(20261112, InstrumentPhase::Preopen, day_rows(), T))
        .await
        .unwrap();
    assert_eq!(other.instrument_retain(CNA, 3).await.unwrap().kept_from, None);
    rt2.close(&other, WAIT).await;
    rt.close(&store, WAIT).await;
}

/// The master is written to the primary only: while the store buffers every call fails and
/// nothing goes to the buffer.
#[tokio::test]
async fn the_primary_alone_holds_the_master() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let pcfg = kunlun_db::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: dir.path().join("primary.sqlite3"),
        ..kunlun_db::DatabaseConfig::default()
    };
    let target = DbTarget::from_config(&pcfg).unwrap().with_names(&QUOTE_DB);
    let pool = DbPool::open(&target, &pcfg).await.unwrap();
    kunlun_db::migrate::prepare(
        pool.pool(),
        DbBackend::Sqlite,
        &schema::schema("_quote_migrations"),
        true,
    )
    .await
    .unwrap();
    let (switch, rx) = watch::channel(Some(pool.clone()));
    let (store, rt) = open(&cfg, Some(Primary::Remote(PoolHandle::watching(rx)))).await;
    store
        .instrument_publish(&publication(20261112, InstrumentPhase::Preopen, day_rows(), T))
        .await
        .unwrap();
    switch.send_replace(None);
    let err = store
        .instrument_publish(&publication(20261113, InstrumentPhase::Preopen, day_rows(), T))
        .await
        .unwrap_err();
    assert!(err.contains("not ready"), "{err}");
    // Once the store buffers, it says so.
    store.fetch_log(kunlun_quote::store::rows::FetchLogRow {
        market: 2,
        symbol: "exdiv".into(),
        source: "eastmoney".into(),
        started_us: T,
        elapsed_ms: 1,
        http_status: 200,
        outcome: "ok".into(),
        bars_returned: 0,
        bars_new: 0,
        bars_changed: 0,
        detail: None,
    });
    let deadline = tokio::time::Instant::now() + WAIT;
    while store.mode() != StoreMode::Buffer {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the store did not start buffering"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(store.instrument_days(CNA, 5).await.unwrap_err().contains("buffering"));
    assert!(store
        .instrument_day_start(CNA, 20261113, DayStatus::Pending, T)
        .await
        .is_err());
    let buffer = DbPool::open_existing(
        &DbTarget::from_config(&cfg.database.buffer_connection()).unwrap(),
        &cfg.database.buffer_connection(),
    )
    .await
    .unwrap();
    let mut c = buffer.pool().acquire().await.unwrap();
    assert_eq!(
        sql::count(&mut c, "quote_instrument_day").await.unwrap(),
        0,
        "the buffer has the tables but no master"
    );
    assert_eq!(sql::count(&mut c, "quote_cna_instrument").await.unwrap(), 0);
    drop(c);
    buffer.close().await;
    let mut c = pool.pool().acquire().await.unwrap();
    assert_eq!(
        sql::count(&mut c, "quote_cna_instrument").await.unwrap(),
        5,
        "the primary keeps its version"
    );
    drop(c);
    rt.close(&store, WAIT).await;
    pool.close().await;
}

/// Both migration directories create the same columns; re-running 0004 is harmless.
#[tokio::test]
async fn migration_four_on_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let (store, rt) = open(&cfg, None).await;
    rt.close(&store, WAIT).await;
    let conn = cfg.database.connection();
    let pool = DbPool::open_existing(&DbTarget::from_config(&conn).unwrap(), &conn)
        .await
        .unwrap();
    let status = kunlun_db::migrate::prepare(
        pool.pool(),
        DbBackend::Sqlite,
        &schema::schema("_quote_migrations"),
        false,
    )
    .await
    .unwrap();
    assert!(
        status.summary().starts_with("current version=4"),
        "{}",
        status.summary()
    );
    sqlx::raw_sql(include_str!("../migrations/sqlite/0004_quote_instrument.sql"))
        .execute(pool.pool())
        .await
        .unwrap();
    let cols = |t: &'static str| {
        let pool = pool.clone();
        async move {
            let v: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT name FROM pragma_table_info('{t}')"
            )))
            .fetch_all(pool.pool())
            .await
            .unwrap();
            v
        }
    };
    let day_cols = cols("quote_instrument_day").await;
    assert_eq!(day_cols.len(), 17);
    assert_eq!(&day_cols[..4], ["market", "trading_day", "status", "rev"]);
    let row_cols = cols("quote_cna_instrument").await;
    assert_eq!(row_cols.len(), 22);
    assert_eq!(&row_cols[..3], ["trading_day", "symbol", "rev"]);
    // The MySQL file names the same columns in the same order.
    let mysql = include_str!("../migrations/mysql/0004_quote_instrument.sql");
    let mut pos = 0;
    for c in day_cols.iter().chain(row_cols.iter()) {
        let at = mysql[pos..]
            .find(&format!("\n  {c} "))
            .unwrap_or_else(|| panic!("column {c} missing or out of order in the MySQL file"));
        pos += at + 1;
    }
    let _ = DayRow::empty(CNA, 20261112, DayStatus::Pending, T);
    let _ = Board::DEFAULT;
    pool.close().await;
}
