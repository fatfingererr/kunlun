//! The client handle, the state its tasks share, and the retry queue's driver.
//!
//! [`ManagerClient`] is cheap to clone and safe to use from any task (a Tauri command, a CLI).
//! Three tasks run behind it: the connection supervisor (session loop and reconnects), the retry
//! driver (sends due queue entries while a session is up, times entries out), and one short task
//! per attempt. Every request gets a non-zero `u32` correlation number on the connection; its
//! answer frames are assembled and handed to it.
//!
//! - A read is sent once on the current session: no session is [`Error::Disconnected`], a lost
//!   or late answer [`Error::Timeout`] / [`Error::Disconnected`], an error answer
//!   [`Error::Server`].
//! - A write gets a `request_id` (unless the caller set one) and goes through the retry queue
//!   ([`crate::queue`]); the call returns when the write is settled: done, failed, stopped,
//!   timed out, or refused because the queue is full.
//!
//! Dropping every handle closes the connection.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kunlun_common::manager::event::StoreModeEvent;
use kunlun_common::manager::model::{
    AccountView, BankView, DirectoryStatus, FundView, LedgerTxnDetail, StoreStatusView, UserView,
};
use kunlun_common::manager::ops::{
    AccountClose, AccountCreate, AccountCreated, AccountKey, AccountList, AccountPage, AccountResetPassword,
    AccountUpdate, AnnouncementList, AnnouncementPage, AuditList, AuditPage, BankAdjust, BankKey, BankReverse,
    Calendar, ChangePassword, DirectoryPublish, EmergencySuspend, EmergencySuspended, Empty, FundCreate, FundCreated,
    FundKey, FundList, FundPage, FundUpdate, HistoryList, InstrumentDays, InstrumentDaysResult, InstrumentList,
    InstrumentListResult, LedgerList, LedgerPage, NoParams, PasswordReset, PnlAccountDays, PnlAccountDetail,
    PnlAccountDetailAnswer, PnlAccounts, PnlAnswer, PnlFund, PnlFundBoard, PnlFundBoardAnswer, PnlFundDays,
    PnlFundDaysAnswer, PublicationPage, PublishResult, QuoteFetch, QuoteFetchParams, Risk, RiskEventPage, RiskHistory,
    RiskList, RiskPage, RiskReset, RiskSetLevels, RiskSetLimit, StoreUnblock, Task, TaskCreate, TaskEvalPage, TaskGet,
    TaskHistory, TaskHistoryKind, TaskList, TaskPage, TaskRemove, TaskRevisionPage, TaskUpdate, TransferAllocate,
    TransferCancel, TransferList, TransferPage, TransferRecall, TransferResult, TxnKey, UserCreate, UserCreated,
    UserFund, UserKey, UserList, UserPage, UserResetPassword, UserUpdate,
};
use kunlun_common::manager::{
    Call, Event, EventBody, LoginCredential, LoginResult, ManagerError, Op, Reply, Secret, SessionInfo,
};
use kunlun_common::wire::manager::{AssembledResponse, ManagerRequest, ManagerUpstream};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::{debug, info};

use crate::config::{Endpoint, ManagerClientBuilder, ManagerOptions};
use crate::error::Error;
use crate::event::{ConnState, DisconnectReason, Events, ManagerEvent};
use crate::queue::{Answer, Effect, Outcome, PendingQueue, QueueSnapshot};
use crate::supervisor::{self, dial_and_login, login_request, Dialer, Relogin};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A new idempotency key: 32 hexadecimal digits.
pub fn new_request_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Where the frames of the current session go, and the requests waiting for an answer on it.
#[derive(Default)]
struct Link {
    out: Option<mpsc::UnboundedSender<Vec<u8>>>,
    waiting: HashMap<u32, oneshot::Sender<Result<AssembledResponse, &'static str>>>,
}

/// State shared by the handle and its tasks.
pub(crate) struct Shared {
    /// Options; the password is not kept here.
    pub(crate) opts: ManagerOptions,
    pub(crate) cancel: CancellationToken,
    /// The event stream; dropped after [`ManagerEvent::Closed`] so the stream ends.
    events: Mutex<Option<mpsc::UnboundedSender<ManagerEvent>>>,
    link: Mutex<Link>,
    corr: AtomicU32,
    queue: Mutex<PendingQueue>,
    queue_tx: watch::Sender<QueueSnapshot>,
    wake: Notify,
    state_tx: watch::Sender<ConnState>,
    token: Mutex<Option<Secret>>,
    session: Mutex<Option<SessionInfo>>,
    /// Address of the last session's connection
    addr: Mutex<Option<String>>,
    store_mode: Mutex<Option<StoreModeEvent>>,
    relogin: mpsc::Sender<Relogin>,
    stopped: AtomicBool,
}

impl Shared {
    fn new(opts: ManagerOptions, events: mpsc::UnboundedSender<ManagerEvent>, relogin: mpsc::Sender<Relogin>) -> Self {
        let queue = PendingQueue::new(opts.retry.clone());
        Self {
            queue_tx: watch::Sender::new(QueueSnapshot::default()),
            queue: Mutex::new(queue),
            opts,
            cancel: CancellationToken::new(),
            events: Mutex::new(Some(events)),
            link: Mutex::new(Link::default()),
            corr: AtomicU32::new(0),
            wake: Notify::new(),
            state_tx: watch::Sender::new(ConnState::Reconnecting),
            token: Mutex::new(None),
            session: Mutex::new(None),
            addr: Mutex::new(None),
            store_mode: Mutex::new(None),
            relogin,
            stopped: AtomicBool::new(false),
        }
    }

    pub(crate) fn emit(&self, ev: ManagerEvent) {
        if let Some(tx) = lock(&self.events).as_ref() {
            let _ = tx.send(ev);
        }
    }

    pub(crate) fn set_state(&self, s: ConnState) {
        self.state_tx.send_replace(s);
    }

    pub(crate) fn resume_token(&self) -> Option<Secret> {
        lock(&self.token).clone()
    }

    fn now_ms(&self) -> i64 {
        self.opts.clock.now_ms()
    }

    fn next_corr(&self) -> u32 {
        loop {
            let id = self.corr.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if id != 0 {
                return id;
            }
        }
    }

    fn is_online(&self) -> bool {
        lock(&self.link).out.is_some()
    }

    /// A session started on `addr`: frames go to it until it ends.
    pub(crate) fn begin_session(
        &self,
        result: &LoginResult,
        resumed: bool,
        addr: &str,
    ) -> mpsc::UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.link).out = Some(tx);
        *lock(&self.token) = Some(result.resume_token.clone());
        *lock(&self.session) = Some(result.session.clone());
        *lock(&self.addr) = Some(addr.to_string());
        self.set_state(ConnState::Online {
            session_id: result.session.session_id,
        });
        info!(
            "manager.client: session.start session={} user={} resumed={resumed} addr=\"{addr}\"",
            result.session.session_id, result.session.user.username
        );
        self.emit(ManagerEvent::LoggedIn {
            session: Box::new(result.session.clone()),
            resumed,
        });
        self.wake.notify_one();
        rx
    }

    /// The session ended: the requests waiting on it lose their answer.
    pub(crate) fn end_session(&self, reason: DisconnectReason, local: bool) {
        let waiting = {
            let mut link = lock(&self.link);
            link.out = None;
            std::mem::take(&mut link.waiting)
        };
        for (_, w) in waiting {
            let _ = w.send(Err("connection_lost"));
        }
        if !local {
            self.set_state(ConnState::Reconnecting);
        }
        info!("manager.client: session.end reason={reason:?}");
        self.emit(ManagerEvent::Disconnected { reason });
        self.wake.notify_one();
    }

    /// The client stopped for good (idempotent).
    pub(crate) fn finish(&self, error: Option<Error>) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.cancel.cancel();
        let waiting = std::mem::take(&mut lock(&self.link).waiting);
        for (_, w) in waiting {
            let _ = w.send(Err("connection_lost"));
        }
        let effects = lock(&self.queue).close();
        self.apply(effects);
        self.set_state(ConnState::Closed);
        self.emit(ManagerEvent::Closed { error });
        lock(&self.events).take();
    }

    /// An answer is complete.
    pub(crate) fn complete(&self, id: u32, answer: Result<AssembledResponse, &'static str>) {
        let w = lock(&self.link).waiting.remove(&id);
        match w {
            Some(w) => {
                let _ = w.send(answer);
            }
            None => debug!("manager.client: answer.unmatched request={id}"),
        }
    }

    pub(crate) fn on_server_event(&self, ev: Event) {
        match &ev.body {
            EventBody::StoreMode(m) => {
                *lock(&self.store_mode) = Some(m.clone());
            }
            EventBody::TransferState(t) => {
                if let Some(rid) = &t.request_id {
                    let now = self.now_ms();
                    if lock(&self.queue).hurry(rid, now) {
                        self.wake.notify_one();
                    }
                }
            }
            _ => {}
        }
        self.emit(ManagerEvent::Server { event: Box::new(ev) });
    }

    /// Settles callers and announces changes after a queue step, then publishes the queue.
    fn apply(&self, effects: Vec<Effect>) {
        let changed = !effects.is_empty();
        for e in effects {
            match e {
                Effect::Resolve(w, r) => {
                    let _ = w.send(r);
                }
                Effect::Changed(change) => self.emit(ManagerEvent::Queue { change }),
            }
        }
        if changed {
            self.publish_queue();
        }
    }

    fn publish_queue(&self) {
        let snap = lock(&self.queue).snapshot(self.now_ms());
        self.queue_tx.send_replace(snap);
    }

    /// Sends one request on the current session and waits for its answer.
    async fn send_once(&self, json: Vec<u8>) -> Outcome {
        let (id, rx) = {
            let mut link = lock(&self.link);
            let Some(out) = link.out.clone() else {
                return Outcome::NotSent;
            };
            let id = self.next_corr();
            let frame = match ManagerUpstream::Request(ManagerRequest::new(id, json)).to_frame() {
                Ok(f) => f,
                Err(e) => {
                    return Outcome::Answer(Box::new(Reply::err(ManagerError::from_code(
                        4005,
                        format!("the request cannot be sent: {e}"),
                    ))));
                }
            };
            let (tx, rx) = oneshot::channel();
            link.waiting.insert(id, tx);
            if out.send(frame).is_err() {
                link.waiting.remove(&id);
                return Outcome::NotSent;
            }
            (id, rx)
        };
        match tokio::time::timeout(self.opts.request_timeout, rx).await {
            Ok(Ok(Ok(done))) => match Reply::<Value>::decode(&done.json) {
                Ok(reply) => Outcome::Answer(Box::new(reply)),
                Err(e) => {
                    debug!("manager.client: answer.undecodable request={id} err=\"{e}\"");
                    Outcome::Lost("bad_answer")
                }
            },
            Ok(Ok(Err(why))) => Outcome::Lost(why),
            Ok(Err(_)) => Outcome::Lost("connection_lost"),
            Err(_) => {
                lock(&self.link).waiting.remove(&id);
                Outcome::Lost("timeout")
            }
        }
    }
}

/// One attempt of a queued write, then its queue step.
async fn attempt(shared: Arc<Shared>, request_id: String, bytes: Vec<u8>) {
    let outcome = shared.send_once(bytes).await;
    let (now, spread) = (shared.now_ms(), shared.opts.jitter.spread());
    let effects = lock(&shared.queue).on_outcome(&request_id, outcome, now, spread);
    shared.apply(effects);
    shared.wake.notify_one();
}

/// Longest sleep of the retry driver between two looks at the queue (the clock may jump).
const DRIVER_TICK: Duration = Duration::from_secs(1);

/// Sends due entries while a session is up and times entries out.
async fn drive(shared: Arc<Shared>) {
    loop {
        if shared.cancel.is_cancelled() {
            return;
        }
        let now = shared.now_ms();
        let online = shared.is_online();
        let (sends, effects, wake) = {
            let mut q = lock(&shared.queue);
            let mut effects = q.expire(now);
            let sends = if online {
                let (sends, fx) = q.take_due(now);
                effects.extend(fx);
                sends
            } else {
                Vec::new()
            };
            (sends, effects, q.next_wake(online))
        };
        shared.apply(effects);
        for (rid, bytes) in sends {
            debug!("manager.client: retry.send request_id={rid}");
            tokio::spawn(attempt(shared.clone(), rid, bytes));
        }
        let sleep = match wake {
            Some(t) => Duration::from_millis(u64::try_from(t.saturating_sub(now)).unwrap_or(0)).min(DRIVER_TICK),
            None => DRIVER_TICK,
        };
        tokio::select! {
            _ = shared.cancel.cancelled() => return,
            _ = shared.wake.notified() => {}
            _ = tokio::time::sleep(sleep) => {}
        }
    }
}

/// Handle of a manager connection.
#[derive(Clone)]
pub struct ManagerClient {
    shared: Arc<Shared>,
    _guard: Arc<DropGuard>,
}

impl std::fmt::Debug for ManagerClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagerClient")
            .field("endpoint", &self.shared.opts.endpoint)
            .field("state", &self.state())
            .finish()
    }
}

impl ManagerClient {
    /// Options for `endpoint`, `username` and `password`, to adjust and connect.
    pub fn builder(
        endpoint: Endpoint,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> ManagerClientBuilder {
        ManagerClientBuilder::new(endpoint, username, password)
    }

    /// Connects and logs in with the password; returns the handle and its event stream (the
    /// first event is [`ManagerEvent::LoggedIn`]). A failure of this first login is returned
    /// as is (a degraded kunlun-system answers E6100 with `retry_after_ms`); reconnects apply
    /// only to sessions lost after it.
    pub async fn connect(mut opts: ManagerOptions) -> Result<(ManagerClient, Events), Error> {
        opts.validate()?;
        let dialer = Dialer::new(&opts.endpoint, opts.connect_timeout)?;
        let password = std::mem::replace(&mut opts.password, Secret::new(String::new()));
        let login = login_request(
            &opts,
            LoginCredential::Password {
                username: opts.username.clone(),
                password,
            },
        );
        let (est, addr) = dial_and_login(&dialer, &login, opts.login_timeout)
            .await
            .map_err(|f| f.error)?;
        drop(login);
        let (tx, rx) = mpsc::unbounded_channel();
        let (relogin_tx, relogin_rx) = mpsc::channel(1);
        let shared = Arc::new(Shared::new(opts, tx, relogin_tx));
        let out_rx = shared.begin_session(&est.result, false, &addr);
        tokio::spawn(supervisor::supervise(shared.clone(), dialer, est, out_rx, relogin_rx));
        tokio::spawn(drive(shared.clone()));
        let guard = Arc::new(shared.cancel.clone().drop_guard());
        Ok((ManagerClient { shared, _guard: guard }, Events::new(rx)))
    }

    /// Sends a call. A read is sent once; a write (with a new `request_id` unless the call has
    /// one) goes through the retry queue and returns when it is settled.
    pub async fn request(&self, mut call: Call) -> Result<Answer, Error> {
        if self.shared.cancel.is_cancelled() {
            return Err(Error::Closed);
        }
        if !call.op.is_write() {
            let json = call
                .encode()
                .map_err(|e| Error::Protocol(format!("cannot encode {}: {e}", call.op.name())))?;
            return match self.shared.send_once(json).await {
                Outcome::Answer(reply) => match (reply.result, reply.error) {
                    (_, Some(e)) => Err(Error::Server(Box::new(e))),
                    (Some(result), None) => Ok(Answer {
                        result,
                        replayed: reply.replayed,
                        request_id: call.request_id,
                        attempts: 1,
                    }),
                    (None, None) => Err(Error::Protocol("an answer without result or error".into())),
                },
                Outcome::Lost("timeout") => Err(Error::Timeout("the answer")),
                Outcome::Lost(_) | Outcome::NotSent => Err(Error::Disconnected),
            };
        }
        if call.request_id.is_none() {
            call.request_id = Some(new_request_id());
        }
        let request_id = call.request_id.clone().unwrap_or_default();
        let (tx, rx) = oneshot::channel();
        let bytes = {
            let now = self.shared.now_ms();
            lock(&self.shared.queue).begin(call, tx, now)?
        };
        tokio::spawn(attempt(self.shared.clone(), request_id, bytes));
        rx.await.unwrap_or(Err(Error::Closed))
    }

    /// Runs `op` (a write with a new `request_id`) and decodes its result.
    pub async fn call<T: DeserializeOwned>(&self, op: Op) -> Result<T, Error> {
        let call = if op.is_write() {
            Call::write(new_request_id(), op)
        } else {
            Call::read(op)
        };
        self.call_raw(call).await
    }

    /// Runs `op` as a write with the caller's idempotency key and decodes its result.
    pub async fn call_with_id<T: DeserializeOwned>(&self, request_id: impl Into<String>, op: Op) -> Result<T, Error> {
        self.call_raw(Call::write(request_id, op)).await
    }

    async fn call_raw<T: DeserializeOwned>(&self, call: Call) -> Result<T, Error> {
        let name = call.op.name();
        let answer = self.request(call).await?;
        serde_json::from_value(answer.result).map_err(|e| Error::Decode(format!("{name}: {e}")))
    }

    /// The current retry queue.
    pub fn queue_snapshot(&self) -> QueueSnapshot {
        lock(&self.shared.queue).snapshot(self.shared.now_ms())
    }

    /// The retry queue, updated on every change.
    pub fn subscribe_queue(&self) -> watch::Receiver<QueueSnapshot> {
        self.shared.queue_tx.subscribe()
    }

    /// Stops retrying a `retrying` entry ([`Error::NotStoppable`] for one in doubt).
    pub fn stop_retry(&self, request_id: &str) -> Result<(), Error> {
        let effects = lock(&self.shared.queue).stop(request_id)?;
        self.shared.apply(effects);
        Ok(())
    }

    /// Removes a `timed_out` entry.
    pub fn discard(&self, request_id: &str) -> Result<(), Error> {
        let effects = lock(&self.shared.queue).discard(request_id)?;
        self.shared.apply(effects);
        Ok(())
    }

    /// Sends a `timed_out` entry's call again with a new `request_id`; returns when settled.
    pub async fn resubmit(&self, request_id: &str) -> Result<Answer, Error> {
        let (mut call, effects) = lock(&self.shared.queue).take_for_resubmit(request_id)?;
        self.shared.apply(effects);
        call.request_id = Some(new_request_id());
        self.request(call).await
    }

    /// Puts back the entries of a snapshot the manager-app kept: young `retrying` and
    /// `in_doubt` entries resume, the rest are shown as `timed_out`.
    pub fn restore_queue(&self, snapshot: &QueueSnapshot) {
        let now = self.shared.now_ms();
        let effects = lock(&self.shared.queue).restore(snapshot, now);
        self.shared.apply(effects);
        self.shared.wake.notify_one();
    }

    /// The current session (the last one while reconnecting).
    pub fn session(&self) -> Option<SessionInfo> {
        lock(&self.shared.session).clone()
    }

    /// The address the current session logged in on (the last one while reconnecting): the
    /// endpoint's address or, through the gateway, the same host on one of its backup ports.
    pub fn connected_addr(&self) -> Option<String> {
        lock(&self.shared.addr).clone()
    }

    /// The last `store.mode` event.
    pub fn store_mode(&self) -> Option<StoreModeEvent> {
        lock(&self.shared.store_mode).clone()
    }

    /// The current connection state.
    pub fn state(&self) -> ConnState {
        self.shared.state_tx.borrow().clone()
    }

    /// The connection state, updated on every change.
    pub fn watch_state(&self) -> watch::Receiver<ConnState> {
        self.shared.state_tx.subscribe()
    }

    /// Logs in with a password after [`ManagerEvent::LoginRequired`]; the queue continues on the
    /// new session.
    pub async fn relogin(
        &self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<SessionInfo, Error> {
        if self.state() != ConnState::LoginRequired {
            return Err(Error::NotWaitingForLogin);
        }
        let (tx, rx) = oneshot::channel();
        let req = Relogin {
            username: username.into(),
            password: Secret::new(password),
            reply: tx,
        };
        self.shared.relogin.send(req).await.map_err(|_| Error::Closed)?;
        rx.await.unwrap_or(Err(Error::Closed))
    }

    /// Closes the connection and stops every task; waiting writes end with [`Error::Closed`] and
    /// stay in the queue snapshot.
    pub async fn close(&self) {
        self.shared.cancel.cancel();
        let mut state = self.watch_state();
        let _ = tokio::time::timeout(Duration::from_secs(3), state.wait_for(|s| *s == ConnState::Closed)).await;
    }

    /// `session.info`.
    pub async fn session_info(&self) -> Result<SessionInfo, Error> {
        self.call(Op::SessionInfo(NoParams {})).await
    }

    /// `session.change_password`.
    pub async fn change_password(
        &self,
        old_password: impl Into<String>,
        new_password: impl Into<String>,
    ) -> Result<Empty, Error> {
        self.call(Op::SessionChangePassword(ChangePassword {
            old_password: Secret::new(old_password),
            new_password: Secret::new(new_password),
        }))
        .await
    }

    /// `session.logout`: kunlun-system ends the session and the client closes.
    pub async fn logout(&self) -> Result<Empty, Error> {
        self.call(Op::SessionLogout(NoParams {})).await
    }

    /// `store.status` (admin).
    pub async fn store_status(&self) -> Result<StoreStatusView, Error> {
        self.call(Op::StoreStatus(NoParams {})).await
    }
}

macro_rules! typed_ops {
    ($( $(#[$doc:meta])* $name:ident($params:ty) -> $result:ty = $variant:ident; )*) => {
        impl ManagerClient {
            $(
                $(#[$doc])*
                pub async fn $name(&self, params: $params) -> Result<$result, Error> {
                    self.call(Op::$variant(params)).await
                }
            )*
        }
    };
}

typed_ops! {
    /// `fund.list`.
    fund_list(FundList) -> FundPage = FundList;
    /// `fund.get`.
    fund_get(FundKey) -> FundView = FundGet;
    /// `fund.create` (admin).
    fund_create(FundCreate) -> FundCreated = FundCreate;
    /// `fund.update` (admin; a manager may rename its funds).
    fund_update(FundUpdate) -> FundView = FundUpdate;
    /// `user.list` (admin).
    user_list(UserList) -> UserPage = UserList;
    /// `user.get` (admin).
    user_get(UserKey) -> UserView = UserGet;
    /// `user.create` (admin).
    user_create(UserCreate) -> UserCreated = UserCreate;
    /// `user.update` (admin).
    user_update(UserUpdate) -> UserView = UserUpdate;
    /// `user.reset_password` (admin).
    user_reset_password(UserResetPassword) -> PasswordReset = UserResetPassword;
    /// `user.assign_fund` (admin).
    user_assign_fund(UserFund) -> UserView = UserAssignFund;
    /// `user.unassign_fund` (admin).
    user_unassign_fund(UserFund) -> UserView = UserUnassignFund;
    /// `account.list`.
    account_list(AccountList) -> AccountPage = AccountList;
    /// `account.get`.
    account_get(AccountKey) -> AccountView = AccountGet;
    /// `account.create`.
    account_create(AccountCreate) -> AccountCreated = AccountCreate;
    /// `account.update`.
    account_update(AccountUpdate) -> AccountView = AccountUpdate;
    /// `account.reset_password`.
    account_reset_password(AccountResetPassword) -> PasswordReset = AccountResetPassword;
    /// `account.close`.
    account_close(AccountClose) -> AccountView = AccountClose;
    /// `store.unblock` (admin).
    store_unblock(StoreUnblock) -> StoreStatusView = StoreUnblock;
    /// `audit.list`.
    audit_list(AuditList) -> AuditPage = AuditList;
    /// `account.emergency_suspend` (admin; while kunlun-data is unavailable or a write is in doubt).
    account_emergency_suspend(EmergencySuspend) -> EmergencySuspended = AccountEmergencySuspend;
    /// `bank.get`.
    bank_get(BankKey) -> BankView = BankGet;
    /// `bank.adjust` (admin).
    bank_adjust(BankAdjust) -> TransferResult = BankAdjust;
    /// `bank.reverse` (admin).
    bank_reverse(BankReverse) -> TransferResult = BankReverse;
    /// `transfer.allocate`.
    transfer_allocate(TransferAllocate) -> TransferResult = TransferAllocate;
    /// `transfer.recall`.
    transfer_recall(TransferRecall) -> TransferResult = TransferRecall;
    /// `transfer.cancel`.
    transfer_cancel(TransferCancel) -> TransferResult = TransferCancel;
    /// `transfer.list`.
    transfer_list(TransferList) -> TransferPage = TransferList;
    /// `ledger.list`.
    ledger_list(LedgerList) -> LedgerPage = LedgerList;
    /// `ledger.get`.
    ledger_get(TxnKey) -> LedgerTxnDetail = LedgerGet;
    /// `directory.publish` (admin).
    directory_publish(DirectoryPublish) -> PublishResult = DirectoryPublish;
    /// `directory.history`.
    directory_history(HistoryList) -> PublicationPage = DirectoryHistory;
    /// `pnl.fund`.
    pnl_fund(PnlFund) -> PnlAnswer = PnlFund;
    /// `pnl.accounts`.
    pnl_accounts(PnlAccounts) -> PnlAnswer = PnlAccounts;
    /// `pnl.account_detail`.
    pnl_account_detail(PnlAccountDetail) -> PnlAccountDetailAnswer = PnlAccountDetail;
    /// `pnl.fund_board`: today's PnL of one fund in one market, read at once: its fund rows, the
    /// cash of its accounts per currency, its symbol rows (the active tracks unless
    /// `all_symbols`), and whether today is a trading day (E6102 while kunlun-position does not
    /// answer).
    pnl_fund_board(PnlFundBoard) -> PnlFundBoardAnswer = PnlFundBoard;
    /// `pnl.fund_days`: the ended days of one fund in one market and currency, oldest first,
    /// weekends and holidays included (`session` false); days without a day summary are completed
    /// from the fund's fills and ledger (E4005 for a range of more than three years, E6100 while
    /// kunlun-data does not answer).
    pnl_fund_days(PnlFundDays) -> PnlFundDaysAnswer = PnlFundDays;
    /// `pnl.account_days`: the ended days of one account in one market and currency, read like
    /// `pnl.fund_days` from the account's own rows, fills and ledger transfers; the answer names the
    /// account in `full_account` and its days carry no bank transfer PnL (E2300 outside the
    /// session's funds, E4005 for a range of more than three years, E6100 while kunlun-data does not
    /// answer).
    pnl_account_days(PnlAccountDays) -> PnlFundDaysAnswer = PnlAccountDays;
    /// `risk.list`: the risk settings of the accounts, one row per account.
    risk_list(RiskList) -> RiskPage = RiskList;
    /// `risk.get`: the risk settings of one account as they stand on the current risk day (a
    /// manager's settings stay from day to day until changed or reset).
    risk_get(AccountKey) -> Risk = RiskGet;
    /// `risk.set_limit`: the daily trading limit of one currency (based on the settings `version`;
    /// E4103 when it is not current, E5103 for an amount above the baseline cash).
    risk_set_limit(RiskSetLimit) -> Risk = RiskSetLimit;
    /// `risk.set_levels`: the inventory levels of symbols of one market, written at once (E4105
    /// for a level the market's rules do not allow); a level given as 0 sets none on its side.
    risk_set_levels(RiskSetLevels) -> Risk = RiskSetLevels;
    /// `risk.reset`: limits or levels back to the defaults.
    risk_reset(RiskReset) -> Risk = RiskReset;
    /// `risk.history`: changes of the risk settings, newest first.
    risk_history(RiskHistory) -> RiskEventPage = RiskHistory;
    /// `task.list`: one row per task, nearest deadline first.
    task_list(TaskList) -> TaskPage = TaskList;
    /// `task.get`: one task with its accounts (with `live`, every account's position now).
    task_get(TaskGet) -> Task = TaskGet;
    /// `task.create`: a task of one fund for some of its accounts (revision 1; E4106 with a
    /// `reason` for a request the state does not allow).
    task_create(TaskCreate) -> Task = TaskCreate;
    /// `task.update`: any part of a task but its fund, as one new revision (based on `rev`; E4103
    /// when it is not current, E5104 for a removed task).
    task_update(TaskUpdate) -> Task = TaskUpdate;
    /// `task.remove`: some accounts of a task, or the whole task when `accounts` is empty.
    task_remove(TaskRemove) -> Task = TaskRemove;
    /// `instrument.days`: the stored days of the daily A-share instrument master, newest first,
    /// with the newest day's state (E4004 while kunlun-data has no readable instrument master,
    /// E6100 while it does not answer).
    instrument_days(InstrumentDays) -> InstrumentDaysResult = InstrumentDays;
    /// `instrument.list`: one page of a day's instruments in code order (the newest ready day
    /// without `trading_day`); `result` `not_found` or `changed` (start again from the first
    /// page) instead of rows.
    instrument_list(InstrumentList) -> InstrumentListResult = InstrumentList;
    /// `quote.fetch_status` (admin): how kunlun-quote fetches the bars of a market (A-shares with
    /// the default parameters): rounds, capacity, sources and every symbol with its tier and
    /// subscribers (E4004 without the query on either side, E6103 while kunlun-quote does not
    /// answer).
    quote_fetch_status(QuoteFetchParams) -> QuoteFetch = QuoteFetchStatus;
    /// `announcement.list`: the system announcements kunlun-system keeps (created on its host
    /// with `kunlun-system announce`), newest first; read only (E4004 without
    /// `[announcements] enabled`). The `announcement` events (`EventBody::Announcement`) tell what
    /// opens and ends while the session lasts; this list is what stands at login.
    announcement_list(AnnouncementList) -> AnnouncementPage = AnnouncementList;
}

/// A page of `task.history`: revisions or daily judgements, as its `kind` asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskHistoryPage {
    /// `kind` `revisions`: one row per revision, newest first.
    Revisions(TaskRevisionPage),
    /// `kind` `evals`: one row per daily judgement of an account, newest evaluation day first.
    Evals(TaskEvalPage),
}

impl ManagerClient {
    /// `directory.status`.
    pub async fn directory_status(&self) -> Result<DirectoryStatus, Error> {
        self.call(Op::DirectoryStatus(NoParams {})).await
    }

    /// `task.history`: the revisions or the daily judgements of tasks, as `params.kind` asks.
    pub async fn task_history(&self, params: TaskHistory) -> Result<TaskHistoryPage, Error> {
        match params.kind {
            TaskHistoryKind::Revisions => self.task_revisions(params).await.map(TaskHistoryPage::Revisions),
            TaskHistoryKind::Evals => self.task_evals(params).await.map(TaskHistoryPage::Evals),
        }
    }

    /// `task.history` with `kind` `revisions`: one row per revision, newest first (the `kind` of
    /// `params` is ignored).
    pub async fn task_revisions(&self, params: TaskHistory) -> Result<TaskRevisionPage, Error> {
        self.call(Op::TaskHistory(TaskHistory {
            kind: TaskHistoryKind::Revisions,
            ..params
        }))
        .await
    }

    /// `task.history` with `kind` `evals`: one row per daily judgement, newest evaluation day
    /// first (the `kind` of `params` is ignored).
    pub async fn task_evals(&self, params: TaskHistory) -> Result<TaskEvalPage, Error> {
        self.call(Op::TaskHistory(TaskHistory {
            kind: TaskHistoryKind::Evals,
            ..params
        }))
        .await
    }

    /// `calendar.status`: kunlun-quote's A-share trading calendar (E6103 while kunlun-quote does
    /// not answer).
    pub async fn calendar_status(&self) -> Result<Calendar, Error> {
        self.call(Op::CalendarStatus(NoParams {})).await
    }
}
