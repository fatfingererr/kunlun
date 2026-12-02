//! K11 intake end to end: a test client sends `LogBatch` payloads over a `data_log`
//! `RedundantChannel`, and the rows are checked where they land.
//!
//! - The whole service on a SQLite file: 100,000 events land exactly once, resends become
//!   duplicates, and bad payloads go to the dead-letter file while the channel keeps flowing.
//! - The pipeline on a fault-injecting store: acknowledgments are held while the store fails and
//!   released once it recovers; a full queue pushes back; sources outside the allow-list are
//!   dead-lettered.

mod client;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::{
    audit, batch, channel, event, free_addr, http_get, log_seq_stats, metric, open_sqlite, send, wait_acked, wait_ready,
};
use kunlun_common::data_log::{new_boot_id, LogBatch, LogEvent, LogLevel};
use kunlun_data::app::{self, DataError, ShutdownReport};
use kunlun_data::config::{DataConfig, DbBackend};
use kunlun_data::log::dead_letter::{read_all, DeadLetterKind, DEAD_LETTER_DIR};
use kunlun_data::log::writer::{WriterLinks, WriterSettings};
use kunlun_data::log::{LogPipeline, LogStatus, PipelineSettings, Stores, WriterState};
use kunlun_data::metrics::DataMetrics;
use kunlun_data::store::memory::{FaultMode, FaultyStore, MemoryStore};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

fn sqlite_config(dir: &Path) -> DataConfig {
    let mut cfg = DataConfig::default();
    cfg.data.data_dir = dir.join("data");
    cfg.data.metrics_interval_ms = 0;
    cfg.database.backend = DbBackend::Sqlite;
    cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
    cfg.database.health_check_interval_ms = 200;
    cfg.ingest.bind = free_addr();
    cfg.admin.bind = free_addr();
    cfg.shutdown.grace_ms = 5_000;
    cfg
}

fn start(cfg: DataConfig) -> (oneshot::Sender<()>, JoinHandle<Result<ShutdownReport, DataError>>) {
    let (tx, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(app::run(cfg, async move {
        let _ = rx.await;
    }));
    (tx, handle)
}

async fn stop(tx: oneshot::Sender<()>, handle: JoinHandle<Result<ShutdownReport, DataError>>) -> ShutdownReport {
    tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(20), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hundred_thousand_events_land_exactly_once() {
    const BATCHES: u64 = 100;
    const PER_BATCH: u64 = 1_000;
    const TOTAL: u64 = BATCHES * PER_BATCH;

    let dir = tempfile::tempdir().unwrap();
    let cfg = sqlite_config(dir.path());
    let (ingest, admin, db_file) = (
        cfg.ingest.bind.clone(),
        cfg.admin.bind.clone(),
        cfg.database.sqlite_path.clone(),
    );
    let (stop_tx, handle) = start(cfg);
    let ready = wait_ready(&admin, Duration::from_secs(20)).await;
    assert_eq!(ready["ingest"]["listening"], true);
    assert_eq!(ready["ingest"]["addr"], ingest.as_str());
    assert_eq!(ready["writer"]["state"], "idle");

    let ch = channel(&ingest).await;
    let boot_id = new_boot_id();
    let began = Instant::now();
    for b in 0..BATCHES {
        let mut payload = batch(boot_id, b * PER_BATCH + 1, PER_BATCH);
        if b == 0 {
            payload.push_audit(TOTAL + 1, audit("login"));
        }
        send(&ch, payload.encode().unwrap()).await;
    }
    wait_acked(&ch, Duration::from_secs(180)).await;
    let elapsed = began.elapsed();
    println!(
        "K11 end to end (debug build, SQLite file): {TOTAL} events in {:.2} s = {:.0} rows/s",
        elapsed.as_secs_f64(),
        TOTAL as f64 / elapsed.as_secs_f64()
    );

    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    assert_eq!(
        metric(&metrics, "ingest_received_total"),
        Some(TOTAL as i64 + 1),
        "{metrics}"
    );
    assert_eq!(metric(&metrics, "log_inserted_total"), Some(TOTAL as i64));
    assert_eq!(metric(&metrics, "audit_inserted_total"), Some(1));
    assert_eq!(metric(&metrics, "log_duplicates_total"), Some(0));
    assert_eq!(metric(&metrics, "ingest_committed_total"), Some(BATCHES as i64));
    assert_eq!(metric(&metrics, "writer_queue_rows"), Some(0));

    // Resending batches (as after a reconnect) stores nothing twice.
    for b in 0..3 {
        send(&ch, batch(boot_id, b * PER_BATCH + 1, PER_BATCH).encode().unwrap()).await;
    }
    wait_acked(&ch, Duration::from_secs(30)).await;
    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    assert_eq!(metric(&metrics, "log_duplicates_total"), Some(3 * PER_BATCH as i64));
    assert_eq!(metric(&metrics, "log_inserted_total"), Some(TOTAL as i64));

    let report = stop(stop_tx, handle).await;
    assert!(report.log_drained);
    assert_eq!(report.pending_rows, 0);
    assert!(report.db_closed);

    let db = open_sqlite(&db_file).await;
    assert_eq!(
        log_seq_stats(&db, boot_id).await,
        (TOTAL as i64, TOTAL as i64, 1, TOTAL as i64)
    );
    let audits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_event")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(audits, 1);
    // Spot-check one row end to end.
    let (level, text, order_id, service): (i64, String, i64, String) =
        sqlx::query_as("SELECT level, text, order_id, service FROM log_event WHERE boot_id = ? AND seq = 12345")
            .bind(boot_id as i64)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let expected = event(12_345);
    assert_eq!(level, i64::from(expected.level.as_u8()));
    assert_eq!(text, expected.text);
    assert_eq!(order_id, 12_345);
    assert_eq!(service, "loadtest");
    db.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_payloads_go_to_the_dead_letter_file_while_the_channel_keeps_flowing() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = sqlite_config(dir.path());
    cfg.ingest.max_text_bytes = 1_024;
    let (ingest, admin, db_file) = (
        cfg.ingest.bind.clone(),
        cfg.admin.bind.clone(),
        cfg.database.sqlite_path.clone(),
    );
    let dead_letter_dir = cfg.data.data_dir.join(DEAD_LETTER_DIR);
    let (stop_tx, handle) = start(cfg);
    wait_ready(&admin, Duration::from_secs(20)).await;
    let ch = channel(&ingest).await;
    let boot_id = new_boot_id();

    send(&ch, batch(boot_id, 1, 10).encode().unwrap()).await;
    send(&ch, b"\x10not json".to_vec()).await;
    send(&ch, vec![0x01, b'8', b'=']).await;
    let mut no_level = vec![0x10];
    no_level.extend_from_slice(
        format!(r#"{{"boot_id":{boot_id},"service":"x","events":[{{"seq":99,"source":"s","text":"t","ts_us":1}}]}}"#)
            .as_bytes(),
    );
    send(&ch, no_level).await;
    send(&ch, LogBatch::new(0, "x").encode().unwrap()).await;
    let mut partly_bad = batch(boot_id, 11, 5);
    partly_bad.events[2].item.source = String::new();
    partly_bad.push_event(
        16,
        LogEvent::new(LogLevel::Warn, "big", "\u{59d4}".repeat(30_000)).at(16),
    );
    send(&ch, partly_bad.encode().unwrap()).await;
    send(&ch, batch(boot_id, 17, 4).encode().unwrap()).await;
    wait_acked(&ch, Duration::from_secs(30)).await;

    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    assert_eq!(metric(&metrics, "dead_letter_total"), Some(5), "{metrics}");
    assert_eq!(metric(&metrics, "ingest_truncated_total"), Some(1));
    assert_eq!(metric(&metrics, "ingest_committed_total"), Some(7));
    let dead = read_all(&dead_letter_dir).unwrap();
    let reasons: Vec<&str> = dead.iter().map(|d| d.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "bad_json",
            "unsupported_payload_kind",
            "bad_json",
            "invalid_batch",
            "invalid_event"
        ]
    );
    assert_eq!(dead[0].payload_text.as_deref(), Some("\u{10}not json"));
    assert!(dead[2].detail.contains("level"), "{}", dead[2].detail);
    assert_eq!(dead[4].kind, DeadLetterKind::LogEvent);
    assert_eq!(dead[4].item.as_ref().unwrap()["seq"], 13);
    assert!(dead.iter().all(|d| d.peer.is_some() && d.intake_seq.is_some()));
    stop(stop_tx, handle).await;

    let db = open_sqlite(&db_file).await;
    let (count, distinct, _, max) = log_seq_stats(&db, boot_id).await;
    assert_eq!(
        (count, distinct, max),
        (19, 19, 20),
        "10 + 4 + 1 + 4 rows; seq 13 rejected"
    );
    let (truncated, len): (i64, i64) =
        sqlx::query_as("SELECT truncated, LENGTH(CAST(text AS BLOB)) FROM log_event WHERE boot_id = ? AND seq = 16")
            .bind(boot_id as i64)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(truncated, 1);
    assert_eq!(len, 1_023, "cut to whole characters within 1,024 bytes");
    db.close().await;
}

struct Pipeline {
    pipeline: LogPipeline,
    store: Arc<FaultyStore<MemoryStore>>,
    status: Arc<LogStatus>,
    metrics: Arc<DataMetrics>,
    addr: SocketAddr,
    dead_letter_dir: std::path::PathBuf,
}

async fn pipeline(dir: &Path, queue_capacity_rows: usize, allowed_peers: Vec<std::net::IpAddr>) -> Pipeline {
    let store = Arc::new(FaultyStore::new(Arc::new(MemoryStore::new(true))));
    let status = LogStatus::new(queue_capacity_rows);
    let metrics = Arc::new(DataMetrics::default());
    let dead_letter_dir = dir.join(DEAD_LETTER_DIR);
    let settings = PipelineSettings {
        bind: "127.0.0.1:0".into(),
        allowed_peers,
        max_text_bytes: 65_536,
        writer: WriterSettings {
            batch_max_rows: 500,
            flush_interval: Duration::from_millis(20),
            max_retry: Duration::from_millis(200),
        },
        dead_letter_dir: dead_letter_dir.clone(),
        ack_batch_size: 16,
        ack_batch_interval_ms: 5,
        queries: None,
        system_store: None,
    };
    let pipeline = LogPipeline::start(
        settings,
        Stores::shared(store.clone()),
        WriterLinks::default(),
        status.clone(),
        metrics.clone(),
    )
    .await
    .unwrap();
    let addr = pipeline.local_addr();
    Pipeline {
        pipeline,
        store,
        status,
        metrics,
        addr,
        dead_letter_dir,
    }
}

impl Pipeline {
    async fn stop(self) {
        let out = self
            .pipeline
            .shutdown(
                tokio::time::Instant::now() + Duration::from_secs(5),
                Duration::from_millis(100),
            )
            .await;
        assert!(out.drained);
        assert!(!self.status.is_listening());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acknowledgments_are_held_while_the_store_fails_and_released_after_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let p = pipeline(dir.path(), 10_000, Vec::new()).await;
    let ch = channel(&p.addr.to_string()).await;
    let boot_id = new_boot_id();
    p.store.set_mode(FaultMode::Transient);
    for b in 0..10 {
        send(&ch, batch(boot_id, b * 100 + 1, 100).encode().unwrap()).await;
    }
    // Past [writer] max_retry_ms the writer holds; nothing is acknowledged or stored.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(p.status.writer_state(), WriterState::Holding);
    assert!(!p.status.is_ready());
    assert_eq!(ch.last_acked(), 0, "no payload acknowledged while the store fails");
    assert_eq!(ch.outbox_depth().await, 10);
    assert_eq!(p.store.inner().log_count(), 0);
    assert!(p.status.queue_rows() > 0);
    assert!(p.store.failures() >= 3);

    p.store.set_mode(FaultMode::Healthy);
    wait_acked(&ch, Duration::from_secs(10)).await;
    assert_eq!(ch.last_acked(), 10);
    assert_eq!(p.store.inner().log_count(), 1_000);
    assert_eq!(DataMetrics::get(&p.metrics.log_inserted), 1_000);
    assert_eq!(p.status.queue_rows(), 0);
    assert!(DataMetrics::get(&p.metrics.writer_retries) >= 3);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(p.status.is_ready());
    p.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_queue_pushes_back_without_losing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let p = pipeline(dir.path(), 300, Vec::new()).await;
    p.store.set_mode(FaultMode::Slow(Duration::from_millis(30)));
    let ch = channel(&p.addr.to_string()).await;
    let boot_id = new_boot_id();

    let peak = Arc::new(AtomicUsize::new(0));
    let watcher = {
        let (status, peak) = (p.status.clone(), peak.clone());
        tokio::spawn(async move {
            loop {
                peak.fetch_max(status.queue_rows(), Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
    };
    for b in 0..30 {
        send(&ch, batch(boot_id, b * 100 + 1, 100).encode().unwrap()).await;
    }
    wait_acked(&ch, Duration::from_secs(30)).await;
    watcher.abort();
    let peak = peak.load(Ordering::Relaxed);
    assert!(peak <= 300, "queue held {peak} rows");
    assert!(peak >= 200, "the queue filled up ({peak} rows)");
    assert_eq!(p.store.inner().log_count(), 3_000);
    p.stop().await;
}

#[tokio::test]
async fn sources_outside_the_allow_list_are_dead_lettered_and_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let p = pipeline(dir.path(), 1_000, vec!["10.255.255.254".parse().unwrap()]).await;
    let ch = channel(&p.addr.to_string()).await;
    send(&ch, batch(new_boot_id(), 1, 5).encode().unwrap()).await;
    wait_acked(&ch, Duration::from_secs(10)).await;
    assert_eq!(p.store.inner().log_count(), 0);
    assert_eq!(DataMetrics::get(&p.metrics.ingest_rejected_peer), 1);
    let dead = read_all(&p.dead_letter_dir).unwrap();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].reason, "peer_not_allowed");
    assert_eq!(dead[0].kind, DeadLetterKind::Payload);
    assert!(dead[0]
        .payload_text
        .as_deref()
        .unwrap()
        .contains("\"service\":\"loadtest\""));
    p.stop().await;
}
