//! The quote store against a real MySQL server: the migrations in `_quote_migrations` (version 4,
//! re-run without error), the instrument master's header upsert, publication and retention, the conditional upserts and tombstones in MySQL's dialect, the
//! insert-ignore rows of the trading calendar, the purge and `bars-reset` statements, `db-check`,
//! and a buffer replayed into MySQL after an outage.
//!
//! Skipped by default. Point `KUNLUN_QUOTE_TEST_MYSQL_URL` at a disposable database (the test
//! creates and empties the quote tables in it), then include the ignored test:
//!
//! ```text
//! KUNLUN_QUOTE_TEST_MYSQL_URL='mysql://kunlun_quote:<password>@<host>:3306/kunlun_quote_test?ssl-mode=required'
//! cargo test -p kunlun-quote --test mysql -- --include-ignored mysql
//! ```

use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use kunlun_common::market::trading_calendar::validate::Diff;
use kunlun_common::quote::cna::CnaBar;
use kunlun_common::quote::QuoteSymbol;
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DatabaseConfig, DbBackend, DbTarget};
use kunlun_quote::config::{QuoteConfig, QUOTE_DB};
use kunlun_quote::core::registry::Subscription;
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::rows::{
    BarRow, CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow, FetchLogRow, SubRow, Tombstone,
};
use kunlun_quote::store::{schema, sql, Primary, Store, StoreMode};
use sqlx::AssertSqlSafe;
use tokio::sync::watch;

const URL_VAR: &str = "KUNLUN_QUOTE_TEST_MYSQL_URL";
const T: i64 = 1_793_583_300_000_000;

fn bar(end: i64, close: &str, rev: u32) -> BarRow {
    BarRow {
        symbol: "600519".into(),
        period_s: 300,
        trading_day: 20261102,
        bar: CnaBar {
            bar_end_us: end,
            open: "1700.00".into(),
            high: "1702.50".into(),
            low: "1699.00".into(),
            close: close.into(),
            volume: 12_345,
            is_final: rev > 1,
            rev,
        },
        source: "scripted".into(),
        first_seen_us: T + i64::from(rev),
        updated_us: T + i64::from(rev),
    }
}

async fn wait_for(what: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "needs a MySQL server; set KUNLUN_QUOTE_TEST_MYSQL_URL and pass --include-ignored"]
async fn mysql_store() {
    let Ok(url) = std::env::var(URL_VAR) else {
        eprintln!("{URL_VAR} is not set; skipping the MySQL tests");
        return;
    };
    let target = DbTarget::from_url(&url).expect("valid MySQL URL").with_names(&QUOTE_DB);
    assert_eq!(target.backend(), DbBackend::MySql);
    let cfg = DatabaseConfig::default();
    let db = DbPool::open(&target, &cfg)
        .await
        .unwrap_or_else(|e| panic!("connect {}: {}", target.redacted(), target.describe(&e)));
    let quote_schema = schema::schema("_quote_migrations");
    let status = kunlun_db::migrate::prepare(db.pool(), DbBackend::MySql, &quote_schema, true)
        .await
        .unwrap();
    assert!(status.is_current(), "{}", status.summary());
    assert!(
        status.summary().starts_with("current version=4"),
        "{}",
        status.summary()
    );
    // Migrations 0003 and 0004 run again without error (a redeploy after their bookkeeping rows
    // were removed).
    sqlx::raw_sql(include_str!("../migrations/mysql/0003_quote_calendar.sql"))
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../migrations/mysql/0004_quote_instrument.sql"))
        .execute(db.pool())
        .await
        .unwrap();
    assert_eq!(
        kunlun_db::migrate::prepare(db.pool(), DbBackend::MySql, &quote_schema, false)
            .await
            .unwrap(),
        status
    );
    for t in sql::TABLES
        .iter()
        .chain(&["quote_instrument_day", "quote_cna_instrument"])
    {
        sqlx::query(AssertSqlSafe(format!("DELETE FROM {t}")))
            .execute(db.pool())
            .await
            .unwrap();
    }
    let d = db.dialect();

    // The instrument master in MySQL's dialect: the header upsert of a publication keeps the
    // attempts, a second publication replaces the rows, the retention keeps the newest ready days.
    {
        use kunlun_common::instrument::{DayStatus, InstrumentPhase, InstrumentRow};
        use kunlun_quote::store::instruments::{self as inst, DayRow, InstrumentRecord, Publication};
        let rec = |symbol: &str, name: &str| InstrumentRecord {
            row: InstrumentRow {
                symbol: symbol.into(),
                exchange: 2,
                board: 3,
                name: name.into(),
                status: 1,
                flags: kunlun_common::instrument::Flags::NONE,
                prev_close_m: Some(1171),
                limit_up_m: Some(1288),
                limit_down_m: Some(1054),
                limit_source: 1,
                limit_pct: Some(10),
                min_qty: 100,
                qty_step: 100,
                list_date: Some(19910403),
                total_shares: None,
                float_shares: None,
                industry: Some("银行Ⅱ".into()),
            },
            px_scale: 2,
            source: "eastmoney".into(),
        };
        let publication = |day: u32, phase| Publication {
            market: 2,
            trading_day: day,
            phase,
            source: "eastmoney".into(),
            rows: vec![rec("000001", "平安银行"), rec("000002", "万  科Ａ")],
            mismatch: 0,
            at_us: T,
        };
        let mut c = db.pool().acquire().await.unwrap();
        assert!(
            inst::insert_day_if_missing(&mut c, d, &DayRow::empty(2, 20261112, DayStatus::Pending, T))
                .await
                .unwrap()
        );
        assert!(
            !inst::insert_day_if_missing(&mut c, d, &DayRow::empty(2, 20261112, DayStatus::NonTrading, T))
                .await
                .unwrap()
        );
        inst::record_attempt(&mut c, 2, 20261112, T).await.unwrap();
        let h = inst::publish(&mut c, d, &publication(20261112, InstrumentPhase::Preopen))
            .await
            .unwrap();
        let h2 = inst::publish(&mut c, d, &publication(20261112, InstrumentPhase::Confirmed))
            .await
            .unwrap();
        assert_eq!((h.rev, h2.rev, h2.attempts), (1, 2, 1));
        assert_eq!(inst::day(&mut c, 2, 20261112).await.unwrap(), Some(h2.clone()));
        let rows = inst::rows(&mut c, 20261112, Some(2), "", 10).await.unwrap();
        assert_eq!(
            rows.iter().map(|r| r.row.name.as_str()).collect::<Vec<_>>(),
            ["平安银行", "万  科Ａ"]
        );
        for day in [20261109, 20261110, 20261111] {
            inst::publish(&mut c, d, &publication(day, InstrumentPhase::Preopen))
                .await
                .unwrap();
        }
        let r = inst::retain(&mut c, d, 2, 3).await.unwrap();
        assert_eq!((r.kept_from, r.rows, r.days), (Some(20261110), 2, 1));
        for t in ["quote_instrument_day", "quote_cna_instrument"] {
            sqlx::query(AssertSqlSafe(format!("DELETE FROM {t}")))
                .execute(&mut *c)
                .await
                .unwrap();
        }
    }

    // Conditional upserts: an older revision never replaces a newer one; first_seen_us stays.
    {
        let mut c = db.pool().acquire().await.unwrap();
        assert!(sql::upsert_bar(&mut c, d, &bar(T, "1700.10", 1)).await.unwrap() > 0);
        assert!(sql::upsert_bar(&mut c, d, &bar(T, "1700.20", 2)).await.unwrap() > 0);
        sql::upsert_bar(&mut c, d, &bar(T, "1699.99", 1)).await.unwrap();
        let rows = sql::bars_from_day(&mut c, "600519", 300, 0).await.unwrap();
        assert_eq!(
            (
                rows.len(),
                rows[0].bar.rev,
                rows[0].bar.close.as_str(),
                rows[0].first_seen_us
            ),
            (1, 2, "1700.20", T + 1)
        );
        assert_eq!(rows[0].bar.high, "1702.50");
        let sub = SubRow {
            subscriber: "order-cna".into(),
            market: 2,
            symbol: "600519".into(),
            created_us: T,
            updated_us: T + 10,
        };
        sql::upsert_subscription(&mut c, d, &sub).await.unwrap();
        sql::upsert_subscription(
            &mut c,
            d,
            &SubRow {
                updated_us: T + 5,
                created_us: 1,
                ..sub.clone()
            },
        )
        .await
        .unwrap();
        assert_eq!(sql::subscriptions(&mut c).await.unwrap(), vec![sub.clone()]);
        // Identifier columns compare case-sensitively, as on SQLite.
        assert_eq!(
            sql::delete_subscription(&mut c, "ORDER-CNA", 2, "600519")
                .await
                .unwrap(),
            0
        );
        let tomb = |at| Tombstone {
            subscriber: "order-cna".into(),
            market: 2,
            symbol: "600519".into(),
            removed_us: at,
        };
        assert_eq!(sql::delete_subscription_before(&mut c, &tomb(T + 9)).await.unwrap(), 0);
        assert_eq!(sql::delete_subscription_before(&mut c, &tomb(T + 10)).await.unwrap(), 1);
        sql::upsert_tombstone(&mut c, d, &tomb(T + 1)).await.unwrap();
        sql::upsert_tombstone(&mut c, d, &tomb(T)).await.unwrap();
        assert_eq!(
            sql::tombstones(&mut c).await.unwrap(),
            vec![tomb(T + 1)],
            "the newer removal stays"
        );
        let log = FetchLogRow {
            market: 2,
            symbol: "600519".into(),
            source: "scripted".into(),
            started_us: T,
            elapsed_ms: 3,
            http_status: 200,
            outcome: "ok".into(),
            bars_returned: 1,
            bars_new: 1,
            bars_changed: 0,
            detail: None,
        };
        sql::insert_fetch_log(&mut c, &log).await.unwrap();
        // The statements of bars-reset: count and delete one symbol's bars, or every bar.
        sql::upsert_bar(
            &mut c,
            d,
            &BarRow {
                symbol: "000001".into(),
                ..bar(T, "10.00", 1)
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (
                sql::count_bars(&mut c, None).await.unwrap(),
                sql::count_bars(&mut c, Some("000001")).await.unwrap()
            ),
            (2, 1)
        );
        assert_eq!(sql::delete_bars_of(&mut c, "000001").await.unwrap(), 1);
        assert_eq!(sql::count_bars(&mut c, Some("000001")).await.unwrap(), 0);
        assert_eq!(sql::purge_fetch_log(&mut c, d, T + 1, 10).await.unwrap(), 1);
        assert_eq!(sql::purge_bars(&mut c, d, T + 1, 10).await.unwrap(), 1);
        // The trading calendar: insert-ignore stores a row of a key once; a new status of a
        // version is a new row; texts longer than their column are clipped.
        let day = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd).unwrap();
        let applied = CalendarRevisionRow {
            market: "cna".into(),
            year: 2027,
            revision: 1,
            status: "applied".into(),
            source: "sse".into(),
            source_url: "https://example.invalid/disclosure/announcement/general/c/c_20261222_1.shtml".into(),
            notice_title: "关于上海证券交易所2027年部分节假日休市安排的通知".into(),
            notice_date: 20261222,
            content_sha256: format!("sha256:{}", "a".repeat(64)),
            holidays: vec![day(2027, 1, 1), day(2027, 2, 8)],
            weekend_closures: vec![day(2027, 1, 2)],
            cross_check: "szse_match".into(),
            diff: Diff {
                added: vec![day(2027, 1, 1), day(2027, 2, 8)],
                removed: vec![],
            },
            replaced_source: String::new(),
            reason: "x".repeat(300),
            decided_by: "auto".into(),
            calendar_version: 4,
            created_us: T,
            decided_us: T,
        };
        assert_eq!(sql::insert_calendar_revision(&mut c, d, &applied).await.unwrap(), 1);
        assert_eq!(sql::insert_calendar_revision(&mut c, d, &applied).await.unwrap(), 0);
        let superseded = CalendarRevisionRow {
            status: "superseded".into(),
            calendar_version: 0,
            decided_us: T + 1,
            ..applied.clone()
        };
        assert_eq!(sql::insert_calendar_revision(&mut c, d, &superseded).await.unwrap(), 1);
        let clipped = |r: CalendarRevisionRow| CalendarRevisionRow {
            reason: "x".repeat(256),
            ..r
        };
        assert_eq!(
            sql::calendar_revisions(&mut c).await.unwrap(),
            vec![clipped(applied), clipped(superseded)]
        );
        let create = CalendarOverrideRow {
            id: T,
            action: "create".into(),
            market: "cna".into(),
            day: day(2027, 7, 21),
            closed: true,
            reason: "typhoon".into(),
            actor: "ops".into(),
            calendar_version: 5,
            at_us: T,
        };
        let revoke = CalendarOverrideRow {
            action: "revoke".into(),
            calendar_version: 6,
            at_us: T + 1,
            ..create.clone()
        };
        for o in [&create, &revoke, &create] {
            sql::insert_calendar_override(&mut c, d, o).await.unwrap();
        }
        assert_eq!(sql::calendar_overrides(&mut c).await.unwrap(), vec![create, revoke]);
        let fetch = CalendarFetchRow {
            fetched_us: T,
            kind: "szse_month".into(),
            url: "https://example.invalid/api/report/exchange/onepersistenthour/monthList?month=2027-01".into(),
            http_status: 200,
            bytes: 42,
            content_sha256: format!("sha256:{}", "b".repeat(64)),
            outcome: "ok".into(),
            detail: String::new(),
        };
        assert_eq!(sql::insert_calendar_fetch(&mut c, d, &fetch).await.unwrap(), 1);
        assert_eq!(sql::insert_calendar_fetch(&mut c, d, &fetch).await.unwrap(), 0);
        assert_eq!(sql::calendar_fetches_newest(&mut c, 20).await.unwrap(), vec![fetch]);
        for t in sql::TABLES {
            sqlx::query(AssertSqlSafe(format!("DELETE FROM {t}")))
                .execute(&mut *c)
                .await
                .unwrap();
        }
    }

    // db-check against the quote migrations.
    let report = kunlun_db::check::run_with(&target, &cfg, &quote_schema).await;
    eprintln!("{}", report.render());
    assert!(report.ok, "{}", report.render());
    assert!(
        report.get("migrations").unwrap().starts_with("current"),
        "{}",
        report.render()
    );

    // A buffer replayed into MySQL after an outage.
    let dir = tempfile::tempdir().unwrap();
    let mut qcfg = QuoteConfig::default();
    qcfg.database.buffer.path = dir.path().join("buffer.sqlite3");
    qcfg.database.buffer.buffer_after_ms = 200;
    let (switch, rx) = watch::channel(None);
    let (store, rt) = Store::open(
        &qcfg.database,
        Arc::new(QuoteMetrics::default()),
        Some(Primary::Remote(PoolHandle::watching(rx))),
    )
    .await
    .unwrap();
    assert_eq!(store.mode(), StoreMode::Buffer);
    let sym = QuoteSymbol {
        market: 2,
        symbol: "600519".into(),
    };
    store.subscriptions(
        "gateway",
        &[(
            sym.clone(),
            Subscription {
                created_us: T,
                updated_us: T,
            },
        )],
        &[],
        T,
    );
    store.bars(vec![bar(T, "1700.10", 1), bar(T + 300_000_000, "1701.00", 2)]);
    let day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let bootstrap = CalendarRevisionRow {
        market: "cna".into(),
        year: 2026,
        revision: 1,
        status: "applied".into(),
        source: "file".into(),
        source_url: String::new(),
        notice_title: String::new(),
        notice_date: 0,
        content_sha256: format!("sha256:{}", "c".repeat(64)),
        holidays: vec![day],
        weekend_closures: vec![],
        cross_check: "skipped".into(),
        diff: Diff {
            added: vec![day],
            removed: vec![],
        },
        replaced_source: String::new(),
        reason: "bootstrap".into(),
        decided_by: "auto".into(),
        calendar_version: 1,
        created_us: T,
        decided_us: T,
    };
    store.calendar_revision(bootstrap.clone());
    store.calendar_override(CalendarOverrideRow {
        id: T,
        action: "create".into(),
        market: "cna".into(),
        day,
        closed: true,
        reason: "test".into(),
        actor: "ops".into(),
        calendar_version: 2,
        at_us: T,
    });
    assert!(store.calendar_rows(20).await.is_err(), "the calendar rows need MySQL");
    assert!(store.flush(Duration::from_secs(10)).await);
    switch.send_replace(Some(db.clone()));
    let s = store.clone();
    wait_for("the replay into MySQL", move || s.mode() == StoreMode::Mysql).await;
    let rows = store.calendar_rows(20).await.unwrap();
    assert_eq!(
        (rows.revisions, rows.overrides.len()),
        (vec![bootstrap], 1),
        "the calendar rows were replayed"
    );
    {
        let mut c = db.pool().acquire().await.unwrap();
        assert_eq!(sql::subscriptions(&mut c).await.unwrap().len(), 1);
        assert_eq!(sql::bars_from_day(&mut c, "600519", 300, 0).await.unwrap().len(), 2);
        for t in sql::TABLES {
            sqlx::query(AssertSqlSafe(format!("DELETE FROM {t}")))
                .execute(&mut *c)
                .await
                .unwrap();
        }
    }
    rt.close(&store, Duration::from_secs(5)).await;
    db.close().await;
}
