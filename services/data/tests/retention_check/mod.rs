//! Retention check shared by the SQLite and MySQL test crates: purge old rows in batches while
//! another task keeps inserting, keep audit rows with `audit_days = 0`, and bound the longest
//! insert stall.

// Shared by several test crates; each uses a subset.
#![allow(dead_code)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kunlun_common::data_log::LogLevel;
use kunlun_data::config::DbBackend;
use kunlun_data::db::pool::{DbPool, PoolHandle};
use kunlun_data::log::retention::{PassReport, Retention, RetentionSettings, PURGE_PAUSE};
use kunlun_data::log::Stores;
use kunlun_data::metrics::DataMetrics;
use kunlun_data::store::audit::AuditRow;
use kunlun_data::store::log::LogRow;
use sqlx::AssertSqlSafe;
use tokio::sync::watch;

pub const OLD_ROWS: u64 = 30_000;
pub const FRESH_ROWS: u64 = 2_000;
pub const BATCH_ROWS: u32 = 1_000;
const DAY_US: i64 = 86_400_000_000;

fn now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64
}

fn log_row(boot_id: u64, seq: u64, ts_us: i64) -> LogRow {
    LogRow {
        boot_id,
        seq,
        ts_us,
        received_us: ts_us,
        service: "account".into(),
        instance_id: None,
        source: "account_order".into(),
        level: LogLevel::Info,
        text: format!("order.accepted seq={seq} payload=abcdefghijklmnopqrstuvwxyz0123456789"),
        context: None,
        truncated: false,
        full_account: None,
        session_id: None,
        order_id: Some(seq),
    }
}

fn audit_row(seq: u64, ts_us: i64) -> AuditRow {
    AuditRow {
        boot_id: 1,
        seq,
        ts_us,
        received_us: ts_us,
        service: "account".into(),
        kind: "order_accepted".into(),
        full_account: None,
        session_id: None,
        order_id: Some(seq),
        detail_json: Some("{\"qty\":100}".into()),
    }
}

async fn count(db: &DbPool, sql: &str) -> i64 {
    sqlx::query_scalar(AssertSqlSafe(sql.to_string()))
        .fetch_one(db.pool())
        .await
        .unwrap()
}

/// Empty both tables.
pub async fn reset(db: &DbPool) {
    for table in ["log_event", "audit_event"] {
        let sql = match db.backend() {
            DbBackend::MySql => format!("TRUNCATE TABLE {table}"),
            DbBackend::Sqlite => format!("DELETE FROM {table}"),
        };
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(db.pool()).await.unwrap();
    }
}

/// Fill `db` with old and fresh rows, purge with `log_days = 30` and `audit_days = 0` while a task
/// inserts fresh rows, check the result, then purge audit rows with a positive `audit_days`.
/// Returns the report of the first pass.
pub async fn purge_while_inserting(db: &DbPool, dir: &Path) -> PassReport {
    reset(db).await;
    let handle = PoolHandle::fixed(db.clone());
    let stores = Stores::sql(handle.clone(), true);
    let now = now_us();
    let old_ts = now - 40 * DAY_US;
    for chunk in (1..=OLD_ROWS + FRESH_ROWS).collect::<Vec<_>>().chunks(2_000) {
        let rows: Vec<LogRow> = chunk
            .iter()
            .map(|&s| log_row(1, s, if s <= OLD_ROWS { old_ts + s as i64 } else { now }))
            .collect();
        stores.log.insert_batch(&rows).await.unwrap();
    }
    let audits: Vec<AuditRow> = (1..=50)
        .map(|s| audit_row(s, old_ts - 400 * DAY_US))
        .chain((51..=60).map(|s| audit_row(s, now)))
        .collect();
    stores.audit.insert_batch(&audits).await.unwrap();

    // A writer keeps inserting fresh rows during the purge and records its slowest insert.
    let stop_inserts = Arc::new(AtomicBool::new(false));
    let slowest_us = Arc::new(AtomicU64::new(0));
    let inserted = Arc::new(AtomicU64::new(0));
    let inserter = {
        let (log, stop, slowest, inserted) = (
            stores.log.clone(),
            stop_inserts.clone(),
            slowest_us.clone(),
            inserted.clone(),
        );
        tokio::spawn(async move {
            let mut seq = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let rows: Vec<LogRow> = (0..100)
                    .map(|_| {
                        seq += 1;
                        log_row(2, seq, now_us())
                    })
                    .collect();
                let t = Instant::now();
                log.insert_batch(&rows).await.unwrap();
                slowest.fetch_max(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                inserted.fetch_add(100, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;

    let metrics = Arc::new(DataMetrics::default());
    let (_ready, ready_rx) = watch::channel(true);
    let (_stop, mut stop) = watch::channel(false);
    let settings = RetentionSettings {
        log_days: 30,
        audit_days: 0,
        dead_letter_days: 30,
        position_history_days: 0,
        interval: Duration::from_secs(3_600),
        batch_rows: BATCH_ROWS,
        pause: PURGE_PAUSE,
    };
    let retention = Retention::new(
        settings.clone(),
        stores.clone(),
        Some(handle.clone()),
        ready_rx.clone(),
        dir.join("dead-letter"),
        None,
        metrics.clone(),
    );
    let began = Instant::now();
    let report = retention.pass(&mut stop).await;
    let took = began.elapsed();
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop_inserts.store(true, Ordering::Relaxed);
    inserter.await.unwrap();
    let slowest = Duration::from_micros(slowest_us.load(Ordering::Relaxed));
    let inserted = inserted.load(Ordering::Relaxed);
    println!(
        "{} purge: {} rows in {} statements over {took:?} (longest statement {:?}); {inserted} rows inserted meanwhile, slowest insert {slowest:?}",
        db.backend(),
        report.log_purged,
        report.batches,
        report.longest_batch
    );

    assert_eq!(report.log_purged, OLD_ROWS);
    assert_eq!(report.audit_purged, 0, "audit_days = 0 never deletes audit rows");
    assert_eq!(
        report.batches,
        OLD_ROWS / u64::from(BATCH_ROWS) + 1,
        "full batches plus the final short one"
    );
    assert!(report.failure.is_none() && !report.not_ready, "{report:?}");
    let cutoff = now - 30 * DAY_US;
    assert_eq!(
        count(db, &format!("SELECT COUNT(*) FROM log_event WHERE ts_us < {cutoff}")).await,
        0
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM log_event WHERE boot_id = 1").await,
        FRESH_ROWS as i64
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM log_event WHERE boot_id = 2").await,
        inserted as i64,
        "every concurrent insert landed"
    );
    assert!(
        inserted >= 500,
        "inserts kept flowing during the purge ({inserted} rows)"
    );
    assert_eq!(count(db, "SELECT COUNT(*) FROM audit_event").await, 60);
    assert!(
        slowest < Duration::from_millis(1_500),
        "the slowest insert waited {slowest:?}"
    );
    assert_eq!(DataMetrics::get(&metrics.retention_log_purged), OLD_ROWS);

    // A positive audit_days purges audit rows by their age.
    let mut audit_settings = settings;
    audit_settings.audit_days = 365;
    let retention = Retention::new(
        audit_settings,
        stores,
        Some(handle),
        ready_rx,
        dir.join("dead-letter"),
        None,
        metrics,
    );
    let second = retention.pass(&mut stop).await;
    assert_eq!((second.log_purged, second.audit_purged), (0, 50));
    assert_eq!(count(db, "SELECT COUNT(*) FROM audit_event").await, 10);
    report
}
