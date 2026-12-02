//! K11 test client and helpers shared by the intake integration tests.
//!
//! The client is what a reporter is on the wire: a `RedundantChannel<TcpTransport>` labelled
//! `data_log` with the cumulative ack model, sending `[0x10][JSON LogBatch]` payloads.

// Shared by several test crates; each uses a subset.
#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::data_log::{AuditRecord, LogBatch, LogEvent, LogLevel};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_data::config::DatabaseConfig;
use kunlun_data::db::pool::DbPool;
use kunlun_data::db::{DbTarget, SqliteLocation};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Loopback address with a port that was free a moment ago.
pub fn free_addr() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().to_string()
}

/// A connected `data_log` channel to `addr` with one slot.
pub async fn channel(addr: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "data_log".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "test    ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.to_string())),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "could not connect to {addr}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ch
}

/// Send `payload`, retrying while no connection is up (a refused send never reaches the wire).
pub async fn send(ch: &RedundantChannel<TcpTransport>, payload: Vec<u8>) {
    let payload = Bytes::from(payload);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while ch.send(payload.clone()).await.is_err() {
        assert!(tokio::time::Instant::now() < deadline, "send kept failing");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait until every sent payload is acknowledged (the outbox is empty).
pub async fn wait_acked(ch: &RedundantChannel<TcpTransport>, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let depth = ch.outbox_depth().await;
        if depth == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{depth} payloads still unacknowledged"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Event number `seq` of a test batch.
pub fn event(seq: u64) -> LogEvent {
    LogEvent::new(
        LogLevel::ALL[(seq % 6) as usize],
        "test_source",
        format!("event seq={seq} payload=abcdefghijklmnopqrstuvwxyz"),
    )
    .at(1_767_600_000_000_000 + (seq as i64))
    .with_order(seq)
}

/// Batch of `n` events numbered from `first_seq`.
pub fn batch(boot_id: u64, first_seq: u64, n: u64) -> LogBatch {
    let mut b = LogBatch::new(boot_id, "loadtest");
    for seq in first_seq..first_seq + n {
        b.push_event(seq, event(seq));
    }
    b
}

/// Audit record for a test batch.
pub fn audit(kind: &str) -> AuditRecord {
    AuditRecord {
        ts_us: 1_767_600_000_000_000,
        service: "loadtest".into(),
        kind: kind.into(),
        full_account: Some("A0010000001".parse().unwrap()),
        session_id: Some(42),
        order_id: None,
        detail: serde_json::json!({ "source": "test" }),
    }
}

/// Minimal HTTP/1.1 GET; returns the status code and the body.
pub async fn http_get(addr: &str, path: &str) -> Option<(u16, String)> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut raw))
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text.split_whitespace().nth(1)?.parse().ok()?;
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Some((status, body))
}

/// Poll `/ready` until it answers 200; returns the body.
pub async fn wait_ready(admin: &str, timeout: Duration) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some((200, body)) = http_get(admin, "/ready").await {
            return serde_json::from_str(&body).unwrap();
        }
        assert!(tokio::time::Instant::now() < deadline, "/ready never answered 200");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Value of one counter or gauge in a `/metrics` body.
pub fn metric(text: &str, name: &str) -> Option<i64> {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_data_{name} ")))
        .and_then(|v| v.trim().parse().ok())
}

/// Open an existing SQLite database file.
pub async fn open_sqlite(path: &Path) -> DbPool {
    let target = DbTarget::sqlite(SqliteLocation::File(path.to_path_buf())).unwrap();
    DbPool::open_existing(&target, &DatabaseConfig::default())
        .await
        .unwrap()
}

/// Row count, distinct `seq` count, smallest and largest `seq` of `log_event` for `boot_id`.
pub async fn log_seq_stats(db: &DbPool, boot_id: u64) -> (i64, i64, i64, i64) {
    let boot = boot_id as i64;
    let row: (i64, i64, Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT seq), MIN(seq), MAX(seq) FROM log_event WHERE boot_id = ?")
            .bind(boot)
            .fetch_one(db.pool())
            .await
            .unwrap();
    (row.0, row.1, row.2.unwrap_or(0), row.3.unwrap_or(0))
}
