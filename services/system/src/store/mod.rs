//! kunlun-system's store: the authoritative state of users, funds and accounts in memory,
//! persisted through kunlun-data.
//!
//! ```text
//! manager op ─► Store::write ─► actor (one at a time)
//!                  1. answer a repeated (user, request_id) with the original result
//!                  2. mode check: degraded 6100, blocked 9200, in doubt / data unavailable / starting 6100
//!                  3. prepare against the state → changes, audit row, result
//!                  4. write set (whole rows, one audit row, seq from head + 1) ─K28 write─► kunlun-data
//!                  5. committed / duplicate → apply to memory → answer
//!                     rejected 9203 → not applied; 9201 / 9202 → blocked
//!                     no answer in time → in doubt: resent with the same write_set_uid every
//!                     in_doubt_retry_ms; new writes get 6100 in_doubt meanwhile
//! ```
//!
//! | Module | Contents |
//! |---|---|
//! | [`actor`] | The single writer: open, load, writes, in-doubt resends, status polls, modes |
//! | [`link`] | K28 and K12 on the `system_store` channel |
//! | [`load`] | The load of the state through `system_state` pages |
//! | [`state`], [`model`] | The state and its records, and their rows |
//! | [`write`] | What an operation prepares, and the write set built from it |
//! | [`idempotency`] | Answers by `(user, request_id)` |
//! | [`import`] | The one-time import of `clients.toml` into an empty store |
//! | [`emergency`] | Emergency suspensions while kunlun-data is unavailable: journal, emergency publication, write after recovery |
//! | [`crate::ledger`] | The fund banks and the ledger, part of the state |
//! | [`ulid`] | ULIDs of rows and write sets |
//!
//! # Modes
//!
//! | Mode | When | Writes | Emergency suspension | Logins |
//! |---|---|---|---|---|
//! | `degraded` | the complete state was never loaded (kunlun-data unreachable, starting, or answering `complete = false`) | 6100 `degraded` | 6100 `degraded` | 6100 `degraded` |
//! | `normal` | loaded, opened, connected | sent | a normal write | yes |
//! | `in_doubt` | a write set awaits confirmation | 6100 `in_doubt` | journal | yes |
//! | `data_unavailable` | K28 is down, the `open` failed, or the launcher saw kunlun-data exit | 6100 `data_unavailable` | journal | yes (from memory) |
//! | `data_starting` | kunlun-data answered `not_ready`, the state is being loaded again, or emergency suspensions are being written | 6100 `data_starting` | journal | yes |
//! | `blocked` | 9201/9202, a refused `open`, a head that differs from kunlun-data's, kunlun-data's storage check reports a mismatch, or a corrupt emergency journal | 9200 | 9200 (9204 for the journal) | yes (read only) |
//!
//! Range allocation, halt control and the launcher never depend on the store.

// `ManagerError` is the error JSON of the manager protocol (about 180 bytes). It is built only
// when a request fails and is moved into the answer, so functions return it by value.
#![allow(clippy::result_large_err)]

pub mod actor;
pub mod emergency;
pub mod idempotency;
pub mod import;
pub mod link;
pub mod load;
pub mod model;
pub mod state;
pub mod ulid;
pub mod write;

use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard};
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::error::StoreUnavailableReason;
use kunlun_common::manager::event::{AccountEmergencyEvent, RiskChangedEvent, TransferStateEvent};
use kunlun_common::manager::model::{EmergencyStatus, StoreMode, StoreStatusView};
use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::system_store::{DataStoreMode, Row};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::config::{BootstrapConfig, StoreConfig, SystemConfig};
use crate::directory::publication::Publication;
use crate::launcher::LauncherStatus;
use crate::metrics::SystemMetrics;

pub use emergency::EmergencySettings;
pub use link::{DataLink, LinkError};
pub use state::{Change, DirectoryState, EmergencyMark, State};
pub use write::{Audit, Caller, PrepareFn, Prepared, WriteCtx};

/// The store's mode as announced to sessions (`ManagerEvent store.mode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeInfo {
    /// Mode.
    pub mode: StoreMode,
    /// Since when (UTC microseconds).
    pub since_us: i64,
    /// Why, in words.
    pub reason: Option<String>,
    /// The E6100 reason writes get in this mode.
    pub unavailable: Option<StoreUnavailableReason>,
    /// kunlun-data's storage mode, when known.
    pub data_mode: Option<DataStoreMode>,
    /// Failures of kunlun-data inside the launcher's restart window.
    pub data_restarts: u32,
    /// The launcher gave up restarting kunlun-data.
    pub launcher_gave_up: bool,
}

/// Something other components must act on once a write is confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Close the sessions of a user.
    Revoke {
        /// User.
        user_id: u64,
        /// `session.revoked` reason.
        reason: &'static str,
        /// The session that made the change on its own user stays open.
        keep_session: Option<u64>,
    },
    /// A directory publication is stored: push it to the consumers, tell the sessions.
    Published(Arc<Publication>),
    /// An account change takes effect at once (suspended, closed, new password, markets
    /// narrowed): the directory publishes a security publication.
    SecurityChange,
    /// An emergency suspension was pushed (`pending`) or written to kunlun-data (`persisted`).
    Emergency(AccountEmergencyEvent),
    /// A transfer changed state (`transfer.state` to the sessions that see its fund).
    Transfer(TransferStateEvent),
    /// The risk settings of an account changed: a `risk` publication follows, and `risk.changed`
    /// goes to the sessions that see its fund.
    Risk(RiskChangedEvent),
    /// Rows of a risk day's baseline are stored.
    RiskBaseline,
    /// A task changed or a fund's tasks were evaluated: a `task` publication follows, and
    /// `task.changed` goes to the sessions that see its fund.
    Task(crate::tasks::TaskNotice),
}

/// A successful write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// The result JSON.
    pub result: Value,
    /// The original result of a repeated `request_id`.
    pub replayed: bool,
}

/// Outcome of a write.
pub type WriteOutcome = Result<Done, ManagerError>;

/// One write handed to the actor.
pub struct WriteRequest {
    /// Who.
    pub caller: Caller,
    /// Idempotency key.
    pub request_id: Option<String>,
    /// Operation name.
    pub op: &'static str,
    /// What to write.
    pub prepare: PrepareFn,
    /// Where the outcome goes.
    pub reply: oneshot::Sender<WriteOutcome>,
}

/// One emergency suspension handed to the actor.
pub struct EmergencyRequest {
    /// Who (an admin, or the host command line).
    pub caller: Caller,
    /// Idempotency key.
    pub request_id: Option<String>,
    /// The account.
    pub full_account: FullAccount,
    /// Why.
    pub reason: String,
    /// Where the outcome goes.
    pub reply: oneshot::Sender<WriteOutcome>,
}

/// Commands of the actor.
pub(crate) enum Command {
    Write(WriteRequest),
    Unblock(oneshot::Sender<Result<(), ManagerError>>),
    Emergency(EmergencyRequest),
    EmergencyRepair(u64, oneshot::Sender<Result<Value, ManagerError>>),
    Reconcile(oneshot::Sender<()>),
}

/// One emergency suspension waiting for kunlun-data (`/admin/emergency/status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingSuspension {
    /// Journal `seq`.
    pub seq: u64,
    /// Record.
    pub record_uid: String,
    /// Account.
    pub full_account: FullAccount,
    /// Emergency publication.
    pub generation: u64,
    /// When.
    pub ts_us: i64,
    /// By whom.
    pub actor_username: String,
    /// Why.
    pub reason: String,
}

/// The emergency channel as `/admin/emergency/status` shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EmergencyReport {
    /// `[store.emergency] enabled`.
    pub enabled: bool,
    /// The journal file.
    pub journal: Option<String>,
    /// Why the journal cannot be used (the store is blocked, E9204).
    pub corrupt: Option<String>,
    /// Counts.
    pub status: EmergencyStatus,
    /// The suspensions not yet in kunlun-data.
    pub pending: Vec<PendingSuspension>,
}

/// Timing settings of the store.
#[derive(Debug, Clone)]
pub struct StoreSettings {
    /// Answer timeout of K28/K12.
    pub request_timeout: Duration,
    /// Resend interval of a write set in doubt.
    pub in_doubt_retry: Duration,
    /// Interval between `open` attempts.
    pub open_retry: Duration,
    /// Interval between load attempts.
    pub load_retry: Duration,
    /// Interval between `status` polls.
    pub status_poll: Duration,
    /// One error log after this long without kunlun-data.
    pub unavailable_alert: Duration,
    /// Rows per `system_state` page.
    pub page_rows: u32,
    /// `retry_after_ms` of an E6100.
    pub retry_after_ms: u64,
    /// `retry_after_ms` of an E6100 `data_starting`.
    pub retry_after_starting_ms: u64,
    /// Window of remembered answers.
    pub idempotency_window_us: i64,
    /// `[store.emergency]`, when enabled.
    pub emergency: Option<EmergencySettings>,
    /// The daily business reconciliation: time zone and local time (`[store] reconcile_at`).
    pub reconcile: Option<(chrono_tz::Tz, chrono::NaiveTime)>,
    /// With `[tasks] enabled`: how long a closed or removed task's newest revision is read back
    /// at a load (microseconds, `[tasks] keep_closed_days`).
    pub task_keep_us: Option<i64>,
}

/// `[store] reconcile_at` in `[directory] timezone`, when set (checked by the configuration).
pub fn reconcile_time(cfg: &SystemConfig) -> Option<(chrono_tz::Tz, chrono::NaiveTime)> {
    let at = cfg.store.reconcile_at.trim();
    if at.is_empty() {
        return None;
    }
    let tz = cfg.directory.timezone.parse::<chrono_tz::Tz>().ok()?;
    crate::config::parse_hhmm("[store] reconcile_at", at)
        .ok()
        .map(|t| (tz, t))
}

impl StoreSettings {
    /// Settings of `[store]` (without the emergency channel, whose journal path also needs
    /// `[system] data_dir`; see [`EmergencySettings::from_config`]).
    pub fn from_config(c: &StoreConfig) -> Self {
        Self {
            request_timeout: c.request_timeout(),
            in_doubt_retry: Duration::from_millis(c.in_doubt_retry_ms),
            open_retry: Duration::from_millis(c.open_retry_ms),
            load_retry: Duration::from_millis(c.load_retry_ms),
            status_poll: Duration::from_millis(c.status_poll_ms),
            unavailable_alert: Duration::from_millis(c.data_unavailable_alert_ms),
            page_rows: c.load_page_rows,
            retry_after_ms: c.retry_after_ms,
            retry_after_starting_ms: c.retry_after_starting_ms,
            idempotency_window_us: i64::try_from(c.idempotency_window_ms.saturating_mul(1_000)).unwrap_or(i64::MAX),
            emergency: None,
            reconcile: None,
            task_keep_us: None,
        }
    }
}

/// State shared by the actor and the handles.
pub(crate) struct Shared {
    pub(crate) state: RwLock<State>,
    pub(crate) status: Mutex<StoreStatusView>,
    pub(crate) mode_tx: watch::Sender<ModeInfo>,
    pub(crate) notices: broadcast::Sender<Notice>,
    pub(crate) metrics: Arc<SystemMetrics>,
    /// The first admin and the `clients.toml` import are done (or not needed) after a load.
    pub(crate) bootstrapped: std::sync::atomic::AtomicBool,
    /// The launcher's status, once attached.
    pub(crate) launcher: OnceLock<LauncherStatus>,
    /// Acknowledgments of emergency publications not yet in kunlun-data, by generation; they
    /// go into the write set of the suspension.
    pub(crate) emergency_acks: Mutex<Vec<(u64, Row)>>,
    /// The emergency channel's report.
    pub(crate) emergency: Mutex<EmergencyReport>,
}

/// Handle of the store.
#[derive(Clone)]
pub struct Store {
    tx: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    link: Arc<DataLink>,
    settings: Arc<StoreSettings>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

/// The running actor.
pub struct StoreTask {
    handle: JoinHandle<()>,
    stop: watch::Sender<bool>,
    link: Arc<DataLink>,
}

impl StoreTask {
    /// Stops the actor and the link.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.handle).await;
        self.link.stop();
    }
}

impl Store {
    /// Starts the link and the actor of `[store]` (and `[store.emergency]`). Must run inside a
    /// Tokio runtime.
    pub fn start(cfg: &SystemConfig, metrics: Arc<SystemMetrics>) -> (Store, StoreTask) {
        let link = DataLink::start(cfg);
        let mut settings = StoreSettings::from_config(&cfg.store);
        settings.emergency = EmergencySettings::from_config(cfg);
        settings.reconcile = reconcile_time(cfg);
        settings.task_keep_us = cfg
            .tasks
            .enabled
            .then(|| i64::from(cfg.tasks.keep_closed_days).saturating_mul(86_400_000_000));
        Self::start_with(link, settings, cfg.bootstrap.clone(), metrics)
    }

    /// Starts the actor on `link`.
    pub fn start_with(
        link: Arc<DataLink>,
        settings: StoreSettings,
        bootstrap: BootstrapConfig,
        metrics: Arc<SystemMetrics>,
    ) -> (Store, StoreTask) {
        let now = actor::now_us();
        let first = ModeInfo {
            mode: StoreMode::Degraded,
            since_us: now,
            reason: Some("loading the state".into()),
            unavailable: Some(StoreUnavailableReason::Degraded),
            data_mode: None,
            data_restarts: 0,
            launcher_gave_up: false,
        };
        let (mode_tx, _) = watch::channel(first.clone());
        let (notices, _) = broadcast::channel(256);
        let status = StoreStatusView {
            mode: first.mode,
            since_us: now,
            reason: first.reason.clone(),
            epoch: None,
            head_seq: 0,
            in_doubt: None,
            data: None,
            launcher: Vec::new(),
            emergency: Default::default(),
        };
        let shared = Arc::new(Shared {
            state: RwLock::new(State::default()),
            status: Mutex::new(status),
            mode_tx,
            notices,
            metrics,
            bootstrapped: std::sync::atomic::AtomicBool::new(false),
            launcher: OnceLock::new(),
            emergency_acks: Mutex::new(Vec::new()),
            emergency: Mutex::new(EmergencyReport::default()),
        });
        let settings = Arc::new(settings);
        let (tx, rx) = mpsc::channel(256);
        let (stop_tx, stop_rx) = watch::channel(false);
        let actor = actor::Actor::new(link.clone(), shared.clone(), (*settings).clone(), bootstrap, first);
        let handle = tokio::spawn(actor.run(rx, stop_rx));
        (
            Store {
                tx,
                shared,
                link: link.clone(),
                settings,
            },
            StoreTask {
                handle,
                stop: stop_tx,
                link,
            },
        )
    }

    /// The state, read-locked; never hold it across an `.await`.
    pub fn read(&self) -> RwLockReadGuard<'_, State> {
        self.shared.state.read().unwrap_or_else(|p| p.into_inner())
    }

    /// The current mode.
    pub fn mode(&self) -> ModeInfo {
        self.shared.mode_tx.borrow().clone()
    }

    /// Mode changes.
    pub fn watch_mode(&self) -> watch::Receiver<ModeInfo> {
        self.shared.mode_tx.subscribe()
    }

    /// Notices of confirmed writes.
    pub fn notices(&self) -> broadcast::Receiver<Notice> {
        self.shared.notices.subscribe()
    }

    /// Whether the state was loaded and its bootstrap (first admin, `clients.toml` import) has
    /// run: the state is complete for publications.
    pub fn bootstrapped(&self) -> bool {
        self.shared.bootstrapped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The store's state for `store.status` and `/admin/store`.
    pub fn status_view(&self) -> StoreStatusView {
        let mut v = self.shared.status.lock().unwrap_or_else(|p| p.into_inner()).clone();
        v.head_seq = self.read().head_seq();
        v.launcher = self
            .shared
            .launcher
            .get()
            .map(LauncherStatus::views)
            .unwrap_or_default();
        v
    }

    /// Lets the store follow kunlun-data's exits and restarts as the launcher sees them; the
    /// first status attached stays.
    pub fn attach_launcher(&self, status: LauncherStatus) {
        let _ = self.shared.launcher.set(status);
    }

    /// The launcher's status, when attached.
    pub fn launcher(&self) -> Option<&LauncherStatus> {
        self.shared.launcher.get()
    }

    /// Whether `[store.emergency]` is enabled.
    pub fn emergency_enabled(&self) -> bool {
        self.settings.emergency.is_some()
    }

    /// The emergency channel's state.
    pub fn emergency_report(&self) -> EmergencyReport {
        self.shared.emergency.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Every line of the emergency journal (`kunlun-system emergency inspect`); `None` when the
    /// channel is disabled.
    pub fn emergency_inspect(&self) -> Option<std::io::Result<emergency::Inspection>> {
        self.settings
            .emergency
            .as_ref()
            .map(|e| emergency::journal::inspect(&e.journal))
    }

    /// Suspends `full_account` at once: a normal write while kunlun-data is available, the
    /// emergency journal while it is unavailable or a write set is in doubt.
    pub async fn emergency_suspend(
        &self,
        caller: Caller,
        request_id: Option<String>,
        full_account: FullAccount,
        reason: String,
    ) -> WriteOutcome {
        let (reply, rx) = oneshot::channel();
        let closed = || {
            ManagerError::new(ManagerErrorCode::StoreUnavailable, "kunlun-system's store is stopping")
                .with_reason(StoreUnavailableReason::DataUnavailable.as_str())
        };
        let req = EmergencyRequest {
            caller,
            request_id,
            full_account,
            reason,
            reply,
        };
        if self.tx.send(Command::Emergency(req)).await.is_err() {
            return Err(closed());
        }
        rx.await.unwrap_or_else(|_| Err(closed()))
    }

    /// Drops the damaged journal line `drop` (`kunlun-system emergency repair --drop <seq>`);
    /// a journal that reads cleanly afterwards unblocks the store.
    pub async fn emergency_repair(&self, drop: u64) -> Result<Value, ManagerError> {
        let (reply, rx) = oneshot::channel();
        let closed = || ManagerError::new(ManagerErrorCode::StoreUnavailable, "kunlun-system's store is stopping");
        if self.tx.send(Command::EmergencyRepair(drop, reply)).await.is_err() {
            return Err(closed());
        }
        rx.await.unwrap_or_else(|_| Err(closed()))
    }

    /// Keeps the acknowledgment `row` of `generation` for the write set of an emergency
    /// suspension; `false` when `generation` is no emergency publication waiting for kunlun-data.
    pub fn keep_emergency_ack(&self, generation: u64, row: Row) -> bool {
        if !self.read().is_pending_emergency_generation(generation) {
            return false;
        }
        self.shared
            .emergency_acks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((generation, row));
        true
    }

    /// Kept acknowledgments whose emergency publication has reached kunlun-data (they arrived
    /// after its write set left); written like any other acknowledgment.
    pub fn take_settled_emergency_acks(&self) -> Vec<Row> {
        let mut acks = self.shared.emergency_acks.lock().unwrap_or_else(|p| p.into_inner());
        if acks.is_empty() {
            return Vec::new();
        }
        let state = self.read();
        let (settled, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *acks)
            .into_iter()
            .partition(|(g, _)| !state.is_pending_emergency_generation(*g));
        *acks = kept;
        settled.into_iter().map(|(_, r)| r).collect()
    }

    /// Counters.
    pub fn metrics(&self) -> &Arc<SystemMetrics> {
        &self.shared.metrics
    }

    /// Sends `notice` to the components (after writes whose own notices do not cover it).
    pub fn announce(&self, notice: Notice) {
        let _ = self.shared.notices.send(notice);
    }

    /// The link to kunlun-data (K12 reads such as `audit.list`).
    pub fn link(&self) -> &Arc<DataLink> {
        &self.link
    }

    /// Settings.
    pub fn settings(&self) -> &StoreSettings {
        &self.settings
    }

    /// The E6100 of a read that needs kunlun-data while it cannot answer.
    pub fn unavailable_error(&self) -> ManagerError {
        let m = self.mode();
        let (reason, wait) = match m.unavailable {
            Some(StoreUnavailableReason::DataStarting) => (
                StoreUnavailableReason::DataStarting,
                self.settings.retry_after_starting_ms,
            ),
            _ => (StoreUnavailableReason::DataUnavailable, self.settings.retry_after_ms),
        };
        ManagerError::store_unavailable(reason, wait, m.since_us)
    }

    /// Runs one write through the actor.
    pub async fn write(
        &self,
        caller: Caller,
        request_id: Option<String>,
        op: &'static str,
        prepare: PrepareFn,
    ) -> WriteOutcome {
        let (reply, rx) = oneshot::channel();
        let req = WriteRequest {
            caller,
            request_id,
            op,
            prepare,
            reply,
        };
        let closed = || {
            ManagerError::new(ManagerErrorCode::StoreUnavailable, "kunlun-system's store is stopping")
                .with_reason(StoreUnavailableReason::DataUnavailable.as_str())
        };
        if self.tx.send(Command::Write(req)).await.is_err() {
            return Err(closed());
        }
        rx.await.unwrap_or_else(|_| Err(closed()))
    }

    /// Runs the business reconciliation now (when the store is idle; otherwise at the next idle
    /// moment) and returns once the actor took it up.
    pub async fn reconcile_now(&self) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Command::Reconcile(reply)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Leaves `blocked`: the state is loaded again from kunlun-data before writes resume.
    pub async fn unblock(&self) -> Result<(), ManagerError> {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Command::Unblock(reply)).await.is_err() {
            return Err(ManagerError::new(
                ManagerErrorCode::StoreUnavailable,
                "kunlun-system's store is stopping",
            ));
        }
        rx.await.unwrap_or_else(|_| {
            Err(ManagerError::new(
                ManagerErrorCode::StoreUnavailable,
                "kunlun-system's store is stopping",
            ))
        })
    }
}
