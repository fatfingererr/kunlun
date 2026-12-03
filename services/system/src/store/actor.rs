//! The store actor: the single writer of kunlun-system's state and of its write sets.
//!
//! It runs one loop over commands (writes, unblock, emergency suspensions), connection changes,
//! the launcher's kunlun-data signal and a short tick that drives the background work when it
//! is due:
//!
//! | Work | When |
//! |---|---|
//! | `open` | after every (re)connection, and every `open_retry_ms` while it fails or answers `not_ready`; never while blocked (it would take the writer role from whoever caused the block) |
//! | load | after an `open` until the state is loaded, then every `load_retry_ms` while it fails; the emergency suspensions not yet persisted are laid over every loaded state |
//! | resend | every `in_doubt_retry_ms` while a write set is in doubt, with the current epoch and the same `write_set_uid`, `prev_seq` and rows |
//! | emergency write | once loaded with no write set in doubt and suspensions in the emergency journal: their write set first, before any other write ([`super::emergency`]) |
//! | `status` | every `status_poll_ms`; `last_check = mismatch` blocks the store |
//! | reconciliation | daily at `[store] reconcile_at` and after kunlun-data reports a finished replay of its buffer, with the store idle (loaded, no write set in doubt): K12 `system_digest` against the ledger projections in memory ([`crate::ledger::reconcile`]); a difference blocks the store (E9200), a `partial` answer (the NAS unreadable) is skipped with a warning, a failed query is tried again a minute later |
//! | bootstrap | after a load: the first admin when the state has none and `[bootstrap] admin_password_hash` is set, then the `clients.toml` import ([`super::import`]) when the state has no account and `[bootstrap] import_clients` is set; [`super::Store::bootstrapped`] turns true once both are done |
//!
//! After a reconnection the `open` checks that kunlun-data's head equals the state's head (no
//! write set in doubt) or resolves the write set in doubt first; any other difference blocks.
//! The `open`'s `publication_head` raises the state's directory head, so generations never
//! repeat.
//!
//! A confirmed write set that carries a directory publication sends [`Notice::Published`]; the
//! directory pushes it to its consumers only then (persisted before pushed). An emergency
//! publication is pushed once its journal line is synced, and its later write set sends no
//! second push.
//!
//! When the launcher reports that kunlun-data exited, kunlun-data counts as unavailable at once
//! (the K28 link may not have noticed yet) until the launcher started it again.
//!
//! Log events: `system.store: open.ok|open.not_ready|open.rejected|open.failed`,
//! `load.ok|load.failed`, `mode`, `write.rejected`, `in_doubt`, `in_doubt.resolved`,
//! `in_doubt.rejected`, `blocked`, `unblock`, `bootstrap.admin`, `bootstrap.import`,
//! `bootstrap.import.failed`, `data.unavailable.long`, `data.exited`, `emergency.suspend`,
//! `emergency.persisted`, `emergency.stored`, `emergency.write.failed`, `emergency.restored`,
//! `emergency.repaired`, `reconcile.ok`, `reconcile.mismatch`, `reconcile.partial`,
//! `reconcile.failed`, `reconcile.after_replay`.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::system::{DigestAnswer, DigestQuery, SystemQueryResult};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::error::{InDoubtRef, StoreUnavailableReason};
use kunlun_common::manager::event::{AccountEmergencyEvent, EmergencyState};
use kunlun_common::manager::model::{Role, StoreMode, UserStatus};
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::system_store::{
    CheckState, Committed, DataStoreMode, OpenReply, Row, StatusReply, WriteReply, WriteSet, MAX_WRITE_SET_BYTES,
};
use kunlun_system_schema::check_write_set;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

use super::emergency::{self, Batch, Channel};
use super::idempotency::Idempotency;
use super::import;
use super::link::{DataLink, LinkError};
use super::load::{load_state, restore_answers, LoadError};
use super::model::User;
use super::state::Change;
use super::ulid::new_ulid;
use super::write::{build_write_set, Audit, Caller, PrepareFn, Prepared, WriteCtx};
use super::{
    Command, Done, EmergencyReport, EmergencyRequest, ModeInfo, Notice, PendingSuspension, Shared, StoreSettings,
    WriteOutcome, WriteRequest,
};
use crate::config::BootstrapConfig;
use crate::launcher::DataSignal;

/// Period of the background tick.
const TICK: Duration = Duration::from_millis(200);
/// Wait before a reconciliation that got no usable answer is tried again.
const RECONCILE_RETRY: Duration = Duration::from_secs(60);
/// Differences described in the reason of a block.
const RECONCILE_SHOWN: usize = 10;

/// The first time after `now_us` that the local clock of `tz` shows `at`.
pub fn next_local(tz: chrono_tz::Tz, at: chrono::NaiveTime, now_us: i64) -> i64 {
    use chrono::TimeZone;
    let Some(now) = chrono::DateTime::from_timestamp_micros(now_us) else {
        return i64::MAX;
    };
    let mut day = now.with_timezone(&tz).date_naive();
    for _ in 0..3 {
        if let Some(t) = tz.from_local_datetime(&day.and_time(at)).earliest() {
            let us = t.timestamp_micros();
            if us > now_us {
                return us;
            }
        }
        day = day.succ_opt().unwrap_or(day);
    }
    i64::MAX
}

/// Current UTC time in microseconds.
pub fn now_us() -> i64 {
    chrono::Utc::now().timestamp_micros()
}

/// The emergency part of a write set: what it persists, the acknowledgments it carries.
struct EmergencyWrite {
    batch: Batch,
    acks: Vec<(u64, Row)>,
}

/// A write set sent without an answer.
struct InDoubt {
    ws: WriteSet,
    prepared: Prepared,
    caller: Caller,
    request_id: Option<String>,
    op: &'static str,
    since: Instant,
    emergency: Option<EmergencyWrite>,
}

impl InDoubt {
    fn reference(&self) -> InDoubtRef {
        InDoubtRef {
            txn_uid: self.prepared.txn_uid.clone(),
            write_set_uid: self.ws.write_set_uid.clone(),
        }
    }

    /// The generation of a publication the write set carries.
    fn publication_generation(&self) -> u64 {
        self.prepared
            .changes
            .iter()
            .filter_map(|c| match c {
                Change::Publication(p) => Some(p.generation()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }
}

/// A write set on its way.
struct Pending {
    ws: WriteSet,
    prepared: Prepared,
    caller: Caller,
    request_id: Option<String>,
    op: &'static str,
    emergency: Option<EmergencyWrite>,
}

/// Operation name of the write set of emergency suspensions.
const PERSIST_OP: &str = "emergency.persist";

/// Whether an E6100 of a write lets an emergency suspension use the journal instead.
fn emergency_mode(e: &ManagerError) -> bool {
    e.code == ManagerErrorCode::StoreUnavailable.code()
        && matches!(e.reason.as_deref(), Some(r) if r == StoreUnavailableReason::DataUnavailable.as_str() || r == StoreUnavailableReason::DataStarting.as_str() || r == StoreUnavailableReason::InDoubt.as_str())
}

/// The actor.
pub(crate) struct Actor {
    link: Arc<DataLink>,
    shared: Arc<Shared>,
    settings: StoreSettings,
    bootstrap: BootstrapConfig,
    boot_id: String,
    link_up: bool,
    epoch: Option<u64>,
    opened_link: u64,
    open_head: u64,
    open_publication_head: u64,
    import_started: bool,
    data_mode: Option<DataStoreMode>,
    starting: Option<String>,
    link_reason: Option<String>,
    loaded: bool,
    ever_loaded: bool,
    load_error: Option<String>,
    in_doubt: Option<InDoubt>,
    blocked: Option<String>,
    idem: Idempotency,
    data_status: Option<StatusReply>,
    next_open: Instant,
    next_load: Instant,
    next_resend: Instant,
    next_status: Instant,
    next_bootstrap: Option<Instant>,
    unavailable_since: Option<Instant>,
    alerted: bool,
    mode: ModeInfo,
    emergency: Option<Channel>,
    journal_blocked: bool,
    next_recover: Instant,
    launcher_exits: u64,
    data_exited: Option<String>,
    exit_link_ups: u64,
    data_restarts: u32,
    launcher_gave_up: bool,
    next_reconcile_us: Option<i64>,
    reconcile_due: bool,
    reconcile_retry: Option<Instant>,
    last_replay_us: Option<Option<i64>>,
}

fn closed_error() -> ManagerError {
    ManagerError::new(ManagerErrorCode::StoreUnavailable, "kunlun-system's store is stopping")
        .with_reason(StoreUnavailableReason::DataUnavailable.as_str())
}

impl Actor {
    pub(crate) fn new(
        link: Arc<DataLink>,
        shared: Arc<Shared>,
        settings: StoreSettings,
        bootstrap: BootstrapConfig,
        mode: ModeInfo,
    ) -> Self {
        let now = Instant::now();
        let window = settings.idempotency_window_us;
        let emergency = settings.emergency.clone().map(Channel::open);
        let next_reconcile_us = settings.reconcile.map(|(tz, at)| next_local(tz, at, now_us()));
        Self {
            next_reconcile_us,
            reconcile_due: false,
            reconcile_retry: None,
            last_replay_us: None,
            emergency,
            journal_blocked: false,
            next_recover: now,
            launcher_exits: 0,
            data_exited: None,
            exit_link_ups: 0,
            data_restarts: 0,
            launcher_gave_up: false,
            link,
            shared,
            settings,
            bootstrap,
            boot_id: new_ulid(),
            link_up: false,
            epoch: None,
            opened_link: 0,
            open_head: 0,
            open_publication_head: 0,
            import_started: false,
            data_mode: None,
            starting: None,
            link_reason: Some("not connected to kunlun-data yet".into()),
            loaded: false,
            ever_loaded: false,
            load_error: None,
            in_doubt: None,
            blocked: None,
            idem: Idempotency::new(window),
            data_status: None,
            next_open: now,
            next_load: now,
            next_resend: now,
            next_status: now,
            next_bootstrap: None,
            unavailable_since: None,
            alerted: false,
            mode,
        }
    }

    /// Runs until `stop` turns `true` or every handle is dropped.
    pub(crate) async fn run(mut self, mut rx: mpsc::Receiver<Command>, mut stop: watch::Receiver<bool>) {
        info!(
            "system.store: start boot_id={} data=\"{}\"",
            self.boot_id,
            self.link.addr()
        );
        self.restore_emergency();
        self.publish();
        let mut link_ups = self.link.link_ups();
        let mut link_watch = true;
        let mut launcher: Option<watch::Receiver<DataSignal>> = None;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if launcher.is_none() {
                if let Some(l) = self.shared.launcher.get() {
                    let rx = l.watch_data();
                    self.on_launcher(&rx.borrow().clone());
                    launcher = Some(rx);
                }
            }
            tokio::select! {
                r = stop.changed() => {
                    let stopping = r.is_err() || *stop.borrow();
                    if stopping {
                        break;
                    }
                }
                cmd = rx.recv() => match cmd {
                    Some(Command::Write(req)) => self.on_write(req).await,
                    Some(Command::Unblock(reply)) => {
                        let r = self.unblock().await;
                        let _ = reply.send(r);
                    }
                    Some(Command::Emergency(req)) => self.on_emergency(req).await,
                    Some(Command::EmergencyRepair(drop, reply)) => {
                        let r = self.repair(drop).await;
                        let _ = reply.send(r);
                    }
                    Some(Command::Reconcile(reply)) => {
                        self.request_reconcile();
                        self.maintain().await;
                        let _ = reply.send(());
                    }
                    None => break,
                },
                changed = link_ups.changed(), if link_watch => {
                    match changed {
                        Ok(()) => self.next_open = Instant::now(),
                        Err(_) => link_watch = false,
                    }
                    self.maintain().await;
                }
                changed = async { launcher.as_mut().map(|l| l.changed()).expect("guarded").await }, if launcher.is_some() => {
                    match changed {
                        Ok(()) => {
                            let s = launcher.as_mut().map(|l| l.borrow_and_update().clone()).unwrap_or_default();
                            self.on_launcher(&s);
                        }
                        Err(_) => launcher = None,
                    }
                    self.maintain().await;
                }
                _ = tick.tick() => self.maintain().await,
            }
        }
        // Writes still queued are answered, not dropped silently.
        rx.close();
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Command::Write(req) => {
                    let _ = req.reply.send(Err(closed_error()));
                }
                Command::Emergency(req) => {
                    let _ = req.reply.send(Err(closed_error()));
                }
                Command::Unblock(reply) => {
                    let _ = reply.send(Err(closed_error()));
                }
                Command::EmergencyRepair(_, reply) => {
                    let _ = reply.send(Err(closed_error()));
                }
                Command::Reconcile(reply) => {
                    let _ = reply.send(());
                }
            }
        }
        info!(
            "system.store: stop head_seq={}",
            self.shared.state.read().map(|s| s.head_seq()).unwrap_or(0)
        );
    }

    // ---------------------------------------------------------------- launcher

    /// kunlun-data as the launcher sees it: an exit makes kunlun-data unavailable at once.
    fn on_launcher(&mut self, s: &DataSignal) {
        self.data_restarts = s.restarts;
        self.launcher_gave_up = s.gave_up;
        if !s.managed {
            return;
        }
        if s.exits > self.launcher_exits {
            self.launcher_exits = s.exits;
            if !s.running {
                let why = format!(
                    "kunlun-data exited (status {})",
                    s.last_exit.as_deref().unwrap_or("unknown")
                );
                warn!(
                    "system.store: data.exited status={} restarts={} gave_up={}",
                    s.last_exit.as_deref().unwrap_or("unknown"),
                    s.restarts,
                    s.gave_up
                );
                self.epoch = None;
                self.starting = None;
                self.link_reason = Some(why.clone());
                self.data_exited = Some(why);
                self.exit_link_ups = self.link.link_up_count();
            }
        }
        if s.running {
            self.data_exited = None;
        }
        self.publish();
    }

    /// A connection made after the exit means a kunlun-data runs again (also one started by
    /// hand after the launcher gave up).
    fn data_back_by_link(&mut self) {
        if self.data_exited.is_some() && self.link.link_up_count() > self.exit_link_ups {
            info!("system.store: data.back reason=\"kunlun-data accepted a new connection\"");
            self.data_exited = None;
        }
    }

    // ---------------------------------------------------------------- background work

    async fn maintain(&mut self) {
        let now = Instant::now();
        self.link_up = self.link.is_up().await;
        self.data_back_by_link();
        if !self.link_up {
            if self.epoch.is_some() {
                info!("system.store: link.down epoch={:?}", self.epoch);
            }
            self.epoch = None;
            self.starting = None;
            self.link_reason = Some("no connection to kunlun-data".into());
        } else {
            if self.epoch.is_some() && self.link.link_up_count() != self.opened_link {
                info!("system.store: link.reconnected epoch={:?}", self.epoch);
                self.epoch = None;
                self.next_open = now;
            }
            // A store blocked only by its emergency journal still opens and loads, so admins can
            // log in and read while the journal is repaired; it writes nothing.
            let journal_only = self.blocked.is_some() && self.journal_blocked;
            if self.epoch.is_none() && (self.blocked.is_none() || journal_only) && now >= self.next_open {
                self.open().await;
            }
            if journal_only
                && self.epoch.is_some()
                && !self.loaded
                && self.in_doubt.is_none()
                && Instant::now() >= self.next_load
            {
                self.load().await;
            }
            if self.epoch.is_some() && self.blocked.is_none() {
                if self.in_doubt.is_some() {
                    if Instant::now() >= self.next_resend {
                        self.resend().await;
                    }
                } else if !self.loaded && Instant::now() >= self.next_load {
                    self.load().await;
                }
                // The emergency suspensions go first: after the write set in doubt, before
                // the bootstrap and every other write.
                if self.loaded
                    && self.in_doubt.is_none()
                    && self.emergency_pending()
                    && Instant::now() >= self.next_recover
                {
                    self.recover().await;
                }
                if self.next_bootstrap.is_some_and(|t| Instant::now() >= t) && !self.emergency_pending() {
                    self.bootstrap().await;
                }
                if self.loaded && self.in_doubt.is_none() && !self.emergency_pending() && self.reconcile_is_due() {
                    self.reconcile().await;
                }
            }
            if Instant::now() >= self.next_status {
                self.poll_status().await;
            }
        }
        self.publish();
    }

    async fn open(&mut self) {
        let now = Instant::now();
        self.next_open = now + self.settings.open_retry;
        let metrics = self.shared.metrics.clone();
        match self.link.open(&self.boot_id).await {
            Ok(OpenReply::Ok(o)) => {
                metrics.opens.inc("ok");
                self.epoch = Some(o.epoch);
                self.opened_link = self.link.link_up_count();
                self.open_head = o.head_seq;
                self.open_publication_head = o.publication_head;
                self.shared
                    .state
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .note_publication_head(o.publication_head);
                self.data_mode = Some(o.mode);
                self.starting = None;
                self.link_reason = None;
                info!(
                    "system.store: open.ok epoch={} head_seq={} publication_head={} mode={:?} nas={:?} schema={}",
                    o.epoch, o.head_seq, o.publication_head, o.mode, o.nas, o.schema_version
                );
                if self.in_doubt.is_some() {
                    self.next_resend = now;
                } else if self.loaded {
                    let head = self.head_seq();
                    if o.head_seq != head {
                        self.block(format!(
                            "kunlun-data's head_seq {} differs from kunlun-system's {head}",
                            o.head_seq
                        ));
                    }
                } else {
                    self.next_load = now;
                }
            }
            Ok(OpenReply::NotReady(d)) => {
                metrics.opens.inc("not_ready");
                debug!("system.store: open.not_ready detail=\"{}\"", d.detail);
                self.starting = Some(if d.detail.is_empty() {
                    "kunlun-data's system store is starting".into()
                } else {
                    d.detail
                });
            }
            Ok(OpenReply::Rejected(r)) => {
                metrics.opens.inc("rejected");
                error!("system.store: open.rejected code={} reason=\"{}\"", r.code, r.reason);
                self.block(format!("kunlun-data refused the open: E{} {}", r.code, r.reason));
            }
            Err(e) => {
                metrics.opens.inc("failed");
                debug!("system.store: open.failed err=\"{e}\"");
                self.link_reason = Some(e.to_string());
            }
        }
    }

    async fn load(&mut self) {
        let started = Instant::now();
        self.next_load = started + self.settings.load_retry;
        let loaded = load_state(
            &self.link,
            self.open_head,
            self.open_publication_head,
            self.settings.page_rows,
            self.settings.task_keep_us,
        )
        .await;
        let result = match loaded {
            Ok(l) => {
                // Answers read back never replace one confirmed in this process.
                let from = now_us() - self.settings.idempotency_window_us;
                restore_answers(&self.link, from, &mut self.idem).await.map(|n| (l, n))
            }
            Err(e) => Err(e),
        };
        match result {
            Ok((l, answers)) => {
                self.shared.metrics.loads.inc("ok");
                let counts: Vec<String> = l.rows.iter().map(|(t, n)| format!("{t}={n}")).collect();
                let generation = l.state.directory().last().map(|p| p.generation());
                let mut state = l.state;
                // The suspensions of the journal are in effect before they are in kunlun-data.
                if let Some(ch) = &self.emergency {
                    ch.overlay(&mut state);
                }
                *self.shared.state.write().unwrap_or_else(|p| p.into_inner()) = state;
                self.loaded = true;
                self.ever_loaded = true;
                self.load_error = None;
                self.next_bootstrap = Some(Instant::now());
                info!(
                    "system.store: load.ok head_seq={} {} publication={generation:?} answers={answers} ms={}",
                    self.open_head,
                    counts.join(" "),
                    started.elapsed().as_millis()
                );
            }
            Err(e) => {
                self.shared.metrics.loads.inc("failed");
                warn!("system.store: load.failed head_seq={} err=\"{e}\"", self.open_head);
                if matches!(
                    e,
                    LoadError::Moved { .. } | LoadError::Link(LinkError::Down(_) | LinkError::Lost(_))
                ) {
                    self.epoch = None;
                }
                self.load_error = Some(e.to_string());
            }
        }
    }

    async fn poll_status(&mut self) {
        self.next_status = Instant::now() + self.settings.status_poll;
        match self.link.status().await {
            Ok(s) => {
                if s.last_check == Some(CheckState::Mismatch) && self.blocked.is_none() {
                    self.block("kunlun-data's storage check found a mismatch".into());
                }
                // A finished replay of kunlun-data's buffer is followed by a reconciliation.
                if self.last_replay_us.is_some_and(|seen| seen != s.last_replay_us) && s.last_replay_us.is_some() {
                    info!(
                        "system.store: reconcile.after_replay last_replay_us={:?}",
                        s.last_replay_us
                    );
                    self.reconcile_due = true;
                }
                self.last_replay_us = Some(s.last_replay_us);
                self.data_mode = Some(s.mode);
                self.data_status = Some(s);
            }
            Err(e) => debug!("system.store: status.failed err=\"{e}\""),
        }
    }

    fn reconcile_is_due(&self) -> bool {
        if self.reconcile_retry.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        self.reconcile_due || self.next_reconcile_us.is_some_and(|t| now_us() >= t)
    }

    /// Runs the business reconciliation at once (tests and operators).
    pub(crate) fn request_reconcile(&mut self) {
        self.reconcile_due = true;
        self.reconcile_retry = None;
    }

    /// The business reconciliation: kunlun-data's totals of the ledger tables against the
    /// projections in memory. It runs inside the actor, so no write changes either side
    /// meanwhile.
    async fn reconcile(&mut self) {
        let metrics = self.shared.metrics.clone();
        let q = DataQuery::SystemDigest(DigestQuery {
            request_id: self.link.query_id(),
        });
        let answer: Result<DigestAnswer, LinkError> = self.link.query(&q).await;
        let d = match answer {
            Ok(d) if d.result == SystemQueryResult::Ok => d,
            Ok(d) => {
                metrics.reconciliations.inc("failed");
                warn!(
                    "system.store: reconcile.failed result={:?} detail=\"{}\" retry.ms={}",
                    d.result,
                    d.detail,
                    RECONCILE_RETRY.as_millis()
                );
                self.reconcile_retry = Some(Instant::now() + RECONCILE_RETRY);
                return;
            }
            Err(e) => {
                metrics.reconciliations.inc("failed");
                warn!(
                    "system.store: reconcile.failed err=\"{e}\" retry.ms={}",
                    RECONCILE_RETRY.as_millis()
                );
                self.reconcile_retry = Some(Instant::now() + RECONCILE_RETRY);
                return;
            }
        };
        let head = self.head_seq();
        if d.max_seq != head {
            metrics.reconciliations.inc("failed");
            warn!("system.store: reconcile.failed max_seq={} head_seq={head} reason=\"kunlun-data answered for another head\"", d.max_seq);
            self.reconcile_retry = Some(Instant::now() + RECONCILE_RETRY);
            return;
        }
        self.reconcile_retry = None;
        self.reconcile_due = false;
        if let Some((tz, at)) = self.settings.reconcile {
            self.next_reconcile_us = Some(next_local(tz, at, now_us()));
        }
        if d.partial {
            metrics.reconciliations.inc("partial");
            warn!("system.store: reconcile.partial max_seq={} detail=\"{}\" hint=\"kunlun-data cannot read its NAS; the reconciliation runs again after its replay\"", d.max_seq, d.detail);
            return;
        }
        let diffs = {
            let s = self.shared.state.read().unwrap_or_else(|p| p.into_inner());
            crate::ledger::reconcile::compare(&d, s.ledger(), RECONCILE_SHOWN)
        };
        if diffs.is_empty() {
            metrics.reconciliations.inc("ok");
            info!(
                "system.store: reconcile.ok head_seq={head} balances={} lots={} txns={}",
                d.balances.len(),
                d.lots.len(),
                d.txn_states.len()
            );
            return;
        }
        metrics.reconciliations.inc("mismatch");
        error!(
            "system.store: reconcile.mismatch head_seq={head} diffs=\"{}\"",
            diffs.join("; ")
        );
        self.block(format!(
            "E9200 the ledger reconciliation found differences at head {head}: {}",
            diffs.join("; ")
        ));
    }

    /// The first admin, then the `clients.toml` import; retried after `load_retry_ms` while
    /// kunlun-data cannot take them.
    async fn bootstrap(&mut self) {
        self.next_bootstrap = None;
        if !self.loaded {
            return;
        }
        if !self.bootstrap_admin().await || !self.import_clients().await {
            self.next_bootstrap = Some(Instant::now() + self.settings.load_retry);
            return;
        }
        self.shared
            .bootstrapped
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Imports `[bootstrap] import_clients` into a store without accounts; `false` to retry.
    async fn import_clients(&mut self) -> bool {
        let path = self.bootstrap.import_clients.trim().to_string();
        if path.is_empty() {
            return true;
        }
        if !self.import_started
            && self
                .shared
                .state
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .accounts()
                .next()
                .is_some()
        {
            return true;
        }
        let records = match import::read_clients(std::path::Path::new(&path)) {
            Ok(r) => r,
            Err(e) => {
                error!("system.store: bootstrap.import.failed path=\"{path}\" err=\"{e}\"");
                return true;
            }
        };
        if records.is_empty() {
            info!("system.store: bootstrap.import path=\"{path}\" accounts=0");
            return true;
        }
        self.import_started = true;
        let total = records.len();
        for (fund, chunk) in import::plan(records) {
            let n = chunk.len();
            match self
                .execute(
                    Caller::system(),
                    None,
                    "bootstrap.import_clients",
                    import::prepare(fund.clone(), chunk, path.clone()),
                )
                .await
            {
                Ok(done) => info!(
                    "system.store: bootstrap.import path=\"{path}\" fund={fund} accounts={n} imported={}",
                    done.result["accounts"]
                ),
                Err(e) => {
                    warn!("system.store: bootstrap.import.failed path=\"{path}\" fund={fund} err=\"{e}\"");
                    return false;
                }
            }
        }
        info!("system.store: bootstrap.import.done path=\"{path}\" accounts={total}");
        self.import_started = false;
        true
    }

    /// Creates the first admin when the state has none; `false` to retry.
    async fn bootstrap_admin(&mut self) -> bool {
        let hash = self.bootstrap.admin_password_hash.trim().to_string();
        if hash.is_empty() {
            return true;
        }
        let username = self.bootstrap.admin_username.clone();
        let (has_admin, taken) = {
            let s = self.shared.state.read().unwrap_or_else(|p| p.into_inner());
            (s.has_admin(), s.user_by_name(&username).is_some())
        };
        if has_admin {
            return true;
        }
        if taken {
            error!(
                "system.store: bootstrap.admin.skipped user={username} reason=\"the username belongs to a manager\""
            );
            return true;
        }
        let name = username.clone();
        let prepare: PrepareFn = Box::new(move |state, ctx| {
            let user = User {
                id: state.next_user_id(),
                username: name,
                display_name: "Administrator".into(),
                role: Role::Admin,
                status: UserStatus::Active,
                password_hash: hash,
                must_change_password: false,
                failed_logins: 0,
                locked_until_us: None,
                created_us: ctx.now_us,
                created_by: None,
                updated_us: ctx.now_us,
                last_login_us: None,
                version: 1,
            };
            let view = state.user_view(&user);
            let audit = Audit::new("bootstrap.admin", format!("user:{}", user.id)).after(&view);
            Ok(Prepared::new(vec![Change::User(user)], audit, view))
        });
        match self.execute(Caller::system(), None, "bootstrap.admin", prepare).await {
            Ok(_) => {
                info!("system.store: bootstrap.admin user={username}");
                true
            }
            Err(e) => {
                warn!("system.store: bootstrap.admin.failed user={username} err=\"{e}\"");
                false
            }
        }
    }

    // ---------------------------------------------------------------- commands

    async fn unblock(&mut self) -> Result<(), ManagerError> {
        let Some(was) = self.blocked.take() else {
            return Ok(());
        };
        if self.journal_blocked {
            // A corrupt journal stays a block until it reads cleanly again.
            if let Some(ch) = self.emergency.as_mut() {
                ch.reload();
                if let Some(why) = ch.corrupt().map(str::to_string) {
                    self.blocked = Some(was);
                    return Err(emergency::journal_error(format!(
                        "{why}; inspect it with `kunlun-system emergency inspect` and repair it first"
                    )));
                }
            }
            self.journal_blocked = false;
            self.restore_emergency();
        }
        info!("system.store: unblock was=\"{was}\"");
        // The state is read again: a sequence or head difference left it unlike kunlun-data's.
        self.loaded = false;
        self.epoch = None;
        let now = Instant::now();
        self.next_open = now;
        self.next_load = now;
        self.maintain().await;
        Ok(())
    }

    async fn on_write(&mut self, req: WriteRequest) {
        let WriteRequest {
            caller,
            request_id,
            op,
            prepare,
            reply,
        } = req;
        let outcome = self.execute(caller, request_id.clone(), op, prepare).await;
        let outcome = outcome.map_err(|e| match (&request_id, e.request_id.is_none()) {
            (Some(rid), true) => e.with_request_id(rid.clone()),
            _ => e,
        });
        // The mode first: a caller that reads it after the answer sees what the write changed.
        self.publish();
        let _ = reply.send(outcome);
    }

    fn head_seq(&self) -> u64 {
        self.shared.state.read().map(|s| s.head_seq()).unwrap_or(0)
    }

    /// The error a write gets in the current mode, if any.
    async fn admit(&mut self, caller: &Caller, request_id: &Option<String>) -> Result<u64, ManagerError> {
        let since = self.mode.since_us;
        if let Some(r) = &self.blocked {
            return Err(
                ManagerError::new(ManagerErrorCode::LedgerBlocked, format!("the store is blocked: {r}"))
                    .with_since_us(since),
            );
        }
        if !self.ever_loaded {
            return Err(ManagerError::store_unavailable(
                StoreUnavailableReason::Degraded,
                self.settings.load_retry.as_millis() as u64,
                since,
            ));
        }
        if let Some(d) = &self.in_doubt {
            let mine = request_id.is_some() && d.request_id == *request_id && d.caller.user_id == caller.user_id;
            let e =
                ManagerError::store_unavailable(StoreUnavailableReason::InDoubt, self.settings.retry_after_ms, since);
            return Err(if mine { e.with_in_doubt(d.reference()) } else { e });
        }
        self.link_up = self.link.is_up().await;
        if !self.link_up || self.data_exited.is_some() {
            self.epoch = None;
        }
        match self.epoch {
            // Emergency suspensions waiting for kunlun-data are written before any other write.
            Some(_) if self.link_up && self.loaded && self.emergency_pending() => Err(ManagerError::store_unavailable(
                StoreUnavailableReason::DataStarting,
                self.settings.retry_after_starting_ms,
                since,
            )),
            Some(epoch) if self.link_up && self.loaded => Ok(epoch),
            _ if self.data_exited.is_none() && (self.starting.is_some() || (self.link_up && !self.loaded)) => {
                Err(ManagerError::store_unavailable(
                    StoreUnavailableReason::DataStarting,
                    self.settings.retry_after_starting_ms,
                    since,
                ))
            }
            _ => Err(ManagerError::store_unavailable(
                StoreUnavailableReason::DataUnavailable,
                self.settings.retry_after_ms,
                since,
            )),
        }
    }

    /// One write: replay, mode check, prepare, write set, K28, settle.
    async fn execute(
        &mut self,
        caller: Caller,
        request_id: Option<String>,
        op: &'static str,
        prepare: PrepareFn,
    ) -> WriteOutcome {
        let metrics = self.shared.metrics.clone();
        if let (Some(user), Some(rid)) = (caller.user_id, request_id.as_deref()) {
            if let Some(r) = self.idem.get(user, rid) {
                if r.op != op {
                    metrics.writes.inc("refused");
                    return Err(ManagerError::from_code(
                        4005,
                        format!("request_id {rid} was already used for {}", r.op),
                    ));
                }
                metrics.writes.inc("replayed");
                return Ok(Done {
                    result: r.result.clone(),
                    replayed: true,
                });
            }
        }
        let epoch = match self.admit(&caller, &request_id).await {
            Ok(e) => e,
            Err(e) => {
                metrics.writes.inc(if e.code == ManagerErrorCode::LedgerBlocked.code() {
                    "blocked"
                } else {
                    "unavailable"
                });
                self.publish();
                return Err(e);
            }
        };
        let head = self.head_seq();
        let mut ctx = WriteCtx::new(now_us(), head);
        let prepared = {
            let s = self.shared.state.read().unwrap_or_else(|p| p.into_inner());
            prepare(&s, &mut ctx)
        };
        let prepared = match prepared {
            Ok(p) => p,
            Err(e) => {
                metrics.writes.inc("refused");
                return Err(e);
            }
        };
        if prepared.is_unchanged() {
            return Ok(Done {
                result: prepared.result,
                replayed: false,
            });
        }
        let ws = build_write_set(epoch, head, ctx, &prepared, &caller, request_id.as_deref());
        if let Err(e) = ws.validate().and_then(|()| check_write_set(&ws)) {
            error!(
                "system.store: write.invalid op={op} uid={} err=\"{e}\"",
                ws.write_set_uid
            );
            metrics.writes.inc("rejected");
            return Err(ManagerError::new(
                ManagerErrorCode::StoreRejected,
                format!("the write set breaks the table catalog: {e}"),
            ));
        }
        let size = serde_json::to_vec(&ws).map(|v| v.len()).unwrap_or(usize::MAX);
        if size > MAX_WRITE_SET_BYTES {
            metrics.writes.inc("rejected");
            return Err(ManagerError::new(
                ManagerErrorCode::StoreRejected,
                format!("the write set has {size} bytes; at most {MAX_WRITE_SET_BYTES} are allowed"),
            ));
        }
        let outcome = self.link.write(&ws).await;
        self.settle(
            Pending {
                ws,
                prepared,
                caller,
                request_id,
                op,
                emergency: None,
            },
            outcome,
        )
    }

    /// Gives the acknowledgments of an emergency write set that was not stored back for the
    /// next one.
    fn return_acks(&self, e: Option<EmergencyWrite>) {
        if let Some(e) = e {
            if !e.acks.is_empty() {
                self.shared
                    .emergency_acks
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .extend(e.acks);
            }
        }
    }

    fn settle(&mut self, p: Pending, outcome: Result<WriteReply, LinkError>) -> WriteOutcome {
        let metrics = self.shared.metrics.clone();
        let since = now_us();
        match outcome {
            Ok(WriteReply::Committed(c)) => {
                metrics.writes.inc("committed");
                Ok(self.confirm(p, c))
            }
            Ok(WriteReply::Duplicate(c)) => {
                metrics.writes.inc("duplicate");
                Ok(self.confirm(p, c))
            }
            Ok(WriteReply::Rejected(r))
                if r.code == ManagerErrorCode::StoreStaleEpoch.code()
                    || r.code == ManagerErrorCode::StoreSeqGap.code() =>
            {
                metrics.writes.inc("blocked");
                let why = format!(
                    "kunlun-data refused write set {} with E{}: {}",
                    p.ws.write_set_uid, r.code, r.reason
                );
                self.return_acks(p.emergency);
                self.block(why.clone());
                Err(ManagerError::new(ManagerErrorCode::LedgerBlocked, why).with_since_us(since))
            }
            Ok(WriteReply::Rejected(r)) => {
                metrics.writes.inc("rejected");
                error!(
                    "system.store: write.rejected op={} uid={} code={} reason=\"{}\"",
                    p.op, p.ws.write_set_uid, r.code, r.reason
                );
                if p.emergency.is_some() {
                    // Normal writes may not pass the suspensions; an operator must look first.
                    self.return_acks(p.emergency);
                    self.block(format!(
                        "kunlun-data refused the emergency write set {} with E{}: {}",
                        p.ws.write_set_uid, r.code, r.reason
                    ));
                }
                Err(ManagerError::from_code(
                    r.code,
                    format!("kunlun-data refused the write set: {}", r.reason),
                ))
            }
            Ok(WriteReply::NotReady(d)) => {
                metrics.writes.inc("unavailable");
                self.return_acks(p.emergency);
                self.starting = Some(if d.detail.is_empty() {
                    "kunlun-data could not store the write set".into()
                } else {
                    d.detail
                });
                self.epoch = None;
                Err(ManagerError::store_unavailable(
                    StoreUnavailableReason::DataStarting,
                    self.settings.retry_after_starting_ms,
                    since,
                ))
            }
            Err(e @ (LinkError::Down(_) | LinkError::Refused(_))) => {
                metrics.writes.inc("unavailable");
                warn!("system.store: write.not_sent op={} err=\"{e}\"", p.op);
                self.return_acks(p.emergency);
                self.epoch = None;
                self.link_reason = Some(e.to_string());
                Err(ManagerError::store_unavailable(
                    StoreUnavailableReason::DataUnavailable,
                    self.settings.retry_after_ms,
                    since,
                ))
            }
            Err(e @ (LinkError::Lost(_) | LinkError::Garbled(_))) => {
                metrics.writes.inc("in_doubt");
                warn!(
                    "system.store: in_doubt op={} uid={} seq={}..{} err=\"{e}\"",
                    p.op, p.ws.write_set_uid, p.ws.seq_from, p.ws.seq_to
                );
                let d = InDoubt {
                    ws: p.ws,
                    prepared: p.prepared,
                    caller: p.caller,
                    request_id: p.request_id,
                    op: p.op,
                    since: Instant::now(),
                    emergency: p.emergency,
                };
                let reference = d.reference();
                self.in_doubt = Some(d);
                self.next_resend = Instant::now() + self.settings.in_doubt_retry;
                Err(ManagerError::store_unavailable(
                    StoreUnavailableReason::InDoubt,
                    self.settings.retry_after_ms,
                    since,
                )
                .with_in_doubt(reference))
            }
        }
    }

    /// Applies a confirmed write set and remembers its answer.
    fn confirm(&mut self, p: Pending, c: Committed) -> Done {
        {
            let mut s = self.shared.state.write().unwrap_or_else(|e| e.into_inner());
            s.apply(&p.prepared.changes, p.ws.seq_to);
        }
        if c.head_seq != p.ws.seq_to {
            warn!(
                "system.store: head.unexpected uid={} seq_to={} head_seq={}",
                p.ws.write_set_uid, p.ws.seq_to, c.head_seq
            );
        }
        if let (Some(user), Some(rid)) = (p.caller.user_id, p.request_id.as_deref()) {
            self.idem.put(user, rid, p.op, p.prepared.result.clone(), now_us());
        }
        for (user_id, reason) in &p.prepared.revoke {
            let keep_session = p.caller.session_id.filter(|_| p.caller.user_id == Some(*user_id));
            let _ = self.shared.notices.send(Notice::Revoke {
                user_id: *user_id,
                reason,
                keep_session,
            });
        }
        // The publications of an emergency write set went out when they were journaled.
        if p.emergency.is_none() {
            for c in &p.prepared.changes {
                if let Change::Publication(publication) = c {
                    let _ = self.shared.notices.send(Notice::Published(publication.clone()));
                }
            }
        }
        for n in &p.prepared.notices {
            let _ = self.shared.notices.send(n.clone());
        }
        debug!(
            "system.store: write.committed op={} uid={} seq={}..{} durable={:?}",
            p.op, p.ws.write_set_uid, p.ws.seq_from, p.ws.seq_to, c.durable
        );
        if let Some(e) = p.emergency {
            self.emergency_persisted(&e.batch, &p.ws.write_set_uid, c);
        }
        Done {
            result: p.prepared.result,
            replayed: false,
        }
    }

    async fn resend(&mut self) {
        let Some(d) = self.in_doubt.take() else {
            return;
        };
        let Some(epoch) = self.epoch else {
            self.in_doubt = Some(d);
            return;
        };
        let mut ws = d.ws.clone();
        ws.epoch = epoch;
        let metrics = self.shared.metrics.clone();
        let waited = d.since.elapsed().as_millis();
        match self.link.write(&ws).await {
            Ok(reply @ (WriteReply::Committed(_) | WriteReply::Duplicate(_))) => {
                let (label, c) = match reply {
                    WriteReply::Committed(c) => ("committed", c),
                    WriteReply::Duplicate(c) => ("duplicate", c),
                    _ => unreachable!("matched above"),
                };
                metrics.resolved.inc(label);
                info!(
                    "system.store: in_doubt.resolved uid={} outcome={label} ms={waited}",
                    ws.write_set_uid
                );
                let p = Pending {
                    ws,
                    prepared: d.prepared,
                    caller: d.caller,
                    request_id: d.request_id,
                    op: d.op,
                    emergency: d.emergency,
                };
                self.confirm(p, c);
            }
            Ok(WriteReply::Rejected(r))
                if r.code == ManagerErrorCode::StoreStaleEpoch.code()
                    || r.code == ManagerErrorCode::StoreSeqGap.code() =>
            {
                metrics.resolved.inc("rejected");
                error!(
                    "system.store: in_doubt.rejected uid={} code={} reason=\"{}\"",
                    ws.write_set_uid, r.code, r.reason
                );
                self.return_acks(d.emergency);
                self.block(format!(
                    "kunlun-data refused write set {} (in doubt) with E{}: {}",
                    ws.write_set_uid, r.code, r.reason
                ));
            }
            Ok(WriteReply::Rejected(r)) => {
                metrics.resolved.inc("rejected");
                error!(
                    "system.store: in_doubt.rejected uid={} code={} reason=\"{}\"",
                    ws.write_set_uid, r.code, r.reason
                );
                if d.emergency.is_some() {
                    self.return_acks(d.emergency);
                    self.block(format!(
                        "kunlun-data refused the emergency write set {} (in doubt) with E{}: {}",
                        ws.write_set_uid, r.code, r.reason
                    ));
                }
            }
            Ok(WriteReply::NotReady(n)) => {
                self.starting = Some(n.detail);
                self.epoch = None;
                self.in_doubt = Some(d);
            }
            Err(e) => {
                debug!(
                    "system.store: in_doubt.resend.failed uid={} err=\"{e}\"",
                    ws.write_set_uid
                );
                if matches!(e, LinkError::Down(_) | LinkError::Refused(_)) {
                    self.epoch = None;
                }
                self.in_doubt = Some(d);
            }
        }
        self.next_resend = Instant::now() + self.settings.in_doubt_retry;
    }

    fn block(&mut self, why: String) {
        if self.blocked.is_none() {
            error!("system.store: blocked reason=\"{why}\"");
            self.blocked = Some(why);
        }
    }

    // ---------------------------------------------------------------- modes

    fn compute_mode(&self) -> (StoreMode, Option<String>, Option<StoreUnavailableReason>) {
        if let Some(r) = &self.blocked {
            return (StoreMode::Blocked, Some(r.clone()), None);
        }
        if !self.ever_loaded {
            let why = self
                .load_error
                .clone()
                .or_else(|| self.starting.clone())
                .or_else(|| self.link_reason.clone())
                .unwrap_or_else(|| "loading the state".into());
            return (StoreMode::Degraded, Some(why), Some(StoreUnavailableReason::Degraded));
        }
        if let Some(d) = &self.in_doubt {
            return (
                StoreMode::InDoubt,
                Some(format!("write set {} awaits confirmation", d.ws.write_set_uid)),
                Some(StoreUnavailableReason::InDoubt),
            );
        }
        if let Some(why) = &self.data_exited {
            return (
                StoreMode::DataUnavailable,
                Some(why.clone()),
                Some(StoreUnavailableReason::DataUnavailable),
            );
        }
        if !self.link_up || (self.epoch.is_none() && self.starting.is_none()) {
            let why = self
                .link_reason
                .clone()
                .unwrap_or_else(|| "no connection to kunlun-data".into());
            return (
                StoreMode::DataUnavailable,
                Some(why),
                Some(StoreUnavailableReason::DataUnavailable),
            );
        }
        if let Some(s) = &self.starting {
            return (
                StoreMode::DataStarting,
                Some(s.clone()),
                Some(StoreUnavailableReason::DataStarting),
            );
        }
        if !self.loaded {
            let why = self
                .load_error
                .clone()
                .unwrap_or_else(|| "loading the state again".into());
            return (
                StoreMode::DataStarting,
                Some(why),
                Some(StoreUnavailableReason::DataStarting),
            );
        }
        if self.emergency_pending() {
            let n = self.emergency.as_ref().map_or(0, |c| c.pending().len());
            return (
                StoreMode::DataStarting,
                Some(format!("writing {n} emergency suspensions to kunlun-data")),
                Some(StoreUnavailableReason::DataStarting),
            );
        }
        (StoreMode::Normal, None, None)
    }

    /// Publishes a changed mode and refreshes the status snapshot.
    fn publish(&mut self) {
        let (mode, reason, unavailable) = self.compute_mode();
        let now = now_us();
        let launcher_changed =
            self.data_restarts != self.mode.data_restarts || self.launcher_gave_up != self.mode.launcher_gave_up;
        if mode != self.mode.mode
            || reason != self.mode.reason
            || self.data_mode != self.mode.data_mode
            || launcher_changed
        {
            let since_us = if mode != self.mode.mode {
                now
            } else {
                self.mode.since_us
            };
            if mode != self.mode.mode {
                info!(
                    "system.store: mode from={:?} to={mode:?} reason=\"{}\"",
                    self.mode.mode,
                    reason.as_deref().unwrap_or("")
                );
            }
            self.mode = ModeInfo {
                mode,
                since_us,
                reason,
                unavailable,
                data_mode: self.data_mode,
                data_restarts: self.data_restarts,
                launcher_gave_up: self.launcher_gave_up,
            };
            self.shared.mode_tx.send_replace(self.mode.clone());
        }
        if matches!(
            mode,
            StoreMode::DataUnavailable | StoreMode::DataStarting | StoreMode::Degraded
        ) {
            let since = *self.unavailable_since.get_or_insert_with(Instant::now);
            if !self.alerted && since.elapsed() >= self.settings.unavailable_alert {
                self.alerted = true;
                error!(
                    "system.store: data.unavailable.long ms={} mode={mode:?} reason=\"{}\"",
                    since.elapsed().as_millis(),
                    self.mode.reason.as_deref().unwrap_or("")
                );
            }
        } else {
            self.unavailable_since = None;
            self.alerted = false;
        }
        let report = self.emergency_report();
        let mut st = self.shared.status.lock().unwrap_or_else(|p| p.into_inner());
        st.mode = self.mode.mode;
        st.since_us = self.mode.since_us;
        st.reason = self.mode.reason.clone();
        st.epoch = self.epoch;
        st.in_doubt = self.in_doubt.as_ref().map(InDoubt::reference);
        st.data = self.data_status.clone();
        st.emergency = report.status.clone();
        drop(st);
        *self.shared.emergency.lock().unwrap_or_else(|p| p.into_inner()) = report;
    }

    fn emergency_report(&self) -> EmergencyReport {
        let Some(ch) = &self.emergency else {
            return EmergencyReport::default();
        };
        EmergencyReport {
            enabled: true,
            journal: Some(ch.path().display().to_string()),
            corrupt: ch.corrupt().map(str::to_string),
            status: ch.status(),
            pending: ch
                .pending()
                .iter()
                .map(|r| PendingSuspension {
                    seq: r.seq,
                    record_uid: r.record_uid.clone(),
                    full_account: r.full_account,
                    generation: r.generation,
                    ts_us: r.ts_us,
                    actor_username: r.actor_username.clone(),
                    reason: r.reason.clone(),
                })
                .collect(),
        }
    }

    // ---------------------------------------------------------------- emergency channel

    fn emergency_pending(&self) -> bool {
        self.emergency.as_ref().is_some_and(|c| !c.pending().is_empty())
    }

    /// At start (and after a repair): a corrupt journal blocks the store; pending suspensions
    /// are laid over the state, so the emergency publication answers subscribers even before a
    /// load, and their answers are remembered.
    fn restore_emergency(&mut self) {
        let Some(ch) = &self.emergency else {
            return;
        };
        if let Some(why) = ch.corrupt() {
            let why = format!("E9204 {why}");
            self.journal_blocked = true;
            self.block(why);
            return;
        }
        let pending = ch.pending().to_vec();
        if pending.is_empty() {
            return;
        }
        {
            let mut s = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
            ch.overlay(&mut s);
        }
        for r in &pending {
            if let (Some(user), Some(rid)) = (r.actor_user_id, r.request_id.as_deref()) {
                self.idem.restore(
                    user,
                    rid,
                    emergency::OP,
                    serde_json::to_value(r.result(true)).unwrap_or(Value::Null),
                    r.ts_us,
                );
            }
        }
        let newest = pending.last().map_or(0, |r| r.generation);
        info!(
            "system.store: emergency.restored pending={} newest_generation={newest} journal=\"{}\"",
            pending.len(),
            ch.path().display()
        );
    }

    async fn on_emergency(&mut self, req: EmergencyRequest) {
        let EmergencyRequest {
            caller,
            request_id,
            full_account,
            reason,
            reply,
        } = req;
        let outcome = self
            .emergency_suspend(caller, request_id.clone(), full_account, reason)
            .await;
        let outcome = outcome.map_err(|e| match (&request_id, e.request_id.is_none()) {
            (Some(rid), true) => e.with_request_id(rid.clone()),
            _ => e,
        });
        self.publish();
        let _ = reply.send(outcome);
    }

    /// `account.emergency_suspend`: a normal write while kunlun-data takes writes; otherwise
    /// (unavailable, starting, a write set in doubt, suspensions still to be written) the
    /// journal, without waiting for kunlun-data.
    async fn emergency_suspend(
        &mut self,
        caller: Caller,
        request_id: Option<String>,
        full: FullAccount,
        reason: String,
    ) -> WriteOutcome {
        let Some(ch) = &self.emergency else {
            return Err(ManagerError::from_code(
                4004,
                format!(
                    "operation {} is not served by this kunlun-system ([store.emergency] enabled = false)",
                    emergency::OP
                ),
            )
            .with_reason("not_available"));
        };
        if let Some(why) = ch.corrupt() {
            return Err(emergency::journal_error(why.to_string()));
        }
        if let (Some(user), Some(rid)) = (caller.user_id, request_id.as_deref()) {
            if let Some(r) = self.idem.get(user, rid) {
                if r.op != emergency::OP {
                    return Err(ManagerError::from_code(
                        4005,
                        format!("request_id {rid} was already used for {}", r.op),
                    ));
                }
                self.shared.metrics.writes.inc("replayed");
                return Ok(Done {
                    result: r.result.clone(),
                    replayed: true,
                });
            }
        }
        match self.admit(&caller, &request_id).await {
            Ok(_) => match self
                .execute(
                    caller.clone(),
                    request_id.clone(),
                    emergency::OP,
                    emergency::normal_prepare(full, reason.clone()),
                )
                .await
            {
                // Nothing was stored (or the write is in doubt): the journal takes it.
                Err(e) if emergency_mode(&e) => {}
                other => return other,
            },
            Err(e) if emergency_mode(&e) => {}
            Err(e) => return Err(e),
        }
        self.emergency_path(caller, request_id, full, reason)
    }

    /// The journal path: plan on the state, append and sync, then lay it over the state, push
    /// it and answer.
    fn emergency_path(
        &mut self,
        caller: Caller,
        request_id: Option<String>,
        full: FullAccount,
        reason: String,
    ) -> WriteOutcome {
        let floor = self.in_doubt.as_ref().map_or(0, InDoubt::publication_generation);
        let now = now_us();
        let planned = {
            let Some(ch) = &self.emergency else {
                return Err(closed_error());
            };
            let s = self.shared.state.read().unwrap_or_else(|p| p.into_inner());
            ch.plan(&s, &caller, request_id.as_deref(), full, &reason, floor, now)?
        };
        if let Some(ch) = self.emergency.as_mut() {
            ch.append(&planned)?;
        }
        let r = &planned.record;
        {
            let mut s = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
            s.overlay_emergency(
                r.full_account,
                super::EmergencyMark {
                    version: r.after.version,
                    generation: r.generation,
                    record_uid: r.record_uid.clone(),
                    ts_us: r.ts_us,
                },
                planned.publication.clone(),
            );
        }
        let result = serde_json::to_value(r.result(true)).unwrap_or(Value::Null);
        if let (Some(user), Some(rid)) = (caller.user_id, request_id.as_deref()) {
            self.idem.put(user, rid, emergency::OP, result.clone(), now);
        }
        self.shared.metrics.writes.inc("emergency");
        info!(
            "system.store: emergency.suspend account={} generation={} base={} record={} seq={} actor={} reason=\"{}\"",
            r.full_account, r.generation, r.base_generation, r.record_uid, r.seq, r.actor_username, r.reason
        );
        let _ = self.shared.notices.send(Notice::Published(planned.publication.clone()));
        let _ = self.shared.notices.send(Notice::Emergency(AccountEmergencyEvent {
            full_account: r.full_account,
            state: EmergencyState::Pending,
            generation: r.generation,
            record_uid: r.record_uid.clone(),
        }));
        Ok(Done {
            result,
            replayed: false,
        })
    }

    /// The write set of the pending suspensions, before every other write.
    async fn recover(&mut self) {
        self.next_recover = Instant::now() + self.settings.open_retry;
        let Some(epoch) = self.epoch else {
            return;
        };
        let db_head = self
            .shared
            .state
            .read()
            .map(|s| s.directory().publication_head())
            .unwrap_or(0);
        let stored = match self.emergency.as_mut().map(|c| c.mark_stored(db_head)) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                error!("system.store: emergency.write.failed step=persisted_line err=\"{e}\"");
                return;
            }
            None => return,
        };
        if !stored.is_empty() {
            info!("system.store: emergency.stored records={} through_seq={} reason=\"kunlun-data already holds their publications\"", stored.len(), stored.last().map_or(0, |r| r.seq));
            let mut s = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
            for r in &stored {
                s.clear_emergency(&r.full_account);
            }
            drop(s);
            for r in &stored {
                let _ = self.shared.notices.send(Notice::Emergency(AccountEmergencyEvent {
                    full_account: r.full_account,
                    state: EmergencyState::Persisted,
                    generation: r.generation,
                    record_uid: r.record_uid.clone(),
                }));
            }
            if let Some(ch) = self.emergency.as_mut() {
                if let Err(e) = ch.archive(now_us()) {
                    error!("system.store: emergency.write.failed step=archive err=\"{e}\"");
                }
            }
        }
        let mut acks = std::mem::take(&mut *self.shared.emergency_acks.lock().unwrap_or_else(|p| p.into_inner()));
        let built = {
            let s = self.shared.state.read().unwrap_or_else(|p| p.into_inner());
            self.emergency.as_ref().map(|c| c.batch(&s, epoch, &mut acks, now_us()))
        };
        // Acknowledgments of other generations go back at once.
        self.return_acks(Some(EmergencyWrite {
            batch: Batch {
                through_seq: 0,
                records: Vec::new(),
            },
            acks,
        }));
        let w = match built {
            Some(Ok(Some(w))) => w,
            Some(Ok(None)) | None => return,
            Some(Err(e)) => {
                error!("system.store: emergency.write.failed step=build err=\"{e}\"");
                self.block(format!("the emergency write set cannot be built: {e}"));
                return;
            }
        };
        let emergency::BatchWrite {
            ws,
            prepared,
            batch,
            acks,
        } = w;
        info!(
            "system.store: emergency.write records={} through_seq={} uid={} seq={}..{} acks={}",
            batch.records.len(),
            batch.through_seq,
            ws.write_set_uid,
            ws.seq_from,
            ws.seq_to,
            acks.len()
        );
        let outcome = self.link.write(&ws).await;
        let p = Pending {
            ws,
            prepared,
            caller: Caller::system(),
            request_id: None,
            op: PERSIST_OP,
            emergency: Some(EmergencyWrite { batch, acks }),
        };
        if let Err(e) = self.settle(p, outcome) {
            debug!("system.store: emergency.write.not_stored err=\"{e}\"");
        }
    }

    /// The write set of `batch` is in kunlun-data: the persisted line, the archive, the marks
    /// cleared, the events.
    fn emergency_persisted(&mut self, batch: &Batch, write_set_uid: &str, c: Committed) {
        {
            let mut s = self.shared.state.write().unwrap_or_else(|p| p.into_inner());
            for (full, _, _) in &batch.records {
                s.clear_emergency(full);
            }
        }
        match self.emergency.as_mut().map(|ch| ch.persisted(batch.through_seq, write_set_uid, now_us())) {
            Some(Ok(archived)) => info!(
                "system.store: emergency.persisted through_seq={} records={} uid={write_set_uid} durable={:?} archived=\"{}\"",
                batch.through_seq,
                batch.records.len(),
                c.durable,
                archived.map(|p| p.display().to_string()).unwrap_or_default()
            ),
            // Retried by the next recovery from kunlun-data's publication head.
            Some(Err(e)) => error!("system.store: emergency.write.failed step=persisted_line through_seq={} err=\"{e}\"", batch.through_seq),
            None => {}
        }
        for (full, generation, record_uid) in &batch.records {
            let _ = self.shared.notices.send(Notice::Emergency(AccountEmergencyEvent {
                full_account: *full,
                state: EmergencyState::Persisted,
                generation: *generation,
                record_uid: record_uid.clone(),
            }));
        }
    }

    /// `kunlun-system emergency repair --drop <seq>`.
    async fn repair(&mut self, drop: u64) -> Result<Value, ManagerError> {
        let Some(ch) = self.emergency.as_mut() else {
            return Err(
                ManagerError::from_code(4004, "the emergency channel is not enabled").with_reason("not_available")
            );
        };
        let line = emergency::journal::repair(ch.path(), drop)
            .map_err(|e| ManagerError::from_code(4005, e).with_reason("repair"))?;
        ch.reload();
        let corrupt = ch.corrupt().map(str::to_string);
        info!(
            "system.store: emergency.repaired dropped_line={line} still_corrupt={}",
            corrupt.is_some()
        );
        if corrupt.is_none() && self.journal_blocked {
            // The journal was the only reason of the block: start over with it.
            self.journal_blocked = false;
            self.blocked = None;
            self.restore_emergency();
            let now = Instant::now();
            self.loaded = false;
            self.epoch = None;
            self.next_open = now;
            self.next_load = now;
        }
        self.publish();
        Ok(json!({ "dropped_line": line, "corrupt": corrupt, "status": self.emergency.as_ref().map(Channel::status) }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use kunlun_common::customer::AccountStatus;
    use kunlun_common::directory::PublishReason;
    use tokio::sync::broadcast;

    use super::*;
    use crate::config::SystemConfig;
    use crate::directory::publication::{full_views, Publication, PublicationMeta};
    use crate::metrics::SystemMetrics;
    use crate::store::emergency::tests::{account, published_state};
    use crate::store::emergency::{EmergencySettings, SyncHook};
    use crate::store::{EmergencyReport, State};

    #[test]
    fn the_reconciliation_runs_at_the_next_local_time() {
        let at = chrono::NaiveTime::from_hms_opt(7, 55, 0).unwrap();
        // 2026-11-04 08:00 Asia/Shanghai: the next one is the next morning.
        assert_eq!(
            next_local(chrono_tz::Asia::Shanghai, at, 1_793_750_400_000_000),
            1_793_836_500_000_000
        );
        // 07:00: the same morning.
        assert_eq!(
            next_local(chrono_tz::Asia::Shanghai, at, 1_793_746_800_000_000),
            1_793_750_100_000_000
        );
    }

    #[test]
    fn closed_store_answers_retriable_unavailable() {
        let e = closed_error();
        assert_eq!(e.code, 6100);
        assert!(e.retriable);
    }

    /// An actor that loaded `state` once and whose kunlun-data is gone (nothing listens), with
    /// the emergency journal in `dir`.
    fn actor(dir: &std::path::Path, state: State, hook: Option<SyncHook>) -> (Actor, Arc<Shared>) {
        let mut cfg = SystemConfig::default();
        cfg.store.enabled = true;
        cfg.store.data_addr = "127.0.0.1:1".into();
        let link = DataLink::start(&cfg);
        let mut settings = StoreSettings::from_config(&cfg.store);
        settings.emergency = Some(EmergencySettings {
            journal: dir.join("emergency.jsonl"),
            archive_keep_days: 30,
            before_sync: hook,
        });
        let mode = ModeInfo {
            mode: StoreMode::DataUnavailable,
            since_us: 1,
            reason: None,
            unavailable: None,
            data_mode: None,
            data_restarts: 0,
            launcher_gave_up: false,
        };
        let (mode_tx, _) = watch::channel(mode.clone());
        let (notices, _) = broadcast::channel(64);
        let shared = Arc::new(Shared {
            state: std::sync::RwLock::new(state),
            status: Mutex::new(kunlun_common::manager::model::StoreStatusView {
                mode: StoreMode::DataUnavailable,
                since_us: 1,
                reason: None,
                epoch: None,
                head_seq: 0,
                in_doubt: None,
                data: None,
                launcher: Vec::new(),
                emergency: Default::default(),
            }),
            mode_tx,
            notices,
            metrics: Arc::new(SystemMetrics::default()),
            bootstrapped: std::sync::atomic::AtomicBool::new(true),
            launcher: std::sync::OnceLock::new(),
            emergency_acks: Mutex::new(Vec::new()),
            emergency: Mutex::new(EmergencyReport::default()),
        });
        let mut a = Actor::new(link, shared.clone(), settings, BootstrapConfig::default(), mode);
        a.ever_loaded = true;
        a.loaded = true;
        (a, shared)
    }

    fn admin() -> Caller {
        Caller {
            user_id: Some(1),
            username: "admin".into(),
            role: Some(Role::Admin),
            peer_ip: Some("203.0.113.13".into()),
            session_id: Some(17),
            client_version: None,
        }
    }

    #[tokio::test]
    async fn the_suspension_is_synced_before_it_is_pushed_or_answered() {
        let dir = tempfile::tempdir().unwrap();
        let fail = Arc::new(AtomicBool::new(true));
        let seen_before_sync: Arc<Mutex<Option<broadcast::Receiver<Notice>>>> = Arc::new(Mutex::new(None));
        let clean = Arc::new(AtomicBool::new(false));
        let (f, s, c) = (fail.clone(), seen_before_sync.clone(), clean.clone());
        let hook: SyncHook = Arc::new(move || {
            // Nothing was pushed while the line is not synced yet.
            if let Some(rx) = s.lock().unwrap().as_mut() {
                c.store(rx.try_recv().is_err(), Ordering::SeqCst);
            }
            if f.load(Ordering::SeqCst) {
                Err(std::io::Error::other("the process died before the sync"))
            } else {
                Ok(())
            }
        });
        let (mut a, shared) = actor(dir.path(), published_state(9), Some(hook));
        *seen_before_sync.lock().unwrap() = Some(shared.notices.subscribe());
        let mut notices = shared.notices.subscribe();
        let full: FullAccount = "B0010000002".parse().unwrap();

        // The sync fails: no success, no push, nothing changed, nothing left in the journal.
        let e = a
            .emergency_suspend(admin(), Some("r-1".into()), full, "compromised password".into())
            .await
            .unwrap_err();
        assert_eq!(e.code, 9204, "{e:?}");
        assert!(notices.try_recv().is_err(), "nothing pushed");
        assert_eq!(
            shared
                .state
                .read()
                .unwrap()
                .account_view(shared.state.read().unwrap().account(&full).unwrap())
                .status,
            AccountStatus::Active
        );
        assert_eq!(
            std::fs::metadata(dir.path().join("emergency.jsonl"))
                .map(|m| m.len())
                .unwrap_or(0),
            0
        );

        // The sync works: pushed and answered only after it.
        fail.store(false, Ordering::SeqCst);
        let done = a
            .emergency_suspend(admin(), Some("r-2".into()), full, "compromised password".into())
            .await
            .unwrap();
        assert!(clean.load(Ordering::SeqCst), "a notice went out before the sync");
        assert_eq!(
            (
                done.result["generation"].as_u64(),
                done.result["pending_persist"].as_bool()
            ),
            (Some(10), Some(true))
        );
        let Ok(Notice::Published(p)) = notices.try_recv() else {
            panic!("the emergency publication is pushed")
        };
        assert_eq!(
            (p.generation(), p.reason(), p.meta().base_generation),
            (10, PublishReason::Emergency, Some(9))
        );
        assert!(
            matches!(notices.try_recv(), Ok(Notice::Emergency(ev)) if ev.state == EmergencyState::Pending && ev.generation == 10)
        );
        let view = {
            let s = shared.state.read().unwrap();
            s.account_view(s.account(&full).unwrap())
        };
        assert_eq!(
            (view.status, view.version, view.pending_persist),
            (AccountStatus::Suspended, 8, true)
        );
        // The same request again is answered with the original result.
        let again = a
            .emergency_suspend(admin(), Some("r-2".into()), full, "compromised password".into())
            .await
            .unwrap();
        assert!(again.replayed && again.result == done.result);
        a.publish();
        assert_eq!(shared.emergency.lock().unwrap().status.pending_records, 1);
        assert_eq!(shared.status.lock().unwrap().emergency.last_generation, Some(10));
    }

    #[tokio::test]
    async fn a_write_in_doubt_does_not_stop_the_suspension_nor_leak_into_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = published_state(9);
        let (mut a, shared) = actor(dir.path(), state.clone(), None);
        // A write set in doubt creates B0010000003 and carries publication 11.
        let new = account("B0010000003", 1);
        let mut after = state.clone();
        after.apply(&[Change::Account(new.clone())], 231);
        let (auth, trading) = full_views(&after, None);
        let meta = PublicationMeta {
            generation: 11,
            published_us: 2,
            reason: PublishReason::Manual,
            base_generation: None,
            actor_user_id: None,
            ledger_hwm: 0,
            effective_days: Default::default(),
        };
        let p11 = Publication::build(meta, auth, trading, vec![]).unwrap();
        let prepared = Prepared::new(
            vec![Change::Account(new), Change::Publication(Arc::new(p11))],
            Audit::new("directory.publish", "directory:11"),
            json!({}),
        );
        let ws = build_write_set(44, 230, WriteCtx::new(2, 230), &prepared, &Caller::system(), None);
        a.in_doubt = Some(InDoubt {
            ws,
            prepared,
            caller: Caller::system(),
            request_id: None,
            op: "directory.publish",
            since: Instant::now(),
            emergency: None,
        });
        let mut notices = shared.notices.subscribe();

        let done = a
            .emergency_suspend(admin(), Some("r-1".into()), "B0010000001".parse().unwrap(), "x".into())
            .await
            .unwrap();
        assert_eq!(
            done.result["generation"].as_u64(),
            Some(12),
            "after the publication in doubt"
        );
        let Ok(Notice::Published(p)) = notices.try_recv() else {
            panic!()
        };
        assert_eq!(
            p.meta().base_generation,
            Some(9),
            "built on the newest pushed publication"
        );
        let accounts: Vec<String> = p.auth_entries().map(|e| e.full_account.to_string()).collect();
        assert_eq!(
            accounts,
            ["B0010000001", "B0010000002"],
            "the account in doubt is not in it"
        );
        // The next one exceeds it, also after a restart of the actor from the journal.
        let done = a
            .emergency_suspend(admin(), None, "B0010000002".parse().unwrap(), "y".into())
            .await
            .unwrap();
        assert_eq!(done.result["generation"].as_u64(), Some(13));
        let (mut b, shared_b) = actor(dir.path(), State::default(), None);
        b.ever_loaded = false;
        b.loaded = false;
        b.restore_emergency();
        let current = shared_b
            .state
            .read()
            .unwrap()
            .directory()
            .last()
            .map(|p| p.generation());
        assert_eq!(
            current,
            Some(13),
            "the journal's newest publication answers subscribers before a load"
        );
        assert_eq!(shared_b.state.read().unwrap().directory().next_generation(), 14);
        // Degraded: no emergency suspension without the complete state.
        let e = b
            .emergency_suspend(admin(), None, "B0010000001".parse().unwrap(), "z".into())
            .await
            .unwrap_err();
        assert_eq!((e.code, e.reason.as_deref()), (6100, Some("degraded")));
    }
}
