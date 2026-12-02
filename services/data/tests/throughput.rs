//! Insert throughput of `SqlLogStore` on a SQLite file, as the service configures it (WAL,
//! `synchronous = NORMAL`, one connection), for tuning `[writer] batch_max_rows`.
//!
//! Ignored by default because it measures rather than checks; run it optimized:
//!
//! ```text
//! cargo test -p kunlun-data --release --test throughput -- --ignored --nocapture
//! ```
//!
//! Point `KUNLUN_TEST_MYSQL_URL` at a disposable MySQL database to measure MySQL as well.

use std::time::Instant;

use kunlun_common::data_log::LogLevel;
use kunlun_data::config::{DatabaseConfig, DbBackend};
use kunlun_data::db::migrate;
use kunlun_data::db::pool::{DbPool, PoolHandle};
use kunlun_data::db::{DbTarget, SqliteLocation};
use kunlun_data::store::log::{LogRow, LogStore, SqlLogStore};

const ROWS: u64 = 200_000;

fn row(boot_id: u64, seq: u64) -> LogRow {
    LogRow {
        boot_id,
        seq,
        ts_us: 1_767_600_000_000_000 + (seq as i64),
        received_us: 1_767_600_000_000_000 + (seq as i64),
        service: "account".into(),
        instance_id: Some(1),
        source: "account_order".into(),
        level: LogLevel::Info,
        text: format!("order.accepted id={seq} acct=A0010000001 sym=EURUSD side=buy qty=100000 px=1.08345 tif=day"),
        context: None,
        truncated: false,
        full_account: Some("A0010000001".parse().unwrap()),
        session_id: Some(1_793_000_000 << 24),
        order_id: Some(seq),
    }
}

async fn measure(db: &DbPool, label: &str) {
    let store = SqlLogStore::new(PoolHandle::fixed(db.clone()), true);
    for (round, batch_rows) in [100u64, 500, 2_000].into_iter().enumerate() {
        let boot_id = 1_000 + round as u64;
        let began = Instant::now();
        let mut seq = 1;
        while seq <= ROWS {
            let end = (seq + batch_rows).min(ROWS + 1);
            let rows: Vec<LogRow> = (seq..end).map(|s| row(boot_id, s)).collect();
            assert_eq!(store.insert_batch(&rows).await.unwrap().inserted, end - seq);
            seq = end;
        }
        let secs = began.elapsed().as_secs_f64();
        println!(
            "{label}: {ROWS} rows in batches of {batch_rows}: {secs:.2} s = {:.0} rows/s",
            ROWS as f64 / secs
        );
    }
}

#[tokio::test]
#[ignore = "throughput measurement; run with --release --ignored --nocapture"]
async fn sqlite_file_insert_throughput() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: dir.path().join("t.sqlite3"),
        ..DatabaseConfig::default()
    };
    let target = DbTarget::sqlite(SqliteLocation::File(cfg.sqlite_path.clone())).unwrap();
    let db = DbPool::open(&target, &cfg).await.unwrap();
    migrate::prepare(db.pool(), DbBackend::Sqlite, true).await.unwrap();
    measure(&db, "sqlite file").await;
    db.close().await;
}

#[tokio::test]
#[ignore = "throughput measurement; needs KUNLUN_TEST_MYSQL_URL"]
async fn mysql_insert_throughput() {
    let Ok(url) = std::env::var("KUNLUN_TEST_MYSQL_URL") else {
        eprintln!("KUNLUN_TEST_MYSQL_URL is not set; skipping");
        return;
    };
    let target = DbTarget::from_url(&url).unwrap();
    let db = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
    migrate::prepare(db.pool(), DbBackend::MySql, true).await.unwrap();
    sqlx::raw_sql("TRUNCATE TABLE log_event")
        .execute(db.pool())
        .await
        .unwrap();
    measure(&db, "mysql").await;
    sqlx::raw_sql("TRUNCATE TABLE log_event")
        .execute(db.pool())
        .await
        .unwrap();
    db.close().await;
}
