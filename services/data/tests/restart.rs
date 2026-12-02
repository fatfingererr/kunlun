//! Kill and restart: the `kunlun-data` binary (SQLite file) is killed while a client streams log
//! batches, then started again on the same ports and database. Every event lands exactly once:
//! the client resends what was not acknowledged, and `(boot_id, seq)` drops what had been stored
//! before the kill.

mod client;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use client::{batch, channel, free_addr, http_get, log_seq_stats, open_sqlite, send, wait_acked};
use kunlun_common::data_log::new_boot_id;

/// A running `kunlun-data` process.
struct DataProc {
    child: tokio::process::Child,
    log: PathBuf,
}

fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

fn write_config(dir: &Path, ingest: &str, admin: &str) -> PathBuf {
    let cfg = format!(
        r#"[data]
data_dir = "{data}"
metrics_interval_ms = 0

[logging]
level = "info"
ansi = false

[database]
backend = "sqlite"
sqlite_path = "{db}"
health_check_interval_ms = 200

[ingest]
bind = "{ingest}"

[writer]
flush_interval_ms = 20

[admin]
bind = "{admin}"

[shutdown]
grace_ms = 2000
"#,
        data = slash(&dir.join("data")),
        db = slash(&dir.join("db").join("kunlun.sqlite3"))
    );
    let path = dir.join("data.toml");
    std::fs::write(&path, cfg).unwrap();
    path
}

impl DataProc {
    /// Start and wait for `/ready`; retries while the previous instance's ports are released.
    async fn start(dir: &Path, ingest: &str, admin: &str) -> Self {
        let config = write_config(dir, ingest, admin);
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
                .arg(&config)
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
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            loop {
                if let Some((200, _)) = http_get(admin, "/ready").await {
                    return me;
                }
                if let Ok(Some(status)) = me.child.try_wait() {
                    eprintln!("kunlun-data exited with {status} (attempt {attempt}); retrying");
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "kunlun-data was not ready\n{}",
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

    /// Kill without any shutdown work.
    async fn kill(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn killing_and_restarting_mid_stream_loses_and_duplicates_nothing() {
    const BATCHES: u64 = 100;
    const PER_BATCH: u64 = 200;
    const TOTAL: u64 = BATCHES * PER_BATCH;

    let dir = tempfile::tempdir().unwrap();
    let (ingest, admin) = (free_addr(), free_addr());
    let first = DataProc::start(dir.path(), &ingest, &admin).await;
    let ch = channel(&ingest).await;
    let boot_id = new_boot_id();

    let sent = Arc::new(AtomicU64::new(0));
    let sender = {
        let (ch, sent) = (ch.clone(), sent.clone());
        tokio::spawn(async move {
            for b in 0..BATCHES {
                send(&ch, batch(boot_id, b * PER_BATCH + 1, PER_BATCH).encode().unwrap()).await;
                sent.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };

    while sent.load(Ordering::Relaxed) < BATCHES / 3 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let acked_before_kill = ch.last_acked();
    first.kill().await;
    let sent_at_kill = sent.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = DataProc::start(dir.path(), &ingest, &admin).await;

    tokio::time::timeout(Duration::from_secs(120), sender)
        .await
        .unwrap()
        .unwrap();
    wait_acked(&ch, Duration::from_secs(60)).await;
    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    println!(
        "kill after {sent_at_kill} batches sent, {acked_before_kill} acknowledged; second instance metrics:\n{}",
        metrics
            .lines()
            .filter(|l| l.contains("log_inserted_total") || l.contains("log_duplicates_total"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let log = second.log_text();
    second.kill().await;

    let db = open_sqlite(&dir.path().join("db").join("kunlun.sqlite3")).await;
    let stats = log_seq_stats(&db, boot_id).await;
    assert_eq!(
        stats,
        (TOTAL as i64, TOTAL as i64, 1, TOTAL as i64),
        "count, distinct, min, max\n{log}"
    );
    db.close().await;
}
