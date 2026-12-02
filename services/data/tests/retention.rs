//! Retention on a SQLite file: old rows are deleted in batches while another task keeps inserting,
//! audit rows are kept with `audit_days = 0`, and the freed pages are given back to the file
//! system. `tests/mysql.rs` runs the same checks on MySQL.

mod retention_check;

use kunlun_data::config::{DatabaseConfig, DbBackend};
use kunlun_data::db::migrate;
use kunlun_data::db::pool::DbPool;
use kunlun_data::db::{DbTarget, SqliteLocation};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sqlite_purges_in_batches_while_inserts_keep_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db").join("kunlun.sqlite3");
    let target = DbTarget::sqlite(SqliteLocation::File(path.clone())).unwrap();
    let db = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
    migrate::prepare(db.pool(), DbBackend::Sqlite, true).await.unwrap();

    let pages_before: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let report = retention_check::purge_while_inserting(&db, dir.path()).await;
    let pages_after: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let free: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(db.pool())
        .await
        .unwrap();
    println!(
        "SQLite pages: {pages_before} before inserts, {pages_after} after the purge, {free} free; vacuum gave back {}",
        report.vacuum_pages
    );
    assert!(report.vacuumed, "the vacuum step ran after the purge");
    assert!(report.vacuum_pages > 0);
    assert_eq!(free, 0, "every free page was given back");
    db.close().await;
}
