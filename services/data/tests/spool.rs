//! Degradation end to end: the K11 pipeline with the spool and the replayer attached, on a
//! fault-injecting store, and the whole service with an unreachable MySQL.
//!
//! The in-memory store runs with deduplication off, so a row stored twice is rejected and shows
//! up in the dead-letter file: exact row counts and an empty dead-letter file prove that every
//! row landed exactly once.
//!
//! - An outage longer than `[writer] max_retry_ms`: the spool grows, acknowledgments continue,
//!   and after recovery everything is replayed while live traffic keeps flowing.
//! - A full spool: acknowledgments are held, and memory (writer queue) and disk (spool) stay
//!   within their caps; after recovery everything lands.
//! - Shutdown during an outage: what the database did not take within the grace period goes to
//!   the spool and is acknowledged, and a later replayer stores it.
//! - Degraded startup with MySQL unreachable: intake accepts and acknowledges, spool files appear.

mod client;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::{batch, channel, free_addr, http_get, metric, send, wait_acked};
use kunlun_common::data_log::{new_boot_id, AuditRecord};
use kunlun_data::app::{self, DataError, ShutdownReport};
use kunlun_data::config::{DataConfig, Password};
use kunlun_data::log::dead_letter::{read_all, DEAD_LETTER_DIR};
use kunlun_data::log::replay::Replayer;
use kunlun_data::log::spool::{Opened, Spool, SpoolReader, SpoolSettings, SPOOL_DIR};
use kunlun_data::log::writer::{DbTurn, Overflow, WriterLinks, WriterSettings};
use kunlun_data::log::{LogPipeline, LogStatus, PipelineSettings, Stores, WriterState};
use kunlun_data::metrics::DataMetrics;
use kunlun_data::store::memory::{FaultMode, FaultyStore, MemoryStore};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

struct Options {
    max_bytes: u64,
    queue_rows: usize,
    max_retry_ms: u64,
    replay_batch_rows: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_bytes: 1 << 30,
            queue_rows: 10_000,
            max_retry_ms: 200,
            replay_batch_rows: 250,
        }
    }
}

/// Pipeline, spool, and replayer on a fault-injecting store; `ready` plays the database readiness
/// signal.
struct Harness {
    pipeline: Option<LogPipeline>,
    store: Arc<FaultyStore<MemoryStore>>,
    status: Arc<LogStatus>,
    spool: Spool,
    metrics: Arc<DataMetrics>,
    ready: watch::Sender<bool>,
    replay_stop: watch::Sender<bool>,
    replayer: Option<JoinHandle<()>>,
    addr: SocketAddr,
    dead_letter_dir: PathBuf,
}

impl Harness {
    async fn start(dir: &Path, o: Options) -> Self {
        let store = Arc::new(FaultyStore::new(Arc::new(MemoryStore::new(false))));
        let status = LogStatus::new(o.queue_rows);
        let metrics = Arc::new(DataMetrics::default());
        let spool = Spool::open(
            SpoolSettings {
                dir: dir.join(SPOOL_DIR),
                enabled: true,
                max_bytes: o.max_bytes,
            },
            metrics.clone(),
        )
        .unwrap();
        let (ready, ready_rx) = watch::channel(true);
        let turn = DbTurn::default();
        let links = WriterLinks {
            overflow: Some(Arc::new(spool.clone()) as Arc<dyn Overflow>),
            turn: turn.clone(),
            db_ready: Some(ready.subscribe()),
        };
        let dead_letter_dir = dir.join(DEAD_LETTER_DIR);
        let settings = PipelineSettings {
            bind: "127.0.0.1:0".into(),
            allowed_peers: Vec::new(),
            max_text_bytes: 65_536,
            writer: WriterSettings {
                batch_max_rows: 500,
                flush_interval: Duration::from_millis(20),
                max_retry: Duration::from_millis(o.max_retry_ms),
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
            links,
            status.clone(),
            metrics.clone(),
        )
        .await
        .unwrap();
        let addr = pipeline.local_addr();
        let (replay_stop, replay_rx) = watch::channel(false);
        let replayer = Replayer::new(
            spool.clone(),
            Stores::shared(store.clone()),
            turn,
            pipeline.dead_letter(),
            ready_rx,
            o.replay_batch_rows,
            metrics.clone(),
        );
        let replayer = tokio::spawn(replayer.run(replay_rx));
        Self {
            pipeline: Some(pipeline),
            store,
            status,
            spool,
            metrics,
            ready,
            replay_stop,
            replayer: Some(replayer),
            addr,
            dead_letter_dir,
        }
    }

    /// The database goes down: stores fail and the readiness signal drops.
    fn database_down(&self) {
        self.ready.send_replace(false);
        self.store.set_mode(FaultMode::Transient);
    }

    /// The database is back with `mode` (healthy or slow).
    fn database_up(&self, mode: FaultMode) {
        self.store.set_mode(mode);
        self.ready.send_replace(true);
    }

    async fn wait_spool_empty(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.spool.status().files() > 0 {
            assert!(
                Instant::now() < deadline,
                "spool not replayed in time: {}",
                self.spool.status().summary()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn dead_letters(&self) -> usize {
        read_all(&self.dead_letter_dir).unwrap().len()
    }

    async fn stop(mut self) -> kunlun_data::log::PipelineShutdown {
        self.replay_stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), self.replayer.take().unwrap())
            .await
            .unwrap()
            .unwrap();
        let pipeline = self.pipeline.take().unwrap();
        pipeline
            .shutdown(
                tokio::time::Instant::now() + Duration::from_secs(5),
                Duration::from_millis(100),
            )
            .await
    }
}

fn audit_for(seq: u64) -> AuditRecord {
    let mut a = client::audit("order_accepted");
    a.order_id = Some(seq);
    a
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_outage_spools_keeps_acknowledging_and_replays_exactly_once() {
    const BATCHES: u64 = 40;
    const PER_BATCH: u64 = 250;
    const LIVE_BATCHES: u64 = 20;
    const LIVE_PER_BATCH: u64 = 100;
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), Options::default()).await;
    let ch = channel(&h.addr.to_string()).await;
    let boot_id = new_boot_id();

    // 1. The database is down for much longer than [writer] max_retry_ms (200 ms).
    h.database_down();
    let began = Instant::now();
    let mut grew = Vec::new();
    for b in 0..BATCHES {
        let mut payload = batch(boot_id, b * PER_BATCH + 1, PER_BATCH);
        payload.push_audit(1_000_000 + b, audit_for(b));
        send(&ch, payload.encode().unwrap()).await;
        if b % 10 == 9 {
            wait_acked(&ch, Duration::from_secs(30)).await;
            grew.push(h.spool.status().bytes());
        }
    }
    wait_acked(&ch, Duration::from_secs(30)).await;
    let outage = began.elapsed();
    println!(
        "{BATCHES} payloads acknowledged during the outage in {outage:?}; {}",
        h.spool.status().summary()
    );
    assert_eq!(
        ch.last_acked(),
        BATCHES,
        "every payload is acknowledged while the database is down"
    );
    assert_eq!(h.store.inner().log_count(), 0);
    assert!(grew.windows(2).all(|w| w[0] < w[1]), "the spool grows: {grew:?}");
    assert_eq!(DataMetrics::get(&h.metrics.spool_rows), BATCHES * (PER_BATCH + 1));
    assert!(h.spool.status().files() >= 1);
    assert_eq!(h.status.writer_state(), WriterState::Spooling);
    assert!(h.status.is_ready(), "spooling keeps taking input");

    // 2. The database is back, but slow: the replay takes a while, and live traffic must keep
    //    flowing meanwhile.
    h.database_up(FaultMode::Slow(Duration::from_millis(10)));
    let mut live_during_replay = 0;
    let mut slowest_live = Duration::ZERO;
    for b in 0..LIVE_BATCHES {
        let t = Instant::now();
        send(
            &ch,
            batch(boot_id, 500_000 + b * LIVE_PER_BATCH + 1, LIVE_PER_BATCH)
                .encode()
                .unwrap(),
        )
        .await;
        wait_acked(&ch, Duration::from_secs(10)).await;
        slowest_live = slowest_live.max(t.elapsed());
        if h.spool.status().files() > 0 {
            live_during_replay += 1;
        }
    }
    h.wait_spool_empty(Duration::from_secs(60)).await;
    println!(
        "live batches acknowledged during the replay: {live_during_replay}/{LIVE_BATCHES}; slowest {slowest_live:?}"
    );
    assert!(
        live_during_replay >= 3,
        "live batches are stored while the replay runs ({live_during_replay})"
    );
    assert!(
        slowest_live < Duration::from_secs(2),
        "a live batch waits at most a replay chunk or so: {slowest_live:?}"
    );

    // 3. Exactly once: the store rejects a second copy of any row, and nothing was rejected.
    let logs = h.store.inner().log_rows();
    let expected: Vec<u64> = (1..=BATCHES * PER_BATCH)
        .chain((0..LIVE_BATCHES * LIVE_PER_BATCH).map(|i| 500_001 + i))
        .collect();
    assert_eq!(logs.iter().map(|r| r.seq).collect::<Vec<_>>(), expected);
    assert_eq!(h.store.inner().audit_count() as u64, BATCHES);
    assert_eq!(h.dead_letters(), 0, "no row reached the store twice");
    assert_eq!(
        DataMetrics::get(&h.metrics.spool_replayed_rows),
        BATCHES * (PER_BATCH + 1)
    );
    assert_eq!(
        DataMetrics::get(&h.metrics.log_inserted),
        BATCHES * PER_BATCH + LIVE_BATCHES * LIVE_PER_BATCH
    );
    assert_eq!(h.spool.status().bytes(), 0);
    let out = h.stop().await;
    assert!(out.drained);
    assert_eq!(out.spooled_rows, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_spool_holds_acknowledgments_and_stays_bounded() {
    // Room for one or two writer batches (up to 500 rows, about 140 KB here).
    const MAX_BYTES: u64 = 256 * 1024;
    const QUEUE_ROWS: usize = 2_000;
    const BATCHES: u64 = 60;
    const PER_BATCH: u64 = 100;
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(
        dir.path(),
        Options {
            max_bytes: MAX_BYTES,
            queue_rows: QUEUE_ROWS,
            max_retry_ms: 100,
            ..Options::default()
        },
    )
    .await;
    h.database_down();
    let ch = channel(&h.addr.to_string()).await;
    let boot_id = new_boot_id();

    let peak_queue = Arc::new(AtomicUsize::new(0));
    let watcher = {
        let (status, peak) = (h.status.clone(), peak_queue.clone());
        tokio::spawn(async move {
            loop {
                peak.fetch_max(status.queue_rows(), Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
    };
    for b in 0..BATCHES {
        send(&ch, batch(boot_id, b * PER_BATCH + 1, PER_BATCH).encode().unwrap()).await;
    }
    // The spool fills up; from then on acknowledgments stop.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !h.spool.status().is_full() || h.status.writer_state() != WriterState::Holding {
        assert!(
            Instant::now() < deadline,
            "the spool never filled: {}",
            h.spool.status().summary()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Let the acknowledgments of what the spool took reach the client, then watch them stop.
    let committed = DataMetrics::get(&h.metrics.ingest_committed);
    let deadline = Instant::now() + Duration::from_secs(5);
    while ch.last_acked() < committed {
        assert!(
            Instant::now() < deadline,
            "client saw {} of {committed} acknowledgments",
            ch.last_acked()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let acked = ch.last_acked();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(ch.last_acked(), acked, "no acknowledgment while the spool is full");
    assert_eq!(DataMetrics::get(&h.metrics.ingest_committed), committed);
    assert!(acked < BATCHES, "{acked}");
    assert!(acked >= 1, "the spool took batches before it filled");
    assert!(!h.status.is_ready());
    assert!(
        h.status.not_ready_reason().unwrap().contains("spool is full"),
        "{:?}",
        h.status.not_ready_reason()
    );

    // Disk and memory stay within their caps.
    let on_disk: u64 = std::fs::read_dir(h.spool.dir())
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    assert!(on_disk <= MAX_BYTES, "{on_disk} bytes on disk");
    assert_eq!(on_disk, h.spool.status().bytes());
    assert!(h.status.queue_rows() <= QUEUE_ROWS);
    assert!(DataMetrics::get(&h.metrics.spool_full) >= 1);
    println!(
        "full spool: {on_disk} bytes on disk, {} rows queued (cap {QUEUE_ROWS}), {acked}/{BATCHES} payloads acknowledged",
        h.status.queue_rows()
    );

    // Recovery: the held batches are stored, the spool is replayed, everything is acknowledged.
    h.database_up(FaultMode::Healthy);
    wait_acked(&ch, Duration::from_secs(30)).await;
    h.wait_spool_empty(Duration::from_secs(30)).await;
    watcher.abort();
    let peak = peak_queue.load(Ordering::Relaxed);
    assert!(peak <= QUEUE_ROWS, "the queue held {peak} rows");
    assert_eq!(h.store.inner().log_count() as u64, BATCHES * PER_BATCH);
    assert_eq!(h.dead_letters(), 0, "no row reached the store twice");
    assert!(!h.spool.status().is_full());
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_shutdown_spools_what_the_database_did_not_take_and_a_restart_replays_it() {
    let dir = tempfile::tempdir().unwrap();
    // A long retry budget: nothing is spooled before the shutdown.
    let mut h = Harness::start(
        dir.path(),
        Options {
            max_retry_ms: 60_000,
            ..Options::default()
        },
    )
    .await;
    let ch = channel(&h.addr.to_string()).await;
    let boot_id = new_boot_id();
    // A database that hangs.
    h.store.set_mode(FaultMode::Slow(Duration::from_secs(60)));
    for b in 0..5 {
        send(&ch, batch(boot_id, b * 100 + 1, 100).encode().unwrap()).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ch.last_acked(), 0);
    assert_eq!(h.spool.status().files(), 0);

    let spool_dir = h.spool.dir().to_path_buf();
    h.replay_stop.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), h.replayer.take().unwrap())
        .await
        .unwrap()
        .unwrap();
    let began = Instant::now();
    let pipeline = h.pipeline.take().unwrap();
    let out = pipeline
        .shutdown(
            tokio::time::Instant::now() + Duration::from_millis(300),
            Duration::from_millis(100),
        )
        .await;
    println!("shutdown took {:?}: {out:?}", began.elapsed());
    assert!(out.drained, "{out:?}");
    assert_eq!(out.spooled_rows, 500);
    assert_eq!(out.pending_rows, 0);
    assert!(began.elapsed() < Duration::from_secs(4), "{:?}", began.elapsed());
    // The acknowledgments went out before the listener closed.
    let deadline = Instant::now() + Duration::from_secs(2);
    while ch.last_acked() < 5 {
        assert!(Instant::now() < deadline, "acknowledged {} of 5", ch.last_acked());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The rows are in the spool with their keys.
    let files = h.spool.replay_files();
    let rows: usize = files
        .iter()
        .map(|f| match SpoolReader::open(&f.path).unwrap() {
            Opened::Ready(mut r) => r.read_chunk(usize::MAX).unwrap().rows(),
            _ => panic!("unreadable spool file"),
        })
        .sum();
    assert_eq!(rows, 500);

    // After a restart (a new spool and replayer on the same directory), the rows are stored.
    let metrics = Arc::new(DataMetrics::default());
    let spool = Spool::open(
        SpoolSettings {
            dir: spool_dir,
            enabled: true,
            max_bytes: 1 << 30,
        },
        metrics.clone(),
    )
    .unwrap();
    assert_eq!(spool.status().files() as usize, files.len());
    let store = Arc::new(FaultyStore::new(Arc::new(MemoryStore::new(false))));
    let dead_letter = Arc::new(kunlun_data::log::dead_letter::DeadLetterWriter::new(
        dir.path().join(DEAD_LETTER_DIR),
    ));
    let (_ready, ready_rx) = watch::channel(true);
    let mut replayer = Replayer::new(
        spool.clone(),
        Stores::shared(store.clone()),
        DbTurn::default(),
        dead_letter,
        ready_rx,
        64,
        metrics,
    );
    let (_stop, mut stop) = watch::channel(false);
    assert_eq!(replayer.pass(&mut stop).await, Ok(true));
    assert_eq!(store.inner().log_count(), 500);
    assert_eq!(spool.status().files(), 0);
}

fn unreachable_mysql_config(dir: &Path) -> DataConfig {
    let mut cfg = DataConfig::default();
    cfg.data.data_dir = dir.join("data");
    cfg.data.metrics_interval_ms = 0;
    cfg.database.port = 1;
    cfg.database.password = Password::new("not-the-real-one");
    cfg.database.acquire_timeout_ms = 500;
    cfg.database.connect_retry_initial_ms = 20;
    cfg.database.connect_retry_max_ms = 50;
    cfg.ingest.bind = free_addr();
    cfg.admin.bind = free_addr();
    cfg.writer.max_retry_ms = 200;
    cfg.writer.flush_interval_ms = 20;
    cfg.shutdown.grace_ms = 1_000;
    cfg
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn degraded_startup_with_an_unreachable_mysql_accepts_and_spools() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = unreachable_mysql_config(dir.path());
    let (ingest, admin) = (cfg.ingest.bind.clone(), cfg.admin.bind.clone());
    let spool_dir = cfg.data.data_dir.join(SPOOL_DIR);
    let (tx, rx) = oneshot::channel::<()>();
    let handle: JoinHandle<Result<ShutdownReport, DataError>> = tokio::spawn(app::run(cfg, async move {
        let _ = rx.await;
    }));

    let ch = channel(&ingest).await;
    let boot_id = new_boot_id();
    for b in 0..10 {
        send(&ch, batch(boot_id, b * 100 + 1, 100).encode().unwrap()).await;
    }
    wait_acked(&ch, Duration::from_secs(30)).await;
    assert_eq!(
        ch.last_acked(),
        10,
        "intake accepts and acknowledges while the database is unreachable"
    );

    let (code, body) = http_get(&admin, "/ready").await.unwrap();
    assert_eq!(code, 503, "{body}");
    let ready: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ready["state"], "connecting");
    assert_eq!(ready["writer"]["state"], "spooling");
    assert_eq!(ready["spool"]["enabled"], true);
    assert!(ready["spool"]["files"].as_u64().unwrap() >= 1, "{ready}");
    assert!(ready["spool"]["bytes"].as_u64().unwrap() > 0, "{ready}");
    assert_eq!(ready["spool"]["full"], false);
    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    assert_eq!(metric(&metrics, "spool_rows_total"), Some(1_000), "{metrics}");
    assert_eq!(metric(&metrics, "ingest_committed_total"), Some(10));
    assert_eq!(metric(&metrics, "log_inserted_total"), Some(0));
    assert_eq!(metric(&metrics, "writer_spooling"), Some(1));
    assert!(metric(&metrics, "spool_files").unwrap() >= 1);
    assert!(metric(&metrics, "spool_bytes").unwrap() > 0);

    let files: Vec<PathBuf> = std::fs::read_dir(&spool_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    assert!(!files.is_empty(), "spool files under {}", spool_dir.display());

    tx.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(20), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(report.log_drained);
    assert_eq!(report.pending_rows, 0);
    // The spool outlives the process; the next start replays it.
    assert!(files.iter().all(|f| f.is_file()));
}
