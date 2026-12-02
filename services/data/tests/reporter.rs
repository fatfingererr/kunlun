//! The service-side reporter against the real `kunlun-data` binary (SQLite file): log events
//! through `DataLogReporter` and audit events through `DataAuditSink` land in `log_event` and
//! `audit_event` exactly once, although kunlun-data is not running when the first items are
//! recorded and is killed and restarted while items keep coming.

mod client;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use client::{free_addr, http_get, open_sqlite};
use kunlun_common::account_id::FullAccount;
use kunlun_common::audit::{kind, AuditEvent, AuditSink};
use kunlun_common::data_log::{channel_config, DataAuditSink, DataLogConfig, DataLogReporter, LogEvent, LogLevel};
use kunlun_common::redundant_channel_config::load_from_toml_str;

const SERVICE: &str = "account";

fn account() -> FullAccount {
    "A0010000001".parse().unwrap()
}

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

fn event(i: u64) -> LogEvent {
    LogEvent::new(
        LogLevel::ALL[(i % 6) as usize],
        "account_order",
        format!("order.accepted id={i} qty=100"),
    )
    .with_account(account())
    .with_order(i)
}

fn audit(i: u64, phase: &str) -> AuditEvent {
    AuditEvent::now(SERVICE, kind::ORDER_ACCEPTED)
        .account(account())
        .session(42)
        .order(i)
        .detail(serde_json::json!({ "phase": phase, "qty": 100 }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reporter_and_audit_sink_land_exactly_once_across_a_data_restart() {
    const FIRST_EVENTS: u64 = 1_000;
    const FIRST_AUDITS: u64 = 20;
    const STREAM_EVENTS: u64 = 20_000;
    const AUDIT_EVERY: u64 = 100;
    const TOTAL: u64 = FIRST_EVENTS + FIRST_AUDITS + STREAM_EVENTS + STREAM_EVENTS / AUDIT_EVERY;

    let dir = tempfile::tempdir().unwrap();
    let (ingest, admin) = (free_addr(), free_addr());
    let cfg = DataLogConfig {
        enabled: true,
        addr: ingest.clone(),
        buffer_size: 200,
        delay_timer_ms: 5,
        flush_interval_ms: 20,
        flush_timeout_ms: 30_000,
        stats_interval_ms: 1_000,
        ..DataLogConfig::default()
    };
    let channel = channel_config(
        &load_from_toml_str("[redundant_channel.overrides.data_log]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n").unwrap()
    );
    let reporter = DataLogReporter::start(&cfg, SERVICE, "account ", &channel).unwrap();
    let sink: Arc<dyn AuditSink> = Arc::new(DataAuditSink::new(reporter.clone()));
    let boot_id = reporter.boot_id().unwrap();

    // 1. kunlun-data is not running yet: items wait in the reporter.
    for i in 1..=FIRST_EVENTS {
        reporter.record(event(i));
    }
    for i in 1..=FIRST_AUDITS {
        sink.record(audit(i, "before_start"));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let s = reporter.stats();
    assert_eq!(
        (s.sent, s.pending(), s.lost()),
        (0, FIRST_EVENTS + FIRST_AUDITS, 0),
        "{s:?}"
    );
    assert!(s.send_failures >= 1, "{s:?}");

    // 2. kunlun-data starts; a flush returns once everything is stored.
    let first = DataProc::start(dir.path(), &ingest, &admin).await;
    assert!(reporter.flush().await, "{:?}\n{}", reporter.stats(), first.log_text());
    assert_eq!(reporter.stats().sent, FIRST_EVENTS + FIRST_AUDITS);

    // 3. A steady stream; kunlun-data is killed a third of the way through and started again.
    let produced = Arc::new(AtomicU64::new(0));
    let slowest_record_us = Arc::new(AtomicU64::new(0));
    let producer = {
        let (reporter, sink, produced, slowest) = (
            reporter.clone(),
            sink.clone(),
            produced.clone(),
            slowest_record_us.clone(),
        );
        tokio::spawn(async move {
            for i in 1..=STREAM_EVENTS {
                let id = FIRST_EVENTS + i;
                let e = event(id);
                let t = std::time::Instant::now();
                reporter.record(e);
                slowest.fetch_max(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                if i % AUDIT_EVERY == 0 {
                    sink.record(audit(id, "stream"));
                }
                produced.store(i, Ordering::Relaxed);
                if i % 50 == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
        })
    };
    while produced.load(Ordering::Relaxed) < STREAM_EVENTS / 3 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let failures_before_kill = reporter.stats().send_failures;
    first.kill().await;
    let produced_at_kill = produced.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = DataProc::start(dir.path(), &ingest, &admin).await;
    tokio::time::timeout(Duration::from_secs(120), producer)
        .await
        .unwrap()
        .unwrap();

    assert!(reporter.flush().await, "{:?}\n{}", reporter.stats(), second.log_text());
    // The audit sink's flush (shutdown semantics) has nothing left to wait for.
    let began = std::time::Instant::now();
    sink.flush();
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());

    let s = reporter.stats();
    let slowest = Duration::from_micros(slowest_record_us.load(Ordering::Relaxed));
    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    println!(
        "killed after {produced_at_kill} of {STREAM_EVENTS} streamed events; reporter {s:?}; slowest record() {slowest:?}; second instance:\n{}",
        metrics
            .lines()
            .filter(|l| l.contains("inserted_total") || l.contains("duplicates_total"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_eq!(s.submitted, TOTAL);
    assert_eq!(s.sent, TOTAL, "{s:?}");
    assert_eq!(s.lost(), 0, "{s:?}");
    assert!(
        s.send_failures > failures_before_kill,
        "the outage was seen by the reporter: {s:?}"
    );
    // record() never waited for kunlun-data, which was down for several hundred milliseconds.
    assert!(slowest < Duration::from_millis(100), "slowest record() {slowest:?}");

    assert!(reporter.shutdown().await);
    let log = second.log_text();
    second.kill().await;

    // 4. Every item exactly once: one row per (boot_id, seq), and seq covers 1..=TOTAL across both tables.
    let db = open_sqlite(&dir.path().join("db").join("kunlun.sqlite3")).await;
    let boot = boot_id as i64;
    let (log_rows, log_distinct): (i64, i64) =
        sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT seq) FROM log_event WHERE boot_id = ?")
            .bind(boot)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let (audit_rows, audit_distinct): (i64, i64) =
        sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT seq) FROM audit_event WHERE boot_id = ?")
            .bind(boot)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let expected_audits = (FIRST_AUDITS + STREAM_EVENTS / AUDIT_EVERY) as i64;
    assert_eq!(
        (log_rows, log_distinct),
        ((TOTAL as i64) - expected_audits, (TOTAL as i64) - expected_audits),
        "{log}"
    );
    assert_eq!(
        (audit_rows, audit_distinct),
        (expected_audits, expected_audits),
        "{log}"
    );
    let (all, distinct, lo, hi): (i64, i64, i64, i64) = sqlx
        ::query_as(
            "SELECT COUNT(*), COUNT(DISTINCT seq), MIN(seq), MAX(seq) FROM (SELECT seq FROM log_event WHERE boot_id = ? UNION ALL SELECT seq FROM audit_event WHERE boot_id = ?)"
        )
        .bind(boot)
        .bind(boot)
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!((all, distinct, lo, hi), (TOTAL as i64, TOTAL as i64, 1, TOTAL as i64));

    // Spot checks: one event and one audit record end to end.
    let (service, source, level, text, order_id, full_account): (String, String, i64, String, i64, String) = sqlx
        ::query_as("SELECT service, source, level, text, order_id, full_account FROM log_event WHERE boot_id = ? AND order_id = 7777")
        .bind(boot)
        .fetch_one(db.pool()).await
        .unwrap();
    let expected = event(7_777);
    assert_eq!(
        (service.as_str(), source.as_str(), text.as_str()),
        (SERVICE, "account_order", expected.text.as_str())
    );
    assert_eq!(
        (level, order_id, full_account.as_str()),
        (i64::from(expected.level.as_u8()), 7_777, "A0010000001")
    );
    let (service, kind_, account_, session_id, detail): (String, String, String, i64, String) = sqlx
        ::query_as("SELECT service, kind, full_account, session_id, detail_json FROM audit_event WHERE boot_id = ? AND order_id = ?")
        .bind(boot)
        .bind((FIRST_EVENTS + 5 * AUDIT_EVERY) as i64)
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(
        (service.as_str(), kind_.as_str(), account_.as_str(), session_id),
        (SERVICE, "order_accepted", "A0010000001", 42)
    );
    let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail, serde_json::json!({ "phase": "stream", "qty": 100 }));
    let before_start: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_event WHERE boot_id = ? AND detail_json LIKE '%before_start%'")
            .bind(boot)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(before_start, FIRST_AUDITS as i64);
    db.close().await;
}
