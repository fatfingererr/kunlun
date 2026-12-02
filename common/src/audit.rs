//! Audit logging interface for logins, order acceptance and rejection, and administrative actions.
//!
//! - [`AuditSink`]: write interface; [`AuditSink::record`] must not block the hot path.
//! - [`FileAuditSink`]: a background thread writes JSON Lines to
//!   `{dir}/{UTC YYYYMMDD}/audit-{service}.jsonl`, rotates at the UTC date boundary,
//!   and counts events dropped when the queue is full.
//! - [`NoopAuditSink`]: stores nothing, for tests and utilities that do not need auditing.
//! - [`TeeAuditSink`]: writes every event to two sinks, for example a file and the data service.
//! - [`crate::data_log::DataAuditSink`]: stores events in kunlun-data (`audit_event`).
//!
//! [`TeeAuditSink::combine`] turns optional sinks into one: two give a tee, one is used as is,
//! none gives [`NoopAuditSink`].

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

use crate::account_id::FullAccount;

/// Common audit event types.
pub mod kind {
    /// Successful login.
    pub const LOGIN: &str = "login";
    /// Failed login.
    pub const LOGIN_FAILED: &str = "login_failed";
    /// Session closed.
    pub const SESSION_CLOSED: &str = "session_closed";
    /// Order accepted.
    pub const ORDER_ACCEPTED: &str = "order_accepted";
    /// Order rejected.
    pub const ORDER_REJECTED: &str = "order_rejected";
    /// Order intake halted or resumed.
    pub const MARKET_HALT: &str = "market_halt";
    /// Order taken by the off-hours queue.
    pub const ORDER_QUEUED: &str = "order_queued";
    /// Queued order canceled before its release.
    pub const ORDER_QUEUE_CANCELED: &str = "order_queue_canceled";
    /// Queued order not released within its window, or expired by an operator.
    pub const ORDER_QUEUE_EXPIRED: &str = "order_queue_expired";
    /// Queued order amended in place (price or quantity).
    pub const ORDER_QUEUE_AMENDED: &str = "order_queue_amended";
    /// One release of a market's queued orders (summary).
    pub const QUEUE_RELEASE: &str = "queue_release";
    /// Administrative action (block, unblock, or configuration change).
    pub const ADMIN: &str = "admin";
}

/// Audit event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditEvent {
    /// Event time in Unix microseconds.
    pub ts_us: i64,
    /// Service that generated the event.
    pub service: String,
    /// Event type (see [`kind`]).
    pub kind: String,
    /// Related account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Related session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u64>,
    /// Related order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_id: Option<u64>,
    /// Additional details.
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    pub detail: serde_json::Value,
}

impl AuditEvent {
    /// Creates an event with the current time.
    pub fn now(service: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            ts_us: Utc::now().timestamp_micros(),
            service: service.into(),
            kind: kind.into(),
            full_account: None,
            session_id: None,
            order_id: None,
            detail: serde_json::Value::Null,
        }
    }

    /// Sets the account.
    pub fn account(mut self, fa: FullAccount) -> Self {
        self.full_account = Some(fa);
        self
    }

    /// Sets the session.
    pub fn session(mut self, session_id: u64) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// Sets the order ID.
    pub fn order(mut self, order_id: u64) -> Self {
        self.order_id = Some(order_id);
        self
    }

    /// Sets additional details.
    pub fn detail(mut self, detail: serde_json::Value) -> Self {
        self.detail = detail;
        self
    }

    fn utc_date(&self) -> NaiveDate {
        DateTime::<Utc>::from_timestamp_micros(self.ts_us)
            .unwrap_or_default()
            .date_naive()
    }
}

/// Audit write interface.
pub trait AuditSink: Send + Sync {
    /// Records an event without blocking the caller.
    fn record(&self, event: AuditEvent);

    /// Flushes queued events to disk during shutdown.
    fn flush(&self) {}
}

/// Sink that does not retain events.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopAuditSink;

impl AuditSink for NoopAuditSink {
    fn record(&self, _event: AuditEvent) {}
}

/// Sink that writes every event to two sinks, in order; each keeps its own queue and limits.
pub struct TeeAuditSink {
    first: Arc<dyn AuditSink>,
    second: Arc<dyn AuditSink>,
}

impl TeeAuditSink {
    /// Write to `first`, then to `second`.
    pub fn new(first: Arc<dyn AuditSink>, second: Arc<dyn AuditSink>) -> Self {
        Self { first, second }
    }

    /// One sink from optional parts: both present give a tee, one is returned as is, and none
    /// gives [`NoopAuditSink`].
    pub fn combine(first: Option<Arc<dyn AuditSink>>, second: Option<Arc<dyn AuditSink>>) -> Arc<dyn AuditSink> {
        match (first, second) {
            (Some(a), Some(b)) => Arc::new(Self::new(a, b)),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => Arc::new(NoopAuditSink),
        }
    }
}

impl AuditSink for TeeAuditSink {
    fn record(&self, event: AuditEvent) {
        self.first.record(event.clone());
        self.second.record(event);
    }

    /// Flushes both sinks, one after the other.
    fn flush(&self) {
        self.first.flush();
        self.second.flush();
    }
}

enum Msg {
    Line(NaiveDate, String),
    Flush(mpsc::Sender<()>),
}

/// JSON Lines audit file written by a background thread.
pub struct FileAuditSink {
    tx: Mutex<Option<SyncSender<Msg>>>,
    dropped: Arc<AtomicU64>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl FileAuditSink {
    /// Creates and starts the background writer; `capacity` is the queue limit.
    pub fn new(dir: impl Into<PathBuf>, service: impl Into<String>, capacity: usize) -> std::io::Result<Self> {
        let dir = dir.into();
        let service = service.into();
        std::fs::create_dir_all(&dir)?;
        let (tx, rx) = mpsc::sync_channel(capacity.max(1));
        let handle = std::thread::Builder::new()
            .name("audit-writer".into())
            .spawn(move || writer_loop(&dir, &service, rx))?;
        Ok(Self {
            tx: Mutex::new(Some(tx)),
            dropped: Arc::new(AtomicU64::new(0)),
            handle: Mutex::new(Some(handle)),
        })
    }

    /// Number of events dropped because the queue was full or serialization failed.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Audit file path for a given date.
    pub fn file_path(dir: &Path, service: &str, date: NaiveDate) -> PathBuf {
        dir.join(date.format("%Y%m%d").to_string())
            .join(format!("audit-{service}.jsonl"))
    }

    fn sender(&self) -> Option<SyncSender<Msg>> {
        self.tx.lock().ok().and_then(|g| g.clone())
    }
}

impl AuditSink for FileAuditSink {
    fn record(&self, event: AuditEvent) {
        let Some(tx) = self.sender() else {
            return;
        };
        let date = event.utc_date();
        let line = match serde_json::to_string(&event) {
            Ok(l) => l,
            Err(e) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                tracing::warn!("common.audit: audit.serialize.failed err=\"{e}\"");
                return;
            }
        };
        match tx.try_send(Msg::Line(date, line)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                let n = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::warn!("common.audit: audit.queue.dropped total={n}");
                }
            }
        }
    }

    fn flush(&self) {
        let Some(tx) = self.sender() else {
            return;
        };
        let (ack_tx, ack_rx) = mpsc::channel();
        if tx.send(Msg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(std::time::Duration::from_secs(5));
        }
    }
}

impl Drop for FileAuditSink {
    fn drop(&mut self) {
        if let Ok(mut g) = self.tx.lock() {
            g.take();
        }
        if let Ok(mut h) = self.handle.lock() {
            if let Some(h) = h.take() {
                let _ = h.join();
            }
        }
    }
}

fn open_for(dir: &Path, service: &str, date: NaiveDate) -> std::io::Result<BufWriter<File>> {
    let path = FileAuditSink::file_path(dir, service, date);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(BufWriter::new(OpenOptions::new().create(true).append(true).open(path)?))
}

fn writer_loop(dir: &Path, service: &str, rx: Receiver<Msg>) {
    let mut current: Option<(NaiveDate, BufWriter<File>)> = None;
    while let Ok(first) = rx.recv() {
        let mut pending = vec![first];
        pending.extend(rx.try_iter());
        for msg in pending {
            match msg {
                Msg::Line(date, line) => {
                    if current.as_ref().is_none_or(|(d, _)| *d != date) {
                        if let Some((_, mut w)) = current.take() {
                            let _ = w.flush();
                        }
                        match open_for(dir, service, date) {
                            Ok(w) => {
                                current = Some((date, w));
                            }
                            Err(e) => {
                                tracing::error!("common.audit: audit.open.failed date={date} err=\"{e}\"");
                                continue;
                            }
                        }
                    }
                    if let Some((_, w)) = current.as_mut() {
                        if let Err(e) = w.write_all(line.as_bytes()).and_then(|_| w.write_all(b"\n")) {
                            tracing::error!("common.audit: audit.write.failed err=\"{e}\"");
                        }
                    }
                }
                Msg::Flush(ack) => {
                    if let Some((_, w)) = current.as_mut() {
                        let _ = w.flush().and_then(|_| w.get_ref().sync_data());
                    }
                    let _ = ack.send(());
                }
            }
        }
        if let Some((_, w)) = current.as_mut() {
            let _ = w.flush();
        }
    }
    if let Some((_, mut w)) = current.take() {
        let _ = w.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_accepts_events() {
        NoopAuditSink.record(AuditEvent::now("dispatch", kind::LOGIN));
        NoopAuditSink.flush();
    }

    #[test]
    fn file_sink_writes_json_lines_per_day() {
        let dir = tempfile::tempdir().unwrap();
        let sink = FileAuditSink::new(dir.path(), "dispatch", 16).unwrap();
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let mut ev = AuditEvent::now("dispatch", kind::LOGIN).account(fa).session(7);
        ev.ts_us = 1_767_600_000_000_000; // 2026-01-05 UTC
        sink.record(ev.clone());
        sink.record(ev.clone().order(9).detail(serde_json::json!({ "reason": "test" })));
        let mut next_day = ev.clone();
        next_day.ts_us += 86_400_000_000;
        sink.record(next_day);
        sink.flush();

        let day1 = FileAuditSink::file_path(dir.path(), "dispatch", NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
        let text = std::fs::read_to_string(&day1).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["kind"], "login");
        assert_eq!(first["full_account"], "A0010000001");
        assert!(first.get("order_id").is_none());
        let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["order_id"], 9);
        assert_eq!(second["detail"]["reason"], "test");

        let day2 = FileAuditSink::file_path(dir.path(), "dispatch", NaiveDate::from_ymd_opt(2026, 1, 6).unwrap());
        assert_eq!(std::fs::read_to_string(day2).unwrap().lines().count(), 1);
        assert_eq!(sink.dropped(), 0);
    }

    #[test]
    fn trait_object_usable() {
        let sink: Arc<dyn AuditSink> = Arc::new(NoopAuditSink);
        sink.record(AuditEvent::now("account", kind::ORDER_ACCEPTED).order(1));
    }

    /// Keeps every event and counts flushes.
    #[derive(Default)]
    struct Recording {
        events: Mutex<Vec<AuditEvent>>,
        flushes: AtomicU64,
    }

    impl AuditSink for Recording {
        fn record(&self, event: AuditEvent) {
            self.events.lock().unwrap().push(event);
        }

        fn flush(&self) {
            self.flushes.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn tee_writes_to_both_sinks_in_order() {
        let a = Arc::new(Recording::default());
        let b = Arc::new(Recording::default());
        let tee = TeeAuditSink::new(a.clone(), b.clone());
        let ev = AuditEvent::now("account", kind::ORDER_REJECTED)
            .order(3)
            .detail(serde_json::json!({ "reason": "limit" }));
        tee.record(ev.clone());
        tee.record(AuditEvent::now("account", kind::MARKET_HALT));
        tee.flush();
        for sink in [&a, &b] {
            let events = sink.events.lock().unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[0], ev);
            assert_eq!(events[1].kind, "market_halt");
            assert_eq!(sink.flushes.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn tee_with_a_file_sink_keeps_the_file_lines() {
        let dir = tempfile::tempdir().unwrap();
        let file = Arc::new(FileAuditSink::new(dir.path(), "account", 16).unwrap());
        let other = Arc::new(Recording::default());
        let tee = TeeAuditSink::new(file.clone(), other.clone());
        let mut ev = AuditEvent::now("account", kind::ORDER_ACCEPTED).order(9);
        ev.ts_us = 1_767_600_000_000_000;
        tee.record(ev);
        tee.flush();
        let path = FileAuditSink::file_path(dir.path(), "account", NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
        assert_eq!(std::fs::read_to_string(path).unwrap().lines().count(), 1);
        assert_eq!(other.events.lock().unwrap().len(), 1);
    }

    #[test]
    fn combine_picks_tee_single_or_noop() {
        let a = Arc::new(Recording::default());
        let b = Arc::new(Recording::default());
        let ev = || AuditEvent::now("account", kind::ADMIN);

        TeeAuditSink::combine(Some(a.clone()), Some(b.clone())).record(ev());
        assert_eq!((a.events.lock().unwrap().len(), b.events.lock().unwrap().len()), (1, 1));

        TeeAuditSink::combine(Some(a.clone()), None).record(ev());
        TeeAuditSink::combine(None, Some(b.clone())).record(ev());
        assert_eq!((a.events.lock().unwrap().len(), b.events.lock().unwrap().len()), (2, 2));

        let none = TeeAuditSink::combine(None, None);
        none.record(ev());
        none.flush();
        assert_eq!((a.events.lock().unwrap().len(), b.events.lock().unwrap().len()), (2, 2));
    }
}
