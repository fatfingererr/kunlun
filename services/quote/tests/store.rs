//! The quote store on SQLite: conditional upserts, subscriptions without expiry, the local buffer
//! during a primary outage and its replay (tombstones included), a restart with a buffer left
//! over, the purge, the subcommands (`subs`, `db-check`, `db-copy`), and the migration table kept
//! apart from kunlun-data's. The "primary" of the buffer tests is a SQLite file behind a switch
//! that stands for a MySQL server going away and coming back.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::quote::cna::CnaBar;
use kunlun_common::quote::QuoteSymbol;
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DbBackend, DbTarget};
use kunlun_quote::config::{QuoteConfig, QUOTE_DB};
use kunlun_quote::core::registry::Subscription;
use kunlun_quote::metrics::QuoteMetrics;
use kunlun_quote::store::rows::{BarRow, FetchLogRow, SubRow, WriteOp};
use kunlun_quote::store::{cli, schema, sql, Primary, Store, StoreMode, StoreRuntime};
use tokio::sync::watch;

const T: i64 = 1_793_583_300_000_000;
const WAIT: Duration = Duration::from_secs(15);

fn sym(s: &str) -> QuoteSymbol {
    QuoteSymbol {
        market: 2,
        symbol: s.into(),
    }
}

fn config(dir: &Path) -> QuoteConfig {
    let mut cfg = QuoteConfig::default();
    cfg.database.sqlite_path = dir.join("quote.sqlite3");
    cfg.database.buffer.path = dir.join("quote-buffer.sqlite3");
    cfg.database.buffer.buffer_after_ms = 200;
    cfg
}

fn bar(end: i64, close: &str, rev: u32, is_final: bool) -> CnaBar {
    CnaBar {
        bar_end_us: end,
        open: "10.00".into(),
        high: "10.20".into(),
        low: "9.90".into(),
        close: close.into(),
        volume: 1_000,
        is_final,
        rev,
    }
}

fn bar_row(symbol: &str, b: CnaBar, at: i64) -> BarRow {
    BarRow {
        symbol: symbol.into(),
        period_s: 300,
        trading_day: 20261102,
        bar: b,
        source: "scripted".into(),
        first_seen_us: at,
        updated_us: at,
    }
}

fn fetch_log(symbol: &str, started: i64) -> FetchLogRow {
    FetchLogRow {
        market: 2,
        symbol: symbol.into(),
        source: "scripted".into(),
        started_us: started,
        elapsed_ms: 5,
        http_status: 200,
        outcome: "ok".into(),
        bars_returned: 3,
        bars_new: 1,
        bars_changed: 0,
        detail: None,
    }
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A migrated SQLite file standing for MySQL, and the switch that takes it away.
async fn primary(dir: &Path) -> (DbPool, watch::Sender<Option<DbPool>>, Primary) {
    let cfg = kunlun_db::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: dir.join("primary.sqlite3"),
        ..kunlun_db::DatabaseConfig::default()
    };
    let target = DbTarget::from_config(&cfg).unwrap().with_names(&QUOTE_DB);
    let pool = DbPool::open(&target, &cfg).await.unwrap();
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

async fn subs(pool: &DbPool) -> Vec<(String, String)> {
    let mut c = pool.pool().acquire().await.unwrap();
    sql::subscriptions(&mut c)
        .await
        .unwrap()
        .into_iter()
        .map(|r| (r.subscriber, r.symbol))
        .collect()
}

async fn bars(pool: &DbPool, symbol: &str) -> Vec<BarRow> {
    let mut c = pool.pool().acquire().await.unwrap();
    sql::bars_from_day(&mut c, symbol, 300, 0).await.unwrap()
}

async fn count(pool: &DbPool, table: &str) -> i64 {
    let mut c = pool.pool().acquire().await.unwrap();
    sql::count(&mut c, table).await.unwrap()
}

async fn open(cfg: &QuoteConfig, primary: Option<Primary>) -> (Store, StoreRuntime) {
    Store::open(&cfg.database, Arc::new(QuoteMetrics::default()), primary)
        .await
        .unwrap()
}

fn added(symbols: &[&str], at: i64) -> Vec<(QuoteSymbol, Subscription)> {
    symbols
        .iter()
        .map(|s| {
            (
                sym(s),
                Subscription {
                    created_us: at,
                    updated_us: at,
                },
            )
        })
        .collect()
}

/// Bars are replaced only by a higher revision; `first_seen_us` never moves; prices keep their
/// scale.
#[tokio::test]
async fn bar_upserts_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let (store, rt) = open(&cfg, None).await;
    assert_eq!(store.mode(), StoreMode::Sqlite);
    store.bars(vec![bar_row("600519", bar(T, "10.05", 1, false), 100)]);
    store.bars(vec![bar_row("600519", bar(T, "10.05", 1, false), 200)]);
    store.bars(vec![bar_row("600519", bar(T, "10.07", 2, true), 300)]);
    store.bars(vec![bar_row("600519", bar(T, "10.05", 1, false), 400)]);
    store.bars(vec![bar_row(
        "600519",
        CnaBar {
            open: "10.123".into(),
            ..bar(T + 300_000_000, "10.10", 1, true)
        },
        500,
    )]);
    assert!(store.flush(WAIT).await);
    let rows = store.bars_from_day("600519", 300, 20261102).await;
    assert_eq!(rows.len(), 2);
    let first = &rows[0];
    assert_eq!(
        (first.bar.rev, first.bar.is_final, first.bar.close.as_str()),
        (2, true, "10.07"),
        "the higher revision stays"
    );
    assert_eq!(
        (first.first_seen_us, first.updated_us),
        (100, 300),
        "first_seen_us is never updated"
    );
    assert_eq!(
        (first.bar.open.as_str(), first.bar.high.as_str()),
        ("10.00", "10.20"),
        "scale 2 round-trips"
    );
    assert_eq!(
        (rows[1].bar.open.as_str(), rows[1].bar.close.as_str()),
        ("10.123", "10.100"),
        "a finer price widens the row's scale"
    );
    assert_eq!(
        store.bars_newest("600519", 300, 1).await[0].bar.bar_end_us,
        T + 300_000_000
    );
    assert_eq!(store.bars_between("600519", 300, T - 1, T + 1, 10).await.len(), 1);
    assert!(store.bars_from_day("000001", 300, 0).await.is_empty());
    assert!(rt.close(&store, WAIT).await);
}

/// A subscription has no expiry: it stays through any purge until it is removed; subscriber rows
/// keep the newest state.
#[tokio::test]
async fn subscriptions_last_until_removed() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let (store, rt) = open(&cfg, None).await;
    store.subscriptions("order-cna", &added(&["600519", "000001"], T), &[], T);
    store.write(WriteOp::Purge {
        fetch_log_before_us: i64::MAX,
        bars_before_us: Some(i64::MAX),
    });
    let mut st = kunlun_quote::core::registry::SubscriberState {
        instance: Some(7),
        online: true,
        last_seen_us: T,
        last_sync_us: T,
        ..Default::default()
    };
    store.subscriber("order-cna", &st, T);
    st.online = false;
    st.last_seen_us = T + 5;
    store.subscriber("order-cna", &st, T + 5);
    store.subscriber("order-cna", &st, T + 1);
    assert!(store.flush(WAIT).await);
    let r = store.restore().await.unwrap();
    assert_eq!(
        r.subscriptions.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>(),
        ["000001", "600519"],
        "a purge never touches subscriptions"
    );
    assert_eq!(
        (r.subscribers[0].instance, r.subscribers[0].last_seen_us),
        (None, T + 5),
        "offline: no instance; the older write lost"
    );
    // No column of the table could make a row expire.
    let pool = DbPool::open_existing(
        &DbTarget::from_config(&cfg.database.connection()).unwrap(),
        &cfg.database.connection(),
    )
    .await
    .unwrap();
    let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('quote_subscription')")
        .fetch_all(pool.pool())
        .await
        .unwrap();
    assert_eq!(cols, ["subscriber", "market", "symbol", "created_us", "updated_us"]);
    store.subscriptions("order-cna", &[], &[sym("000001")], T + 10);
    assert!(store.flush(WAIT).await);
    assert_eq!(subs(&pool).await, [("order-cna".to_string(), "600519".to_string())]);
    pool.close().await;
    rt.close(&store, WAIT).await;
}

/// The primary goes away: writes keep being accepted, land in the buffer after `buffer_after_ms`,
/// and are replayed when it is back; removals are replayed as tombstones; the buffer ends empty.
#[tokio::test]
async fn buffer_and_replay_on_a_primary_outage() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let (pool, switch, primary) = primary(dir.path()).await;
    let (store, rt) = open(&cfg, Some(primary)).await;
    assert_eq!(store.mode(), StoreMode::Mysql);
    assert!(
        !cfg.database.buffer.path.exists(),
        "no buffer while the primary answers"
    );
    store.subscriptions("order-cna", &added(&["600519", "000001", "601318"], T), &[], T);
    store.bars(vec![bar_row("600519", bar(T, "10.05", 1, false), T)]);
    assert!(store.flush(WAIT).await);
    assert_eq!(subs(&pool).await.len(), 3);

    // Outage.
    switch.send_replace(None);
    store.subscriptions("order-cna", &added(&["000002"], T + 1), &[sym("000001")], T + 1);
    store.subscriptions("position", &added(&["601318"], T + 2), &[], T + 2);
    // Removed and added again during the outage: the later add wins.
    store.subscriptions("order-cna", &[], &[sym("601318")], T + 3);
    store.subscriptions("order-cna", &added(&["601318"], T + 4), &[], T + 4);
    store.bars(vec![
        bar_row("600519", bar(T, "10.07", 2, true), T + 5),
        bar_row("600519", bar(T + 300_000_000, "10.08", 1, false), T + 5),
    ]);
    store.fetch_log(fetch_log("600519", T + 5));
    let s = store.clone();
    eventually("buffer mode", move || s.mode() == StoreMode::Buffer).await;
    assert!(store.flush(WAIT).await, "writes are accepted while the primary is away");
    assert!(cfg.database.buffer.path.is_file());
    assert_eq!(subs(&pool).await.len(), 3, "nothing reached the primary");
    // Reads skip the unreachable primary and see the buffer.
    let restored = store.restore().await.unwrap();
    assert_eq!(
        restored.subscriptions.len(),
        3,
        "the buffer's rows: order-cna 000002 and 601318, position 601318"
    );
    assert_eq!(
        store
            .bars_from_day("600519", 300, 0)
            .await
            .iter()
            .map(|b| b.bar.rev)
            .collect::<Vec<_>>(),
        [2, 1]
    );

    // Back.
    switch.send_replace(Some(pool.clone()));
    let s = store.clone();
    eventually("the replay to finish", move || {
        s.mode() == StoreMode::Mysql && s.state().buffer_rows() == 0
    })
    .await;
    let mut now = subs(&pool).await;
    now.sort();
    let want = [
        ("order-cna", "000002"),
        ("order-cna", "600519"),
        ("order-cna", "601318"),
        ("position", "601318"),
    ];
    assert_eq!(now, want.map(|(a, b)| (a.to_string(), b.to_string())));
    let b = bars(&pool, "600519").await;
    assert_eq!(
        b.iter().map(|x| (x.bar.rev, x.bar.is_final)).collect::<Vec<_>>(),
        [(2, true), (1, false)]
    );
    assert_eq!(b[0].first_seen_us, T, "the replay keeps the stored first_seen_us");
    assert_eq!(count(&pool, "quote_fetch_log").await, 1);
    assert_eq!(
        count(&pool, "quote_subscription_tombstone").await,
        0,
        "tombstones stay in the buffer"
    );
    let buffer = DbPool::open_existing(
        &DbTarget::from_config(&cfg.database.buffer_connection()).unwrap(),
        &cfg.database.buffer_connection(),
    )
    .await
    .unwrap();
    for t in sql::TABLES {
        assert_eq!(count(&buffer, t).await, 0, "{t} emptied");
    }

    // A stale row replayed again changes nothing (idempotent replay).
    switch.send_replace(None);
    store.bars(vec![bar_row("600519", bar(T, "9.99", 1, false), T + 9)]);
    store.subscriptions("order-cna", &[], &[sym("000002")], T + 9);
    let s = store.clone();
    eventually("buffer mode again", move || s.mode() == StoreMode::Buffer).await;
    assert!(store.flush(WAIT).await);
    {
        // Make the tombstone older than the primary row: the row was written after the removal.
        let mut c = buffer.pool().acquire().await.unwrap();
        sqlx::query("UPDATE quote_subscription_tombstone SET removed_us = ?")
            .bind(T)
            .execute(&mut *c)
            .await
            .unwrap();
    }
    switch.send_replace(Some(pool.clone()));
    let s = store.clone();
    eventually("the second replay", move || {
        s.mode() == StoreMode::Mysql && s.state().buffer_rows() == 0
    })
    .await;
    assert_eq!(
        bars(&pool, "600519").await[0].bar.close,
        "10.07",
        "an older revision never replaces a newer one"
    );
    assert!(
        subs(&pool).await.iter().any(|(_, s)| s == "000002"),
        "a tombstone older than the row does not delete it"
    );
    buffer.close().await;
    assert!(rt.close(&store, WAIT).await);
    pool.close().await;
}

/// A store stopped while buffering keeps its buffer; the next start reads it (primary down) and
/// replays it once the primary answers.
#[tokio::test]
async fn a_buffer_left_over_is_read_and_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let (pool, switch, primary_handle) = primary(dir.path()).await;
    switch.send_replace(None);
    let (store, rt) = open(&cfg, Some(primary_handle.clone())).await;
    assert_eq!(
        store.mode(),
        StoreMode::Buffer,
        "an unreachable primary at start means buffering at once"
    );
    store.subscriptions("gateway", &added(&["600519"], T), &[], T);
    store.bars(vec![bar_row("600519", bar(T, "10.05", 1, true), T)]);
    assert!(store.flush(WAIT).await);
    drop(rt);
    drop(store);

    // Started again with the primary still away: everything comes from the buffer.
    let (store, rt) = open(&cfg, Some(primary_handle.clone())).await;
    let r = store.restore().await.unwrap();
    assert_eq!(
        r.subscriptions.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>(),
        ["600519"]
    );
    assert_eq!(store.bars_from_day("600519", 300, 0).await.len(), 1);
    rt.close(&store, WAIT).await;

    // Started with the primary back: the buffer is replayed.
    switch.send_replace(Some(pool.clone()));
    let (store, rt) = open(&cfg, Some(primary_handle)).await;
    assert_eq!(
        store.mode(),
        StoreMode::Replay,
        "the rows left in the buffer are replayed first"
    );
    let s = store.clone();
    eventually("the replay of the old buffer", move || s.mode() == StoreMode::Mysql).await;
    assert_eq!(subs(&pool).await, [("gateway".to_string(), "600519".to_string())]);
    assert_eq!(bars(&pool, "600519").await.len(), 1);
    rt.close(&store, WAIT).await;
    pool.close().await;
}

/// Beyond `max_mb` the buffer drops fetch-log rows but keeps bars and subscriptions.
#[tokio::test]
async fn a_full_buffer_drops_only_the_fetch_log() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.database.buffer.max_mb = 0;
    let (pool, switch, primary) = primary(dir.path()).await;
    switch.send_replace(None);
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = Store::open(&cfg.database, metrics.clone(), Some(primary))
        .await
        .unwrap();
    store.fetch_log(fetch_log("600519", T));
    store.bars(vec![bar_row("600519", bar(T, "10.05", 1, true), T)]);
    store.subscriptions("gateway", &added(&["600519"], T), &[], T);
    assert!(store.flush(WAIT).await);
    assert_eq!(metrics.db_dropped.get(&[("kind", "fetch_log")]), 1);
    let buffer = DbPool::open_existing(
        &DbTarget::from_config(&cfg.database.buffer_connection()).unwrap(),
        &cfg.database.buffer_connection(),
    )
    .await
    .unwrap();
    assert_eq!(
        (
            count(&buffer, "quote_fetch_log").await,
            count(&buffer, "quote_cna_bar").await,
            count(&buffer, "quote_subscription").await
        ),
        (0, 1, 1)
    );
    buffer.close().await;
    rt.close(&store, WAIT).await;
    pool.close().await;
}

/// The daily purge deletes old fetch-log rows and, when configured, old bars.
#[tokio::test]
async fn purge_deletes_old_rows_only() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let (store, rt) = open(&cfg, None).await;
    for i in 0..5 {
        store.fetch_log(fetch_log("600519", T + i));
        store.bars(vec![bar_row("600519", bar(T + i * 300_000_000, "10.05", 1, true), T)]);
    }
    store.write(WriteOp::Purge {
        fetch_log_before_us: T + 3,
        bars_before_us: None,
    });
    assert!(store.flush(WAIT).await);
    let pool = DbPool::open_existing(
        &DbTarget::from_config(&cfg.database.connection()).unwrap(),
        &cfg.database.connection(),
    )
    .await
    .unwrap();
    assert_eq!(
        (
            count(&pool, "quote_fetch_log").await,
            count(&pool, "quote_cna_bar").await
        ),
        (2, 5),
        "bars are kept for good by default"
    );
    store.write(WriteOp::Purge {
        fetch_log_before_us: 0,
        bars_before_us: Some(T + 600_000_000),
    });
    assert!(store.flush(WAIT).await);
    assert_eq!(count(&pool, "quote_cna_bar").await, 3);
    pool.close().await;
    rt.close(&store, WAIT).await;
}

/// Both services in one SQLite file: kunlun-data's migrations in `_sqlx_migrations`, the quote
/// migrations in `_quote_migrations`; neither sees the other's versions.
#[tokio::test]
async fn migration_tables_stay_apart_from_data() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = kunlun_db::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: dir.path().join("shared.sqlite3"),
        ..kunlun_db::DatabaseConfig::default()
    };
    let pool = DbPool::open(&DbTarget::from_config(&cfg).unwrap(), &cfg).await.unwrap();
    let data = kunlun_data::db::migrate::prepare(pool.pool(), DbBackend::Sqlite, true)
        .await
        .unwrap();
    let quote_schema = schema::schema("_quote_migrations");
    let quote = kunlun_db::migrate::prepare(pool.pool(), DbBackend::Sqlite, &quote_schema, true)
        .await
        .unwrap();
    assert!(data.is_current() && quote.is_current());
    assert_eq!(quote.summary(), "current version=4 expected=4 applied=4/4");
    // Applying one leaves the other current: no unknown versions on either side.
    assert!(kunlun_data::db::migrate::status(pool.pool(), DbBackend::Sqlite)
        .await
        .unwrap()
        .is_current());
    assert!(
        kunlun_db::migrate::status(pool.pool(), DbBackend::Sqlite, &quote_schema)
            .await
            .unwrap()
            .is_current()
    );
    for (table, n) in [("_sqlx_migrations", 7), ("_quote_migrations", 4)] {
        assert_eq!(count(&pool, table).await, n, "{table}");
    }
    for t in sql::TABLES {
        assert_eq!(count(&pool, t).await, 0, "{t} exists");
    }
    pool.close().await;
}

/// `subs list`, `subs remove` and `db-check` against the stopped store; `db-copy`'s copy is
/// repeatable.
#[tokio::test]
async fn subcommands_and_copy() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    // Nothing stored yet: db-check says so.
    let check = cli::db_check(&cfg).await;
    assert_eq!(check.code, 6, "{:?}", check.lines);
    assert!(
        check.lines.iter().any(|l| l.contains("start kunlun-quote once")),
        "{:?}",
        check.lines
    );
    let (store, rt) = open(&cfg, None).await;
    store.subscriptions("order-cna", &added(&["600519", "000001"], T), &[], T);
    store.subscriptions("gateway", &added(&["600519"], T), &[], T);
    store.bars(
        (0..3)
            .map(|i| bar_row("600519", bar(T + i * 300_000_000, "10.05", 1, true), T))
            .collect(),
    );
    assert!(rt.close(&store, WAIT).await);

    let check = cli::db_check(&cfg).await;
    assert_eq!(check.code, 0, "{:?}", check.lines);
    let text = check.lines.join("\n");
    assert!(
        text.contains("current version=4 expected=4 applied=4/4") && text.contains("_quote_migrations"),
        "{text}"
    );
    let list = cli::subs_list(&cfg, None).await.unwrap();
    let text = list.lines.join("\n");
    assert!(text.contains("# 3 subscriptions"), "{text}");
    assert!(text.contains("order-cna    cna    000001"), "{text}");
    let removed = cli::subs_remove(&cfg, "order-cna", Some((2, "600519".into())))
        .await
        .unwrap();
    assert!(
        removed
            .lines
            .iter()
            .any(|l| l == "removed subscriber=order-cna market=cna symbol=600519"),
        "{:?}",
        removed.lines
    );
    let list = cli::subs_list(&cfg, Some("order-cna")).await.unwrap();
    assert!(list.lines.iter().any(|l| l == "# 1 subscriptions"), "{:?}", list.lines);
    let removed = cli::subs_remove(&cfg, "gateway", None).await.unwrap();
    assert!(
        removed.lines.iter().any(|l| l.starts_with("# 1 subscriptions removed")),
        "{:?}",
        removed.lines
    );

    // db-copy needs the mysql backend.
    assert_eq!(cli::db_copy(&cfg, None).await.unwrap().code, 2);
    // The copy itself, into another SQLite file: every row once, then nothing.
    let src = DbPool::open_existing(
        &DbTarget::from_config(&cfg.database.connection()).unwrap(),
        &cfg.database.connection(),
    )
    .await
    .unwrap();
    let (dst, _switch, _) = primary(dir.path()).await;
    let first = cli::copy(&src, &dst).await.unwrap();
    assert_eq!(first, ((1, 1), (0, 0), (3, 3)));
    let again = cli::copy(&src, &dst).await.unwrap();
    assert_eq!(
        again,
        ((1, 0), (0, 0), (3, 0)),
        "running the copy again changes nothing"
    );
    src.close().await;
    dst.close().await;
}

/// A tombstone deletes only a subscription written before it.
#[tokio::test]
async fn tombstones_respect_newer_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (pool, _switch, _) = primary(dir.path()).await;
    let d = pool.dialect();
    let mut c = pool.pool().acquire().await.unwrap();
    let row = SubRow {
        subscriber: "gateway".into(),
        market: 2,
        symbol: "600519".into(),
        created_us: T,
        updated_us: T + 10,
    };
    sql::upsert_subscription(&mut c, d, &row).await.unwrap();
    assert_eq!(
        sql::upsert_subscription(
            &mut c,
            d,
            &SubRow {
                updated_us: T + 5,
                created_us: 1,
                ..row.clone()
            }
        )
        .await
        .unwrap(),
        0,
        "older rows are ignored"
    );
    let tomb = |at| kunlun_quote::store::rows::Tombstone {
        subscriber: "gateway".into(),
        market: 2,
        symbol: "600519".into(),
        removed_us: at,
    };
    assert_eq!(sql::delete_subscription_before(&mut c, &tomb(T + 9)).await.unwrap(), 0);
    assert_eq!(sql::delete_subscription_before(&mut c, &tomb(T + 10)).await.unwrap(), 1);
    assert_eq!(sql::subscriptions(&mut c).await.unwrap().len(), 0);
    drop(c);
    pool.close().await;
}
