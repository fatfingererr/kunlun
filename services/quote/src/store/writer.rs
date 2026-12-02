//! The writer task: the only task that writes to the store.
//!
//! Writes arrive on a bounded queue ([`super::Store::write`] never waits) and are applied in
//! arrival order. Where they go depends on the mode:
//!
//! | Mode | Writes go to | Leaves the mode when |
//! |---|---|---|
//! | `sqlite` | the local SQLite file (no buffer: a failing write is retried until it succeeds) | never |
//! | `mysql` | MySQL | a write keeps failing, or gets no answer, for `[database.buffer] buffer_after_ms` → `buffer` |
//! | `buffer` | the local buffer file (created on first use, same schema as SQLite) | the supervisor reports MySQL ready again → `replay` |
//! | `replay` | the buffer; meanwhile the buffer is copied to MySQL in chunks | the buffer is empty → `mysql`; MySQL fails again → `buffer` |
//!
//! The replay copies tombstones, subscriptions, subscribers, the trading calendar's rows, bars
//! and fetch-log rows, oldest first, with the same statements as direct writes (a row never
//! replaces a newer one, a tombstone only deletes a subscription written before it, a calendar
//! row already in MySQL is skipped), and deletes each copied row from the buffer afterwards. A replay cut off midway is simply repeated. A row that MySQL refuses
//! for good is logged and dropped so that one bad row cannot hold the replay. When the replay
//! is done the buffer's free pages go back to the file system.
//!
//! While the buffer is larger than `[database.buffer] max_mb`, fetch-log rows are dropped
//! (counted) and the ones already buffered are deleted; bars, subscriptions and the calendar's
//! rows are always buffered. Buffering longer than `alert_after_ms` logs one error. A purge only runs against
//! the primary; while buffering it waits for the next day.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kunlun_db::dialect::Dialect;
use kunlun_db::errors::{classify, ErrorClass};
use kunlun_db::pool::DbPool;
use sqlx::AnyConnection;
use tokio::sync::{mpsc, watch};
use tracing::{debug, error, info, warn};

use super::rows::{
    BarRow, CalendarFetchRow, CalendarOverrideRow, CalendarRevisionRow, FetchLogRow, SubRow, SubscriberRow, Tombstone,
    WriteOp,
};
use super::sql;
use super::{Primary, StoreMode, StoreState};
use crate::metrics::QuoteMetrics;

/// Rows copied per table and step of a replay.
pub const REPLAY_CHUNK: i64 = 500;
/// Rows deleted per statement of a purge.
pub const PURGE_BATCH: i64 = 10_000;
/// Longest pause between two attempts of a failing write.
const RETRY_MAX: Duration = Duration::from_secs(1);
/// First pause after a failing write.
const RETRY_MIN: Duration = Duration::from_millis(100);
/// Interval of the mode checks.
const TICK: Duration = Duration::from_millis(250);
/// Interval of the buffer size refresh.
const STATS_EVERY: Duration = Duration::from_secs(5);
/// Interval between two logs of the same kind of write failure.
const FAILURE_RELOG: Duration = Duration::from_secs(30);

/// Timing and size settings of the writer.
#[derive(Debug, Clone, Copy)]
pub struct WriterSettings {
    /// How long a primary write may keep failing before the buffer takes over.
    pub buffer_after: Duration,
    /// Size above which fetch-log rows are no longer buffered (bytes).
    pub max_buffer_bytes: u64,
    /// Buffering longer than this logs one error.
    pub alert_after: Duration,
}

/// The local buffer file of a MySQL primary (created and migrated on first use), and the size of
/// a SQLite database.
pub use kunlun_db::buffer::{file_bytes, BufferDb};

/// Why a write did not happen.
#[derive(Debug)]
enum Failure {
    /// Retry later.
    Transient(String),
    /// Retrying cannot help; the write is given up.
    Permanent(String),
}

impl From<sqlx::Error> for Failure {
    fn from(e: sqlx::Error) -> Self {
        match classify(&e) {
            ErrorClass::Transient => Failure::Transient(e.to_string()),
            ErrorClass::Permanent => Failure::Permanent(e.to_string()),
        }
    }
}

/// Rows of one replay step.
enum Batch {
    Tombstones(Vec<Tombstone>),
    Subs(Vec<SubRow>),
    Subscribers(Vec<SubscriberRow>),
    CalendarRevisions(Vec<CalendarRevisionRow>),
    CalendarOverrides(Vec<CalendarOverrideRow>),
    CalendarFetches(Vec<CalendarFetchRow>),
    Bars(Vec<BarRow>),
    FetchLog(Vec<(i64, FetchLogRow)>),
}

impl Batch {
    fn len(&self) -> usize {
        match self {
            Batch::Tombstones(v) => v.len(),
            Batch::Subs(v) => v.len(),
            Batch::Subscribers(v) => v.len(),
            Batch::CalendarRevisions(v) => v.len(),
            Batch::CalendarOverrides(v) => v.len(),
            Batch::CalendarFetches(v) => v.len(),
            Batch::Bars(v) => v.len(),
            Batch::FetchLog(v) => v.len(),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Batch::Tombstones(_) => "tombstone",
            Batch::Subs(_) => "subscription",
            Batch::Subscribers(_) => "subscriber",
            Batch::CalendarRevisions(_) => "calendar_revision",
            Batch::CalendarOverrides(_) => "calendar_override",
            Batch::CalendarFetches(_) => "calendar_fetch",
            Batch::Bars(_) => "bar",
            Batch::FetchLog(_) => "fetch_log",
        }
    }

    /// Apply row `i` to the primary.
    async fn apply(&self, i: usize, c: &mut AnyConnection, d: &dyn Dialect) -> Result<u64, sqlx::Error> {
        match self {
            Batch::Tombstones(v) => sql::delete_subscription_before(c, &v[i]).await,
            Batch::Subs(v) => sql::upsert_subscription(c, d, &v[i]).await,
            Batch::Subscribers(v) => sql::upsert_subscriber(c, d, &v[i]).await,
            Batch::CalendarRevisions(v) => sql::insert_calendar_revision(c, d, &v[i]).await,
            Batch::CalendarOverrides(v) => sql::insert_calendar_override(c, d, &v[i]).await,
            Batch::CalendarFetches(v) => sql::insert_calendar_fetch(c, d, &v[i]).await,
            Batch::Bars(v) => sql::upsert_bar(c, d, &v[i]).await,
            Batch::FetchLog(v) => sql::insert_fetch_log(c, &v[i].1).await,
        }
    }

    /// Delete row `i` from the buffer.
    async fn forget(&self, i: usize, c: &mut AnyConnection) -> Result<u64, sqlx::Error> {
        match self {
            Batch::Tombstones(v) => sql::delete_tombstone_replayed(c, &v[i]).await,
            Batch::Subs(v) => sql::delete_subscription_replayed(c, &v[i]).await,
            Batch::Subscribers(v) => sql::delete_subscriber_replayed(c, &v[i]).await,
            Batch::CalendarRevisions(v) => sql::delete_calendar_revision(c, &v[i]).await,
            Batch::CalendarOverrides(v) => sql::delete_calendar_override(c, &v[i]).await,
            Batch::CalendarFetches(v) => sql::delete_calendar_fetch(c, &v[i]).await,
            Batch::Bars(v) => sql::delete_bar_replayed(c, &v[i]).await,
            Batch::FetchLog(v) => sql::delete_fetch_log(c, v[i].0).await,
        }
    }
}

/// The writer task's state.
pub struct Writer {
    pub(super) rx: mpsc::Receiver<WriteOp>,
    pub(super) primary: Primary,
    pub(super) buffer: Option<BufferDb>,
    pub(super) buffer_tx: watch::Sender<Option<DbPool>>,
    pub(super) state: Arc<StoreState>,
    pub(super) settings: WriterSettings,
    pub(super) metrics: Arc<QuoteMetrics>,
    failing_since: Option<Instant>,
    buffering_since: Option<Instant>,
    replay_started: Option<(Instant, u64)>,
    alerted: bool,
    fetch_log_dropping: bool,
    stats_at: Option<Instant>,
    last_failure_log: Option<(Instant, &'static str)>,
}

impl Writer {
    pub(super) fn new(
        rx: mpsc::Receiver<WriteOp>,
        primary: Primary,
        buffer: Option<BufferDb>,
        buffer_tx: watch::Sender<Option<DbPool>>,
        state: Arc<StoreState>,
        settings: WriterSettings,
        metrics: Arc<QuoteMetrics>,
    ) -> Self {
        let buffering_since = matches!(state.mode(), StoreMode::Buffer).then(Instant::now);
        Self {
            rx,
            primary,
            buffer,
            buffer_tx,
            state,
            settings,
            metrics,
            failing_since: None,
            buffering_since,
            replay_started: None,
            alerted: false,
            fetch_log_dropping: false,
            stats_at: None,
            last_failure_log: None,
        }
    }

    /// Apply writes until every sender is gone.
    pub async fn run(mut self) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let replaying = self.state.mode() == StoreMode::Replay;
            tokio::select! {
                biased;
                op = self.rx.recv() => match op {
                    Some(op) => {
                        self.state.dequeued();
                        self.handle(op).await;
                    }
                    None => break,
                },
                _ = tick.tick() => self.maintain().await,
                () = std::future::ready(()), if replaying => self.replay_step().await,
            }
        }
        debug!("quote.db: writer.stop mode={}", self.state.mode().as_str());
    }

    fn log_failure(&mut self, what: &'static str, e: &str) {
        let due = match self.last_failure_log {
            Some((at, kind)) => kind != what || at.elapsed() >= FAILURE_RELOG,
            None => true,
        };
        if due {
            warn!(
                "quote.db: {what}.failed mode={} err=\"{}\"",
                self.state.mode().as_str(),
                e.replace('"', "'")
            );
            self.last_failure_log = Some((Instant::now(), what));
        }
    }

    async fn handle(&mut self, op: WriteOp) {
        if let WriteOp::Flush(tx) = op {
            let _ = tx.send(());
            return;
        }
        let kind = op.kind();
        let mut delay = RETRY_MIN;
        loop {
            let to_buffer = matches!(self.state.mode(), StoreMode::Buffer | StoreMode::Replay);
            let attempt = Instant::now();
            let result = if to_buffer {
                self.write_buffer(&op).await
            } else if matches!(op, WriteOp::Purge { .. }) {
                self.write_primary(&op).await
            } else {
                // A write that hangs (a connection gone silent) counts as failed after
                // `buffer_after`, so that the buffer takes over.
                let limit = self.settings.buffer_after.max(RETRY_MAX);
                match tokio::time::timeout(limit, self.write_primary(&op)).await {
                    Ok(r) => r,
                    Err(_) => Err(Failure::Transient(format!("no answer within {} ms", limit.as_millis()))),
                }
            };
            match result {
                Ok(()) => {
                    self.metrics
                        .db_writes
                        .inc(&[("kind", kind), ("target", if to_buffer { "buffer" } else { "primary" })]);
                    if !to_buffer && self.failing_since.take().is_some() {
                        self.state.set_reason(None);
                    }
                    return;
                }
                Err(Failure::Permanent(e)) => {
                    self.metrics.db_write_errors.inc(&[("class", "permanent")]);
                    self.metrics.db_dropped.inc(&[("kind", kind)]);
                    error!(
                        "quote.db: write.rejected kind={kind} mode={} err=\"{}\" hint=\"the write is given up\"",
                        self.state.mode().as_str(),
                        e.replace('"', "'")
                    );
                    return;
                }
                Err(Failure::Transient(e)) => {
                    self.metrics.db_write_errors.inc(&[("class", "transient")]);
                    self.state.set_reason(Some(e.clone()));
                    self.log_failure(if to_buffer { "buffer.write" } else { "write" }, &e);
                    if !to_buffer {
                        let since = *self.failing_since.get_or_insert(attempt);
                        if self.buffer.is_some()
                            && since.elapsed() >= self.settings.buffer_after
                            && self.enter_buffer(&e).await
                        {
                            continue;
                        }
                    }
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(RETRY_MAX);
                }
            }
        }
    }

    /// Switch to the buffer; `false` when the buffer cannot be opened (the write keeps retrying
    /// against the primary).
    async fn enter_buffer(&mut self, reason: &str) -> bool {
        let Some(buf) = self.buffer.as_mut() else {
            return false;
        };
        match buf.open().await {
            Ok(pool) => {
                self.buffer_tx.send_replace(Some(pool));
                self.state.set_mode(StoreMode::Buffer, Some(reason.to_string()));
                self.buffering_since = Some(Instant::now());
                self.alerted = false;
                self.failing_since = None;
                warn!(
                    "quote.db: buffer.start path=\"{}\" after.ms={} reason=\"{}\" hint=\"pushes go on; writes are kept locally and replayed when MySQL is back\"",
                    buf.cfg.sqlite_path.display(),
                    self.settings.buffer_after.as_millis(),
                    reason.replace('"', "'")
                );
                true
            }
            Err(e) => {
                error!(
                    "quote.db: buffer.open.failed path=\"{}\" err=\"{}\"",
                    buf.cfg.sqlite_path.display(),
                    e.replace('"', "'")
                );
                false
            }
        }
    }

    async fn write_primary(&mut self, op: &WriteOp) -> Result<(), Failure> {
        let Some(pool) = self.primary.get() else {
            return Err(Failure::Transient("the primary database is not ready".into()));
        };
        let d = pool.dialect();
        match op {
            WriteOp::Subscriptions { upsert, remove, .. } => {
                let mut tx = pool.pool().begin().await?;
                for r in upsert {
                    sql::upsert_subscription(&mut tx, d, r).await?;
                }
                for s in remove {
                    let subscriber = op_subscriber(op);
                    sql::delete_subscription(&mut tx, subscriber, s.market, &s.symbol).await?;
                }
                tx.commit().await?;
            }
            WriteOp::Subscriber(r) => {
                let mut c = pool.pool().acquire().await?;
                sql::upsert_subscriber(&mut c, d, r).await?;
            }
            WriteOp::Bars(rows) => {
                let mut tx = pool.pool().begin().await?;
                for r in rows {
                    sql::upsert_bar(&mut tx, d, r).await?;
                }
                tx.commit().await?;
            }
            WriteOp::FetchLog(r) => {
                let mut c = pool.pool().acquire().await?;
                sql::insert_fetch_log(&mut c, r).await?;
            }
            WriteOp::CalendarFetch(_) | WriteOp::CalendarRevision(_) | WriteOp::CalendarOverride(_) => {
                let mut c = pool.pool().acquire().await?;
                write_calendar(&mut c, d, op).await?;
            }
            WriteOp::Purge {
                fetch_log_before_us,
                bars_before_us,
            } => {
                self.purge(&pool, *fetch_log_before_us, *bars_before_us).await?;
            }
            WriteOp::Flush(_) => {}
        }
        Ok(())
    }

    async fn purge(&self, pool: &DbPool, fetch_log_before_us: i64, bars_before_us: Option<i64>) -> Result<(), Failure> {
        let d = pool.dialect();
        let started = Instant::now();
        let mut c = pool.pool().acquire().await?;
        let mut fetch_log = 0;
        loop {
            let n = sql::purge_fetch_log(&mut c, d, fetch_log_before_us, PURGE_BATCH).await?;
            fetch_log += n;
            if n < PURGE_BATCH as u64 {
                break;
            }
        }
        let mut bars = 0;
        if let Some(cut) = bars_before_us {
            loop {
                let n = sql::purge_bars(&mut c, d, cut, PURGE_BATCH).await?;
                bars += n;
                if n < PURGE_BATCH as u64 {
                    break;
                }
            }
        }
        drop(c);
        if fetch_log + bars > 0 {
            if let Ok(Some(free)) = pool.free_pages().await {
                let _ = pool.reclaim_pages(u32::try_from(free).unwrap_or(u32::MAX)).await;
            }
        }
        info!(
            "quote.db: purge fetch_log={fetch_log} bars={bars} e.ms={}",
            started.elapsed().as_millis()
        );
        Ok(())
    }

    async fn buffer_pool(&mut self) -> Result<DbPool, Failure> {
        let Some(buf) = self.buffer.as_mut() else {
            return Err(Failure::Permanent("no buffer is configured".into()));
        };
        let pool = buf.open().await.map_err(Failure::Transient)?;
        if self.buffer_tx.borrow().is_none() {
            self.buffer_tx.send_replace(Some(pool.clone()));
        }
        Ok(pool)
    }

    async fn write_buffer(&mut self, op: &WriteOp) -> Result<(), Failure> {
        let pool = self.buffer_pool().await?;
        let d = pool.dialect();
        match op {
            WriteOp::Subscriptions {
                subscriber,
                upsert,
                remove,
                at_us,
            } => {
                let mut tx = pool.pool().begin().await?;
                for r in upsert {
                    sql::upsert_subscription(&mut tx, d, r).await?;
                    sql::delete_tombstone(&mut tx, &r.subscriber, r.market, &r.symbol).await?;
                }
                for s in remove {
                    sql::delete_subscription(&mut tx, subscriber, s.market, &s.symbol).await?;
                    let t = Tombstone {
                        subscriber: subscriber.clone(),
                        market: s.market,
                        symbol: s.symbol.clone(),
                        removed_us: *at_us,
                    };
                    sql::upsert_tombstone(&mut tx, d, &t).await?;
                }
                tx.commit().await?;
            }
            WriteOp::Subscriber(r) => {
                let mut c = pool.pool().acquire().await?;
                sql::upsert_subscriber(&mut c, d, r).await?;
            }
            WriteOp::Bars(rows) => {
                let mut tx = pool.pool().begin().await?;
                for r in rows {
                    sql::upsert_bar(&mut tx, d, r).await?;
                }
                tx.commit().await?;
            }
            WriteOp::FetchLog(r) => {
                if self.buffer_full(&pool).await {
                    self.metrics.db_dropped.inc(&[("kind", "fetch_log")]);
                    if !self.fetch_log_dropping {
                        self.fetch_log_dropping = true;
                        let mut c = pool.pool().acquire().await?;
                        let cleared = sql::clear_fetch_log(&mut c).await?;
                        warn!(
                            "quote.db: buffer.full max.mb={} cleared.fetch_log={cleared} hint=\"fetch-log rows are no longer buffered; bars and subscriptions still are\"",
                            self.settings.max_buffer_bytes / (1024 * 1024)
                        );
                    }
                    return Ok(());
                }
                let mut c = pool.pool().acquire().await?;
                sql::insert_fetch_log(&mut c, r).await?;
            }
            WriteOp::CalendarFetch(_) | WriteOp::CalendarRevision(_) | WriteOp::CalendarOverride(_) => {
                let mut c = pool.pool().acquire().await?;
                write_calendar(&mut c, d, op).await?;
            }
            WriteOp::Purge { .. } => {
                debug!(
                    "quote.db: purge.skipped mode={} hint=\"runs against the primary only\"",
                    self.state.mode().as_str()
                );
            }
            WriteOp::Flush(_) => {}
        }
        Ok(())
    }

    async fn buffer_full(&mut self, pool: &DbPool) -> bool {
        let bytes = file_bytes(pool).await.unwrap_or(0);
        self.state.set_buffer_bytes(bytes);
        bytes > self.settings.max_buffer_bytes
    }

    /// Mode transitions, the buffering alert, and the buffer statistics.
    async fn maintain(&mut self) {
        let mode = self.state.mode();
        match mode {
            StoreMode::Buffer => {
                if self.primary.get().is_some() {
                    self.refresh_stats(true).await;
                    let rows = self.state.buffer_rows();
                    info!("quote.db: primary.back buffered.rows={rows} hint=\"replaying the buffer\"");
                    self.state.set_mode(StoreMode::Replay, None);
                    self.replay_started = Some((Instant::now(), 0));
                } else if let Some(since) = self.buffering_since {
                    if !self.alerted && since.elapsed() >= self.settings.alert_after {
                        self.alerted = true;
                        error!(
                            "quote.db: buffer.long for.ms={} rows={} hint=\"MySQL has been unreachable for long; check the network path and the server\"",
                            since.elapsed().as_millis(),
                            self.state.buffer_rows()
                        );
                    }
                }
            }
            StoreMode::Mysql => {
                // Rows left in the buffer (from an earlier run, or a write that went there) are
                // replayed as soon as MySQL is ready.
                if self.buffer_tx.borrow().is_some() && self.primary.get().is_some() {
                    self.refresh_stats(false).await;
                    if self.state.buffer_rows() > 0 {
                        info!(
                            "quote.db: buffer.pending rows={} hint=\"replaying the buffer\"",
                            self.state.buffer_rows()
                        );
                        self.state.set_mode(StoreMode::Replay, None);
                        self.replay_started = Some((Instant::now(), 0));
                    }
                }
            }
            StoreMode::Replay | StoreMode::Sqlite => {}
        }
        if mode != StoreMode::Sqlite {
            self.refresh_stats(false).await;
        }
    }

    async fn refresh_stats(&mut self, now: bool) {
        if !now && self.stats_at.is_some_and(|at| at.elapsed() < STATS_EVERY) {
            return;
        }
        self.stats_at = Some(Instant::now());
        let pool = self.buffer_tx.borrow().clone();
        let Some(pool) = pool else {
            return;
        };
        let Ok(mut c) = pool.pool().acquire().await else {
            return;
        };
        let mut rows = 0;
        for t in sql::TABLES {
            rows += sql::count(&mut c, t).await.unwrap_or(0);
        }
        drop(c);
        self.state.set_buffer_rows(rows);
        if let Some(bytes) = file_bytes(&pool).await {
            self.state.set_buffer_bytes(bytes);
            if bytes <= self.settings.max_buffer_bytes {
                self.fetch_log_dropping = false;
            }
        }
    }

    /// Copy one chunk of one table from the buffer to the primary.
    async fn replay_step(&mut self) {
        let Some(primary) = self.primary.get() else {
            warn!("quote.db: replay.interrupted reason=\"the primary database is not ready\"");
            self.back_to_buffer("the primary database is not ready");
            return;
        };
        let buffer = self.buffer_tx.borrow().clone();
        let Some(buffer) = buffer else {
            self.state.set_mode(StoreMode::Mysql, None);
            return;
        };
        let batch = match next_batch(&buffer).await {
            Ok(Some(b)) => b,
            Ok(None) => {
                self.finish_replay(&buffer).await;
                return;
            }
            Err(e) => {
                self.log_failure("buffer.read", &e.to_string());
                tokio::time::sleep(RETRY_MIN).await;
                return;
            }
        };
        match self.replay_batch(&batch, &primary, &buffer).await {
            Ok(n) => {
                QuoteMetrics::add(&self.metrics.db_replayed, n as u64);
                if let Some((_, count)) = self.replay_started.as_mut() {
                    *count += n as u64;
                }
                self.state.add_buffer_rows(-(n as i64));
            }
            Err(Failure::Transient(e)) => {
                warn!(
                    "quote.db: replay.interrupted table={} err=\"{}\"",
                    batch.name(),
                    e.replace('"', "'")
                );
                self.back_to_buffer(&e);
            }
            Err(Failure::Permanent(e)) => {
                self.log_failure("buffer.forget", &e);
                tokio::time::sleep(RETRY_MIN).await;
            }
        }
    }

    fn back_to_buffer(&mut self, reason: &str) {
        self.state.set_mode(StoreMode::Buffer, Some(reason.to_string()));
        if self.buffering_since.is_none() {
            self.buffering_since = Some(Instant::now());
        }
    }

    /// Apply `batch` to the primary in one transaction (row by row when a row is refused), then
    /// delete it from the buffer; returns the rows copied.
    async fn replay_batch(&mut self, batch: &Batch, primary: &DbPool, buffer: &DbPool) -> Result<usize, Failure> {
        let d = primary.dialect();
        let mut tx = primary.pool().begin().await?;
        let mut refused = false;
        for i in 0..batch.len() {
            if let Err(e) = batch.apply(i, &mut tx, d).await {
                match classify(&e) {
                    ErrorClass::Transient => {
                        return Err(Failure::Transient(e.to_string()));
                    }
                    ErrorClass::Permanent => {
                        refused = true;
                        break;
                    }
                }
            }
        }
        if refused {
            drop(tx);
            let mut c = primary.pool().acquire().await?;
            for i in 0..batch.len() {
                if let Err(e) = batch.apply(i, &mut c, d).await {
                    match classify(&e) {
                        ErrorClass::Transient => {
                            return Err(Failure::Transient(e.to_string()));
                        }
                        ErrorClass::Permanent => {
                            self.metrics.db_dropped.inc(&[("kind", batch.name())]);
                            error!("quote.db: replay.rejected table={} err=\"{}\" hint=\"the row is dropped from the buffer\"", batch.name(), e.to_string().replace('"', "'"));
                        }
                    }
                }
            }
        } else {
            tx.commit().await?;
        }
        let mut btx = buffer.pool().begin().await?;
        for i in 0..batch.len() {
            batch.forget(i, &mut btx).await?;
        }
        btx.commit().await?;
        Ok(batch.len())
    }

    async fn finish_replay(&mut self, buffer: &DbPool) {
        let (elapsed, rows) = self
            .replay_started
            .take()
            .map_or((0, 0), |(at, n)| (at.elapsed().as_millis(), n));
        if let Ok(Some(free)) = buffer.free_pages().await {
            let _ = buffer.reclaim_pages(u32::try_from(free).unwrap_or(u32::MAX)).await;
        }
        self.state.set_buffer_rows(0);
        if let Some(bytes) = file_bytes(buffer).await {
            self.state.set_buffer_bytes(bytes);
        }
        self.state.set_mode(StoreMode::Mysql, None);
        self.buffering_since = None;
        self.alerted = false;
        self.fetch_log_dropping = false;
        info!("quote.db: replay.done rows={rows} e.ms={elapsed}");
    }
}

/// The subscriber of a subscriptions write.
fn op_subscriber(op: &WriteOp) -> &str {
    match op {
        WriteOp::Subscriptions { subscriber, .. } => subscriber,
        _ => "",
    }
}

/// Insert the calendar row of `op` (insert-ignore: a row already stored stays as it is).
async fn write_calendar(c: &mut AnyConnection, d: &dyn Dialect, op: &WriteOp) -> Result<(), sqlx::Error> {
    match op {
        WriteOp::CalendarFetch(r) => sql::insert_calendar_fetch(c, d, r).await?,
        WriteOp::CalendarRevision(r) => sql::insert_calendar_revision(c, d, r).await?,
        WriteOp::CalendarOverride(r) => sql::insert_calendar_override(c, d, r).await?,
        _ => 0,
    };
    Ok(())
}

/// The next chunk of the buffer to replay, tombstones first; `None` when the buffer is empty.
async fn next_batch(buffer: &DbPool) -> Result<Option<Batch>, sqlx::Error> {
    let mut c = buffer.pool().acquire().await?;
    let t = sql::tombstones_oldest(&mut c, REPLAY_CHUNK).await?;
    if !t.is_empty() {
        return Ok(Some(Batch::Tombstones(t)));
    }
    let s = sql::subscriptions_oldest(&mut c, REPLAY_CHUNK).await?;
    if !s.is_empty() {
        return Ok(Some(Batch::Subs(s)));
    }
    let s = sql::subscribers_oldest(&mut c, REPLAY_CHUNK).await?;
    if !s.is_empty() {
        return Ok(Some(Batch::Subscribers(s)));
    }
    let r = sql::calendar_revisions_oldest(&mut c, REPLAY_CHUNK).await?;
    if !r.is_empty() {
        return Ok(Some(Batch::CalendarRevisions(r)));
    }
    let o = sql::calendar_overrides_oldest(&mut c, REPLAY_CHUNK).await?;
    if !o.is_empty() {
        return Ok(Some(Batch::CalendarOverrides(o)));
    }
    let f = sql::calendar_fetches_oldest(&mut c, REPLAY_CHUNK).await?;
    if !f.is_empty() {
        return Ok(Some(Batch::CalendarFetches(f)));
    }
    let b = sql::bars_oldest(&mut c, REPLAY_CHUNK).await?;
    if !b.is_empty() {
        return Ok(Some(Batch::Bars(b)));
    }
    let f = sql::fetch_log_oldest(&mut c, REPLAY_CHUNK).await?;
    if !f.is_empty() {
        return Ok(Some(Batch::FetchLog(f)));
    }
    Ok(None)
}
