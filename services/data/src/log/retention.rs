//! Retention: deletion of old rows and old dead-letter files.
//!
//! Every `[retention] purge_interval_ms` (the first pass after at most [`FIRST_PASS_DELAY`]) one
//! pass runs:
//!
//! 1. **Files**, always: dead-letter date directories (`{data_dir}/dead-letter/YYYYMMDD`) older
//!    than `dead_letter_days` days are removed (`0` keeps them), together with empty spool files
//!    and progress files whose spool file is gone. Spool files that hold rows are never removed
//!    here: they are acknowledged data waiting for replay.
//! 2. **Rows**, only while the database is ready: `log_event` rows whose `ts_us` is older than
//!    `log_days` days, then `audit_event` rows older than `audit_days` days, then
//!    `position_pnl_history` samples whose `as_of_us` is older than `position_history_days` days,
//!    are deleted at most `purge_batch_rows` per statement with the dialect's purge statement
//!    (oldest `id` first), with a [`PURGE_PAUSE`] between statements so that inserts get the
//!    database in between. `0` days keeps a table forever; `audit_days = 0` is the default, so
//!    audit rows are never deleted unless a positive value is configured. The other position
//!    tables (fills, FIFO matches, latest PnL, marks, end-of-day lots) are never deleted.
//! 3. **Space**, SQLite only: after rows were deleted, free pages are given back to the file
//!    system [`VACUUM_STEP_PAGES`] at a time (`PRAGMA incremental_vacuum`), with the same pause
//!    between steps. MySQL (InnoDB) reuses freed space by itself.
//!
//! A pass stops early when the database stops being ready or the service stops; a failure is
//! logged and the next interval tries again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, Utc};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{debug, info, warn};

use crate::config::RetentionConfig;
use crate::db::pool::{now_us, PoolHandle};
use crate::log::spool::Spool;
use crate::log::{stopped, Stores};
use crate::metrics::DataMetrics;
use crate::store::StoreError;

/// Pause between two purge statements and between two vacuum steps.
pub const PURGE_PAUSE: Duration = Duration::from_millis(50);
/// Free pages given back per `PRAGMA incremental_vacuum` step (4 MiB with 4 KiB pages).
pub const VACUUM_STEP_PAGES: u32 = 1_000;
/// Upper bound on vacuum steps per pass.
pub const VACUUM_MAX_STEPS: u32 = 10_000;
/// Longest wait for the first pass after startup.
pub const FIRST_PASS_DELAY: Duration = Duration::from_secs(60);

const DAY_US: i64 = 86_400_000_000;

/// `[retention]` settings in the form the task uses.
#[derive(Debug, Clone)]
pub struct RetentionSettings {
    /// `log_days`; 0 keeps every row.
    pub log_days: u32,
    /// `audit_days`; 0 keeps every row.
    pub audit_days: u32,
    /// `dead_letter_days`; 0 keeps every file.
    pub dead_letter_days: u32,
    /// `position_history_days`; 0 keeps every sample.
    pub position_history_days: u32,
    /// `purge_interval_ms`
    pub interval: Duration,
    /// `purge_batch_rows`
    pub batch_rows: u32,
    /// Pause between statements.
    pub pause: Duration,
}

impl From<&RetentionConfig> for RetentionSettings {
    fn from(cfg: &RetentionConfig) -> Self {
        Self {
            log_days: cfg.log_days,
            audit_days: cfg.audit_days,
            dead_letter_days: cfg.dead_letter_days,
            position_history_days: cfg.position_history_days,
            interval: Duration::from_millis(cfg.purge_interval_ms.max(1)),
            batch_rows: cfg.purge_batch_rows.max(1),
            pause: PURGE_PAUSE,
        }
    }
}

/// Table a purge works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Table {
    Log,
    Audit,
    PositionHistory,
}

impl Table {
    const fn name(self) -> &'static str {
        match self {
            Table::Log => "log_event",
            Table::Audit => "audit_event",
            Table::PositionHistory => "position_pnl_history",
        }
    }
}

/// What one pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassReport {
    /// `log_event` rows deleted.
    pub log_purged: u64,
    /// `audit_event` rows deleted.
    pub audit_purged: u64,
    /// `position_pnl_history` rows deleted.
    pub position_history_purged: u64,
    /// Purge statements run.
    pub batches: u64,
    /// Longest purge statement.
    pub longest_batch: Duration,
    /// Whether a vacuum step ran.
    pub vacuumed: bool,
    /// Free pages given back.
    pub vacuum_pages: u64,
    /// Dead-letter directories and spool leftovers removed.
    pub files_removed: u64,
    /// Whether the row purge was skipped (or cut short) because the database was not ready.
    pub not_ready: bool,
    /// Failure that ended the pass early.
    pub failure: Option<String>,
}

/// The retention task.
pub struct Retention {
    settings: RetentionSettings,
    stores: Stores,
    db: Option<PoolHandle>,
    ready: watch::Receiver<bool>,
    dead_letter_root: PathBuf,
    spool: Option<Spool>,
    metrics: Arc<DataMetrics>,
}

impl Retention {
    /// Retention over `stores`. `db` gives the vacuum step its pool (`None`: no vacuum), `ready`
    /// is the database readiness signal, `dead_letter_root` is `{data_dir}/dead-letter`, and
    /// `spool` is swept for leftovers.
    pub fn new(
        settings: RetentionSettings,
        stores: Stores,
        db: Option<PoolHandle>,
        ready: watch::Receiver<bool>,
        dead_letter_root: PathBuf,
        spool: Option<Spool>,
        metrics: Arc<DataMetrics>,
    ) -> Self {
        Self {
            settings,
            stores,
            db,
            ready,
            dead_letter_root,
            spool,
            metrics,
        }
    }

    /// Run a pass every interval until `stop` turns `true`.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        let s = &self.settings;
        info!(
            "data.retention: start log.days={} audit.days={} position.history.days={} dead.letter.days={} interval.ms={} batch.rows={} pause.ms={}",
            s.log_days,
            s.audit_days,
            s.position_history_days,
            s.dead_letter_days,
            s.interval.as_millis(),
            s.batch_rows,
            s.pause.as_millis()
        );
        let first = Instant::now() + s.interval.min(FIRST_PASS_DELAY);
        let mut tick = tokio::time::interval_at(first, s.interval);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stopped(&mut stop) => break,
            }
            self.pass(&mut stop).await;
        }
        info!("data.retention: stop {}", self.metrics.retention_summary());
    }

    /// One pass (see the module documentation).
    pub async fn pass(&self, stop: &mut watch::Receiver<bool>) -> PassReport {
        let began = Instant::now();
        DataMetrics::inc(&self.metrics.retention_runs);
        let mut report = PassReport {
            files_removed: self.sweep_files().await,
            ..PassReport::default()
        };
        DataMetrics::add(&self.metrics.retention_files_removed, report.files_removed);
        let now = now_us();
        let tables = [
            (Table::Log, self.settings.log_days),
            (Table::Audit, self.settings.audit_days),
            (Table::PositionHistory, self.settings.position_history_days),
        ];
        for (table, days) in tables {
            if days == 0 {
                continue;
            }
            if !*self.ready.borrow() {
                report.not_ready = true;
                break;
            }
            let cutoff = now.saturating_sub(i64::from(days).saturating_mul(DAY_US));
            if let Err(e) = self.purge(table, cutoff, stop, &mut report).await {
                DataMetrics::inc(&self.metrics.retention_failures);
                warn!(
                    "data.retention: purge.failed table={} err=\"{e}\" hint=\"retried at the next interval\"",
                    table.name()
                );
                report.failure = Some(e.to_string());
                break;
            }
        }
        if report.not_ready {
            DataMetrics::inc(&self.metrics.retention_skipped);
        }
        let purged = report.log_purged + report.audit_purged + report.position_history_purged;
        if purged > 0 {
            self.reclaim(stop, &mut report).await;
        }
        let worked = purged + report.files_removed + report.vacuum_pages > 0;
        let line = format!(
            "log.purged={} audit.purged={} position.history.purged={} batches={} batch.max.ms={} vacuum={} vacuum.pages={} files.removed={} not.ready={} e.ms={}",
            report.log_purged,
            report.audit_purged,
            report.position_history_purged,
            report.batches,
            report.longest_batch.as_millis(),
            report.vacuumed,
            report.vacuum_pages,
            report.files_removed,
            report.not_ready,
            began.elapsed().as_millis()
        );
        if worked {
            info!("data.retention: pass {line}");
        } else {
            debug!("data.retention: pass {line}");
        }
        report
    }

    /// Delete rows of `table` older than `cutoff_us`, one batch at a time.
    async fn purge(
        &self,
        table: Table,
        cutoff_us: i64,
        stop: &mut watch::Receiver<bool>,
        report: &mut PassReport,
    ) -> Result<(), StoreError> {
        let limit = self.settings.batch_rows;
        loop {
            if *stop.borrow() {
                return Ok(());
            }
            if !*self.ready.borrow() {
                report.not_ready = true;
                return Ok(());
            }
            let began = Instant::now();
            let n = match table {
                Table::Log => self.stores.log.purge_before(cutoff_us, limit).await?,
                Table::Audit => self.stores.audit.purge_before(cutoff_us, limit).await?,
                Table::PositionHistory => self.stores.position.purge_history_before(cutoff_us, limit).await?,
            };
            let elapsed = began.elapsed();
            report.batches += 1;
            report.longest_batch = report.longest_batch.max(elapsed);
            self.metrics.record_purge_batch(elapsed);
            match table {
                Table::Log => {
                    report.log_purged += n;
                    DataMetrics::add(&self.metrics.retention_log_purged, n);
                }
                Table::Audit => {
                    report.audit_purged += n;
                    DataMetrics::add(&self.metrics.retention_audit_purged, n);
                }
                Table::PositionHistory => {
                    report.position_history_purged += n;
                    DataMetrics::add(&self.metrics.retention_position_history_purged, n);
                }
            }
            if n < u64::from(limit) {
                return Ok(());
            }
            tokio::select! {
                _ = tokio::time::sleep(self.settings.pause) => {}
                _ = stopped(stop) => return Ok(()),
            }
        }
    }

    /// Give free pages back to the file system, a step at a time, where the backend needs it.
    async fn reclaim(&self, stop: &mut watch::Receiver<bool>, report: &mut PassReport) {
        let Some(pool) = self.db.as_ref().and_then(PoolHandle::get) else {
            return;
        };
        for _ in 0..VACUUM_MAX_STEPS {
            if *stop.borrow() || !*self.ready.borrow() {
                return;
            }
            let free = match pool.free_pages().await {
                Ok(Some(free)) => free,
                Ok(None) => {
                    return;
                }
                Err(e) => {
                    warn!("data.retention: vacuum.failed err=\"{e}\"");
                    return;
                }
            };
            if free <= 0 {
                break;
            }
            if let Err(e) = pool.reclaim_pages(VACUUM_STEP_PAGES).await {
                warn!("data.retention: vacuum.failed err=\"{e}\"");
                break;
            }
            let pages = (free as u64).min(u64::from(VACUUM_STEP_PAGES));
            report.vacuumed = true;
            report.vacuum_pages += pages;
            DataMetrics::add(&self.metrics.retention_vacuum_pages, pages);
            tokio::select! {
                _ = tokio::time::sleep(self.settings.pause) => {}
                _ = stopped(stop) => break,
            }
        }
        if report.vacuumed {
            DataMetrics::inc(&self.metrics.retention_vacuum_runs);
        }
    }

    /// Remove old dead-letter directories and spool leftovers; returns how many were removed.
    async fn sweep_files(&self) -> u64 {
        let root = self.dead_letter_root.clone();
        let days = self.settings.dead_letter_days;
        let spool = self.spool.clone();
        let today = Utc::now().date_naive();
        tokio::task::spawn_blocking(move || {
            let mut removed = if days > 0 {
                remove_old_date_dirs(&root, today, days)
            } else {
                0
            };
            if let Some(spool) = spool {
                removed += spool.sweep();
            }
            removed
        })
        .await
        .unwrap_or(0)
    }
}

/// Remove the `YYYYMMDD` directories under `root` dated more than `days` days before `today`;
/// other entries are left alone. Returns how many were removed.
pub fn remove_old_date_dirs(root: &Path, today: NaiveDate, days: u32) -> u64 {
    let Some(cutoff) = today.checked_sub_days(chrono::Days::new(u64::from(days))) else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(date) = NaiveDate::parse_from_str(&name, "%Y%m%d") else {
            continue;
        };
        if name.len() != 8 || date >= cutoff || !entry.path().is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => {
                removed += 1;
                info!(
                    "data.retention: dead.letter.removed dir=\"{}\" keep.days={days}",
                    entry.path().display()
                );
            }
            Err(e) => {
                warn!(
                    "data.retention: dead.letter.remove.failed dir=\"{}\" err=\"{e}\"",
                    entry.path().display()
                );
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use kunlun_common::data_log::LogLevel;

    use super::*;
    use crate::store::audit::AuditRow;
    use crate::store::log::LogRow;
    use crate::store::memory::{FaultMode, FaultyStore, MemoryStore};

    fn log_row(seq: u64, ts_us: i64) -> LogRow {
        LogRow {
            boot_id: 3,
            seq,
            ts_us,
            received_us: ts_us,
            service: "account".into(),
            instance_id: None,
            source: "account_order".into(),
            level: LogLevel::Info,
            text: format!("event {seq}"),
            context: None,
            truncated: false,
            full_account: None,
            session_id: None,
            order_id: None,
        }
    }

    fn audit_row(seq: u64, ts_us: i64) -> AuditRow {
        AuditRow {
            boot_id: 3,
            seq,
            ts_us,
            received_us: ts_us,
            service: "account".into(),
            kind: "login".into(),
            full_account: None,
            session_id: None,
            order_id: None,
            detail_json: None,
        }
    }

    fn settings(log_days: u32, audit_days: u32, batch_rows: u32) -> RetentionSettings {
        RetentionSettings {
            log_days,
            audit_days,
            dead_letter_days: 0,
            position_history_days: 0,
            interval: Duration::from_secs(3_600),
            batch_rows,
            pause: Duration::from_millis(1),
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        store: Arc<FaultyStore<MemoryStore>>,
        ready: watch::Sender<bool>,
        stop: watch::Sender<bool>,
        metrics: Arc<DataMetrics>,
    }

    impl Fixture {
        async fn new(old: u64, fresh: u64) -> Self {
            let store = Arc::new(FaultyStore::new(Arc::new(MemoryStore::new(true))));
            let now = now_us();
            let old_ts = now - 40 * DAY_US;
            let logs: Vec<LogRow> = (1..=old)
                .map(|s| log_row(s, old_ts + s as i64))
                .chain((old + 1..=old + fresh).map(|s| log_row(s, now)))
                .collect();
            crate::store::log::LogStore::insert_batch(store.as_ref(), &logs)
                .await
                .unwrap();
            let audits = vec![audit_row(1, old_ts - 400 * DAY_US), audit_row(2, now)];
            crate::store::audit::AuditStore::insert_batch(store.as_ref(), &audits)
                .await
                .unwrap();
            Self {
                dir: tempfile::tempdir().unwrap(),
                store,
                ready: watch::channel(true).0,
                stop: watch::channel(false).0,
                metrics: Arc::new(DataMetrics::default()),
            }
        }

        fn retention(&self, settings: RetentionSettings) -> Retention {
            Retention::new(
                settings,
                Stores::shared(self.store.clone()),
                None,
                self.ready.subscribe(),
                self.dir.path().join("dead-letter"),
                None,
                self.metrics.clone(),
            )
        }
    }

    #[tokio::test]
    async fn old_log_rows_are_purged_in_batches_and_audit_rows_kept() {
        let f = Fixture::new(2_500, 100).await;
        let report = f.retention(settings(30, 0, 1_000)).pass(&mut f.stop.subscribe()).await;
        assert_eq!(report.log_purged, 2_500);
        assert_eq!(report.audit_purged, 0);
        assert_eq!(report.batches, 3, "1,000 + 1,000 + 500");
        assert!(!report.not_ready && report.failure.is_none());
        assert!(!report.vacuumed, "no pool, no vacuum");
        assert_eq!(f.store.inner().log_count(), 100);
        assert_eq!(f.store.inner().audit_count(), 2, "audit_days = 0 keeps every audit row");
        assert_eq!(DataMetrics::get(&f.metrics.retention_log_purged), 2_500);
        assert_eq!(DataMetrics::get(&f.metrics.retention_purge_batches), 3);
        assert_eq!(DataMetrics::get(&f.metrics.retention_runs), 1);

        // A positive audit_days purges audit rows too.
        let report = f
            .retention(settings(30, 365, 1_000))
            .pass(&mut f.stop.subscribe())
            .await;
        assert_eq!((report.log_purged, report.audit_purged), (0, 1));
        assert_eq!(f.store.inner().audit_count(), 1);
        // log_days = 0 keeps every log row.
        let f = Fixture::new(10, 0).await;
        let report = f.retention(settings(0, 0, 1_000)).pass(&mut f.stop.subscribe()).await;
        assert_eq!((report.log_purged, report.batches), (0, 0));
        assert_eq!(f.store.inner().log_count(), 10);
    }

    #[tokio::test]
    async fn only_old_position_history_samples_are_purged() {
        use crate::store::position::PositionStore;
        let f = Fixture::new(0, 0).await;
        let now = now_us();
        let mut rows = crate::store::position::test_rows(3, 1);
        let sample = rows.history.remove(0);
        let mut history = Vec::new();
        for (i, as_of) in [
            now - 100 * DAY_US,
            now - 95 * DAY_US,
            now - 91 * DAY_US,
            now - 10 * DAY_US,
            now,
        ]
        .into_iter()
        .enumerate()
        {
            let mut h = sample.clone();
            h.record.as_of_us = as_of + i as i64;
            history.push(h);
        }
        rows.history = history;
        let store = f.store.inner();
        store.insert_fills(&rows.fills).await.unwrap();
        store.upsert_pnl(&rows.pnl).await.unwrap();
        store.insert_history(&rows.history).await.unwrap();
        store.upsert_marks(&rows.marks).await.unwrap();
        store.insert_lots(&rows.lots).await.unwrap();
        store.insert_matches(&rows.matches).await.unwrap();
        store.insert_target_events(&rows.target_events).await.unwrap();

        // position_history_days = 0 keeps every sample.
        let report = f.retention(settings(0, 0, 2)).pass(&mut f.stop.subscribe()).await;
        assert_eq!(report.position_history_purged, 0);
        let mut s = settings(0, 0, 2);
        s.position_history_days = 90;
        let report = f.retention(s).pass(&mut f.stop.subscribe()).await;
        assert_eq!(report.position_history_purged, 3);
        assert_eq!(report.batches, 2, "two rows per statement: 2 + 1");
        let left = store.position_rows();
        assert_eq!(left.history.len(), 2);
        assert!(left.history.iter().all(|h| h.record.as_of_us >= now - 10 * DAY_US));
        assert_eq!(
            (
                left.fills.len(),
                left.matches.len(),
                left.pnl.len(),
                left.marks.len(),
                left.lots.len(),
                left.target_events.len()
            ),
            (1, 1, 1, 1, 1, 1),
            "other position tables are never purged"
        );
        assert_eq!(DataMetrics::get(&f.metrics.retention_position_history_purged), 3);
    }

    #[tokio::test]
    async fn nothing_is_purged_while_the_database_is_not_ready() {
        let f = Fixture::new(50, 0).await;
        f.ready.send_replace(false);
        let calls = f.store.calls();
        let report = f.retention(settings(30, 30, 10)).pass(&mut f.stop.subscribe()).await;
        assert!(report.not_ready);
        assert_eq!(report.batches, 0);
        assert_eq!(f.store.calls(), calls, "no purge statement while not ready");
        assert_eq!(f.store.inner().log_count(), 50);
        assert_eq!(DataMetrics::get(&f.metrics.retention_skipped), 1);
    }

    #[tokio::test]
    async fn a_failure_ends_the_pass_and_is_counted() {
        let f = Fixture::new(50, 0).await;
        f.store.set_mode(FaultMode::Transient);
        let report = f.retention(settings(30, 30, 10)).pass(&mut f.stop.subscribe()).await;
        assert!(report.failure.as_deref().unwrap().contains("injected fault"));
        assert_eq!(report.batches, 0);
        assert_eq!(DataMetrics::get(&f.metrics.retention_failures), 1);
        f.store.set_mode(FaultMode::Healthy);
        let report = f.retention(settings(30, 30, 10)).pass(&mut f.stop.subscribe()).await;
        assert_eq!(report.log_purged, 50);
    }

    #[tokio::test]
    async fn the_task_runs_passes_on_its_interval_and_stops() {
        let f = Fixture::new(30, 0).await;
        let mut s = settings(30, 0, 10);
        s.interval = Duration::from_millis(50);
        let task = tokio::spawn(f.retention(s).run(f.stop.subscribe()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while f.store.inner().log_count() > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(DataMetrics::get(&f.metrics.retention_runs) >= 2);
        f.stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn old_dead_letter_directories_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dead-letter");
        for name in ["20260901", "20260929", "20260930", "20261030", "notes", "2026093"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("data-deadletter.jsonl"), b"{}\n").unwrap();
        }
        std::fs::write(root.join("20200101"), b"a file, not a directory").unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        assert_eq!(remove_old_date_dirs(&root, today, 30), 2);
        let mut left: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, vec!["20200101", "2026093", "20260930", "20261030", "notes"]);
        assert_eq!(remove_old_date_dirs(&dir.path().join("absent"), today, 30), 0);
    }
}
