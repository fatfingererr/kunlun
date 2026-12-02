//! Spool replay: rows that went to the spool reach the database once it is ready again.
//!
//! ```text
//! database ready signal (pool published after the schema check) ──┐
//! every POLL_INTERVAL ────────────────────────────────────────────┤
//!                                                                 ▼
//! pass: seal the active spool file, take the files oldest first
//!   file: header check ─ corrupt ─► moved to the dead-letter directory (spool_corrupt_file)
//!         chunk of [spool] replay_batch_rows rows ─► LogStore / AuditStore / PositionStore (same path as live batches)
//!           │ transient error: wait for readiness, back off, retry the same chunk
//!           │ rejected rows: isolated into the dead-letter file (db_rejected)
//!           ▼ committed: record the progress (byte offset) next to the file
//!         end of file: delete the file and its progress
//! ```
//!
//! # Exactly once
//!
//! Rows keep their `(boot_id, seq)` (position rows their natural key and version), so a row that
//! reaches the database twice is skipped as a duplicate. The progress file is written after each committed chunk, so a restart resumes at the
//! first uncommitted chunk; at most the chunk committed just before a crash is replayed again, and
//! it turns into duplicates. A file is deleted only after all its rows are committed.
//!
//! # Damage
//!
//! | Finding | Handling |
//! |---|---|
//! | Last line cut short (crash during an append) | skipped and counted (`spool_torn_lines_total`); that batch was never acknowledged and its sender resent it |
//! | A line that does not parse | dead-letter record `spool_corrupt_line` with the raw line; replay continues |
//! | First line is not a valid header | the file is moved next to the dead-letter file of the day, and a `spool_corrupt_file` record names its new path |
//! | The file cannot be read | retried on the next passes; after [`MAX_OPEN_FAILURES`] failures it is moved aside like a corrupt file |
//!
//! None of these is retried in a loop: every file either finishes, is moved aside, or waits for the
//! next pass.
//!
//! # Live traffic during replay
//!
//! The replayer and the writer take turns on the database through [`DbTurn`], a fair lock taken
//! for one replay chunk or one live store attempt. When both are waiting they alternate, so a live
//! batch waits for at most one replay chunk, and the replay still advances one chunk between two
//! live batches.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::backoff::ExponentialBackoff;
use kunlun_common::peer_down_throttle::{LogDecision, PeerDownThrottle, ThrottleConfig};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{debug, error, info, warn};

use crate::db::pool::now_us;
use crate::log::dead_letter::{DeadLetterKind, DeadLetterRecord, DeadLetterWriter};
use crate::log::spool::{write_progress, Chunk, Opened, Spool, SpoolFile, SpoolReader};
use crate::log::writer::{write_rejected, Batch, DbTurn};
use crate::log::{stopped, Stores};
use crate::metrics::DataMetrics;

/// Dead-letter reason of a spool line that does not parse.
pub const REASON_SPOOL_CORRUPT_LINE: &str = "spool_corrupt_line";
/// Dead-letter reason of a spool file without a valid header.
pub const REASON_SPOOL_CORRUPT_FILE: &str = "spool_corrupt_file";
/// Interval between checks for spool files while the database is ready.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// First retry delay after a transient failure.
pub const RETRY_INITIAL: Duration = Duration::from_millis(100);
/// Retry delay cap.
pub const RETRY_MAX: Duration = Duration::from_secs(5);
/// Read failures after which a file is moved aside.
pub const MAX_OPEN_FAILURES: u32 = 3;

/// Interval between failure logs while storing keeps failing.
const FAILURE_RELOG_INTERVAL: Duration = Duration::from_secs(30);
/// Failure length after which one ERROR is logged and further identical failures stay silent.
const FAILURE_ESCALATION: Duration = Duration::from_secs(300);

/// The replayer gave up its work because of the stop signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;

/// What became of one file in a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileOutcome {
    /// Every row committed; the file is gone.
    Replayed,
    /// The file held no rows and is gone.
    Removed,
    /// The file was moved aside.
    Quarantined,
    /// The file could not be read; tried again on the next pass.
    Unreadable,
}

/// Run `f` on a blocking thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| std::io::Error::other(format!("blocking task failed: {e}")))
}

/// The spool replayer task.
pub struct Replayer {
    spool: Spool,
    stores: Stores,
    turn: DbTurn,
    dead_letter: Arc<DeadLetterWriter>,
    ready: watch::Receiver<bool>,
    batch_rows: usize,
    metrics: Arc<DataMetrics>,
    throttle: PeerDownThrottle,
    read_failures: HashMap<u64, u32>,
}

impl Replayer {
    /// Replayer of `spool` into `stores`, sharing `turn` with the writer. `ready` is the database
    /// readiness signal; `batch_rows` is `[spool] replay_batch_rows`.
    pub fn new(
        spool: Spool,
        stores: Stores,
        turn: DbTurn,
        dead_letter: Arc<DeadLetterWriter>,
        ready: watch::Receiver<bool>,
        batch_rows: usize,
        metrics: Arc<DataMetrics>,
    ) -> Self {
        Self {
            spool,
            stores,
            turn,
            dead_letter,
            ready,
            batch_rows: batch_rows.max(1),
            metrics,
            throttle: PeerDownThrottle::with_config(ThrottleConfig {
                warn_relog_interval: FAILURE_RELOG_INTERVAL,
                escalation_threshold: FAILURE_ESCALATION,
            }),
            read_failures: HashMap::new(),
        }
    }

    /// Replay whenever the database is ready and the spool holds files, until `stop` turns `true`.
    /// A chunk in progress at the stop is not recorded as done, so it is replayed again after the
    /// next start.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        info!(
            "data.replay: start batch.rows={} {}",
            self.batch_rows,
            self.spool.status().summary()
        );
        let mut tick = tokio::time::interval(POLL_INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut signal_open = true;
        while !*stop.borrow() {
            if *self.ready.borrow_and_update() && self.spool.has_replay_files() {
                match self.pass(&mut stop).await {
                    Err(Stopped) => {
                        break;
                    }
                    Ok(true) => {
                        continue;
                    }
                    Ok(false) => {}
                }
            }
            tokio::select! {
                _ = stopped(&mut stop) => break,
                _ = tick.tick() => {}
                r = self.ready.changed(), if signal_open => {
                    signal_open = r.is_ok();
                }
            }
        }
        self.spool.status().set_replaying(false);
        info!(
            "data.replay: stop {} {}",
            self.metrics.replay_summary(),
            self.spool.status().summary()
        );
    }

    /// Replay every sealed file once; `Ok(true)` when at least one file was finished.
    pub async fn pass(&mut self, stop: &mut watch::Receiver<bool>) -> Result<bool, Stopped> {
        let files = self.spool.replay_files();
        if files.is_empty() {
            return Ok(false);
        }
        let began = Instant::now();
        let bytes: u64 = files.iter().map(|f| f.bytes).sum();
        let rows_before = DataMetrics::get(&self.metrics.spool_replayed_rows);
        self.spool.status().set_replaying(true);
        info!("data.replay: pass.start files={} bytes={bytes}", files.len());
        let mut finished = 0;
        for f in &files {
            match self.replay_file(f, stop).await {
                Ok(FileOutcome::Unreadable) => {}
                Ok(_) => {
                    finished += 1;
                }
                Err(Stopped) => {
                    self.spool.status().set_replaying(false);
                    info!("data.replay: pass.stopped file=\"{}\"", f.path.display());
                    return Err(Stopped);
                }
            }
        }
        self.spool.status().set_replaying(false);
        info!(
            "data.replay: pass.done files={finished}/{} rows={} e.ms={} {}",
            files.len(),
            DataMetrics::get(&self.metrics.spool_replayed_rows) - rows_before,
            began.elapsed().as_millis(),
            self.spool.status().summary()
        );
        Ok(finished > 0)
    }

    async fn replay_file(&mut self, f: &SpoolFile, stop: &mut watch::Receiver<bool>) -> Result<FileOutcome, Stopped> {
        let began = Instant::now();
        let path = f.path.clone();
        let mut reader = match blocking(move || SpoolReader::open(&path)).await.and_then(|r| r) {
            Ok(Opened::Ready(r)) => r,
            Ok(Opened::Empty) => {
                if f.bytes > 0 {
                    DataMetrics::inc(&self.metrics.spool_torn_lines);
                    warn!(
                        "data.replay: torn.line path=\"{}\" offset=0 hint=\"the file was created but its first append never completed; nothing in it was acknowledged\"",
                        f.path.display()
                    );
                }
                self.remove(f).await;
                return Ok(FileOutcome::Removed);
            }
            Ok(Opened::Corrupt(why)) => {
                return Ok(self.quarantine(f, &why).await);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.spool.forget(f.seq);
                return Ok(FileOutcome::Removed);
            }
            Err(e) => {
                return Ok(self.unreadable(f, e).await);
            }
        };
        if reader.resumed() {
            let p = reader.position();
            info!(
                "data.replay: file.resume path=\"{}\" offset={} line={}",
                f.path.display(),
                p.offset,
                p.line
            );
        }
        let mut rows = 0u64;
        loop {
            if *stop.borrow() {
                return Err(Stopped);
            }
            let max = self.batch_rows;
            let read = blocking(move || {
                let chunk = reader.read_chunk(max);
                (reader, chunk)
            })
            .await;
            let chunk = match read {
                Ok((back, Ok(chunk))) => {
                    reader = back;
                    chunk
                }
                Ok((_, Err(e))) | Err(e) => {
                    return Ok(self.unreadable(f, e).await);
                }
            };
            self.report_damage(f, &chunk).await;
            let n = chunk.rows();
            let (end, eof) = (chunk.end, chunk.eof);
            if n > 0 {
                let mut batch = Batch::of(chunk.logs, chunk.audits, chunk.position);
                self.store_chunk(&mut batch, stop).await?;
                self.settle(&mut batch, n).await;
                rows += n as u64;
            }
            let path = f.path.clone();
            match blocking(move || write_progress(&path, end)).await.and_then(|r| r) {
                Ok(()) => {}
                Err(e) => {
                    warn!(
                        "data.replay: progress.write.failed path=\"{}\" err=\"{e}\" hint=\"after a restart the file is replayed from an earlier point; the rows already stored count as duplicates\"",
                        f.path.display()
                    );
                }
            }
            if eof {
                break;
            }
        }
        drop(reader);
        self.read_failures.remove(&f.seq);
        self.remove(f).await;
        DataMetrics::inc(&self.metrics.spool_replayed_files);
        info!(
            "data.replay: file.done path=\"{}\" rows={rows} bytes={} e.ms={}",
            f.path.display(),
            f.bytes,
            began.elapsed().as_millis()
        );
        Ok(FileOutcome::Replayed)
    }

    /// Store `batch`, waiting for readiness and retrying transient failures until it is stored or
    /// the service stops.
    async fn store_chunk(&mut self, batch: &mut Batch, stop: &mut watch::Receiver<bool>) -> Result<(), Stopped> {
        let mut backoff = ExponentialBackoff::new(RETRY_INITIAL, RETRY_MAX);
        let mut failures = 0u64;
        loop {
            self.until_ready(stop).await?;
            let attempt = {
                let _turn = tokio::select! {
                    g = self.turn.take() => g,
                    _ = stopped(stop) => return Err(Stopped),
                };
                tokio::select! {
                    r = batch.flush(&self.stores, &self.metrics) => r,
                    _ = stopped(stop) => return Err(Stopped),
                }
            };
            let Err(e) = attempt else {
                break;
            };
            failures += 1;
            DataMetrics::inc(&self.metrics.spool_replay_retries);
            let delay = backoff.current();
            let left = batch.remaining_len();
            match self.throttle.on_failure() {
                LogDecision::Warn { suppressed_since_last } => {
                    warn!(
                        "data.replay: store.failed rows={left} attempt={failures} retry.ms={} suppressed={suppressed_since_last} err=\"{e}\"",
                        delay.as_millis()
                    );
                }
                LogDecision::Escalate {
                    down_for_ms,
                    suppressed,
                } => {
                    error!("data.replay: store.failing.persistent rows={left} down.for.ms={down_for_ms} suppressed={suppressed} err=\"{e}\"");
                }
                LogDecision::Suppress => {}
            }
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = stopped(stop) => return Err(Stopped),
            }
            backoff.advance();
        }
        if failures > 0 {
            let downtime = self.throttle.on_success().map(|s| s.downtime_ms).unwrap_or(0);
            info!("data.replay: store.recovered failures={failures} down.ms={downtime}");
        }
        Ok(())
    }

    async fn until_ready(&mut self, stop: &mut watch::Receiver<bool>) -> Result<(), Stopped> {
        if *stop.borrow() {
            return Err(Stopped);
        }
        if *self.ready.borrow() {
            return Ok(());
        }
        debug!("data.replay: wait.ready");
        tokio::select! {
            r = self.ready.wait_for(|r| *r) => r.map(|_| ()).map_err(|_| Stopped),
            _ = stopped(stop) => Err(Stopped),
        }
    }

    /// Count a committed chunk and dead-letter its rejected rows.
    async fn settle(&self, batch: &mut Batch, rows: usize) {
        let m = &self.metrics;
        DataMetrics::add(&m.spool_replayed_rows, rows as u64);
        batch.count(m);
        if !batch.rejected.is_empty() {
            write_rejected("replay", &self.dead_letter, m, std::mem::take(&mut batch.rejected)).await;
        }
        debug!(
            "data.replay: chunk.done rows={rows} log.ins={} log.dup={} audit.ins={} audit.dup={}",
            batch.logs.outcome.inserted,
            batch.logs.outcome.duplicates,
            batch.audits.outcome.inserted,
            batch.audits.outcome.duplicates
        );
    }

    /// Count a torn tail and dead-letter the lines that do not parse.
    async fn report_damage(&self, f: &SpoolFile, chunk: &Chunk) {
        if chunk.torn {
            DataMetrics::inc(&self.metrics.spool_torn_lines);
            warn!(
                "data.replay: torn.line path=\"{}\" offset={} hint=\"a crash cut the last append short; that batch was never acknowledged and its sender resent it\"",
                f.path.display(),
                chunk.end.offset
            );
        }
        if chunk.corrupt.is_empty() {
            return;
        }
        let name = f
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let records: Vec<DeadLetterRecord> = chunk
            .corrupt
            .iter()
            .map(|c| {
                let detail = format!("{name} line {}: {}", c.line, c.error);
                DeadLetterRecord::raw(
                    now_us(),
                    REASON_SPOOL_CORRUPT_LINE,
                    detail,
                    DeadLetterKind::SpoolLine,
                    &c.raw,
                )
            })
            .collect();
        let n = records.len();
        DataMetrics::add(&self.metrics.spool_corrupt_lines, n as u64);
        for r in &records {
            self.metrics.record_dead_letter(&r.reason);
        }
        match self.dead_letter.append(records).await {
            Ok(dl) => {
                warn!(
                    "data.replay: corrupt.lines path=\"{}\" n={n} dead.letter=\"{}\"",
                    f.path.display(),
                    dl.display()
                );
            }
            Err(e) => {
                DataMetrics::inc(&self.metrics.dead_letter_write_failed);
                error!("data.replay: dead.letter.write.failed path=\"{}\" n={n} reason={REASON_SPOOL_CORRUPT_LINE} err=\"{e}\"", f.path.display());
            }
        }
    }

    /// Move a file that cannot be replayed aside and record where it went.
    async fn quarantine(&mut self, f: &SpoolFile, why: &str) -> FileOutcome {
        DataMetrics::inc(&self.metrics.spool_corrupt_files);
        self.read_failures.remove(&f.seq);
        let (spool, dead_letter, seq) = (self.spool.clone(), self.dead_letter.clone(), f.seq);
        let detail = match blocking(move || spool.quarantine(seq, &dead_letter))
            .await
            .and_then(|r| r)
        {
            Ok(dest) => format!("{} moved to {}: {why}", f.path.display(), dest.display()),
            Err(e) => format!(
                "{} could not be moved aside ({e}) and is skipped until the next start: {why}",
                f.path.display()
            ),
        };
        error!("data.replay: file.corrupt detail=\"{detail}\"");
        let record = DeadLetterRecord::raw(
            now_us(),
            REASON_SPOOL_CORRUPT_FILE,
            detail,
            DeadLetterKind::SpoolFile,
            b"",
        );
        self.metrics.record_dead_letter(REASON_SPOOL_CORRUPT_FILE);
        if let Err(e) = self.dead_letter.append(vec![record]).await {
            DataMetrics::inc(&self.metrics.dead_letter_write_failed);
            error!(
                "data.replay: dead.letter.write.failed path=\"{}\" reason={REASON_SPOOL_CORRUPT_FILE} err=\"{e}\"",
                f.path.display()
            );
        }
        FileOutcome::Quarantined
    }

    /// Count a read failure; the file is moved aside after [`MAX_OPEN_FAILURES`] of them.
    async fn unreadable(&mut self, f: &SpoolFile, e: std::io::Error) -> FileOutcome {
        let n = {
            let n = self.read_failures.entry(f.seq).or_insert(0);
            *n += 1;
            *n
        };
        if n >= MAX_OPEN_FAILURES {
            return self.quarantine(f, &format!("unreadable {n} times: {e}")).await;
        }
        warn!(
            "data.replay: file.unreadable path=\"{}\" attempt={n} err=\"{e}\" hint=\"retried on the next pass; moved to the dead-letter directory after {MAX_OPEN_FAILURES} failures\"",
            f.path.display()
        );
        FileOutcome::Unreadable
    }

    async fn remove(&self, f: &SpoolFile) {
        let (spool, seq) = (self.spool.clone(), f.seq);
        if let Err(e) = blocking(move || spool.remove(seq)).await.and_then(|r| r) {
            warn!(
                "data.replay: file.remove.failed path=\"{}\" err=\"{e}\" hint=\"the file is read again on the next pass; its rows count as duplicates\"",
                f.path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use kunlun_common::data_log::LogLevel;

    use super::*;
    use crate::log::dead_letter::{read_all, DEAD_LETTER_DIR};
    use crate::log::spool::{encode_rows, file_path, progress_path, read_progress, SpoolSettings, SPOOL_DIR};
    use crate::store::audit::AuditRow;
    use crate::store::log::LogRow;
    use crate::store::memory::{FaultMode, FaultyStore, MemoryStore};

    fn log_row(seq: u64) -> LogRow {
        LogRow {
            boot_id: 11,
            seq,
            ts_us: 1_767_600_000_000_000,
            received_us: 1_767_600_000_000_001,
            service: "account".into(),
            instance_id: None,
            source: "account_order".into(),
            level: LogLevel::Info,
            text: format!("event {seq}"),
            context: None,
            truncated: false,
            full_account: None,
            session_id: None,
            order_id: Some(seq),
        }
    }

    fn audit_row(seq: u64) -> AuditRow {
        AuditRow {
            boot_id: 11,
            seq,
            ts_us: 1_767_600_000_000_000,
            received_us: 1_767_600_000_000_001,
            service: "account".into(),
            kind: "login".into(),
            full_account: None,
            session_id: Some(3),
            order_id: None,
            detail_json: None,
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        spool: Spool,
        // Deduplication off: storing a row twice fails, so exact counts prove exactly once.
        store: Arc<FaultyStore<MemoryStore>>,
        metrics: Arc<DataMetrics>,
        dead_letter: Arc<DeadLetterWriter>,
        ready: watch::Sender<bool>,
        stop: watch::Sender<bool>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let metrics = Arc::new(DataMetrics::default());
            let spool = Spool::open(
                SpoolSettings {
                    dir: dir.path().join(SPOOL_DIR),
                    enabled: true,
                    max_bytes: 1 << 30,
                },
                metrics.clone(),
            )
            .unwrap();
            Self {
                dead_letter: Arc::new(DeadLetterWriter::new(dir.path().join(DEAD_LETTER_DIR))),
                dir,
                spool,
                store: Arc::new(FaultyStore::new(Arc::new(MemoryStore::new(false)))),
                metrics,
                ready: watch::channel(true).0,
                stop: watch::channel(false).0,
            }
        }

        fn replayer(&self, batch_rows: usize) -> Replayer {
            Replayer::new(
                self.spool.clone(),
                Stores::shared(self.store.clone()),
                DbTurn::default(),
                self.dead_letter.clone(),
                self.ready.subscribe(),
                batch_rows,
                self.metrics.clone(),
            )
        }

        fn spool_rows(&self, logs: std::ops::Range<u64>, audits: std::ops::Range<u64>) {
            let logs: Vec<LogRow> = logs.map(log_row).collect();
            let audits: Vec<AuditRow> = audits.map(audit_row).collect();
            let lines = encode_rows(&logs, &audits).unwrap();
            self.spool
                .append_blocking(&lines, (logs.len() + audits.len()) as u64)
                .unwrap();
        }

        fn dead_letter_reasons(&self) -> Vec<String> {
            read_all(&self.dir.path().join(DEAD_LETTER_DIR))
                .unwrap()
                .into_iter()
                .map(|r| r.reason)
                .collect()
        }

        async fn wait_empty(&self) {
            tokio::time::timeout(Duration::from_secs(10), async {
                while self.spool.status().files() > 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("spool replayed in time");
        }
    }

    #[tokio::test]
    async fn files_are_replayed_oldest_first_in_chunks_and_deleted() {
        let f = Fixture::new();
        f.spool_rows(1..401, 1_000..1_010);
        f.spool.seal();
        f.spool_rows(401..601, 1_010..1_020);
        assert_eq!(f.spool.status().files(), 2);
        let mut r = f.replayer(150);
        let mut stop = f.stop.subscribe();
        assert_eq!(r.pass(&mut stop).await, Ok(true));
        assert_eq!(f.spool.status().files(), 0);
        assert_eq!(f.spool.status().bytes(), 0);
        assert!(
            std::fs::read_dir(f.spool.dir()).unwrap().next().is_none(),
            "files and progress files are gone"
        );
        assert_eq!(f.store.inner().log_count(), 600);
        assert_eq!(f.store.inner().audit_count(), 20);
        assert_eq!(DataMetrics::get(&f.metrics.spool_replayed_rows), 620);
        assert_eq!(DataMetrics::get(&f.metrics.spool_replayed_files), 2);
        assert_eq!(DataMetrics::get(&f.metrics.log_inserted), 600);
        assert!(f.store.calls() >= 5, "chunks of at most 150 rows: {}", f.store.calls());
        assert!(f.dead_letter_reasons().is_empty());
        assert!(!f.spool.status().is_replaying());
        assert_eq!(r.pass(&mut stop).await, Ok(false));
    }

    #[tokio::test]
    async fn replay_waits_for_readiness_and_retries_transient_failures() {
        let f = Fixture::new();
        f.spool_rows(1..101, 0..0);
        f.ready.send_replace(false);
        let task = tokio::spawn(f.replayer(40).run(f.stop.subscribe()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(f.store.calls(), 0, "nothing is tried while the database is not ready");
        f.store.set_mode(FaultMode::Transient);
        f.ready.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), async {
            while f.store.failures() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("retried after a transient failure");
        assert_eq!(f.spool.status().files(), 1);
        assert!(f.spool.status().is_replaying());
        f.store.set_mode(FaultMode::Healthy);
        f.wait_empty().await;
        assert_eq!(f.store.inner().log_count(), 100);
        assert!(DataMetrics::get(&f.metrics.spool_replay_retries) >= 2);
        f.stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_restart_in_the_middle_of_a_file_resumes_at_its_progress() {
        let f = Fixture::new();
        f.spool_rows(1..1_001, 0..0);
        let path = file_path(f.spool.dir(), 1);
        // The first replayer stores a few chunks, then the database hangs and the service stops.
        f.store.set_mode(FaultMode::Healthy);
        let task = tokio::spawn(f.replayer(100).run(f.stop.subscribe()));
        tokio::time::timeout(Duration::from_secs(10), async {
            while f.store.inner().log_count() < 300 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        f.store.set_mode(FaultMode::Slow(Duration::from_secs(60)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        f.stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        let stored = f.store.inner().log_count();
        assert!((300..1_000).contains(&stored), "{stored}");
        assert_eq!(stored % 100, 0, "whole chunks only");
        let progress = read_progress(&path).expect("progress recorded");
        assert_eq!(
            progress.line,
            1 + stored as u64,
            "the progress points at the first row not stored"
        );
        assert!(path.exists());

        // A new replayer (as after a restart) continues there; the store would reject any row
        // stored twice (deduplication is off).
        f.store.set_mode(FaultMode::Healthy);
        f.stop.send_replace(false);
        let mut r = f.replayer(100);
        let mut stop = f.stop.subscribe();
        assert_eq!(r.pass(&mut stop).await, Ok(true));
        assert_eq!(f.store.inner().log_count(), 1_000);
        assert!(f.dead_letter_reasons().is_empty(), "no row was stored twice");
        assert!(!path.exists() && !progress_path(&path).exists());
    }

    #[tokio::test]
    async fn torn_tails_corrupt_lines_and_corrupt_files_never_stall_the_replay() {
        let f = Fixture::new();
        // File 1: rows, a corrupt line, more rows, a torn tail.
        f.spool_rows(1..11, 0..0);
        f.spool.seal();
        let first = file_path(f.spool.dir(), 1);
        {
            let mut w = std::fs::OpenOptions::new().append(true).open(&first).unwrap();
            w.write_all(b"{\"table\":\"log_event\",\"boot_id\":\"nope\"}\n")
                .unwrap();
            w.write_all(&encode_rows(&[log_row(11)], &[audit_row(12)]).unwrap())
                .unwrap();
            w.write_all(b"{\"table\":\"log_ev").unwrap();
        }
        // File 2: no header at all.
        f.spool_rows(20..21, 0..0);
        f.spool.seal();
        let second = file_path(f.spool.dir(), 2);
        std::fs::write(&second, b"garbage\n{\"table\":\"log_event\"}\n").unwrap();
        // File 3: fine.
        f.spool_rows(30..36, 0..0);
        f.spool.seal();
        // File 4: a torn header only.
        f.spool_rows(40..41, 0..0);
        f.spool.seal();
        std::fs::write(file_path(f.spool.dir(), 4), b"{\"kunlun_sp").unwrap();

        let mut r = f.replayer(1_000);
        let mut stop = f.stop.subscribe();
        assert_eq!(r.pass(&mut stop).await, Ok(true));
        assert_eq!(f.spool.status().files(), 0, "every file finished or moved aside");
        let seqs: Vec<u64> = f.store.inner().log_rows().iter().map(|r| r.seq).collect();
        assert_eq!(seqs, (1..12).chain(30..36).collect::<Vec<_>>());
        assert_eq!(f.store.inner().audit_count(), 1);
        assert_eq!(DataMetrics::get(&f.metrics.spool_torn_lines), 2);
        assert_eq!(DataMetrics::get(&f.metrics.spool_corrupt_lines), 1);
        assert_eq!(DataMetrics::get(&f.metrics.spool_corrupt_files), 1);
        assert_eq!(
            f.dead_letter_reasons(),
            vec![REASON_SPOOL_CORRUPT_LINE, REASON_SPOOL_CORRUPT_FILE]
        );
        let records = read_all(&f.dir.path().join(DEAD_LETTER_DIR)).unwrap();
        assert!(
            records[0].detail.starts_with("spool-0000000001.jsonl line 12:"),
            "{}",
            records[0].detail
        );
        assert!(records[0].payload_text.as_deref().unwrap().contains("nope"));
        assert_eq!(records[1].kind, DeadLetterKind::SpoolFile);
        // The corrupt file sits next to the dead-letter file, untouched.
        let moved: Vec<_> = walk(&f.dir.path().join(DEAD_LETTER_DIR))
            .into_iter()
            .filter(|p| p.ends_with("spool-0000000002.jsonl"))
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(
            std::fs::read(&moved[0]).unwrap(),
            b"garbage\n{\"table\":\"log_event\"}\n"
        );
        assert!(records[1].detail.contains("moved to"), "{}", records[1].detail);
        // Nothing is left to retry.
        assert_eq!(r.pass(&mut stop).await, Ok(false));
    }

    #[tokio::test]
    async fn position_rows_are_replayed_into_their_tables() {
        let f = Fixture::new();
        let position = crate::store::position::test_rows(11, 1);
        let lines = crate::log::spool::encode_batch(&[log_row(1)], &[], &position).unwrap();
        f.spool.append_blocking(&lines, 8).unwrap();
        // The same rows again, as after a resend: duplicates, not errors.
        f.spool
            .append_blocking(&crate::log::spool::encode_batch(&[], &[], &position).unwrap(), 7)
            .unwrap();
        let mut r = f.replayer(1_000);
        let mut stop = f.stop.subscribe();
        assert_eq!(r.pass(&mut stop).await, Ok(true));
        assert_eq!(f.store.inner().position_rows(), position);
        assert_eq!(f.store.inner().log_count(), 1);
        assert_eq!(f.metrics.position_totals(), (7, 7));
        assert_eq!(DataMetrics::get(&f.metrics.spool_replayed_rows), 15);
        assert!(f.dead_letter_reasons().is_empty());
    }

    #[tokio::test]
    async fn files_left_in_the_first_format_are_replayed() {
        let f = Fixture::new();
        // A file written before position rows existed: header version 1, log and audit lines.
        let path = file_path(f.spool.dir(), 7);
        let mut text = String::from("{\"kunlun_spool\":1,\"created_us\":1767600000000000}\n");
        text.push_str(std::str::from_utf8(&encode_rows(&[log_row(1), log_row(2)], &[audit_row(3)]).unwrap()).unwrap());
        std::fs::write(&path, text).unwrap();
        // A spool opened afterwards (as after an upgrade and restart) takes the file in.
        let settings = SpoolSettings {
            dir: f.spool.dir().to_path_buf(),
            enabled: true,
            max_bytes: 1 << 30,
        };
        let spool = Spool::open(settings, f.metrics.clone()).unwrap();
        assert_eq!(spool.status().files(), 1);
        let mut r = Replayer::new(
            spool.clone(),
            Stores::shared(f.store.clone()),
            DbTurn::default(),
            f.dead_letter.clone(),
            f.ready.subscribe(),
            100,
            f.metrics.clone(),
        );
        let mut stop = f.stop.subscribe();
        assert_eq!(r.pass(&mut stop).await, Ok(true));
        assert_eq!((f.store.inner().log_count(), f.store.inner().audit_count()), (2, 1));
        assert_eq!(spool.status().files(), 0);
        assert!(!path.exists());
        assert!(f.dead_letter_reasons().is_empty());
    }

    #[tokio::test]
    async fn rows_the_database_rejects_are_dead_lettered_during_replay() {
        let f = Fixture::new();
        f.spool_rows(1..21, 0..0);
        f.store.poison(11, 7);
        let mut r = f.replayer(1_000);
        let mut stop = f.stop.subscribe();
        assert_eq!(r.pass(&mut stop).await, Ok(true));
        assert_eq!(f.store.inner().log_count(), 19);
        assert_eq!(f.dead_letter_reasons(), vec!["db_rejected"]);
        assert_eq!(f.spool.status().files(), 0);
    }

    fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
        out
    }
}
