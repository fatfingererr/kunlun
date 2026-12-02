//! Spool across process restarts, with the real `kunlun-data` binary.
//!
//! 1. The binary runs with an unreachable MySQL (`127.0.0.1:1`): a client streams log batches,
//!    every one is acknowledged, and all of them go to the spool. The process is killed.
//! 2. It starts again on the same data directory with a SQLite database and replays the spool in
//!    small chunks; it is killed as soon as the replay has made progress.
//! 3. It starts a third time and finishes the replay.
//!
//! Every event is in `log_event` exactly once, and at most one replay chunk was stored twice
//! (skipped as duplicates).

mod client;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use client::{batch, channel, free_addr, http_get, log_seq_stats, metric, open_sqlite, send, wait_acked};
use kunlun_common::data_log::new_boot_id;

const REPLAY_BATCH_ROWS: u64 = 50;

/// A running `kunlun-data` process.
struct DataProc {
    child: tokio::process::Child,
    log: PathBuf,
    admin: String,
}

fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Configuration with the given `[database]` section.
fn write_config(dir: &Path, name: &str, database: &str, ingest: &str, admin: &str) -> PathBuf {
    let cfg = format!(
        r#"[data]
data_dir = "{data}"
metrics_interval_ms = 0

[logging]
level = "info"
ansi = false

[database]
{database}

[ingest]
bind = "{ingest}"

[writer]
flush_interval_ms = 20
max_retry_ms = 100

[spool]
replay_batch_rows = {REPLAY_BATCH_ROWS}

[admin]
bind = "{admin}"

[shutdown]
grace_ms = 2000
"#,
        data = slash(&dir.join("data"))
    );
    let path = dir.join(name);
    std::fs::write(&path, cfg).unwrap();
    path
}

fn mysql_down() -> String {
    "backend = \"mysql\"\nhost = \"127.0.0.1\"\nport = 1\npassword = \"not-a-real-password\"\nacquire_timeout_ms = 500\nconnect_retry_initial_ms = 50\nconnect_retry_max_ms = 200".to_string()
}

fn sqlite(dir: &Path) -> String {
    format!(
        "backend = \"sqlite\"\nsqlite_path = \"{}\"\nhealth_check_interval_ms = 200",
        slash(&dir.join("db").join("kunlun.sqlite3"))
    )
}

impl DataProc {
    /// Start and wait until `/health` answers and the K11 listener is up; retries while the
    /// previous instance's ports are released.
    async fn start(dir: &Path, config: &Path, admin: &str) -> Self {
        let log = dir.join("data.log");
        for attempt in 1..=20 {
            let out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
                .unwrap();
            let err = out.try_clone().unwrap();
            let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-data"))
                .arg("--config")
                .arg(config)
                // The test's own config is the only input; never a developer's .env.
                .env("KUNLUN_ENV_FILE", dir.join("absent.env"))
                .current_dir(dir)
                .stdout(Stdio::from(out))
                .stderr(Stdio::from(err))
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut me = Self {
                child,
                log: log.clone(),
                admin: admin.to_string(),
            };
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some((_, body)) = http_get(admin, "/ready").await {
                    let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                    if v["ingest"]["listening"] == true {
                        return me;
                    }
                }
                if let Ok(Some(status)) = me.child.try_wait() {
                    eprintln!("kunlun-data exited with {status} (attempt {attempt}); retrying");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "kunlun-data did not start\n{}",
                    me.log_text()
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        panic!(
            "kunlun-data did not start\n{}",
            std::fs::read_to_string(&log).unwrap_or_default()
        );
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    async fn metrics(&self) -> String {
        http_get(&self.admin, "/metrics")
            .await
            .map(|(_, b)| b)
            .unwrap_or_default()
    }

    /// Kill without any shutdown work.
    async fn kill(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

fn spool_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("data").join("spool"))
        .map(|entries| entries.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    files.sort();
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spool_files_survive_kills_and_replay_exactly_once() {
    const BATCHES: u64 = 40;
    const PER_BATCH: u64 = 500;
    const TOTAL: u64 = BATCHES * PER_BATCH;

    let dir = tempfile::tempdir().unwrap();
    let (ingest, admin) = (free_addr(), free_addr());
    let degraded = write_config(dir.path(), "degraded.toml", &mysql_down(), &ingest, &admin);
    let healthy = write_config(dir.path(), "healthy.toml", &sqlite(dir.path()), &ingest, &admin);

    // 1. Database unreachable: everything is acknowledged and spooled.
    let first = DataProc::start(dir.path(), &degraded, &admin).await;
    let ch = channel(&ingest).await;
    let boot_id = new_boot_id();
    for b in 0..BATCHES {
        send(&ch, batch(boot_id, b * PER_BATCH + 1, PER_BATCH).encode().unwrap()).await;
    }
    wait_acked(&ch, Duration::from_secs(60)).await;
    let m = first.metrics().await;
    assert_eq!(metric(&m, "spool_rows_total"), Some(TOTAL as i64), "{m}");
    assert_eq!(metric(&m, "log_inserted_total"), Some(0));
    first.kill().await;
    let spooled = spool_files(dir.path());
    assert!(
        spooled.iter().any(|p| p.extension().is_some_and(|e| e == "jsonl")),
        "{spooled:?}"
    );
    let spooled_bytes: u64 = spooled.iter().map(|p| std::fs::metadata(p).unwrap().len()).sum();

    // 2. Database available: the replay starts; kill it as soon as it has made progress.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = DataProc::start(dir.path(), &healthy, &admin).await;
    let deadline = Instant::now() + Duration::from_secs(60);
    let replayed_before_kill = loop {
        let m = second.metrics().await;
        let replayed = metric(&m, "spool_replayed_rows_total").unwrap_or(0);
        if replayed > 0 || metric(&m, "spool_files") == Some(0) {
            break replayed;
        }
        assert!(
            Instant::now() < deadline,
            "the replay never started\n{}",
            second.log_text()
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    };
    second.kill().await;
    let left = spool_files(dir.path());
    let progress = left
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "progress"))
        .map(|p| std::fs::read_to_string(p).unwrap());
    println!(
        "spooled {TOTAL} rows in {} bytes; second instance killed after replaying {replayed_before_kill} rows; files left: {left:?}; progress: {progress:?}",
        spooled_bytes
    );

    // 3. Restart and finish.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let third = DataProc::start(dir.path(), &healthy, &admin).await;
    let deadline = Instant::now() + Duration::from_secs(60);
    let m = loop {
        let m = third.metrics().await;
        if metric(&m, "spool_files") == Some(0) && metric(&m, "ready") == Some(1) {
            break m;
        }
        assert!(
            Instant::now() < deadline,
            "the replay did not finish\n{}",
            third.log_text()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let duplicates = metric(&m, "log_duplicates_total").unwrap_or(-1);
    println!(
        "third instance: replayed {:?} rows, inserted {:?}, duplicates {duplicates}",
        metric(&m, "spool_replayed_rows_total"),
        metric(&m, "log_inserted_total")
    );
    assert!(
        (0..=REPLAY_BATCH_ROWS as i64).contains(&duplicates),
        "at most one chunk is stored twice: {duplicates}"
    );
    assert_eq!(metric(&m, "dead_letter_total"), Some(0));
    let log = third.log_text();
    third.kill().await;
    assert!(
        spool_files(dir.path()).is_empty(),
        "spool files and progress files are gone"
    );

    let db = open_sqlite(&dir.path().join("db").join("kunlun.sqlite3")).await;
    let stats = log_seq_stats(&db, boot_id).await;
    assert_eq!(
        stats,
        (TOTAL as i64, TOTAL as i64, 1, TOTAL as i64),
        "count, distinct, min, max\n{log}"
    );
    db.close().await;
}
