//! Service lifecycle through the public entry point and the admin HTTP interface: SQLite startup
//! to ready, degraded startup with an unreachable MySQL, and the exit codes of the failure paths.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use kunlun_data::app::{self, DataError, ShutdownReport};
use kunlun_data::config::{DataConfig, DbBackend, Password};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

fn free_addr() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}

fn sqlite_config(dir: &Path) -> DataConfig {
    let mut cfg = DataConfig::default();
    cfg.data.data_dir = dir.join("data");
    cfg.data.metrics_interval_ms = 0;
    cfg.database.backend = DbBackend::Sqlite;
    cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
    cfg.database.health_check_interval_ms = 50;
    cfg.ingest.bind = free_addr().to_string();
    cfg.admin.bind = free_addr().to_string();
    cfg.shutdown.grace_ms = 2_000;
    cfg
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
    cfg.ingest.bind = free_addr().to_string();
    cfg.admin.bind = free_addr().to_string();
    cfg.shutdown.grace_ms = 2_000;
    cfg
}

fn start(cfg: DataConfig) -> (oneshot::Sender<()>, JoinHandle<Result<ShutdownReport, DataError>>) {
    let (tx, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(app::run(cfg, async move {
        let _ = rx.await;
    }));
    (tx, handle)
}

/// Minimal HTTP/1.1 GET; returns the status code and the body.
async fn get(addr: &str, path: &str) -> Option<(u16, String)> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.ok()?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text.split_whitespace().nth(1)?.parse().ok()?;
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Some((status, body))
}

/// Poll `path` until it answers `status`; returns the body.
async fn wait_for_status(addr: &str, path: &str, status: u16) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Some((code, body)) = get(addr, path).await {
            if code == status {
                return body;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "{path} never answered {status}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn sqlite_service_creates_the_file_migrates_and_becomes_ready() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = sqlite_config(dir.path());
    let admin = cfg.admin.bind.clone();
    let db_file = cfg.database.sqlite_path.clone();
    let (stop, handle) = start(cfg);

    let body = wait_for_status(&admin, "/ready", 200).await;
    let ready: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["backend"], "sqlite");
    assert_eq!(ready["migration"]["applied"], serde_json::json!([1, 2, 3, 4, 5, 6, 7]));
    assert_eq!(ready["ingest"]["listening"], true);
    assert_eq!(ready["writer"]["state"], "idle");
    assert_eq!(ready["position"]["inserted"], 0);
    assert!(db_file.is_file());
    assert!(dir.path().join("data").is_dir());

    let (code, body) = get(&admin, "/health").await.unwrap();
    assert_eq!((code, body.as_str()), (200, "ok\n"));
    let (code, metrics) = get(&admin, "/metrics").await.unwrap();
    assert_eq!(code, 200);
    assert!(metrics.contains("kunlun_data_db_ready 1"), "{metrics}");
    assert!(metrics.contains("kunlun_data_db_migration_version 7"), "{metrics}");

    stop.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(report.log_drained);
    assert!(report.db_closed);
    assert!(report.admin_stopped);
}

#[tokio::test]
async fn unreachable_mysql_starts_degraded_and_keeps_retrying() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = unreachable_mysql_config(dir.path());
    let admin = cfg.admin.bind.clone();
    let (stop, handle) = start(cfg);

    let (code, _) = loop {
        if let Some(r) = get(&admin, "/health").await {
            break r;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(code, 200);
    // Wait until the first attempt has failed and its reason is published.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let ready = loop {
        let (code, body) = get(&admin, "/ready").await.unwrap();
        assert_eq!(code, 503, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        if v["reason"].is_string() {
            break v;
        }
        assert!(tokio::time::Instant::now() < deadline, "no reason published: {body}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(ready["ready"], false);
    assert_eq!(ready["state"], "connecting");
    assert_eq!(ready["backend"], "mysql");
    let target = ready["target"].as_str().unwrap();
    assert!(target.contains(":***@127.0.0.1:1/"), "{target}");
    assert!(!ready.to_string().contains("not-the-real-one"));
    assert!(ready["reason"].as_str().unwrap().contains("hint:"), "{ready}");

    // Still running and retrying.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!handle.is_finished());
    let (_, metrics) = get(&admin, "/metrics").await.unwrap();
    assert!(metrics.contains("kunlun_data_db_ready 0"), "{metrics}");

    stop.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(report.db_closed);
}

#[tokio::test]
async fn missing_migrations_without_run_migrations_exit_with_code_6() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = sqlite_config(dir.path());
    cfg.database.run_migrations = false;
    let (_stop, handle) = start(cfg);
    let err = tokio::time::timeout(Duration::from_secs(15), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, DataError::Database(_)), "{err}");
    assert_eq!(err.exit_code(), 6);
    assert!(err.to_string().contains("_sqlx_migrations"), "{err}");
}

#[tokio::test]
async fn busy_admin_port_exits_with_code_4() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = sqlite_config(dir.path());
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    cfg.admin.bind = taken.local_addr().unwrap().to_string();
    let (_stop, handle) = start(cfg);
    let err = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, DataError::Listener(_)), "{err}");
    assert_eq!(err.exit_code(), 4);
}

#[tokio::test]
async fn busy_ingest_port_exits_with_code_4() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = sqlite_config(dir.path());
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    cfg.ingest.bind = taken.local_addr().unwrap().to_string();
    let (_stop, handle) = start(cfg);
    let err = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, DataError::Listener(_)), "{err}");
    assert!(err.to_string().contains("K11"), "{err}");
    assert_eq!(err.exit_code(), 4);
}
