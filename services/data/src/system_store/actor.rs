//! The system store's task: the only task that writes the system domain. It handles one request
//! at a time, so write sets are applied in arrival order and every read sees whole write sets.
//!
//! ```text
//! starting ──(local SQLite primary opened)──────────────────────────────────────► sqlite
//!     │ (NAS ready, buffer empty) ──► direct ◄────────────────────────────┐
//!     │                                 │ NAS commit fails transiently,   │ buffer replayed and the
//!     │                                 │ times out, or the NAS is lost   │ storage check passed
//!     │ (NAS not ready in start_wait)   ▼                                 │
//!     └───────────────────────────► buffered ──(NAS probe answers)──► replaying
//!                                       ▲                                 │
//!                                       └──────(NAS fails again)──────────┘
//! ```
//!
//! | Mode | `open` raises the epoch in | `write` commits to | Reads |
//! |---|---|---|---|
//! | `starting` | — (`not_ready`) | — (`not_ready`) | `unavailable` |
//! | `sqlite` | the local file | the local file (`durable: sqlite`) | the local file |
//! | `direct` | the NAS | the NAS (`durable: nas`) | the NAS |
//! | `buffered` | the buffer | the buffer (`durable: buffer`) | the buffer (`complete = false`) |
//! | `replaying` | the buffer | the buffer; the replay copies it to the NAS between requests | the NAS merged with the buffer |
//!
//! # A write
//!
//! 1. Known write set (`write_set_uid` in the recent-write-set cache, or, when `prev_seq` is not
//!    the head, in the buffer or the primary) → `duplicate` with where it is stored, whatever the
//!    epoch: a resend after a timeout is never applied twice.
//! 2. `epoch` is not the writer epoch → 9201; `prev_seq` is not the head → 9202.
//! 3. The catalog rules of `kunlun-system-schema` → 9203.
//! 4. One transaction: the rows (deletes, upserts, inserts), the `system_write_set` record and the
//!    head row; in the buffer also the write set itself in `system_buffer_log` (for the replay)
//!    and the tombstones of deleted keys. The answer goes out only after the commit.
//!
//! A permanent database error is 9203 and nothing is written. A NAS commit that fails
//! transiently or gives no answer within `nas_write_timeout_ms` switches to `buffered` and the
//! same write set goes to the buffer; if the NAS did commit after all, the replay finds its uid
//! there and skips it.
//!
//! # Replay
//!
//! While buffered the NAS is probed every `probe_interval_ms`; once it answers the store replays
//! the buffer's write sets in sequence order, `replay_batch` whole write sets per NAS transaction,
//! skipping those the NAS already holds, raising the NAS head row. A transient failure goes back
//! to `buffered`. A write set the NAS refuses is never dropped: the replay stops, the storage
//! check is marked `mismatch`, and both are tried again after `check_retry_ms`. When the buffer
//! is replayed the storage check runs on the NAS (consecutive write sets, balanced postings, the
//! head row equal to the store's head and not behind the watermark); it passes → the buffer is
//! emptied, the watermark raised, mode `direct`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::data_query::system::SystemQueryResult;
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::digest_of;
use kunlun_common::manager::error::ManagerErrorCode;
use kunlun_common::system_store::{
    CheckState, Committed, DataStoreMode, Durability, NasState, NotReady, OpenOk, OpenReply, OpenRequest, Rejection,
    StoreRequest, WriteReply, WriteSet,
};
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_db::buffer::{BufferDb, Primary};
use kunlun_db::config::DatabaseConfig;
use kunlun_db::errors::{classify, ErrorClass};
use kunlun_db::migrate;
use kunlun_db::pool::{now_us, DbPool};
use kunlun_db::{DbBackend, DbTarget};
use kunlun_system_schema::{check_write_set, SCHEMA_VERSION};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

use super::query::{self, Sources};
use super::sql::{self, BufferStats, Buffered, Head, Target};
use super::status::SharedStatus;
use super::watermark::WatermarkFile;
use super::{Reply, Request, RequestKind, SystemStoreSettings, PEER_NOT_ALLOWED_TEXT};
use crate::log::intake::peer_allowed;
use crate::metrics::DataMetrics;

/// Interval of the mode checks.
const TICK: Duration = Duration::from_millis(250);
/// Write sets kept in the duplicate cache.
const DUP_CACHE: usize = 4_096;
/// Longest pause between attempts of a failing local write.
const RETRY_MAX: Duration = Duration::from_millis(500);

/// How the store's databases are opened.
pub enum OpenPlan {
    /// A local SQLite primary.
    Local {
        /// Target of the file.
        target: DbTarget,
        /// Its settings.
        cfg: DatabaseConfig,
    },
    /// The NAS primary with a local buffer.
    Nas {
        /// The NAS, kept by the connection supervisor (or given by a test).
        primary: Primary,
        /// The buffer file.
        buffer: BufferDb,
    },
}

/// What the opening found.
struct Opened {
    local: Option<DbPool>,
    buffer_db: Option<BufferDb>,
    buffer: Option<DbPool>,
    nas_ready: bool,
    nas_head: Option<Head>,
    head: Head,
    publication_head: u64,
    recent: Vec<(String, u64, Durability)>,
    stats: BufferStats,
}

/// Why a database step did not happen.
#[derive(Debug)]
enum Failure {
    /// Retry later (or switch to the buffer).
    Transient(String),
    /// Retrying cannot help.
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

impl Failure {
    fn text(&self) -> &str {
        match self {
            Failure::Transient(s) | Failure::Permanent(s) => s,
        }
    }
}

/// Recently committed write sets: uid → (`seq_to`, where it was committed).
#[derive(Debug, Default)]
struct DupCache {
    order: VecDeque<String>,
    map: HashMap<String, (u64, Durability)>,
}

impl DupCache {
    fn insert(&mut self, uid: String, seq_to: u64, durable: Durability) {
        if self.map.insert(uid.clone(), (seq_to, durable)).is_none() {
            self.order.push_back(uid);
            while self.order.len() > DUP_CACHE {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }

    fn get(&self, uid: &str) -> Option<(u64, Durability)> {
        self.map.get(uid).copied()
    }

    /// Record that the buffered write sets up to `seq` were replayed to the NAS.
    fn promote(&mut self, seq: u64) {
        for v in self.map.values_mut() {
            if v.1 == Durability::Buffer && v.0 <= seq {
                v.1 = Durability::Nas;
            }
        }
    }
}

/// The store's task.
pub struct Actor {
    s: SystemStoreSettings,
    rx: mpsc::Receiver<Request>,
    shared: Arc<SharedStatus>,
    metrics: Arc<DataMetrics>,
    fatal: watch::Sender<Option<String>>,
    plan: Option<OpenPlan>,
    nas: Option<Primary>,
    local: Option<DbPool>,
    buffer_db: Option<BufferDb>,
    buffer: Option<DbPool>,
    watermark: Option<WatermarkFile>,
    mode: DataStoreMode,
    nas_state: NasState,
    since_us: i64,
    reason: Option<String>,
    epoch: u64,
    head: u64,
    last_uid: Option<String>,
    publication_head: u64,
    dups: DupCache,
    stats: BufferStats,
    last_replay_us: Option<i64>,
    replayed_to_seq: Option<u64>,
    last_check: Option<CheckState>,
    next_probe: Instant,
    buffering_since: Option<Instant>,
    alerted: bool,
    replay_paused_until: Option<Instant>,
    replay_started: Option<(Instant, u64)>,
}

impl Actor {
    /// The task for `plan`, answering `rx`.
    pub fn new(
        s: SystemStoreSettings,
        plan: OpenPlan,
        rx: mpsc::Receiver<Request>,
        shared: Arc<SharedStatus>,
        metrics: Arc<DataMetrics>,
        fatal: watch::Sender<Option<String>>,
    ) -> Self {
        let nas = match &plan {
            OpenPlan::Nas { primary, .. } => Some(primary.clone()),
            OpenPlan::Local { .. } => None,
        };
        let watermark = nas.as_ref().map(|_| {
            WatermarkFile::load(&s.watermark_path).unwrap_or_else(|e| {
                error!(
                    "data.system: watermark.unreadable path=\"{}\" err=\"{e}\" hint=\"starting from zero; a restored NAS is not detected until the file is rewritten\"",
                    s.watermark_path.display()
                );
                WatermarkFile::zero(&s.watermark_path)
            })
        });
        Self {
            rx,
            shared,
            metrics,
            fatal,
            plan: Some(plan),
            nas_state: if nas.is_some() { NasState::Down } else { NasState::None },
            nas,
            local: None,
            buffer_db: None,
            buffer: None,
            watermark,
            mode: DataStoreMode::Starting,
            since_us: now_us(),
            reason: Some("opening the databases".into()),
            epoch: 0,
            head: 0,
            last_uid: None,
            publication_head: 0,
            dups: DupCache::default(),
            stats: BufferStats::default(),
            last_replay_us: None,
            replayed_to_seq: None,
            last_check: None,
            next_probe: Instant::now(),
            buffering_since: None,
            alerted: false,
            replay_paused_until: None,
            replay_started: None,
            s,
        }
    }

    /// Handle requests until `stop` turns `true` or every sender is gone; then close the pools.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let (open_tx, mut open_rx) = oneshot::channel();
        let plan = self.plan.take().expect("the plan is set at construction");
        tokio::spawn(open(
            plan,
            self.s.start_wait,
            self.s.probe_interval,
            self.shared.clone(),
            open_tx,
        ));
        let mut opening = true;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        self.publish();
        loop {
            let replay_now =
                self.mode == DataStoreMode::Replaying && self.replay_paused_until.is_none_or(|t| Instant::now() >= t);
            tokio::select! {
                biased;
                _ = async { let _ = stop.wait_for(|s| *s).await; } => break,
                r = &mut open_rx, if opening => {
                    opening = false;
                    match r {
                        Ok(Ok(o)) => self.opened(o).await,
                        Ok(Err(e)) => {
                            error!("data.system: open.failed err=\"{e}\" hint=\"stopping with exit code 6\"");
                            self.reason = Some(e.clone());
                            self.publish();
                            self.fatal.send_replace(Some(e));
                        }
                        Err(_) => warn!("data.system: open.abandoned"),
                    }
                }
                req = self.rx.recv() => match req {
                    Some(r) => self.handle(r).await,
                    None => break,
                },
                _ = tick.tick() => self.maintain().await,
                () = std::future::ready(()), if replay_now => self.replay_step().await,
            }
        }
        if let Some(p) = self.local.take() {
            p.close().await;
        }
        self.buffer = None;
        if let Some(mut b) = self.buffer_db.take() {
            b.close().await;
        }
        debug!("data.system: task.stop mode={}", mode_name(self.mode));
    }

    // ------------------------------------------------------------ state

    fn set_mode(&mut self, mode: DataStoreMode, reason: Option<String>) {
        if mode != self.mode {
            self.since_us = now_us();
        }
        self.mode = mode;
        self.reason = reason;
        self.publish();
    }

    fn publish(&self) {
        let (mode, nas, since, reason) = (self.mode, self.nas_state, self.since_us, self.reason.clone());
        let (epoch, head, ph, stats) = (self.epoch, self.head, self.publication_head, self.stats);
        let (last_replay_us, replayed_to_seq, last_check) =
            (self.last_replay_us, self.replayed_to_seq, self.last_check);
        self.shared.update(|s| {
            s.mode = mode;
            s.nas = nas;
            s.since_us = since;
            s.reason = reason;
            s.epoch = epoch;
            s.head_seq = head;
            s.publication_head = ph;
            s.buffer_sets = stats.sets;
            s.buffer_rows = stats.rows;
            s.buffer_oldest_us = stats.oldest_us;
            s.last_replay_us = last_replay_us;
            s.replayed_to_seq = replayed_to_seq;
            s.last_check = last_check;
        });
    }

    fn raise_watermark(&mut self, confirmed: u64) {
        let epoch = self.epoch;
        if let Some(w) = self.watermark.as_mut() {
            if let Err(e) = w.raise(confirmed, epoch, now_us()) {
                warn!(
                    "data.system: watermark.write.failed path=\"{}\" err=\"{e}\"",
                    w.path().display()
                );
            }
        }
    }

    async fn opened(&mut self, o: Opened) {
        let watermark = self.watermark.as_ref().map(WatermarkFile::get).unwrap_or_default();
        self.local = o.local;
        self.buffer_db = o.buffer_db;
        self.buffer = o.buffer;
        self.stats = o.stats;
        self.epoch = o.head.epoch.max(watermark.writer_epoch);
        self.head = o.head.head_seq;
        self.last_uid = o.head.last_write_set_uid;
        if !o.nas_ready && watermark.nas_confirmed_seq > self.head {
            // The NAS cannot be read and the buffer holds nothing newer than what the NAS
            // confirmed (it is emptied after every replay): the watermark is the head.
            self.head = watermark.nas_confirmed_seq;
            self.last_uid = None;
        }
        self.publication_head = o.publication_head;
        for (uid, seq_to, d) in o.recent {
            self.dups.insert(uid, seq_to, d);
        }
        let mode = if self.local.is_some() {
            DataStoreMode::Sqlite
        } else if !o.nas_ready {
            self.buffering_since = Some(Instant::now());
            self.next_probe = Instant::now() + self.s.probe_interval;
            DataStoreMode::Buffered
        } else if self.stats.entries > 0 {
            DataStoreMode::Replaying
        } else {
            DataStoreMode::Direct
        };
        self.nas_state = match mode {
            DataStoreMode::Sqlite => NasState::None,
            DataStoreMode::Buffered => NasState::Down,
            _ => NasState::Up,
        };
        let reason = (mode == DataStoreMode::Buffered).then(|| "the NAS did not answer at start".to_string());
        if mode == DataStoreMode::Direct {
            let stored = o.nas_head.as_ref().map_or(0, |h| h.head_seq);
            if stored < watermark.nas_confirmed_seq {
                self.last_check = Some(CheckState::Mismatch);
                error!(
                    "data.system: check.mismatch nas.head={stored} watermark={} hint=\"the NAS holds fewer write sets than it confirmed before; it was restored or lost data\"",
                    watermark.nas_confirmed_seq
                );
            } else {
                self.raise_watermark(stored);
            }
        }
        info!(
            "data.system: ready mode={} epoch={} head.seq={} publication.head={} buffer.sets={} buffer.rows={}",
            mode_name(mode),
            self.epoch,
            self.head,
            self.publication_head,
            self.stats.sets,
            self.stats.rows
        );
        if mode == DataStoreMode::Buffered {
            warn!("data.system: buffer.start reason=\"the NAS did not answer at start\" hint=\"write sets are kept in the buffer and replayed when the NAS is back\"");
        }
        self.set_mode(mode, reason);
    }

    // ------------------------------------------------------------ requests

    async fn handle(&mut self, req: Request) {
        let Request { kind, peer, reply } = req;
        if !peer_allowed(&self.s.allowed_peers, peer.ip()) {
            self.metrics.system_store.refused();
            warn!("data.system: peer.not_allowed peer=\"{peer}\"");
            reply.send(STATUS_ERR, PEER_NOT_ALLOWED_TEXT.as_bytes().to_vec()).await;
            return;
        }
        let (status, bytes) = match kind {
            RequestKind::Store(payload) => (STATUS_OK, self.store_request(&payload).await),
            RequestKind::Query(q) => {
                let (result, bytes) = self.query(&q).await;
                self.metrics.system_store.query(q.kind_name(), result);
                (STATUS_OK, bytes)
            }
        };
        reply.send(status, bytes).await;
    }

    async fn query(&mut self, q: &DataQuery) -> (SystemQueryResult, Vec<u8>) {
        if self.mode == DataStoreMode::Starting {
            return (
                SystemQueryResult::Unavailable,
                query::refusal(q, SystemQueryResult::Unavailable, "the system store is starting"),
            );
        }
        let src = self.sources();
        match tokio::time::timeout(self.s.query_timeout, query::answer(&src, q)).await {
            Ok(r) => r,
            Err(_) => (
                SystemQueryResult::Unavailable,
                query::refusal(q, SystemQueryResult::Unavailable, "the query timed out"),
            ),
        }
    }

    fn sources(&self) -> Sources {
        let (primary, buffer) = match self.mode {
            DataStoreMode::Sqlite => (self.local.clone(), None),
            DataStoreMode::Direct => (self.nas.as_ref().and_then(Primary::get), None),
            DataStoreMode::Buffered => (None, self.buffer.clone()),
            DataStoreMode::Replaying => (self.nas.as_ref().and_then(Primary::get), self.buffer.clone()),
            DataStoreMode::Starting => (None, None),
        };
        Sources {
            primary,
            buffer,
            head_seq: self.head,
        }
    }

    async fn store_request(&mut self, payload: &[u8]) -> Vec<u8> {
        if payload.len() > self.s.max_write_set_bytes {
            self.metrics.system_store.request("malformed", "rejected");
            let reason = format!(
                "request of {} bytes exceeds [system_store] max_write_set_bytes {}",
                payload.len(),
                self.s.max_write_set_bytes
            );
            return encode(&WriteReply::Rejected(Rejection::new(
                ManagerErrorCode::StoreRejected,
                reason,
            )));
        }
        let req = match StoreRequest::decode(payload) {
            Ok(r) => r,
            Err(e) => {
                self.metrics.system_store.request("malformed", "rejected");
                warn!("data.system: request.malformed err=\"{e}\"");
                return encode(&WriteReply::Rejected(Rejection::new(
                    ManagerErrorCode::StoreRejected,
                    e.to_string(),
                )));
            }
        };
        match req {
            StoreRequest::Open(o) => {
                let reply = self.open_writer(&o).await;
                let result = match &reply {
                    OpenReply::Ok(_) => "ok",
                    OpenReply::NotReady(_) => "not_ready",
                    OpenReply::Rejected(_) => "rejected",
                };
                self.metrics.system_store.request("open", result);
                encode(&reply)
            }
            StoreRequest::Write(ws) => {
                let reply = self.write(ws).await;
                let result = match &reply {
                    WriteReply::Committed(_) => "committed",
                    WriteReply::Duplicate(_) => "duplicate",
                    WriteReply::Rejected(r) if r.code == ManagerErrorCode::StoreStaleEpoch.code() => "stale_epoch",
                    WriteReply::Rejected(r) if r.code == ManagerErrorCode::StoreSeqGap.code() => "seq_gap",
                    WriteReply::Rejected(_) => "rejected",
                    WriteReply::NotReady(_) => "not_ready",
                };
                self.metrics.system_store.request("write", result);
                encode(&reply)
            }
            StoreRequest::Status => {
                self.metrics.system_store.request("status", "ok");
                self.publish();
                encode(&self.shared.snapshot().status_reply())
            }
        }
    }

    fn not_ready(&self) -> NotReady {
        NotReady {
            detail: self
                .reason
                .clone()
                .unwrap_or_else(|| "the system store is starting".into()),
        }
    }

    async fn open_writer(&mut self, o: &OpenRequest) -> OpenReply {
        if self.mode == DataStoreMode::Starting {
            return OpenReply::NotReady(self.not_ready());
        }
        if o.schema_version != SCHEMA_VERSION {
            warn!(
                "data.system: open.refused boot_id={} schema_version={} expected={SCHEMA_VERSION}",
                o.boot_id, o.schema_version
            );
            return OpenReply::Rejected(Rejection::new(
                ManagerErrorCode::StoreRejected,
                format!("schema_version {} is not {SCHEMA_VERSION}", o.schema_version),
            ));
        }
        let head = Head {
            epoch: self.epoch + 1,
            head_seq: self.head,
            last_write_set_uid: self.last_uid.clone(),
        };
        if let Err(e) = self.persist_head(&head).await {
            warn!("data.system: open.failed boot_id={} err=\"{}\"", o.boot_id, e.text());
            return OpenReply::NotReady(NotReady {
                detail: format!("the writer epoch could not be stored: {}", e.text()),
            });
        }
        self.epoch = head.epoch;
        if self.mode == DataStoreMode::Direct {
            let head = self.head;
            self.raise_watermark(head);
        }
        self.publish();
        info!(
            "data.system: open boot_id={} epoch={} head.seq={} mode={}",
            o.boot_id,
            self.epoch,
            self.head,
            mode_name(self.mode)
        );
        OpenReply::Ok(OpenOk {
            epoch: self.epoch,
            head_seq: self.head,
            last_write_set_uid: self.last_uid.clone(),
            publication_head: self.publication_head,
            mode: self.mode,
            nas: self.nas_state,
            schema_version: SCHEMA_VERSION,
        })
    }

    /// Store `head` where the mode writes; a NAS failure switches to the buffer.
    async fn persist_head(&mut self, head: &Head) -> Result<(), Failure> {
        let now = now_us();
        match self.mode {
            DataStoreMode::Sqlite => {
                let pool = self
                    .local
                    .clone()
                    .ok_or_else(|| Failure::Transient("the local database is not open".into()))?;
                retry_local(self.s.nas_write_timeout, || persist_head_in(&pool, head, now)).await
            }
            DataStoreMode::Direct => {
                match self
                    .nas_attempt(|p| async move { persist_head_in(&p, head, now).await })
                    .await
                {
                    Ok(()) => Ok(()),
                    Err(Failure::Permanent(e)) => Err(Failure::Permanent(e)),
                    Err(Failure::Transient(e)) => {
                        self.enter_buffered(&e);
                        self.persist_head_buffer(head, now).await
                    }
                }
            }
            DataStoreMode::Buffered | DataStoreMode::Replaying => self.persist_head_buffer(head, now).await,
            DataStoreMode::Starting => Err(Failure::Transient("the system store is starting".into())),
        }
    }

    async fn persist_head_buffer(&self, head: &Head, now: i64) -> Result<(), Failure> {
        let pool = self
            .buffer
            .clone()
            .ok_or_else(|| Failure::Transient("the buffer is not open".into()))?;
        retry_local(self.s.nas_write_timeout, || persist_head_in(&pool, head, now)).await
    }

    /// One attempt on the NAS within the write timeout; a missing pool or no answer is transient.
    async fn nas_attempt<'a, F, Fut>(&self, f: F) -> Result<(), Failure>
    where
        F: FnOnce(DbPool) -> Fut,
        Fut: std::future::Future<Output = Result<(), Failure>> + 'a,
    {
        let Some(pool) = self.nas.as_ref().and_then(Primary::get) else {
            return Err(Failure::Transient("the NAS connection is not ready".into()));
        };
        match tokio::time::timeout(self.s.nas_write_timeout, f(pool)).await {
            Ok(r) => r,
            Err(_) => Err(Failure::Transient(format!(
                "the NAS gave no answer within {} ms",
                self.s.nas_write_timeout.as_millis()
            ))),
        }
    }

    /// Where the committed write set `uid` is, if the store holds it.
    async fn find_duplicate(&mut self, ws: &WriteSet) -> Option<Durability> {
        if let Some((seq_to, d)) = self.dups.get(&ws.write_set_uid) {
            return Some(self.durability_now(seq_to, d));
        }
        // A write set that starts after the head cannot have been committed.
        if ws.prev_seq == self.head {
            return None;
        }
        if let Some(b) = &self.buffer {
            if let Ok(mut c) = b.pool().acquire().await {
                if let Ok(Some(_)) = sql::find_write_set(&mut c, &ws.write_set_uid).await {
                    return Some(match sql::buffer_log_replayed(&mut c, &ws.write_set_uid).await {
                        Ok(Some(false)) => Durability::Buffer,
                        _ => Durability::Nas,
                    });
                }
            }
        }
        let (pool, durable) = match self.mode {
            DataStoreMode::Sqlite => (self.local.clone(), Durability::Sqlite),
            DataStoreMode::Direct | DataStoreMode::Replaying => {
                (self.nas.as_ref().and_then(Primary::get), Durability::Nas)
            }
            _ => (None, Durability::Nas),
        };
        let pool = pool?;
        let uid = ws.write_set_uid.clone();
        let found = tokio::time::timeout(self.s.nas_write_timeout, async move {
            let mut c = pool.pool().acquire().await?;
            sql::find_write_set(&mut c, &uid).await
        })
        .await;
        match found {
            Ok(Ok(Some(_))) => Some(durable),
            _ => None,
        }
    }

    fn durability_now(&self, seq_to: u64, d: Durability) -> Durability {
        if d == Durability::Buffer && self.replayed_to_seq.is_some_and(|r| seq_to <= r) {
            Durability::Nas
        } else {
            d
        }
    }

    async fn write(&mut self, ws: WriteSet) -> WriteReply {
        if self.mode == DataStoreMode::Starting {
            return WriteReply::NotReady(self.not_ready());
        }
        if let Some(durable) = self.find_duplicate(&ws).await {
            debug!(
                "data.system: write.duplicate uid={} seq_to={}",
                ws.write_set_uid, ws.seq_to
            );
            return WriteReply::Duplicate(Committed {
                durable,
                head_seq: self.head,
            });
        }
        if ws.epoch != self.epoch {
            warn!(
                "data.system: write.stale_epoch uid={} epoch={} writer.epoch={}",
                ws.write_set_uid, ws.epoch, self.epoch
            );
            return WriteReply::Rejected(Rejection::new(
                ManagerErrorCode::StoreStaleEpoch,
                format!("epoch {} is not the writer epoch {}", ws.epoch, self.epoch),
            ));
        }
        if ws.prev_seq != self.head {
            warn!(
                "data.system: write.seq_gap uid={} prev_seq={} head.seq={}",
                ws.write_set_uid, ws.prev_seq, self.head
            );
            return WriteReply::Rejected(Rejection::new(
                ManagerErrorCode::StoreSeqGap,
                format!("prev_seq {} is not the head {}", ws.prev_seq, self.head),
            ));
        }
        if let Err(e) = check_write_set(&ws) {
            warn!("data.system: write.rejected uid={} err=\"{e}\"", ws.write_set_uid);
            return WriteReply::Rejected(Rejection::new(ManagerErrorCode::StoreRejected, e));
        }
        let digest = digest_of(&json!({ "inserts": ws.inserts, "upserts": ws.upserts, "deletes": ws.deletes }));
        let now = now_us();
        let head = Head {
            epoch: self.epoch,
            head_seq: ws.seq_to,
            last_write_set_uid: Some(ws.write_set_uid.clone()),
        };
        let result = match self.mode {
            DataStoreMode::Sqlite => match self.local.clone() {
                Some(pool) => retry_local(self.s.nas_write_timeout, || {
                    commit_primary(&pool, &ws, &head, &digest, now)
                })
                .await
                .map(|_| Durability::Sqlite),
                None => Err(Failure::Transient("the local database is not open".into())),
            },
            DataStoreMode::Direct => {
                let (w, h, d) = (&ws, &head, digest.as_str());
                match self
                    .nas_attempt(|p| async move { commit_primary(&p, w, h, d, now).await })
                    .await
                {
                    Ok(()) => Ok(Durability::Nas),
                    Err(Failure::Permanent(e)) => Err(Failure::Permanent(e)),
                    Err(Failure::Transient(e)) => {
                        self.enter_buffered(&e);
                        self.commit_to_buffer(&ws, &head, &digest, now).await
                    }
                }
            }
            DataStoreMode::Buffered | DataStoreMode::Replaying => self.commit_to_buffer(&ws, &head, &digest, now).await,
            DataStoreMode::Starting => Err(Failure::Transient("the system store is starting".into())),
        };
        match result {
            Ok(durable) => {
                self.head = ws.seq_to;
                self.last_uid = Some(ws.write_set_uid.clone());
                self.publication_head = self.publication_head.max(max_generation(&ws));
                self.dups.insert(ws.write_set_uid.clone(), ws.seq_to, durable);
                self.metrics.system_store.committed(durable_name(durable));
                if durable == Durability::Nas {
                    self.raise_watermark(ws.seq_to);
                }
                self.publish();
                debug!(
                    "data.system: write.committed uid={} seq={}..{} rows={} durable={}",
                    ws.write_set_uid,
                    ws.seq_from,
                    ws.seq_to,
                    ws.row_count(),
                    durable_name(durable)
                );
                WriteReply::Committed(Committed {
                    durable,
                    head_seq: self.head,
                })
            }
            Err(Failure::Permanent(e)) => {
                warn!(
                    "data.system: write.rejected uid={} err=\"{}\"",
                    ws.write_set_uid,
                    e.replace('"', "'")
                );
                WriteReply::Rejected(Rejection::new(
                    ManagerErrorCode::StoreRejected,
                    format!("the database refused the write set: {e}"),
                ))
            }
            Err(Failure::Transient(e)) => {
                warn!(
                    "data.system: write.failed uid={} mode={} err=\"{}\"",
                    ws.write_set_uid,
                    mode_name(self.mode),
                    e.replace('"', "'")
                );
                WriteReply::NotReady(NotReady {
                    detail: format!("the write set could not be stored: {e}"),
                })
            }
        }
    }

    async fn commit_to_buffer(
        &mut self,
        ws: &WriteSet,
        head: &Head,
        digest: &str,
        now: i64,
    ) -> Result<Durability, Failure> {
        let pool = self
            .buffer
            .clone()
            .ok_or_else(|| Failure::Transient("the buffer is not open".into()))?;
        let body = serde_json::to_string(ws).map_err(|e| Failure::Permanent(e.to_string()))?;
        retry_local(self.s.nas_write_timeout, || {
            commit_buffer(&pool, ws, head, digest, &body, now)
        })
        .await?;
        self.stats.sets += 1;
        self.stats.entries += 1;
        self.stats.rows += ws.row_count() as u64;
        self.stats.oldest_us = self.stats.oldest_us.or(Some(now));
        Ok(Durability::Buffer)
    }

    fn enter_buffered(&mut self, reason: &str) {
        if matches!(self.mode, DataStoreMode::Buffered) {
            return;
        }
        self.metrics.system_store.buffer_started();
        self.nas_state = NasState::Down;
        self.buffering_since.get_or_insert_with(Instant::now);
        self.alerted = false;
        self.next_probe = Instant::now() + self.s.probe_interval;
        self.replay_started = None;
        warn!(
            "data.system: buffer.start reason=\"{}\" hint=\"write sets are kept in the buffer and replayed when the NAS is back\"",
            reason.replace('"', "'")
        );
        self.set_mode(DataStoreMode::Buffered, Some(reason.to_string()));
    }

    // ------------------------------------------------------------ maintenance

    async fn maintain(&mut self) {
        match self.mode {
            DataStoreMode::Direct => {
                if self.nas.as_ref().and_then(Primary::get).is_none() {
                    self.enter_buffered("the NAS connection was lost");
                }
            }
            DataStoreMode::Buffered => {
                if Instant::now() >= self.next_probe {
                    self.next_probe = Instant::now() + self.s.probe_interval;
                    if let Some(pool) = self.nas.as_ref().and_then(Primary::get) {
                        if pool.health_check(self.s.nas_write_timeout).await.is_ok() {
                            info!(
                                "data.system: nas.back buffer.sets={} buffer.rows={} hint=\"replaying the buffer\"",
                                self.stats.sets, self.stats.rows
                            );
                            self.nas_state = NasState::Up;
                            self.replay_started = Some((Instant::now(), 0));
                            self.set_mode(DataStoreMode::Replaying, None);
                            return;
                        }
                    }
                }
                if let Some(since) = self.buffering_since {
                    if !self.alerted && since.elapsed() >= self.s.alert_after {
                        self.alerted = true;
                        error!(
                            "data.system: buffer.long for.ms={} sets={} rows={} hint=\"the NAS has been unreachable for long; check the network path and the server\"",
                            since.elapsed().as_millis(),
                            self.stats.sets,
                            self.stats.rows
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn back_to_buffer(&mut self, reason: &str) {
        warn!("data.system: replay.interrupted err=\"{}\"", reason.replace('"', "'"));
        self.enter_buffered(reason);
    }

    async fn replay_step(&mut self) {
        let Some(nas) = self.nas.as_ref().and_then(Primary::get) else {
            self.back_to_buffer("the NAS connection is not ready");
            return;
        };
        let Some(buf) = self.buffer.clone() else {
            self.set_mode(DataStoreMode::Direct, None);
            return;
        };
        let batch = match buf.pool().acquire().await {
            Ok(mut c) => sql::pending_buffer_log(&mut c, self.s.replay_batch).await,
            Err(e) => Err(e),
        };
        let batch = match batch {
            Ok(b) => b,
            Err(e) => {
                error!("data.system: buffer.read.failed err=\"{e}\"");
                self.replay_paused_until = Some(Instant::now() + self.s.probe_interval);
                return;
            }
        };
        if batch.is_empty() {
            self.finish_replay(&nas, &buf).await;
            return;
        }
        let limit = self.s.nas_write_timeout.saturating_mul(10);
        let epoch = self.epoch;
        let outcome = match tokio::time::timeout(limit, replay_batch(&nas, &batch, epoch, now_us())).await {
            Ok(r) => r,
            Err(_) => Err(Failure::Transient(format!(
                "the NAS gave no answer within {} ms",
                limit.as_millis()
            ))),
        };
        match outcome {
            Ok(()) => {
                let uids: Vec<String> = batch.iter().map(|b| b.uid.clone()).collect();
                let marked = match buf.pool().acquire().await {
                    Ok(mut c) => sql::mark_replayed(&mut c, &uids, now_us()).await,
                    Err(e) => Err(e),
                };
                if let Err(e) = marked {
                    // The NAS has them; the next step skips them by uid.
                    error!("data.system: buffer.mark.failed err=\"{e}\"");
                    self.replay_paused_until = Some(Instant::now() + self.s.probe_interval);
                    return;
                }
                let last = batch.last().map_or(0, |b| b.seq_to);
                let rows: u64 = batch.iter().map(|b| b.row_count).sum();
                self.stats.sets = self.stats.sets.saturating_sub(batch.len() as u64);
                self.stats.rows = self.stats.rows.saturating_sub(rows);
                if self.stats.sets == 0 {
                    self.stats.oldest_us = None;
                }
                self.replayed_to_seq = Some(last);
                self.dups.promote(last);
                self.metrics.system_store.replayed(batch.len() as u64);
                if let Some((_, n)) = self.replay_started.as_mut() {
                    *n += batch.len() as u64;
                }
                self.publish();
            }
            Err(Failure::Transient(e)) => self.back_to_buffer(&e),
            Err(Failure::Permanent(e)) => {
                error!(
                    "data.system: replay.rejected first.seq={} err=\"{}\" hint=\"the NAS refuses a buffered write set; it is kept and retried after check_retry_ms\"",
                    batch[0].seq_from,
                    e.replace('"', "'")
                );
                self.last_check = Some(CheckState::Mismatch);
                self.metrics.system_store.check(false);
                self.replay_paused_until = Some(Instant::now() + self.s.check_retry);
                self.publish();
            }
        }
    }

    async fn finish_replay(&mut self, nas: &DbPool, buf: &DbPool) {
        let confirmed = self.watermark.as_ref().map(|w| w.get().nas_confirmed_seq).unwrap_or(0);
        let check = tokio::time::timeout(self.s.nas_write_timeout.saturating_mul(10), async {
            let mut c = nas.pool().acquire().await?;
            sql::storage_check(&mut c).await
        })
        .await;
        let check = match check {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                let f = Failure::from(e);
                match f {
                    Failure::Transient(e) => self.back_to_buffer(&e),
                    Failure::Permanent(e) => {
                        error!("data.system: check.failed err=\"{}\"", e.replace('"', "'"));
                        self.replay_paused_until = Some(Instant::now() + self.s.check_retry);
                    }
                }
                return;
            }
            Err(_) => {
                self.back_to_buffer("the storage check gave no answer");
                return;
            }
        };
        if let Err(reason) = check.verdict(self.head, confirmed) {
            self.metrics.system_store.check(false);
            self.last_check = Some(CheckState::Mismatch);
            self.replay_paused_until = Some(Instant::now() + self.s.check_retry);
            error!(
                "data.system: check.mismatch reason=\"{reason}\" head.seq={} hint=\"the buffer is kept; kunlun-system blocks its store until an operator resolves it\"",
                self.head
            );
            self.reason = Some(reason);
            self.publish();
            return;
        }
        let cleared = match buf.pool().begin().await {
            Ok(mut tx) => match sql::clear_buffer(&mut tx).await {
                Ok(()) => tx.commit().await,
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        if let Err(e) = cleared {
            error!("data.system: buffer.clear.failed err=\"{e}\"");
            self.replay_paused_until = Some(Instant::now() + self.s.probe_interval);
            return;
        }
        if let Ok(Some(free)) = buf.free_pages().await {
            let _ = buf.reclaim_pages(u32::try_from(free).unwrap_or(u32::MAX)).await;
        }
        self.metrics.system_store.check(true);
        let head = self.head;
        self.raise_watermark(head);
        self.stats = BufferStats::default();
        self.last_check = Some(CheckState::Ok);
        self.last_replay_us = Some(now_us());
        self.replayed_to_seq = Some(head);
        self.dups.promote(head);
        self.buffering_since = None;
        self.alerted = false;
        self.replay_paused_until = None;
        let (elapsed, sets) = self
            .replay_started
            .take()
            .map_or((0, 0), |(t, n)| (t.elapsed().as_millis(), n));
        info!("data.system: replay.done sets={sets} head.seq={head} e.ms={elapsed} check=ok");
        self.set_mode(DataStoreMode::Direct, None);
    }
}

fn encode<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

/// Name of a mode for logs.
pub fn mode_name(m: DataStoreMode) -> &'static str {
    match m {
        DataStoreMode::Starting => "starting",
        DataStoreMode::Direct => "direct",
        DataStoreMode::Buffered => "buffered",
        DataStoreMode::Replaying => "replaying",
        DataStoreMode::Sqlite => "sqlite",
    }
}

fn durable_name(d: Durability) -> &'static str {
    match d {
        Durability::Nas => "nas",
        Durability::Buffer => "buffer",
        Durability::Sqlite => "sqlite",
    }
}

/// Newest publication generation among the rows of `ws`.
fn max_generation(ws: &WriteSet) -> u64 {
    ws.inserts
        .get("directory_publication")
        .into_iter()
        .flatten()
        .filter_map(|r| r.get("generation").and_then(serde_json::Value::as_u64))
        .max()
        .unwrap_or(0)
}

/// Retry a local (SQLite) step on transient failures for up to `limit`.
async fn retry_local<'a, F, Fut>(limit: Duration, mut f: F) -> Result<(), Failure>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), Failure>> + 'a,
{
    let deadline = Instant::now() + limit;
    let mut delay = Duration::from_millis(20);
    loop {
        match f().await {
            Err(Failure::Transient(e)) if Instant::now() + delay < deadline => {
                debug!("data.system: local.retry err=\"{e}\"");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(RETRY_MAX);
            }
            other => {
                return other;
            }
        }
    }
}

async fn persist_head_in(pool: &DbPool, head: &Head, now: i64) -> Result<(), Failure> {
    let mut c = pool.pool().acquire().await?;
    sql::write_head(&mut c, pool.dialect(), head, now).await?;
    Ok(())
}

/// One transaction on the primary: the rows, the write-set record and the head.
async fn commit_primary(pool: &DbPool, ws: &WriteSet, head: &Head, digest: &str, now: i64) -> Result<(), Failure> {
    let d = pool.dialect();
    let mut tx = pool.pool().begin().await?;
    sql::apply_rows(&mut tx, d, ws, Target::Primary).await?;
    sql::insert_write_set(&mut tx, ws, digest, now).await?;
    sql::write_head(&mut tx, d, head, now).await?;
    tx.commit().await?;
    Ok(())
}

/// One transaction on the buffer: the rows with their tombstones, the write set itself for the
/// replay, the write-set record and the head.
async fn commit_buffer(
    pool: &DbPool,
    ws: &WriteSet,
    head: &Head,
    digest: &str,
    body: &str,
    now: i64,
) -> Result<(), Failure> {
    let d = pool.dialect();
    let mut tx = pool.pool().begin().await?;
    sql::apply_rows(&mut tx, d, ws, Target::Buffer { seq: ws.seq_to }).await?;
    sql::insert_buffer_log(&mut tx, ws, body, now).await?;
    sql::insert_write_set(&mut tx, ws, digest, now).await?;
    sql::write_head(&mut tx, d, head, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Copy `batch` to the NAS in one transaction, skipping write sets it already holds, and raise
/// its head row.
async fn replay_batch(nas: &DbPool, batch: &[Buffered], epoch: u64, now: i64) -> Result<(), Failure> {
    let d = nas.dialect();
    let mut tx = nas.pool().begin().await?;
    let stored = sql::read_head(&mut tx).await?.unwrap_or_default();
    let mut head = Head {
        epoch: stored.epoch.max(epoch),
        head_seq: stored.head_seq,
        last_write_set_uid: stored.last_write_set_uid,
    };
    for b in batch {
        if sql::find_write_set(&mut tx, &b.uid).await?.is_none() {
            let ws: WriteSet = serde_json::from_str(&b.body)
                .map_err(|e| Failure::Permanent(format!("buffered write set {} does not decode: {e}", b.uid)))?;
            let digest = digest_of(&json!({ "inserts": ws.inserts, "upserts": ws.upserts, "deletes": ws.deletes }));
            sql::apply_rows(&mut tx, d, &ws, Target::Primary).await?;
            sql::insert_write_set(&mut tx, &ws, &digest, now).await?;
        }
        if b.seq_to >= head.head_seq {
            head.head_seq = b.seq_to;
            head.last_write_set_uid = Some(b.uid.clone());
        }
    }
    sql::write_head(&mut tx, d, &head, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Open the store's databases for `plan` and report what they hold through `tx`. A schema the
/// service cannot use is an error (the service stops with exit code 6); an unreachable NAS is
/// not (the store starts buffered).
async fn open(
    plan: OpenPlan,
    wait: Duration,
    probe: Duration,
    shared: Arc<SharedStatus>,
    tx: oneshot::Sender<Result<Opened, String>>,
) {
    let r = match plan {
        OpenPlan::Local { target, cfg } => open_local(target, cfg).await,
        OpenPlan::Nas { primary, buffer } => Ok(open_nas(primary, buffer, wait, probe, shared).await),
    };
    let _ = tx.send(r);
}

async fn open_local(target: DbTarget, cfg: DatabaseConfig) -> Result<Opened, String> {
    let schema = kunlun_system_schema::migrations::schema();
    let pool = DbPool::open(&target, &cfg).await.map_err(|e| target.describe(&e))?;
    let status = migrate::prepare(pool.pool(), DbBackend::Sqlite, &schema, cfg.run_migrations)
        .await
        .map_err(|e| e.to_string())?;
    info!(
        "data.system: sqlite.ready target=\"{}\" migrations=\"{}\"",
        target.redacted(),
        status.summary()
    );
    let mut c = pool.pool().acquire().await.map_err(|e| e.to_string())?;
    let head = sql::read_head(&mut c)
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let publication_head = sql::publication_head(&mut c).await.map_err(|e| e.to_string())?;
    let recent = sql::recent_write_sets(&mut c, DUP_CACHE)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(u, _, to)| (u, to, Durability::Sqlite))
        .collect();
    drop(c);
    Ok(Opened {
        local: Some(pool),
        buffer_db: None,
        buffer: None,
        nas_ready: false,
        nas_head: None,
        head,
        publication_head,
        recent,
        stats: BufferStats::default(),
    })
}

async fn open_nas(
    primary: Primary,
    mut buffer_db: BufferDb,
    wait: Duration,
    probe: Duration,
    shared: Arc<SharedStatus>,
) -> Opened {
    let buffer = loop {
        match buffer_db.open().await {
            Ok(p) => {
                break p;
            }
            Err(e) => {
                error!(
                    "data.system: buffer.open.failed path=\"{}\" err=\"{}\" retry.ms={}",
                    buffer_db.path().display(),
                    e.replace('"', "'"),
                    probe.as_millis()
                );
                shared.update(|s| {
                    s.reason = Some(format!("the buffer cannot be opened: {e}"));
                });
                tokio::time::sleep(probe).await;
            }
        }
    };
    shared.update(|s| {
        s.reason = Some("waiting for the NAS".into());
    });
    let deadline = Instant::now() + wait;
    let nas = loop {
        if let Some(p) = primary.get() {
            if p.health_check(wait.max(Duration::from_millis(500))).await.is_ok() {
                break Some(p);
            }
        }
        if Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let mut head = Head::default();
    let mut publication_head = 0;
    let mut recent = Vec::new();
    let mut stats = BufferStats::default();
    if let Ok(mut c) = buffer.pool().acquire().await {
        if let Ok(Some(h)) = sql::read_head(&mut c).await {
            head = h;
        }
        publication_head = sql::publication_head(&mut c).await.unwrap_or(0);
        stats = sql::buffer_stats(&mut c).await.unwrap_or_default();
        for (uid, _, to) in sql::recent_write_sets(&mut c, DUP_CACHE).await.unwrap_or_default() {
            let replayed = matches!(sql::buffer_log_replayed(&mut c, &uid).await, Ok(Some(true)));
            recent.push((uid, to, if replayed { Durability::Nas } else { Durability::Buffer }));
        }
    }
    let mut nas_head = None;
    let mut nas_ready = false;
    if let Some(p) = &nas {
        let read = async {
            let mut c = p.pool().acquire().await?;
            let h = sql::read_head(&mut c).await?;
            let ph = sql::publication_head(&mut c).await?;
            let r = sql::recent_write_sets(&mut c, DUP_CACHE).await?;
            Ok::<_, sqlx::Error>((h, ph, r))
        };
        match tokio::time::timeout(wait.max(Duration::from_secs(1)), read).await {
            Ok(Ok((h, ph, r))) => {
                nas_ready = true;
                let h = h.unwrap_or_default();
                if h.head_seq > head.head_seq {
                    head.head_seq = h.head_seq;
                    head.last_write_set_uid = h.last_write_set_uid.clone();
                }
                head.epoch = head.epoch.max(h.epoch);
                nas_head = Some(h);
                publication_head = publication_head.max(ph);
                let known: std::collections::HashSet<String> = recent.iter().map(|(u, _, _)| u.clone()).collect();
                recent.extend(
                    r.into_iter()
                        .filter(|(u, _, _)| !known.contains(u))
                        .map(|(u, _, to)| (u, to, Durability::Nas)),
                );
            }
            Ok(Err(e)) => warn!("data.system: nas.read.failed err=\"{e}\""),
            Err(_) => warn!("data.system: nas.read.timeout"),
        }
    }
    recent.sort_by_key(|(_, to, _)| *to);
    Opened {
        local: None,
        buffer_db: Some(buffer_db),
        buffer: Some(buffer),
        nas_ready,
        nas_head,
        head,
        publication_head,
        recent,
        stats,
    }
}

impl Reply {
    /// Send the answer.
    pub async fn send(self, status: u8, bytes: Vec<u8>) {
        match self {
            Reply::Channel { committer, seq } => {
                if let Err(e) = committer.commit_with_reply(seq, status, &bytes).await {
                    debug!("data.system: reply.failed seq={seq} err=\"{e}\"");
                }
            }
            Reply::Direct(tx) => {
                let _ = tx.send((status, bytes));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_duplicate_cache_is_bounded_and_follows_the_replay() {
        let mut c = DupCache::default();
        for i in 0..(DUP_CACHE as u64 + 10) {
            c.insert(format!("w{i}"), i, Durability::Buffer);
        }
        assert!(c.get("w0").is_none(), "the oldest entries leave");
        assert_eq!(
            c.get(&format!("w{}", DUP_CACHE + 9)),
            Some((DUP_CACHE as u64 + 9, Durability::Buffer))
        );
        c.promote(DUP_CACHE as u64);
        assert_eq!(c.get(&format!("w{DUP_CACHE}")).unwrap().1, Durability::Nas);
        assert_eq!(c.get(&format!("w{}", DUP_CACHE + 1)).unwrap().1, Durability::Buffer);
        let mut ws = WriteSet {
            epoch: 1,
            write_set_uid: "01JE0000000000000000000001".into(),
            prev_seq: 0,
            seq_from: 1,
            seq_to: 1,
            inserts: Default::default(),
            upserts: Default::default(),
            deletes: Default::default(),
        };
        assert_eq!(max_generation(&ws), 0);
        ws.inserts.insert(
            "directory_publication".into(),
            vec![
                json!({"generation": 9}).as_object().unwrap().clone(),
                json!({"generation": 4}).as_object().unwrap().clone(),
            ],
        );
        assert_eq!(max_generation(&ws), 9);
        assert_eq!(mode_name(DataStoreMode::Replaying), "replaying");
    }
}
