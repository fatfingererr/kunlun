//! Persist raw FIX messages in the fix-log.
//!
//! Every inbound FIX message enters this path before validation; it is reply's only raw copy.
//!
//! - Path: `{dir}/{UTC YYYYMMDD}/reply-fix.log`, based on receipt time and rotated at UTC midnight.
//! - Format: `fix_protocol::pretty::format_fix_log_line` with UTC microsecond timestamp and spaces replacing SOH.
//! - Backpressure: a bounded channel feeds the writer; processing waits instead of dropping data when full.
//! - Batching: the writer collects multiple entries and writes them in one blocking operation.
//! - Fsync: flush written data at the configured interval and once more on shutdown.
//! - Failure: write the failed batch to stderr, count it, and reopen the file for the next batch.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kunlun_common::fix_protocol::pretty::format_fix_log_line;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use crate::config::FixLogConfig;
use crate::metrics::ReplyMetrics;

/// Fix-log filename.
pub const FIX_LOG_FILE: &str = "reply-fix.log";

/// Compute a `YYYYMMDD` directory name from a UTC microsecond timestamp.
pub fn utc_date_dir(ts_us: u64) -> String {
    let dt = chrono::DateTime::<chrono::Utc>::from_timestamp_micros(ts_us as i64).unwrap_or_else(chrono::Utc::now);
    dt.format("%Y%m%d").to_string()
}

/// Current UTC timestamp in microseconds.
pub fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// One log line awaiting a write.
struct LogLine {
    date: String,
    text: String,
}

/// Cloneable writer handle; after all handles are dropped, the writer drains remaining data and exits.
#[derive(Clone)]
pub struct FixLogHandle {
    tx: Option<mpsc::Sender<LogLine>>,
    metrics: Arc<ReplyMetrics>,
}

impl FixLogHandle {
    /// No-op handle when `[fix_log] enabled = false`.
    pub fn disabled(metrics: Arc<ReplyMetrics>) -> Self {
        Self { tx: None, metrics }
    }

    /// Record one FIX message, waiting for backpressure if the queue is full.
    pub async fn record(&self, received_at_us: u64, raw: &[u8]) {
        let Some(tx) = &self.tx else {
            return;
        };
        let line = LogLine {
            date: utc_date_dir(received_at_us),
            text: format_fix_log_line(received_at_us, raw),
        };
        match tx.try_send(line) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(line)) => {
                ReplyMetrics::inc(&self.metrics.fix_log_backpressure);
                if tx.send(line).await.is_err() {
                    ReplyMetrics::inc(&self.metrics.fix_log_lost);
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                ReplyMetrics::inc(&self.metrics.fix_log_lost);
            }
        }
    }
}

/// Start the writer and return its handle and JoinHandle, which shutdown awaits to ensure fsync completes.
pub fn start(cfg: &FixLogConfig, dir: PathBuf, metrics: Arc<ReplyMetrics>) -> (FixLogHandle, Option<JoinHandle<()>>) {
    if !cfg.enabled {
        info!("reply.fixlog: disabled");
        return (FixLogHandle::disabled(metrics), None);
    }
    let (tx, rx) = mpsc::channel::<LogLine>(cfg.channel_capacity.max(1));
    let writer = Writer {
        rx,
        sink: Some(FileSink::new(dir.clone())),
        batch_max: cfg.batch_max.max(1),
        fsync_interval: Duration::from_millis(cfg.fsync_interval_ms.max(1)),
        slow_fsync_warn: Duration::from_millis(cfg.slow_fsync_warn_ms),
        metrics: metrics.clone(),
    };
    info!(
        "reply.fixlog: start dir=\"{}\" fsync.ms={} cap={} batch={}",
        dir.display(),
        cfg.fsync_interval_ms,
        cfg.channel_capacity,
        cfg.batch_max
    );
    let handle = tokio::spawn(writer.run());
    (FixLogHandle { tx: Some(tx), metrics }, Some(handle))
}

struct Writer {
    rx: mpsc::Receiver<LogLine>,
    sink: Option<FileSink>,
    batch_max: usize,
    fsync_interval: Duration,
    slow_fsync_warn: Duration,
    metrics: Arc<ReplyMetrics>,
}

impl Writer {
    async fn run(mut self) {
        let mut buf: Vec<LogLine> = Vec::with_capacity(self.batch_max);
        let mut last_fsync = Instant::now();
        let mut dirty = false;
        loop {
            let wait = self.fsync_interval.saturating_sub(last_fsync.elapsed());
            let received = tokio::select! {
                n = self.rx.recv_many(&mut buf, self.batch_max) => Some(n),
                _ = tokio::time::sleep(wait), if dirty => None,
            };
            match received {
                Some(0) => {
                    break;
                }
                Some(_) => {
                    let batch = std::mem::take(&mut buf);
                    self.write(batch).await;
                    dirty = true;
                }
                None => {}
            }
            if dirty && last_fsync.elapsed() >= self.fsync_interval {
                self.fsync().await;
                last_fsync = Instant::now();
                dirty = false;
            }
        }
        if dirty {
            self.fsync().await;
        }
        info!(
            "reply.fixlog: stop written={} lost={}",
            ReplyMetrics::get(&self.metrics.fix_log_written),
            ReplyMetrics::get(&self.metrics.fix_log_lost)
        );
    }

    async fn write(&mut self, batch: Vec<LogLine>) {
        let Some(mut sink) = self.sink.take() else {
            return;
        };
        let n = batch.len() as u64;
        let joined = tokio::task::spawn_blocking(move || {
            let r = sink.write_batch(&batch);
            if r.is_err() {
                // On primary write failure, preserve the content in stderr at least.
                for l in &batch {
                    eprint!("{}", l.text);
                }
            }
            (sink, r)
        })
        .await;
        match joined {
            Ok((sink, Ok(()))) => {
                self.metrics
                    .fix_log_written
                    .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                self.sink = Some(sink);
            }
            Ok((mut sink, Err(e))) => {
                self.metrics
                    .fix_log_lost
                    .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                error!("reply.fixlog: write.failed lines={n} err=\"{e}\" fallback=stderr");
                sink.reset();
                self.sink = Some(sink);
            }
            Err(e) => {
                self.metrics
                    .fix_log_lost
                    .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                error!("reply.fixlog: write.task.failed lines={n} err=\"{e}\"");
            }
        }
    }

    async fn fsync(&mut self) {
        let Some(mut sink) = self.sink.take() else {
            return;
        };
        let began = Instant::now();
        let joined = tokio::task::spawn_blocking(move || {
            let r = sink.fsync();
            (sink, r)
        })
        .await;
        let took = began.elapsed();
        match joined {
            Ok((sink, r)) => {
                if let Err(e) = r {
                    warn!("reply.fixlog: fsync.failed err=\"{e}\"");
                }
                self.sink = Some(sink);
            }
            Err(e) => {
                warn!("reply.fixlog: fsync.task.failed err=\"{e}\"");
            }
        }
        if !self.slow_fsync_warn.is_zero() && took >= self.slow_fsync_warn {
            warn!("reply.fixlog: fsync.slow ms={}", took.as_millis());
        }
    }
}

/// Date-rotating file writer used only on a blocking thread.
struct FileSink {
    root: PathBuf,
    current: Option<(String, BufWriter<File>)>,
}

impl FileSink {
    fn new(root: PathBuf) -> Self {
        Self { root, current: None }
    }

    fn path_for(root: &Path, date: &str) -> PathBuf {
        root.join(date).join(FIX_LOG_FILE)
    }

    fn writer_for(&mut self, date: &str) -> std::io::Result<&mut BufWriter<File>> {
        let need_open = !matches!(&self.current, Some((d, _)) if d == date);
        if need_open {
            if let Some((_, mut old)) = self.current.take() {
                old.flush()?;
                old.get_ref().sync_data()?;
            }
            let path = Self::path_for(&self.root, date);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let f = OpenOptions::new().create(true).append(true).open(&path)?;
            self.current = Some((date.to_string(), BufWriter::with_capacity(256 * 1024, f)));
        }
        Ok(&mut self.current.as_mut().expect("current file is open").1)
    }

    fn write_batch(&mut self, lines: &[LogLine]) -> std::io::Result<()> {
        for l in lines {
            let w = self.writer_for(&l.date)?;
            w.write_all(l.text.as_bytes())?;
        }
        if let Some((_, w)) = self.current.as_mut() {
            w.flush()?;
        }
        Ok(())
    }

    fn fsync(&mut self) -> std::io::Result<()> {
        if let Some((_, w)) = self.current.as_mut() {
            w.flush()?;
            w.get_ref().sync_data()?;
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> FixLogConfig {
        FixLogConfig {
            fsync_interval_ms: 10,
            ..FixLogConfig::default()
        }
    }

    #[test]
    fn date_dir_is_utc() {
        // 2026-01-05T00:00:00Z
        assert_eq!(utc_date_dir(1_767_571_200_000_000), "20260105");
        assert_eq!(utc_date_dir(1_767_571_199_999_999), "20260104");
    }

    #[tokio::test]
    async fn lines_are_written_under_utc_date_dir() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Arc::new(ReplyMetrics::default());
        let (h, join) = start(&cfg(), dir.path().to_path_buf(), metrics.clone());
        let ts = 1_767_571_200_123_456u64;
        h.record(ts, b"8=FIX.4.4\x019=5\x0135=8\x0110=000\x01").await;
        h.record(ts + 1, b"8=FIX.4.4\x0135=9\x01").await;
        drop(h);
        join.unwrap().await.unwrap();

        let path = dir.path().join("20260105").join(FIX_LOG_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("[2026-01-05T00:00:00.123456] [INFO] FIX 8=FIX.4.4 9=5 35=8"));
        assert!(!text.contains('\x01'));
        assert_eq!(ReplyMetrics::get(&metrics.fix_log_written), 2);
        assert_eq!(ReplyMetrics::get(&metrics.fix_log_lost), 0);
    }

    #[tokio::test]
    async fn rotates_by_message_date() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Arc::new(ReplyMetrics::default());
        let (h, join) = start(&cfg(), dir.path().to_path_buf(), metrics);
        h.record(1_767_571_199_000_000, b"8=FIX.4.4\x0134=1\x01").await;
        h.record(1_767_571_201_000_000, b"8=FIX.4.4\x0134=2\x01").await;
        drop(h);
        join.unwrap().await.unwrap();
        assert!(dir.path().join("20260104").join(FIX_LOG_FILE).exists());
        assert!(dir.path().join("20260105").join(FIX_LOG_FILE).exists());
    }

    #[tokio::test]
    async fn disabled_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Arc::new(ReplyMetrics::default());
        let c = FixLogConfig {
            enabled: false,
            ..FixLogConfig::default()
        };
        let (h, join) = start(&c, dir.path().to_path_buf(), metrics.clone());
        assert!(join.is_none());
        h.record(now_us(), b"8=FIX.4.4\x01").await;
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(ReplyMetrics::get(&metrics.fix_log_written), 0);
    }
}
