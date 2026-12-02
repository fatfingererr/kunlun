//! Session table: session_id allocation, RAII cleanup, per-account index, and the per-session downstream queue.
//!
//! # Downstream queue (two-stage)
//!
//! ```text
//! deliver() ──► front stage (unbounded; caller never blocks) ──► pump ──► back stage bounded channel ──► writer task ──► socket
//!                                                  │
//!                                                  └─ if the back stage stays full past the grace period -> close the session as a slow consumer
//! ```
//!
//! - The fanout side performs a single `send`, so one slow-reading client cannot stall other sessions or the reply lane.
//! - Downstream ordering within a session is guaranteed by its single pump.
//! - The back-stage capacity is `[limits] session_queue_capacity`; if it stays full past
//!   `slow_consumer_grace_ms`, the session is closed with `SlowConsumer` and the client
//!   recovers by querying after reconnecting.
//!
//! # Lifecycle
//!
//! [`SessionTable::open`] returns a [`SessionGuard`]; when the guard is dropped the session is
//! automatically removed from all indexes, and the account link is notified via the closed-event
//! channel to send `SessionClosed`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use dashmap::DashMap;
use kunlun_common::account_id::FullAccount;
use kunlun_common::wire::link::{CloseReason, SessionInfo, SessionOrigin};
use tokio::sync::{mpsc, Notify};

/// Static information of a session.
#[derive(Debug, Clone)]
pub struct SessionMeta {
    /// origin (relay/DMA)
    pub origin: SessionOrigin,
    /// bound account
    pub full_account: FullAccount,
    /// client address (for relay, the original address forwarded by gateway)
    pub peer: SocketAddr,
    /// DMA user id; empty string for Internet clients
    pub user_id: String,
    /// open time (unix milliseconds)
    pub opened_ms: u64,
    /// per-second order entry limit (when set in customer data)
    pub rate_limit_per_sec: Option<u32>,
}

impl SessionMeta {
    /// Convert into the payload of a K4 `SessionOpened`.
    pub fn to_info(&self) -> SessionInfo {
        SessionInfo {
            origin: self.origin,
            peer: self.peer,
            opened_ms: self.opened_ms,
            user_id: self.user_id.clone(),
        }
    }
}

/// A close signal that can only be set once.
#[derive(Debug, Default)]
pub struct CloseSignal {
    reason: OnceLock<CloseReason>,
    notify: Notify,
}

impl CloseSignal {
    /// Set the close reason; only the first call takes effect. Returns whether this call set it.
    pub fn close(&self, reason: CloseReason) -> bool {
        let first = self.reason.set(reason).is_ok();
        if first {
            self.notify.notify_waiters();
        }
        first
    }

    /// The close reason that has been set.
    pub fn reason(&self) -> Option<CloseReason> {
        self.reason.get().copied()
    }

    /// Wait until the session is closed (cancel-safe).
    pub async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.reason.get().is_some() {
                return;
            }
            notified.await;
        }
    }
}

/// A logged-in session.
#[derive(Debug)]
pub struct SessionHandle {
    id: u64,
    meta: SessionMeta,
    front: mpsc::UnboundedSender<Bytes>,
    close: Arc<CloseSignal>,
    announced: AtomicBool,
    pending: Arc<AtomicUsize>,
    delivered: AtomicU64,
}

impl SessionHandle {
    /// Session id.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Static information.
    pub fn meta(&self) -> &SessionMeta {
        &self.meta
    }

    /// Bound account.
    pub fn full_account(&self) -> &FullAccount {
        &self.meta.full_account
    }

    /// Whether this is a DMA session.
    pub fn is_dma(&self) -> bool {
        self.meta.origin == SessionOrigin::Dma
    }

    /// Deliver an already-encoded downstream frame; returns `false` if the session is closed.
    pub fn deliver(&self, frame: Bytes) -> bool {
        if self.close.reason().is_some() {
            return false;
        }
        self.pending.fetch_add(1, Ordering::Relaxed);
        if self.front.send(frame).is_err() {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            return false;
        }
        self.delivered.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Close the session; the reason of the first call wins.
    pub fn close(&self, reason: CloseReason) -> bool {
        self.close.close(reason)
    }

    /// Close reason (`None` while not yet closed).
    pub fn close_reason(&self) -> Option<CloseReason> {
        self.close.reason()
    }

    /// Wait until the session is closed.
    pub async fn closed(&self) {
        self.close.wait().await
    }

    /// Number of downstream frames not yet written to the socket.
    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::Relaxed)
    }

    /// Total downstream frames delivered.
    pub fn delivered(&self) -> u64 {
        self.delivered.load(Ordering::Relaxed)
    }

    /// Whether account has been notified (`SessionOpened`).
    pub fn is_announced(&self) -> bool {
        self.announced.load(Ordering::Acquire)
    }

    /// Try to claim the right to notify account; returns `false` if someone already did.
    pub fn claim_announce(&self) -> bool {
        !self.announced.swap(true, Ordering::AcqRel)
    }

    /// Mark back to unannounced after a notify failure or an account restart.
    pub fn mark_unannounced(&self) {
        self.announced.store(false, Ordering::Release);
    }
}

/// The back-stage queue read by the writer task.
#[derive(Debug)]
pub struct SessionOutbound {
    rx: mpsc::Receiver<Bytes>,
    pending: Arc<AtomicUsize>,
}

impl SessionOutbound {
    /// Take the next frame to write out; returns `None` after the session ends.
    pub async fn recv(&mut self) -> Option<Bytes> {
        let f = self.rx.recv().await?;
        self.pending.fetch_sub(1, Ordering::Relaxed);
        Some(f)
    }

    /// Take the next frame without blocking (for draining before close).
    pub fn try_recv(&mut self) -> Option<Bytes> {
        let f = self.rx.try_recv().ok()?;
        self.pending.fetch_sub(1, Ordering::Relaxed);
        Some(f)
    }
}

/// Session close event (sent to the account link).
#[derive(Debug, Clone, Copy)]
pub struct ClosedEvent {
    /// session id
    pub session_id: u64,
    /// bound account
    pub full_account: FullAccount,
    /// close reason
    pub reason: CloseReason,
    /// whether account was ever notified
    pub announced: bool,
}

/// Session table config.
#[derive(Debug, Clone, Copy)]
pub struct SessionTableConfig {
    /// Base of session_ids (startup time in the high bits, avoiding overlap with old ids after a restart)
    pub id_base: u64,
    /// downstream bounded channel capacity
    pub queue_capacity: usize,
    /// wait limit after the downstream channel fills up
    pub slow_consumer_grace: Duration,
}

impl SessionTableConfig {
    /// Derive the session_id base from the current time: `unix seconds << 24`; at most 16.77 million sessions per startup.
    pub fn id_base_from_now() -> u64 {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        (secs & 0xff_ffff_ffff) << 24
    }
}

/// Session table.
#[derive(Debug)]
pub struct SessionTable {
    cfg: SessionTableConfig,
    next: AtomicU64,
    sessions: DashMap<u64, Arc<SessionHandle>>,
    by_account: DashMap<FullAccount, Vec<u64>>,
    closed_tx: OnceLock<mpsc::UnboundedSender<ClosedEvent>>,
    slow_consumer_total: AtomicU64,
}

impl SessionTable {
    /// Create an empty table.
    pub fn new(cfg: SessionTableConfig) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            next: AtomicU64::new(0),
            sessions: DashMap::new(),
            by_account: DashMap::new(),
            closed_tx: OnceLock::new(),
            slow_consumer_total: AtomicU64::new(0),
        })
    }

    /// Set the receiver of closed events (can only be set once).
    pub fn set_closed_listener(&self, tx: mpsc::UnboundedSender<ClosedEvent>) {
        let _ = self.closed_tx.set(tx);
    }

    /// Open a session: allocate an id, register indexes, and start the downstream pump.
    ///
    /// Must be called inside a tokio runtime.
    pub fn open(self: &Arc<Self>, meta: SessionMeta) -> (SessionGuard, Arc<SessionHandle>, SessionOutbound) {
        let id = self.cfg.id_base + self.next.fetch_add(1, Ordering::AcqRel) + 1;
        let (front_tx, front_rx) = mpsc::unbounded_channel();
        let (out_tx, out_rx) = mpsc::channel(self.cfg.queue_capacity.max(1));
        let pending = Arc::new(AtomicUsize::new(0));
        let close = Arc::new(CloseSignal::default());
        let handle = Arc::new(SessionHandle {
            id,
            meta,
            front: front_tx,
            close: close.clone(),
            announced: AtomicBool::new(false),
            pending: pending.clone(),
            delivered: AtomicU64::new(0),
        });
        self.sessions.insert(id, handle.clone());
        self.by_account.entry(handle.meta.full_account).or_default().push(id);
        tokio::spawn(pump(
            self.clone(),
            id,
            front_rx,
            out_tx,
            close,
            self.cfg.slow_consumer_grace,
        ));
        let guard = SessionGuard {
            table: self.clone(),
            handle: handle.clone(),
        };
        (guard, handle, SessionOutbound { rx: out_rx, pending })
    }

    /// Look up by id.
    pub fn get(&self, id: u64) -> Option<Arc<SessionHandle>> {
        self.sessions.get(&id).map(|e| e.value().clone())
    }

    /// All sessions bound to an account (in open order).
    pub fn by_account(&self, fa: &FullAccount) -> Vec<Arc<SessionHandle>> {
        let ids = match self.by_account.get(fa) {
            Some(v) => v.value().clone(),
            None => {
                return Vec::new();
            }
        };
        ids.into_iter().filter_map(|id| self.get(id)).collect()
    }

    /// All sessions (sorted by id).
    pub fn all(&self) -> Vec<Arc<SessionHandle>> {
        let mut v: Vec<_> = self.sessions.iter().map(|e| e.value().clone()).collect();
        v.sort_by_key(|s| s.id);
        v
    }

    /// Current number of sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether there are no sessions.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Number of accounts with an online session.
    pub fn account_count(&self) -> usize {
        self.by_account.len()
    }

    /// Total number of sessions closed as slow consumers.
    pub fn slow_consumer_total(&self) -> u64 {
        self.slow_consumer_total.load(Ordering::Relaxed)
    }

    /// Close all sessions (used during service shutdown).
    pub fn close_all(&self, reason: CloseReason) {
        for s in self.all() {
            s.close(reason);
        }
    }

    fn remove(&self, handle: &SessionHandle) {
        self.sessions.remove(&handle.id);
        let fa = handle.meta.full_account;
        let mut empty = false;
        if let Some(mut ids) = self.by_account.get_mut(&fa) {
            ids.retain(|x| *x != handle.id);
            empty = ids.is_empty();
        }
        if empty {
            self.by_account.remove_if(&fa, |_, v| v.is_empty());
        }
    }
}

/// RAII guard for a session: removes it from the table and emits a closed event on drop.
#[derive(Debug)]
pub struct SessionGuard {
    table: Arc<SessionTable>,
    handle: Arc<SessionHandle>,
}

impl SessionGuard {
    /// The corresponding session.
    pub fn handle(&self) -> &Arc<SessionHandle> {
        &self.handle
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.handle.close(CloseReason::ClientClosed);
        let reason = self.handle.close_reason().unwrap_or(CloseReason::Other);
        self.table.remove(&self.handle);
        if let Some(tx) = self.table.closed_tx.get() {
            let _ = tx.send(ClosedEvent {
                session_id: self.handle.id,
                full_account: self.handle.meta.full_account,
                reason,
                announced: self.handle.is_announced(),
            });
        }
    }
}

/// Moves frames from the front stage to the back stage; if the back stage stays full past the
/// grace period, closes the session as a slow consumer.
async fn pump(
    table: Arc<SessionTable>,
    id: u64,
    mut front_rx: mpsc::UnboundedReceiver<Bytes>,
    out_tx: mpsc::Sender<Bytes>,
    close: Arc<CloseSignal>,
    grace: Duration,
) {
    loop {
        let frame = tokio::select! {
            biased;
            _ = close.wait() => break,
            f = front_rx.recv() => match f {
                Some(f) => f,
                None => break,
            },
        };
        match out_tx.try_send(frame) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(frame)) => {
                let sent = tokio::select! {
                    biased;
                    _ = close.wait() => break,
                    r = tokio::time::timeout(grace, out_tx.send(frame)) => r,
                };
                match sent {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => break,
                    Err(_) => {
                        if close.close(CloseReason::SlowConsumer) {
                            table.slow_consumer_total.fetch_add(1, Ordering::Relaxed);
                            tracing::warn!(
                                "dispatch.session: slow.consumer.closed session_id={id} grace_ms={}",
                                grace.as_millis()
                            );
                        }
                        break;
                    }
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    fn meta(account: &str, origin: SessionOrigin) -> SessionMeta {
        SessionMeta {
            origin,
            full_account: fa(account),
            peer: "127.0.0.1:5000".parse().unwrap(),
            user_id: String::new(),
            opened_ms: 1,
            rate_limit_per_sec: None,
        }
    }

    fn table(cap: usize, grace_ms: u64) -> Arc<SessionTable> {
        SessionTable::new(SessionTableConfig {
            id_base: 0,
            queue_capacity: cap,
            slow_consumer_grace: Duration::from_millis(grace_ms),
        })
    }

    #[tokio::test]
    async fn ids_are_unique_and_indexes_follow_raii() {
        let t = table(8, 100);
        let (tx, mut rx) = mpsc::unbounded_channel();
        t.set_closed_listener(tx);

        let (g1, h1, _o1) = t.open(meta("A0010000001", SessionOrigin::Relay));
        let (g2, h2, _o2) = t.open(meta("A0010000001", SessionOrigin::Dma));
        let (g3, h3, _o3) = t.open(meta("B0010000002", SessionOrigin::Relay));
        assert_eq!((h1.id(), h2.id(), h3.id()), (1, 2, 3));
        assert_eq!(t.len(), 3);
        assert_eq!(t.account_count(), 2);
        assert_eq!(t.by_account(&fa("A0010000001")).len(), 2);

        h2.close(CloseReason::SlowConsumer);
        drop(g2);
        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.session_id, 2);
        assert_eq!(ev.reason, CloseReason::SlowConsumer);
        assert_eq!(t.by_account(&fa("A0010000001")).len(), 1);

        drop(g1);
        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.session_id, 1);
        assert_eq!(ev.reason, CloseReason::ClientClosed);
        assert!(t.by_account(&fa("A0010000001")).is_empty());
        assert_eq!(t.account_count(), 1);

        drop(g3);
        assert!(t.is_empty());
        assert_eq!(t.account_count(), 0);
        // ids are never reused
        let (_g4, h4, _o4) = t.open(meta("A0010000001", SessionOrigin::Relay));
        assert_eq!(h4.id(), 4);
    }

    #[tokio::test]
    async fn id_base_offsets_ids() {
        let t = SessionTable::new(SessionTableConfig {
            id_base: 1 << 24,
            queue_capacity: 4,
            slow_consumer_grace: Duration::from_millis(10),
        });
        let (_g, h, _o) = t.open(meta("A0010000001", SessionOrigin::Relay));
        assert_eq!(h.id(), (1 << 24) + 1);
    }

    #[tokio::test]
    async fn frames_flow_in_order() {
        let t = table(2, 1000);
        let (_g, h, mut out) = t.open(meta("A0010000001", SessionOrigin::Relay));
        for i in 0..10u8 {
            assert!(h.deliver(Bytes::from(vec![i])));
        }
        for i in 0..10u8 {
            let f = tokio::time::timeout(Duration::from_secs(2), out.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(f[0], i);
        }
        assert_eq!(h.delivered(), 10);
    }

    #[tokio::test]
    async fn slow_consumer_is_closed_after_grace() {
        let t = table(2, 50);
        let (_g, h, _out) = t.open(meta("A0010000001", SessionOrigin::Dma));
        // back-stage capacity is 2 with nobody reading; waiting starts at the 3rd frame and closes after the grace period
        for i in 0..5u8 {
            h.deliver(Bytes::from(vec![i]));
        }
        tokio::time::timeout(Duration::from_secs(2), h.closed()).await.unwrap();
        assert_eq!(h.close_reason(), Some(CloseReason::SlowConsumer));
        assert_eq!(t.slow_consumer_total(), 1);
        assert!(!h.deliver(Bytes::from_static(b"x")));
    }

    #[tokio::test]
    async fn close_signal_first_reason_wins() {
        let s = CloseSignal::default();
        assert!(s.close(CloseReason::Timeout));
        assert!(!s.close(CloseReason::ClientClosed));
        assert_eq!(s.reason(), Some(CloseReason::Timeout));
        s.wait().await;
    }

    #[tokio::test]
    async fn announce_claim_is_exclusive() {
        let t = table(4, 10);
        let (_g, h, _o) = t.open(meta("A0010000001", SessionOrigin::Relay));
        assert!(h.claim_announce());
        assert!(!h.claim_announce());
        h.mark_unannounced();
        assert!(h.claim_announce());
    }
}
