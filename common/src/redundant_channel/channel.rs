use super::*;
use crate::peer_down_throttle::{LogDecision, PeerDownThrottle};
use crate::uds_mux_protocol::{ChannelId, HandshakeAckFrame};
use anyhow::{anyhow, Result};
use bytes::Bytes;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, RwLock};
use tracing::{debug, error, info, warn};

/// Rolling window length for the resync budget. Exhausting the budget within
/// the window enters the degraded state; once the window expires the budget
/// resets, so a peer that has corrected its baseline recovers on its own
/// without manual intervention.
const RESYNC_BUDGET_WINDOW: Duration = Duration::from_secs(60);

/// Number of teardown-and-reconnect attempts allowed within a single rolling
/// window. Beyond that, switch to the degraded state, trading an "infinite
/// reconnect loop" for "explicit rejects".
const RESYNC_MAX_ATTEMPTS: u32 = 3;

/// Rolling window length for the rebase soft limit.
const REBASE_BUDGET_WINDOW: Duration = Duration::from_secs(60);

/// Minimum interval the rebase cadence is stretched to once the soft limit is
/// exceeded.
///
/// Only the cadence is throttled; rebasing is never stopped: stopping would
/// be equivalent to "stop sending", which directly contradicts the
/// requirement to keep sending even while desynced.
const REBASE_THROTTLED_MIN_INTERVAL: Duration = Duration::from_secs(5);

/// After this many consecutive rebases with the peer's expected value
/// unchanged, conclude that rebasing is not solving the problem and escalate
/// to ERROR.
///
/// When rebasing works the peer moves forward and its expected value must
/// change; staying pinned at the same value means the peer is not advancing
/// its sequencer at all, which is the only case worth paging a human for.
const REBASE_SAME_EXPECTED_ALARM: u32 = 3;

/// Resync budget, degraded flag, and rebase throttle state for sequence
/// desync.
///
/// Desync resolution splits into two mutually exclusive paths based on
/// `keep_sending_on_seq_desync`:
///
/// - Rebase path (true): rebase the local sequence baseline to the peer's
///   expected value and keep sending; never enters the degraded state. The
///   fields from `last_rebase_at` down serve this path's throttling and
///   alerting.
/// - Degraded path (false): the peer accepts the local sequence baseline
///   (recovers naturally after reconnect), or never accepts it (budget
///   exhausted -> degraded state). In the degraded state `send` always
///   returns Err and the business layer's existing reject path takes over,
///   preventing orders from being silently dropped on the peer's Gap branch.
///   `window_start` / `attempts` / `degraded` are only meaningful on this
///   path.
pub(crate) struct ResyncState {
    /// Start of the current rolling window.
    window_start: Instant,
    /// Resync attempts consumed within this window.
    attempts: u32,
    /// Whether the budget is exhausted; when true the `send` family always rejects.
    degraded: bool,
    /// When the last rebase actually completed; `None` means never rebased.
    last_rebase_at: Option<Instant>,
    /// Start of the rebase-count rolling window.
    rebase_window_start: Instant,
    /// Number of rebases completed within this rolling window.
    rebase_attempts: u32,
    /// Sequence number the peer expected at the last rebase.
    last_peer_expected: Option<u64>,
    /// Number of consecutive rebases with the peer's expected value unchanged.
    same_expected_streak: u32,
}

impl ResyncState {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            window_start: now,
            attempts: 0,
            degraded: false,
            last_rebase_at: None,
            rebase_window_start: now,
            rebase_attempts: 0,
            last_peer_expected: None,
            same_expected_streak: 0,
        }
    }
}

/// Decision result of the rebase throttle gate.
enum RebaseGate {
    /// Less than the minimum interval has elapsed since the last rebase; skip
    /// the rebase this round.
    ///
    /// This is not "stop sending": the pending queue is left untouched, and
    /// the peer's next NACK round will bring the rebase back.
    Skip,
    /// Perform the rebase this round.
    Proceed {
        /// Number of rebases within the rolling window, including this one.
        attempts_in_window: u32,
        /// Whether the soft limit is exceeded or the peer's expected value has
        /// stayed unchanged — both mean rebasing is not solving the problem.
        alarm: bool,
        /// Minimum wait in milliseconds before the next allowed rebase.
        next_allowed_ms: u64,
    },
}

pub struct RedundantChannel<T: Transport> {
    pub channel_id: ChannelId,
    pub config: RedundantConfig,
    pub(crate) transport: Arc<T>,
    pub(crate) seq: AtomicU64,
    /// Generation of the sequence numbering scheme.
    ///
    /// Incremented on every sequence rebase. All reads and writes happen
    /// inside the outbox lock — the same lock protects both "rebase
    /// renumbering" and "writer marking frames as sent", so the two can never
    /// interleave into a duplicate window. After taking a frame, the writer
    /// task compares against this value and discards any stale old-numbered
    /// frame without writing it.
    pub(crate) seq_epoch: AtomicU32,
    pub(crate) last_acked: Arc<AtomicU64>,
    pub(crate) outbox: Arc<Outbox>,
    pub(crate) slots: Arc<[ConnectionSlot]>,
    pub(crate) active_idx: AtomicUsize,
    pub(crate) fallback_state: RwLock<FallbackState>,
    pub(crate) fallback: Option<Arc<dyn HttpFallback>>,
    pub(crate) reject_notifier: Option<Arc<dyn RejectNotifier>>,
    pub metrics: Arc<RedundantMetrics>,
    /// Lookup table of in-flight synchronous requests (used by `send_request`
    /// to await the peer's `ProcessReply` response). Uses std Mutex + HashMap
    /// instead of dashmap to avoid an extra feature dependency.
    pub(crate) pending_requests:
        std::sync::Mutex<std::collections::HashMap<u64, tokio::sync::oneshot::Sender<Result<Bytes>>>>,
    /// For a `ProcessReply` not found in `pending_requests` (meaning it is a
    /// server-push, not initiated by a caller `send_request`), forward it to
    /// the business layer via this callback. A typical use is the system ->
    /// account halt-order push (the server-push rides inside a ProcessReply
    /// frame, with seq reserving a high bit on the server side to guarantee
    /// the client pending_requests lookup always misses). Registered by the
    /// caller via `set_server_push_handler`.
    pub(crate) server_push_handler: std::sync::Mutex<Option<Arc<dyn ServerPushHandler>>>,
    /// Wire-side three-step synchronization lock for "seq assignment + outbox
    /// push + writer mpsc enqueue".
    ///
    /// # Why this lock is needed
    ///
    /// There are await points between the three steps inside `send()` /
    /// `send_request()` (outbox.push, writer_tx.read). Without a lock, two
    /// tasks calling in parallel can interleave: Task A gets `seq=10`, Task B
    /// gets `seq=11`, but B enters the mpsc before A -> the writer task pulls
    /// [11, 10] from the mpsc and writes them to the wire -> the server's
    /// classify(11) sees `last_seen=9` and immediately declares a Gap,
    /// triggering a NACK storm.
    ///
    /// `handle_server_nack()` and the boot-time `slot.up.outbox.replay` replay
    /// loop must also take this lock, ensuring "new sends never interleave
    /// with old replays", so that filling the server's detected Gap is not
    /// crossed by new sends creating new Gaps.
    ///
    /// # Scope
    ///
    /// - `send()`: locks the whole fetch_add + outbox.push + dispatch_to_active
    ///   section (including the `failover_active` replay loop inside
    ///   `dispatch_to_active`)
    /// - `send_request()`: locks fetch_add + outbox.push + the dispatch loop
    /// - `handle_server_nack()`: locks the to_resend for-loop
    /// - boot-time `slot.up.outbox.replay`: locks the replay for-loop
    /// - `FireAndForget` model: **skips this lock** (the protocol does not
    ///   guarantee ordering anyway, saving the 100-500 ns lock overhead)
    /// - `failover_active`: does not take the lock directly, because its only
    ///   caller (`dispatch_to_active`) already holds the `send` lock; re-entry
    ///   simply reuses the caller-held lock ownership
    pub(crate) write_order_lock: tokio::sync::Mutex<()>,
    /// Whether any slot has ever completed handshake and entered the Up state.
    ///
    /// Distinguishes two semantically different connection failures: "never
    /// connected during startup" (benign race, logged quietly) vs
    /// "disconnected after having been connected" (a real failure, escalated
    /// to WARN). Once set true it stays true forever; later connection
    /// flapping (disconnect and reconnect) is always treated as a real
    /// failure.
    pub(crate) ever_up: AtomicBool,
    /// Channel creation time. Used with `STARTUP_WARN_GRACE` to decide whether
    /// we are still inside the startup grace period.
    pub(crate) started_at: Instant,
    /// Log throttler for `nack.seq.evicted.from.outbox`.
    ///
    /// While desynced the peer resends the same NACK set on an RTT cadence;
    /// logging every one, a single channel can emit hundreds of thousands of
    /// lines within tens of seconds. The throttler collapses it into four
    /// transitions: "first WARN -> silence -> one ERROR on continued
    /// degradation -> one INFO on recovery".
    pub(crate) nack_evicted_throttle: PeerDownThrottle,
    /// Log throttler for `nack.unsatisfiable.desync`.
    ///
    /// Desync detection itself also runs on the peer's NACK cadence, so it
    /// needs throttling for the same reason as `nack_evicted_throttle`; the
    /// two count separately so that "hole-filling failure" and "baseline
    /// desync" do not mask each other's first events.
    pub(crate) desync_throttle: PeerDownThrottle,
    /// Resync budget and degraded flag for sequence desync.
    pub(crate) resync: std::sync::Mutex<ResyncState>,
    /// Whether a "teardown and rebuild the connection" request is pending.
    ///
    /// On desync detection we only set the flag instead of tearing down the
    /// connection directly — teardown needs the reader task to wind down
    /// naturally, and tearing down synchronously while holding
    /// `write_order_lock` would deadlock against the reader's wind-down. The
    /// reader loop checks the flag after each frame and exits when set,
    /// handing over to the existing reconnect loop.
    pub(crate) resync_requested: AtomicBool,
    /// ack progress notification (same value as `last_acked`)
    pub(crate) acked_tx: watch::Sender<u64>,
    /// Connection-established event counter: incremented when any slot completes handshake and is marked Up
    pub(crate) link_up_tx: watch::Sender<u64>,
}

/// Callback that carries a ProcessReply pushed proactively by the peer rather
/// than answering any in-flight request up to the business layer.
pub trait ServerPushHandler: Send + Sync {
    /// Called when a non-in-flight ProcessReply arrives; `payload` is the
    /// payload bytes of the corresponding ProcessReply (written by the
    /// server-side business worker); `status` is the ProcessReply status byte
    /// (usually `STATUS_OK`).
    fn handle(&self, seq: u64, status: u8, payload: Vec<u8>);
}

impl<T: Transport> RedundantChannel<T> {
    /// Builds the framework core object; does not spawn any connection task —
    /// the caller decides when to start them.
    ///
    /// Callers typically then spawn `run_reconnect_loop(channel.clone(),
    /// slot_idx)` for each slot; tests feed streams directly with a mock
    /// transport.
    pub fn new(
        channel_id: ChannelId,
        transport: Arc<T>,
        config: RedundantConfig,
        fallback: Option<Arc<dyn HttpFallback>>,
        reject_notifier: Option<Arc<dyn RejectNotifier>>,
    ) -> Arc<Self> {
        let outbox = Arc::new(Outbox::new(config.outbox_high_water_bytes));
        let mut vec = Vec::with_capacity(config.slot_count);
        for i in 0..config.slot_count {
            vec.push(ConnectionSlot::new(i));
        }
        Arc::new(Self {
            channel_id,
            transport,
            seq: AtomicU64::new(0),
            seq_epoch: AtomicU32::new(0),
            last_acked: Arc::new(AtomicU64::new(0)),
            outbox,
            slots: Arc::from(vec.into_boxed_slice()),
            active_idx: AtomicUsize::new(0),
            fallback_state: RwLock::new(FallbackState::Wire),
            fallback,
            reject_notifier,
            metrics: Arc::new(RedundantMetrics::default()),
            config,
            pending_requests: std::sync::Mutex::new(std::collections::HashMap::new()),
            server_push_handler: std::sync::Mutex::new(None),
            write_order_lock: tokio::sync::Mutex::new(()),
            ever_up: AtomicBool::new(false),
            started_at: Instant::now(),
            nack_evicted_throttle: PeerDownThrottle::new(),
            desync_throttle: PeerDownThrottle::new(),
            resync: std::sync::Mutex::new(ResyncState::new()),
            resync_requested: AtomicBool::new(false),
            acked_tx: watch::channel(0u64).0,
            link_up_tx: watch::channel(0u64).0,
        })
    }

    /// Registers the server-push handler (receives ProcessReply frames pushed
    /// proactively by the peer, such as system halt-order pushes); one
    /// RedundantChannel corresponds to one handler.
    pub fn set_server_push_handler(&self, handler: Arc<dyn ServerPushHandler>) {
        let mut g = self.server_push_handler.lock().unwrap();
        *g = Some(handler);
    }

    /// Synchronous request (query/reply mode): send the payload and await the
    /// peer's `ProcessReply` response for the matching seq; on timeout the
    /// entry is removed from the pending map and Err is returned.
    ///
    /// After handling the business logic, the peer server should call
    /// `committer.commit_with_reply(seq, status, payload)` to write back a
    /// `ProcessReply` frame, which this side's reader task uses to resolve the
    /// oneshot.
    ///
    /// Query/reply flows such as the system sequence-range allocation use this
    /// API; heartbeats still go through the fire-and-forget `send`.
    pub async fn send_request(self: &Arc<Self>, payload: Bytes, timeout: std::time::Duration) -> Result<Bytes> {
        // Cumulative / Resend: lock the three steps "seq assignment + outbox push + mpsc enqueue",
        if !matches!(self.config.ack_model, AckModel::FireAndForget) {
            self.ensure_link_usable()?;
        }

        // FireAndForget skips — consistent with `send()`.
        let _guard = if matches!(self.config.ack_model, AckModel::FireAndForget) {
            None
        } else {
            Some(self.write_order_lock.lock().await)
        };
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<Bytes>>();
        {
            let mut g = self.pending_requests.lock().unwrap();
            g.insert(seq, tx);
        }
        // diag: boot-race tracing — caller seq assignment time + active slot snapshot
        info!(
            target: "redundant_channel",
            channel = %self.config.channel_label,
            seq,
            active_idx = self.active_idx.load(Ordering::Acquire),
            "common.redundant.channel: send_request.seq.assigned"
        );

        // Push into the outbox to enable failover replay; with the Cumulative
        // ack model entries are evicted by CumulativeAck, with other models the
        // entry is reclaimed by the outbox's own retention policy after
        // ProcessReply completes and the caller collects the reply.
        if !matches!(self.config.ack_model, AckModel::FireAndForget) {
            self.outbox.push(seq, payload.clone(), None).await?;
        }
        // Dispatch directly via dispatch_to_active (same path as send); skip the seq pre-increment (already ++'d above)
        let frame = OutboundFrame {
            seq,
            payload,
            epoch: self.seq_epoch.load(Ordering::Acquire),
        };
        let mut attempts = 0;
        loop {
            attempts += 1;
            let idx = self.active_idx.load(Ordering::Acquire);
            let slot = &self.slots[idx];
            let tx_opt = slot.writer_tx.read().await.clone();
            let tx_some = tx_opt.is_some();
            if let Some(s) = tx_opt {
                if s.send(frame.clone()).await.is_ok() {
                    // diag: boot-race tracing — frame successfully pushed into the active slot's writer mpsc
                    info!(
                        target: "redundant_channel",
                        channel = %self.config.channel_label,
                        seq,
                        slot = idx,
                        attempts,
                        "common.redundant.channel: send_request.mpsc.enqueued"
                    );
                    break;
                }
            }
            // diag: observe why dispatch failed (writer_tx None means the slot is still Connecting)
            info!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                seq,
                slot = idx,
                attempts,
                tx_some,
                "common.redundant.channel: send_request.dispatch.failed.trying.failover"
            );
            if attempts > self.slots.len() {
                self.pending_requests.lock().unwrap().remove(&seq);
                self.discard_undispatched(seq).await;
                return Err(anyhow!(
                    "[{}] send_request: no slot available",
                    self.config.channel_label
                ));
            }
            if let Err(e) = self.failover_active().await {
                self.pending_requests.lock().unwrap().remove(&seq);
                self.discard_undispatched(seq).await;
                return Err(e);
            }
        }
        // Release write_order_lock; awaiting the peer's ProcessReply does not
        // need the lock (avoids a waiting query dragging down other parallel sends)
        drop(_guard);

        // Wait for the peer's ProcessReply
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(payload))) => Ok(payload),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => {
                self.pending_requests.lock().unwrap().remove(&seq);
                Err(anyhow!("send_request seq={} oneshot dropped (peer disconnect?)", seq))
            }
            Err(_) => {
                self.pending_requests.lock().unwrap().remove(&seq);
                Err(anyhow!("send_request seq={} timeout after {:?}", seq, timeout))
            }
        }
    }

    /// When a ProcessReply arrives from the peer, the reader task calls this
    /// method to parse the status / payload and resolve the oneshot for the
    /// matching seq; a seq not found in pending_requests is treated as a
    /// server-push and routed through the `server_push_handler` callback.
    pub fn deliver_process_reply(&self, seq: u64, status: u8, payload: Vec<u8>) {
        let tx_opt = {
            let mut g = self.pending_requests.lock().unwrap();
            g.remove(&seq)
        };
        if let Some(tx) = tx_opt {
            use crate::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
            let result = match status {
                STATUS_OK => Ok(Bytes::from(payload)),
                STATUS_ERR => Err(anyhow!(
                    "send_request seq={} server ERR: {}",
                    seq,
                    String::from_utf8_lossy(&payload)
                )),
                other => Err(anyhow!("send_request seq={} unknown status={:#04x}", seq, other)),
            };
            let _ = tx.send(result);
            return;
        }
        // Not an in-flight request -> server-push path
        let handler_opt = {
            let g = self.server_push_handler.lock().unwrap();
            g.clone()
        };
        if let Some(h) = handler_opt {
            h.handle(seq, status, payload);
        }
    }

    /// Next seq to be used (not yet pushed)
    pub fn next_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire) + 1
    }

    /// Largest acked seq
    pub fn last_acked(&self) -> u64 {
        self.last_acked.load(Ordering::Acquire)
    }

    /// Subscribes to ack progress; the value matches [`Self::last_acked`] and updates on advancement.
    ///
    /// The value is a sequence in the current numbering scheme. Rebasing renumbers the pending queue, so a sequence returned at send time may no longer match. Callers requiring per-item acknowledgment tracking should use [`Self::send_with_ack`].
    pub fn subscribe_acked(&self) -> watch::Receiver<u64> {
        self.acked_tx.subscribe()
    }

    /// Subscribes to connection-established events; the count increments whenever any slot completes its handshake and becomes writable.
    ///
    /// Used by upper-layer protocols that must resend once after reconnection, such as control-channel subscription or Hello.
    pub fn subscribe_link_up(&self) -> watch::Receiver<u64> {
        self.link_up_tx.subscribe()
    }

    /// Cumulative number of connection-established events.
    pub fn link_up_count(&self) -> u64 {
        *self.link_up_tx.borrow()
    }

    /// Sequence-numbering generation, incremented on every rebase.
    pub fn seq_epoch(&self) -> u32 {
        self.seq_epoch.load(Ordering::Acquire)
    }

    /// Sends one payload and returns its allocated sequence number.
    ///
    /// - Cumulative / Resend: enqueue in the outbox, then attempt delivery through the active slot's writer_tx; use `failover_active` when active is Down or its mpsc is full.
    /// - FireAndForget: evict immediately after writing; retain no outbox entry.
    /// - If all slots are Down and fallback has switched to Http, drain directly through fallback.
    ///
    /// An `Err` guarantees that this item never reached and never will reach the wire. The returned sequence belongs to the numbering scheme at send time; a rebase may later renumber the same item (see [`Self::send_with_ack`]).
    pub async fn send(&self, payload: Bytes) -> Result<u64> {
        self.send_inner(payload, None, None).await
    }

    /// Same as [`Self::send`], but returns an [`AckTicket`] tracking the item's final outcome.
    ///
    /// The ticket follows the pending entry rather than its sequence and still identifies the same payload after rebasing. Its outcome is ack, rejection, or channel drop.
    pub async fn send_with_ack(&self, payload: Bytes) -> Result<AckTicket> {
        let (signal, rx) = AckSignal::new();
        let seq = self.send_inner(payload, None, Some(signal)).await?;
        Ok(AckTicket::new(seq, rx))
    }

    /// Same as [`Self::send`], but returns `Err` after `deadline` instead of blocking indefinitely.
    ///
    /// Intended for paths where one downstream remains offline and the outbox reaches its high-water mark while upstream must continue serving other downstreams or clients. A sequence is allocated only after capacity is confirmed, so timeout leaves no wire-sequence gap. The caller can log, use its own fallback, and continue.
    ///
    /// # Deadline scope
    ///
    /// `deadline` is the **total budget** for acquiring `write_order_lock` and waiting for outbox capacity, not a separate budget for each. NACK replay also holds the lock and competes frequently during sequence desynchronization. Without a lock-acquisition bound, this path would degrade from bounded waiting into an indefinite stall, preventing the caller's timeout rejection path from firing.
    pub async fn send_bounded(&self, payload: Bytes, deadline: Duration) -> Result<u64> {
        self.send_inner(payload, Some(deadline), None).await
    }

    /// [`Self::send_bounded`] with an outcome-tracking ticket; see [`Self::send_with_ack`].
    pub async fn send_bounded_with_ack(&self, payload: Bytes, deadline: Duration) -> Result<AckTicket> {
        let (signal, rx) = AckSignal::new();
        let seq = self.send_inner(payload, Some(deadline), Some(signal)).await?;
        Ok(AckTicket::new(seq, rx))
    }

    async fn send_inner(&self, payload: Bytes, deadline: Option<Duration>, ack: Option<Arc<AckSignal>>) -> Result<u64> {
        // fallback already switched to Http: hand straight to the fallback
        let fb_state = *self.fallback_state.read().await;
        if fb_state == FallbackState::Http {
            let seq = self.send_via_http(payload).await?;
            if let Some(a) = &ack {
                a.fire(AckOutcome::Acked);
            }
            return Ok(seq);
        }

        // FireAndForget: the protocol does not guarantee ordering anyway; skip write_order_lock for throughput
        if matches!(self.config.ack_model, AckModel::FireAndForget) {
            let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
            self.dispatch_to_active(seq, payload.clone()).await?;
            if let Some(a) = &ack {
                a.fire(AckOutcome::Acked);
            }
            return Ok(seq);
        }

        self.ensure_link_usable()?;

        // Cumulative / Resend: lock the whole "seq assignment + outbox push +
        // mpsc enqueue" section, ensuring that with parallel sends from
        // multiple tasks the wire write order equals ascending seq order, so
        // the server-side ChannelSequencer never misjudges a Gap.
        let (_guard, seq) = match deadline {
            None => {
                let guard = self.write_order_lock.lock().await;
                let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
                // Log after allocating seq but before entering the outbox, exposing payload size and active slot.
                // Together with the next outbox.pushed event, this shows whether high-water backpressure stalls push.
                debug!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    seq,
                    payload_len = payload.len(),
                    active_idx = self.active_idx.load(Ordering::Acquire),
                    outbox_depth = ?self.outbox.depth_hint(),
                    "common.redundant.channel: dispatch.send.seq.assigned"
                );
                let blocked_start = Instant::now();
                self.outbox.push(seq, payload.clone(), ack).await?;
                let blocked_us = blocked_start.elapsed().as_micros() as u64;
                if blocked_us > 0 {
                    self.metrics.send_blocked_us.fetch_add(blocked_us, Ordering::Relaxed);
                }
                // push went through (not blocked indefinitely by backpressure): against the previous seq.assigned line this confirms the outbox is not stuck.
                debug!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    seq,
                    outbox_depth = ?self.outbox.depth_hint(),
                    "common.redundant.channel: dispatch.send.outbox.pushed"
                );
                (guard, seq)
            }
            Some(deadline) => {
                let lock_began = Instant::now();
                let guard = match tokio::time::timeout(deadline, self.write_order_lock.lock()).await {
                    Ok(g) => g,
                    Err(_) => {
                        self.metrics.send_lock_timeout_total.fetch_add(1, Ordering::Relaxed);
                        return Err(anyhow!(
                            "send_bounded: timed out waiting for write_order_lock ({} ms)",
                            deadline.as_millis()
                        ));
                    }
                };
                let lock_waited = lock_began.elapsed();
                self.metrics
                    .send_lock_wait_us
                    .fetch_add(lock_waited.as_micros() as u64, Ordering::Relaxed);
                self.metrics.send_lock_wait_count.fetch_add(1, Ordering::Relaxed);
                // Subtract time spent waiting for the lock from the capacity-wait budget to preserve one overall deadline.
                let remaining = deadline.saturating_sub(lock_waited);
                self.outbox.await_capacity(payload.len(), remaining).await?;
                let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
                self.outbox.push_now(seq, payload.clone(), ack).await;
                (guard, seq)
            }
        };

        match self.dispatch_to_active(seq, payload).await {
            Ok(()) => Ok(seq),
            Err(e) => {
                self.discard_undispatched(seq).await;
                Err(e)
            }
        }
    }
    /// Recovers after delivery failure by removing the item from the outbox and rolling back the sequence counter.
    ///
    /// # Why recovery is mandatory
    ///
    /// The caller has received Err and rejected the order. If the entry remains in the outbox, a full replay on the next reconnect sends it anyway: the client was told it was rejected while the peer received the order. Recovery restores unambiguous semantics:
    ///
    /// > Send returns Err ⇔ the item is guaranteed never to have reached and never to reach the wire.
    ///
    /// The cost is abandoning acceptance while the endpoint is offline followed by replay after reconnect; orders submitted to an unavailable endpoint are rejected immediately. This is deliberate: explicit rejection is preferable to uncertain delayed delivery, and the pre-order gate already blocks unavailable endpoints.
    ///
    /// # Why rollback uses CAS rather than fetch_sub
    ///
    /// The operation runs under `write_order_lock`, so no one should allocate a higher number and CAS should succeed. CAS failure means concurrent allocation bypassed the lock, such as fire-and-forget or HTTP fallback. In that case rollback is abandoned: one empty sequence causes a single recoverable Gap, while forcibly decrementing would reclaim and reuse another sender's newly allocated number, assigning one sequence to two different payloads.
    async fn discard_undispatched(&self, seq: u64) {
        let removed = self.outbox.remove_seq(seq).await;
        if removed {
            self.metrics.dispatch_rollback_total.fetch_add(1, Ordering::Relaxed);
        }
        if self
            .seq
            .compare_exchange(seq, seq.saturating_sub(1), Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            debug!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                seq,
                "common.redundant.channel: dispatch.seq.rollback.skipped"
            );
        }
    }

    /// Unified gate for sequence-desynchronization degraded state; always return Err while degraded so the business layer rejects the order.
    fn ensure_link_usable(&self) -> Result<()> {
        if self.is_link_degraded() {
            return Err(
                anyhow!(
                    "channel {} is sequence-desynchronized from the peer and the reset budget is exhausted; sending is suspended",
                    self.config.channel_label
                )
            );
        }
        Ok(())
    }

    /// Attempts to enqueue a frame on the active slot, failing over and retrying on failure.
    async fn dispatch_to_active(&self, seq: u64, payload: Bytes) -> Result<()> {
        let frame = OutboundFrame {
            seq,
            payload,
            epoch: self.seq_epoch.load(Ordering::Acquire),
        };
        let mut attempts = 0;
        loop {
            attempts += 1;
            let idx = self.active_idx.load(Ordering::Acquire);
            let slot = &self.slots[idx];
            let tx_opt = slot.writer_tx.read().await.clone();
            // Record the selected active slot and whether it has a live writer_tx. tx_some=false means
            // the slot is not yet Up or has been cleared, so failover will retry.
            debug!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                seq,
                slot = idx,
                tx_some = tx_opt.is_some(),
                attempts,
                "common.redundant.channel: dispatch.active.slot.selected"
            );
            if let Some(tx) = tx_opt {
                match tx.try_send(frame.clone()) {
                    Ok(()) => {
                        // The frame entered the active slot's writer mpsc; the writer task will send it.
                        debug!(
                            target: "redundant_channel",
                            channel = %self.config.channel_label,
                            seq,
                            slot = idx,
                            "common.redundant.channel: dispatch.enqueued"
                        );
                        return Ok(());
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        // mpsc is full: await capacity instead of failing over because active remains healthy.
                        match tx.send(frame.clone()).await {
                            Ok(()) => {
                                debug!(
                                    target: "redundant_channel",
                                    channel = %self.config.channel_label,
                                    seq,
                                    slot = idx,
                                    "common.redundant.channel: dispatch.enqueued"
                                );
                                return Ok(());
                            }
                            Err(_) => {
                                // A dropped sender means the slot disconnected.
                            }
                        }
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        // A dropped sender means the slot disconnected.
                    }
                }
            }
            if attempts > self.slots.len() {
                // Delivery failed after trying every slot: this frame will not appear on the wire.
                // This is the event needed to detect when account believes it sent an item that never reached the wire.
                debug!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    seq,
                    attempts,
                    slots = self.slots.len(),
                    "common.redundant.channel: dispatch.all.slots.unavailable"
                );
                return Err(anyhow!(
                    "[{}] dispatch_to_active failed: all slots unavailable",
                    self.config.channel_label
                ));
            }
            self.failover_active().await?;
        }
    }

    /// Switches active to the first Up standby and replays every pending outbox entry.
    pub async fn failover_active(&self) -> Result<()> {
        let current = self.active_idx.load(Ordering::Acquire);
        // Find an Up slot other than current.
        let mut new_idx: Option<usize> = None;
        for (i, s) in self.slots.iter().enumerate() {
            if i == current {
                continue;
            }
            if s.state.read().await.is_up() {
                new_idx = Some(i);
                break;
            }
        }
        let new_idx = match new_idx {
            Some(i) => i,
            None => {
                return Err(anyhow!("[{}] failover: all standby down", self.config.channel_label));
            }
        };
        self.active_idx.store(new_idx, Ordering::Release);
        self.metrics.failover_total.fetch_add(1, Ordering::Relaxed);

        // Replay all pending outbox entries to the new active slot.
        if !matches!(self.config.ack_model, AckModel::FireAndForget) {
            let pending = self.outbox.iter_pending().await;
            let replay_count = pending.len() as u64;
            if replay_count > 0 {
                self.metrics
                    .resend_on_failover_total
                    .fetch_add(replay_count, Ordering::Relaxed);
            }
            let tx_opt = self.slots[new_idx].writer_tx.read().await.clone();
            let epoch = self.seq_epoch.load(Ordering::Acquire);
            if let Some(tx) = tx_opt {
                for entry in pending {
                    let frame = OutboundFrame {
                        seq: entry.seq,
                        payload: entry.payload,
                        epoch,
                    };
                    if tx.send(frame).await.is_err() {
                        warn!(
                            target: "redundant_channel",
                            channel = %self.config.channel_label,
                            "common.redundant.channel: failover.replay.standby.disconnected"
                        );
                        return Err(anyhow!("standby slot disconnected during replay"));
                    }
                }
            }
        }
        debug!(
            target: "redundant_channel",
            channel = %self.config.channel_label,
            old_active = current,
            new_active = new_idx,
            "common.redundant.channel: failover.active.done"
        );
        Ok(())
    }

    /// Handles a cumulative ACK by advancing last_acked and evicting outbox entries.
    pub async fn handle_server_ack(&self, ack_up_to: u64) {
        let prev = self.last_acked.fetch_max(ack_up_to, Ordering::AcqRel);
        if ack_up_to > prev {
            let cur_seq = self.seq.load(Ordering::Acquire);
            let lag = cur_seq.saturating_sub(ack_up_to);
            self.metrics.ack_lag_seq.store(lag, Ordering::Relaxed);
            // The watch first: whoever an acknowledged ticket wakes sees the watch at least there.
            self.acked_tx.send_if_modified(|v| {
                if ack_up_to > *v {
                    *v = ack_up_to;
                    true
                } else {
                    false
                }
            });
            self.outbox.evict_le(ack_up_to).await;
        }
    }

    /// Returns whether the channel is degraded due to sequence desynchronization.
    ///
    /// While degraded, reject every `send` requiring sequence guarantees so the business layer follows its existing rejection path instead of sending orders into a channel the peer will certainly discard.
    pub fn is_link_degraded(&self) -> bool {
        self.resync.lock().map(|st| st.degraded).unwrap_or(false)
    }

    /// Takes a pending teardown-and-reconnect request; true means the caller should close the current connection.
    ///
    /// Uses take semantics so one desynchronization detection triggers only one rebuild.
    pub(crate) fn take_resync_request(&self) -> bool {
        self.resync_requested.swap(false, Ordering::AcqRel)
    }

    /// Records that the peer's sequence baseline recovered, clears degraded state, and restores the reset budget.
    fn note_link_resynced(&self) {
        if let Ok(mut st) = self.resync.lock() {
            if st.degraded || st.attempts > 0 {
                st.window_start = Instant::now();
                st.attempts = 0;
                st.degraded = false;
            }
        }
        if let Some(stats) = self.desync_throttle.on_success() {
            info!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                downtime_ms = stats.downtime_ms,
                suppressed = stats.suppressed,
                "common.redundant.channel: nack.desync.recovered"
            );
        }
    }

    /// Handles a NACK that is physically impossible to satisfy.
    ///
    /// Consumes one reset-budget unit. If budget remains, request connection teardown and rebuild so the peer can reestablish its sequence baseline; when exhausted, enter degraded state. Neither path retransmits a frame because retransmission during desynchronization only causes the next NACK.
    fn on_unsatisfiable_nack(&self, missing_lo: u64, missing_hi: u64, outbox_lo: u64, outbox_hi: u64) {
        self.metrics.nack_unsatisfiable_total.fetch_add(1, Ordering::Relaxed);

        let now = Instant::now();
        let (attempts, degraded, newly_degraded) = match self.resync.lock() {
            Ok(mut st) => {
                if now.duration_since(st.window_start) >= RESYNC_BUDGET_WINDOW {
                    st.window_start = now;
                    st.attempts = 0;
                    st.degraded = false;
                }
                st.attempts += 1;
                let over_budget = st.attempts > RESYNC_MAX_ATTEMPTS;
                let newly = over_budget && !st.degraded;
                if over_budget {
                    st.degraded = true;
                }
                (st.attempts, st.degraded, newly)
            }
            Err(_) => (0, false, false),
        };

        if !degraded {
            self.resync_requested.store(true, Ordering::Release);
            self.metrics.resync_requested_total.fetch_add(1, Ordering::Relaxed);
        }
        if newly_degraded {
            self.metrics.link_degraded_total.fetch_add(1, Ordering::Relaxed);
        }

        // The peer may resend the same NACK set periodically, so desynchronization events must be throttled;
        // otherwise the storm merely moves from WARN to ERROR. Throttling affects logs, not state progression.
        let decision = self.desync_throttle.on_failure();
        let suppressed = match decision {
            LogDecision::Warn { suppressed_since_last } => suppressed_since_last,
            LogDecision::Escalate { suppressed, .. } => suppressed,
            LogDecision::Suppress => {
                return;
            }
        };
        error!(
            target: "redundant_channel",
            channel = %self.config.channel_label,
            missing_lo,
            missing_hi,
            outbox_lo,
            outbox_hi,
            current_seq = self.seq.load(Ordering::Acquire),
            attempts,
            degraded,
            suppressed,
            "common.redundant.channel: nack.unsatisfiable.desync"
        );
    }

    /// Rebase throttle gate: decides whether to rebase this round and advances throttle state.
    ///
    /// Throttling controls only rebase cadence and log level, not whether sending continues. A skipped round leaves the pending queue untouched, and the peer's next NACK brings rebase back. This is distinct from suspending sends.
    fn begin_rebase(&self, peer_expected: u64) -> RebaseGate {
        let now = Instant::now();
        let Ok(mut st) = self.resync.lock() else {
            return RebaseGate::Skip;
        };
        if now.duration_since(st.rebase_window_start) >= REBASE_BUDGET_WINDOW {
            st.rebase_window_start = now;
            st.rebase_attempts = 0;
        }
        let over_cap = st.rebase_attempts >= self.config.seq_rebase_max_per_min;
        let min_interval = if over_cap {
            REBASE_THROTTLED_MIN_INTERVAL
        } else {
            Duration::from_millis(self.config.seq_rebase_min_interval_ms)
        };
        if let Some(last) = st.last_rebase_at {
            if now.duration_since(last) < min_interval {
                return RebaseGate::Skip;
            }
        }
        st.last_rebase_at = Some(now);
        st.rebase_attempts = st.rebase_attempts.saturating_add(1);
        // A peer expected value pinned to one number means rebasing is not advancing the peer sequencer,
        // which warrants operator attention; frequent desynchronization alone may only indicate peer flapping.
        if st.last_peer_expected == Some(peer_expected) {
            st.same_expected_streak = st.same_expected_streak.saturating_add(1);
        } else {
            st.last_peer_expected = Some(peer_expected);
            st.same_expected_streak = 1;
        }
        let next_over_cap = st.rebase_attempts >= self.config.seq_rebase_max_per_min;
        let next_interval = if next_over_cap {
            REBASE_THROTTLED_MIN_INTERVAL
        } else {
            Duration::from_millis(self.config.seq_rebase_min_interval_ms)
        };
        RebaseGate::Proceed {
            attempts_in_window: st.rebase_attempts,
            alarm: next_over_cap || st.same_expected_streak > REBASE_SAME_EXPECTED_ALARM,
            next_allowed_ms: next_interval.as_millis() as u64,
        }
    }

    /// Rebases the local sequence baseline to the peer's expected value so subsequent orders can be processed.
    ///
    /// Returns dropped entries already removed from the outbox. After **releasing `write_order_lock`**, the caller passes them to the business layer for rejection reports and limit restoration. That work touches the network and risk engine; doing it under the lock would stall all channel sends.
    ///
    /// # Preconditions
    ///
    /// The caller must hold `write_order_lock`. Rebasing changes every outbox sequence and rolls back the counter. If a new send allocates a sequence and enters mpsc during the operation, old and new numbering appear on the wire simultaneously.
    ///
    /// # At-most-once handling
    ///
    /// Classification uses `wire_sent` and `sent_on`:
    ///
    /// - Never sent on the wire: renumber contiguously from `peer_expected` and send. This is first delivery, not retransmission.
    /// - Written on the `proven_unsent` connection: renumber and resend. The caller established that this connection's NACK proves the peer processed no frames on it, and retransmission uses the same connection.
    /// - All other wire-sent entries: drop without renumbering or retransmission. The peer may or may not have accepted them; when indistinguishable, assume delivery. Prefer one explicitly reported omission over the risk of duplicate orders.
    ///
    /// With `proven_unsent = None`, all wire-sent entries are dropped, exactly matching behavior when no such proof exists.
    ///
    /// # Do not tear down the connection
    ///
    /// If the peer sequencer is connection-scoped, teardown resets it again and immediately invalidates the rebase target. After renumbering, a full reconnect replay already carries correct numbers, so teardown adds no benefit.
    async fn rebase_to_peer_expected(
        &self,
        peer_expected: u64,
        tx: &mpsc::Sender<OutboundFrame>,
        proven_unsent: Option<LinkTag>,
    ) -> Vec<OutboxEntry> {
        self.metrics.nack_unsatisfiable_total.fetch_add(1, Ordering::Relaxed);
        let (attempts_in_window, alarm, next_allowed_ms) = match self.begin_rebase(peer_expected) {
            RebaseGate::Proceed {
                attempts_in_window,
                alarm,
                next_allowed_ms,
            } => (attempts_in_window, alarm, next_allowed_ms),
            RebaseGate::Skip => {
                return Vec::new();
            }
        };

        // Disabling this setting invalidates the proof and restores the rule that all wire-sent
        // entries are dropped. Operators can restore the earlier behavior without a code change.
        let proven_unsent = if self.config.seq_rebase_resend_same_link_frames {
            proven_unsent
        } else {
            None
        };

        let old_base = self.seq.load(Ordering::Acquire);
        let part = self
            .outbox
            .bump_epoch_and_partition(
                peer_expected,
                &self.seq_epoch,
                self.config.seq_rebase_resend_sent_frames,
                proven_unsent,
            )
            .await;

        // Reset the sequence counter so the next new order follows the last renumbered entry.
        // If none was renumbered, use `peer_expected - 1` so the next order gets the expected value.
        //
        // Count all renumbered entries: same-connection retransmissions also consume sequence numbers.
        // Counting only never-sent entries would make the next order reuse an allocated number.
        let renumbered_n = part.renumbered.len();
        let same_link_n = part.same_link_n;
        let unsent_n = renumbered_n.saturating_sub(same_link_n);
        let new_base = peer_expected.saturating_add(renumbered_n as u64).saturating_sub(1);
        self.seq.store(new_base, Ordering::Release);
        // Ack progress from the old numbering scheme no longer applies. The peer will acknowledge
        // new numbers starting at peer_expected; retaining a higher old value would make new acks
        // appear stale and prevent pending entries from being evicted.
        self.last_acked
            .fetch_min(peer_expected.saturating_sub(1), Ordering::AcqRel);

        // In-flight synchronous requests are keyed by seq. After renumbering, old keys would not
        // match, causing replies to be treated as server pushes while callers wait until timeout.
        // Rekey retained requests and fail dropped requests immediately.
        self.remap_pending_requests(&part);

        self.metrics.seq_rebase_total.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .seq_rebase_unsent_frames_total
            .fetch_add(unsent_n as u64, Ordering::Relaxed);
        self.metrics
            .seq_rebase_resent_same_link_frames_total
            .fetch_add(same_link_n as u64, Ordering::Relaxed);
        self.metrics
            .seq_rebase_dropped_sent_frames_total
            .fetch_add(part.dropped.len() as u64, Ordering::Relaxed);

        // Resend the renumbered batch. If mpsc fills, stop this round; remaining entries stay
        // in the outbox without reaching the wire. The next NACK brings them back.
        for entry in &part.renumbered {
            let frame = OutboundFrame {
                seq: entry.seq,
                payload: entry.payload.clone(),
                epoch: part.epoch,
            };
            if tx.try_send(frame).is_err() {
                self.metrics
                    .resend_aborted_backpressure_total
                    .fetch_add(1, Ordering::Relaxed);
                warn!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    from_seq = entry.seq,
                    "common.redundant.channel: nack.resend.aborted.backpressure"
                );
                break;
            }
        }

        if alarm {
            self.metrics.seq_rebase_throttled_total.fetch_add(1, Ordering::Relaxed);
            error!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                peer_expected,
                attempts_in_window,
                next_allowed_ms,
                "common.redundant.channel: nack.desync.rebase.throttled"
            );
        }

        // If the peer floods NACKs at RTT cadence, throttle rebase events too. Throttling
        // reduces log volume without affecting state progression.
        let suppressed = match self.desync_throttle.on_failure() {
            LogDecision::Warn { suppressed_since_last } => Some(suppressed_since_last),
            LogDecision::Escalate { suppressed, .. } => Some(suppressed),
            LogDecision::Suppress => None,
        };
        if let Some(suppressed) = suppressed {
            warn!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                old_base,
                new_base,
                peer_expected,
                unsent_n,
                same_link_n,
                dropped_n = part.dropped.len(),
                suppressed,
                "common.redundant.channel: nack.desync.seq.rebased"
            );
        }
        part.dropped
    }

    /// Rekeys in-flight requests after rebasing and returns Err for dropped requests.
    fn remap_pending_requests(&self, part: &RebasePartition) {
        let Ok(mut g) = self.pending_requests.lock() else {
            return;
        };
        if g.is_empty() {
            return;
        }
        for e in &part.dropped {
            if let Some(tx) = g.remove(&e.seq) {
                let _ = tx.send(
                    Err(
                        anyhow!(
                            "[{}] dropped by sequence rebase (written on another connection, so there is no proof the peer left it unprocessed; not resent)",
                            self.config.channel_label
                        )
                    )
                );
            }
        }
        // Remove all entries before reinserting: old and new ranges can overlap, and moving
        // entries in place could overwrite requests that have not yet been moved.
        let moved: Vec<(u64, tokio::sync::oneshot::Sender<Result<Bytes>>)> = part
            .remap
            .iter()
            .filter_map(|(old, new)| g.remove(old).map(|tx| (*new, tx)))
            .collect();
        for (new_seq, tx) in moved {
            g.insert(new_seq, tx);
        }
    }

    /// Passes frames dropped by the channel to the business layer for rejection reports and limit restoration.
    ///
    /// Without this notification, a dropped order would retain its risk reservation and order
    /// cache entry while the client received no response, creating an orphaned order.
    async fn notify_dropped(&self, dropped: Vec<OutboxEntry>, reason: &'static str) {
        if dropped.is_empty() {
            return;
        }
        let notifier = self.reject_notifier.clone();
        for e in dropped {
            e.settle(AckOutcome::Dropped(reason));
            warn!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                seq = e.seq,
                ver = e.payload.first().copied().unwrap_or(0),
                reason,
                "common.redundant.channel: nack.desync.frame.dropped"
            );
            if let Some(n) = notifier.as_ref() {
                n.on_dropped(e.seq, e.payload, reason).await;
            }
        }
    }

    /// Writer gate before transmission: compares epochs and conservatively marks the frame sent.
    ///
    /// Returns `false` for a stale frame numbered before rebase; it must be dropped without transmission.
    ///
    /// `link` identifies the writer task's connection. Recording it lets rebase distinguish
    /// frames sent on the NACK-producing connection, which the peer proved unprocessed, from
    /// frames sent on another connection, for which no such proof exists.
    pub(crate) async fn mark_frame_wire_sent(&self, seq: u64, frame_epoch: u32, link: LinkTag) -> bool {
        self.outbox
            .mark_sent_if_epoch_current(seq, frame_epoch, &self.seq_epoch, link)
            .await
    }

    /// Handles NACK by retransmitting outbox frames from the peer's missing sequence onward.
    ///
    /// # Retransmission range
    ///
    /// The server's Gap branch drops the frame that exposed the gap as well; `classify` only
    /// processes `last_seen + 1`. Once the peer's `last_seen` trails a sequence, every later
    /// outbox entry was dropped there. Retransmit all entries at or above `min(missing)`, not
    /// just the listed missing numbers, or the upper edge of the gap remains unresolved.
    /// The peer's deduplication branch absorbs any extra frames.
    ///
    /// # Unsatisfiable NACK
    ///
    /// The decisive condition for desynchronization concerns the first requested sequence:
    ///
    /// > **The first sequence requested by the peer (`missing_lo`, its expected value) is no longer available.**
    ///
    /// The peer sequencer accepts only `last_seen + 1`. Until it receives `missing_lo`, every
    /// other sequence produces another Gap. Testing the highest requested value would classify
    /// a partly satisfiable NACK as recoverable, causing each retransmission to trigger the next
    /// NACK and creating a tight livelock.
    ///
    /// Outbox sequences increase contiguously, so missing `missing_lo` means it fell below the
    /// outbox low watermark. An empty outbox does not indicate desynchronization because no
    /// frames remain to send or trigger another Gap.
    ///
    /// After detecting desynchronization, `keep_sending_on_seq_desync` selects either rebasing
    /// and continued sends or the reset budget and degraded state. Neither path retransmits here.
    ///
    /// # Degraded state
    ///
    /// While degraded, **do not enqueue any frame**. Otherwise the business layer would reject
    /// orders while the channel kept sending to a peer that rejects its sequence numbers.
    ///
    /// State progression must continue. Expiration of the budget window and a fully satisfiable
    /// NACK whose missing sequences all remain in the outbox allow the channel to recover on its
    /// own. Skipping this logic would make restart the only escape. Advance state first, then
    /// decide whether to retransmit; a fully satisfiable NACK can clear degraded state and the
    /// ensuing retransmission completes recovery.
    ///
    /// # Backpressure
    ///
    /// Retransmission enqueues without blocking. A full writer mpsc means the peer cannot keep
    /// up; blocking while holding the lock would stop the reader and could deadlock against the
    /// peer's write buffer. Stop this round instead; the next NACK will request the gap again.
    ///
    /// # `from_link`
    ///
    /// Identifies the connection that produced this NACK. If the peer requests a first missing
    /// sequence below the pending queue's low watermark, its greatest processed sequence is
    /// below every queued entry. Therefore it processed none of the frames written on **this
    /// connection**. The inference applies only to this connection: a peer process restart
    /// necessarily closes TCP, so previously processed frames cannot have been written here.
    ///
    /// Retransmission must also use this connection. Across two TCP streams, old and new copies
    /// have no ordering guarantee. If the peer scopes sequence state to connections, an old
    /// copy could be processed as the first frame on its own connection, duplicating an order.
    /// Permit a resend only when original write, NACK, and resend share one connection; otherwise
    /// conservatively drop the entry.
    ///
    /// `None` means the caller cannot identify the source connection, so no resend is permitted.
    pub async fn handle_server_nack(&self, missing: &[u64], from_link: Option<LinkTag>) -> Result<()> {
        self.metrics
            .nack_received_total
            .fetch_add(missing.len() as u64, Ordering::Relaxed);
        let lower_bound = match missing.iter().copied().min() {
            Some(v) => v,
            None => {
                return Ok(());
            }
        };
        let missing_hi = missing.iter().copied().max().unwrap_or(lower_bound);

        // NACK replay and new sends share `write_order_lock`. A new send must not enter mpsc
        // during retransmission, or gap-filling and new frames would interleave on the wire and
        // cause another server Gap. Hold the lock across the resend loop and any rebase.
        let _guard = self.write_order_lock.lock().await;

        let idx = self.active_idx.load(Ordering::Acquire);
        let tx_opt = self.slots[idx].writer_tx.read().await.clone();
        let tx = match tx_opt {
            Some(t) => t,
            None => {
                return Err(anyhow!("handle_server_nack: no active slot available"));
            }
        };

        // The resend link and `tx` come from the same slot, so they identify one connection.
        // Only if it also produced the NACK does proof of nonprocessing apply to both copies
        // arriving in order at the same peer sequencer.
        let resend_link = self.slots[idx].current_link();
        let proven_unsent = from_link.filter(|from| *from == resend_link);

        // Read all entries with seq >= lower_bound; iter_pending already sorts by sequence.
        let pending = self.outbox.iter_pending().await;
        let outbox_lo = pending.first().map(|e| e.seq);
        let outbox_hi = pending.last().map(|e| e.seq);

        // Desynchronization requires a nonempty outbox whose first peer-requested sequence is absent.
        //
        // Keep `write_order_lock` throughout: rebase renumbers outbox entries and resets the counter.
        // A concurrent send entering mpsc would create a duplicate window between old and new numbering.
        if let (Some(lo), Some(hi)) = (outbox_lo, outbox_hi) {
            if lower_bound < lo {
                if self.config.keep_sending_on_seq_desync {
                    let dropped = self.rebase_to_peer_expected(lower_bound, &tx, proven_unsent).await;
                    // Dropped entries are no longer in the outbox and cannot reach the wire.
                    // Generate rejection reports and restore limits outside the lock because that work
                    // touches the network and risk engine.
                    drop(_guard);
                    self.notify_dropped(dropped, DROP_REASON_SEQ_DESYNC_REBASE).await;
                } else {
                    self.on_unsatisfiable_nack(lower_bound, missing_hi, lo, hi);
                }
                return Ok(());
            }
        }

        let to_resend: Vec<OutboxEntry> = pending.into_iter().filter(|e| e.seq >= lower_bound).collect();
        let resend_count = to_resend.len() as u64;

        // Aggregate peer-requested sequences missing from the outbox into one event. Per-item
        // logging would multiply into hundreds of thousands of lines during repeated NACKs.
        let evicted: Vec<u64> = missing
            .iter()
            .copied()
            .filter(|seq| !to_resend.iter().any(|e| e.seq == *seq))
            .collect();
        if evicted.is_empty() {
            self.note_link_resynced();
            if let Some(stats) = self.nack_evicted_throttle.on_success() {
                info!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    downtime_ms = stats.downtime_ms,
                    suppressed = stats.suppressed,
                    "common.redundant.channel: nack.evicted.recovered"
                );
            }
        } else {
            self.metrics
                .nack_evicted_total
                .fetch_add(evicted.len() as u64, Ordering::Relaxed);
            let evicted_n = evicted.len();
            let evicted_lo = evicted[0];
            let evicted_hi = evicted[evicted_n - 1];
            match self.nack_evicted_throttle.on_failure() {
                LogDecision::Warn { suppressed_since_last } => {
                    warn!(
                        target: "redundant_channel",
                        channel = %self.config.channel_label,
                        evicted_n,
                        evicted_lo,
                        evicted_hi,
                        outbox_lo = outbox_lo.unwrap_or(0),
                        outbox_hi = outbox_hi.unwrap_or(0),
                        resend_n = resend_count,
                        suppressed = suppressed_since_last,
                        "common.redundant.channel: nack.seq.evicted.from.outbox"
                    );
                }
                LogDecision::Escalate {
                    down_for_ms,
                    suppressed,
                } => {
                    error!(
                        target: "redundant_channel",
                        channel = %self.config.channel_label,
                        evicted_n,
                        evicted_lo,
                        evicted_hi,
                        outbox_lo = outbox_lo.unwrap_or(0),
                        outbox_hi = outbox_hi.unwrap_or(0),
                        down_for_ms,
                        suppressed,
                        "common.redundant.channel: nack.evicted.persistent"
                    );
                }
                LogDecision::Suppress => {}
            }
        }

        // Read the degraded flag again after state progression: `note_link_resynced` may have
        // just cleared it, allowing this round's retransmission to complete recovery.
        if self.is_link_degraded() {
            self.metrics.nack_ignored_degraded_total.fetch_add(1, Ordering::Relaxed);
            debug!(
                target: "redundant_channel",
                channel = %self.config.channel_label,
                missing_n = missing.len(),
                "common.redundant.channel: nack.ignored.degraded"
            );
            return Ok(());
        }

        self.metrics
            .resend_on_failover_total
            .fetch_add(resend_count, Ordering::Relaxed);
        let epoch = self.seq_epoch.load(Ordering::Acquire);
        for entry in to_resend {
            let frame = OutboundFrame {
                seq: entry.seq,
                payload: entry.payload,
                epoch,
            };
            match tx.try_send(frame) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.metrics
                        .resend_aborted_backpressure_total
                        .fetch_add(1, Ordering::Relaxed);
                    warn!(
                        target: "redundant_channel",
                        channel = %self.config.channel_label,
                        from_seq = entry.seq,
                        "common.redundant.channel: nack.resend.aborted.backpressure"
                    );
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    return Err(anyhow!("handle_server_nack: writer_tx closed"));
                }
            }
        }
        Ok(())
    }

    /// Handles a peer rejection: recover the original payload, prevent further transmission,
    /// then let the business layer finish the rejection workflow.
    ///
    /// `from_link` identifies the connection that delivered the rejection, confirming which
    /// item it refers to (see [`Outbox::take_for_reject`]). If ownership is unknown or the
    /// item is absent, the business layer receives `None` and decides what audit trail to leave.
    pub async fn handle_server_reject(&self, seq: u64, reason: String, from_link: LinkTag) {
        self.metrics.reject_received_total.fetch_add(1, Ordering::Relaxed);
        let lookup = self.outbox.take_for_reject(seq, from_link).await;
        let payload = match lookup {
            RejectLookup::Pending(p) | RejectLookup::Acked(p) => {
                self.metrics.reject_resolved_total.fetch_add(1, Ordering::Relaxed);
                Some(p)
            }
            RejectLookup::LinkMismatch | RejectLookup::NotFound => {
                self.metrics.reject_unresolved_total.fetch_add(1, Ordering::Relaxed);
                warn!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    seq,
                    slot = from_link.slot_idx,
                    gen = from_link.gen,
                    lookup = ?lookup,
                    "common.redundant.channel: reject.payload.unresolved"
                );
                None
            }
        };
        if let Some(n) = &self.reject_notifier {
            n.on_reject(seq, payload, reason).await;
        }
    }

    /// Aligns state after HandshakeAck. If server_last_acked exceeds client.last_acked after
    /// reconnect, evict the corresponding outbox sequences already committed by the server.
    pub async fn handle_handshake_ack(&self, ack: &HandshakeAckFrame) -> Result<()> {
        self.metrics.handshake_total.fetch_add(1, Ordering::Relaxed);
        if ack.channel_id != self.channel_id {
            return Err(anyhow!("handshake_ack: channel_id mismatch"));
        }
        if ack.status != crate::uds_mux_protocol::HANDSHAKE_STATUS_OK {
            return Err(anyhow!("handshake_ack: server reject ({} bytes err)", ack.err.len()));
        }
        // Cumulative model: align the outbox with server_last_acked.
        // Resend model: server_last_acked is always 0, so there is nothing to align.
        if matches!(self.config.ack_model, AckModel::Cumulative) && ack.server_last_acked > 0 {
            self.handle_server_ack(ack.server_last_acked).await;
        }
        Ok(())
    }

    /// Background eviction for Resend: remove outbox entries past their retention period.
    ///
    /// If the peer does not request a wire-sent entry during retention, assume it accepted the
    /// entry and evict it silently. A **never-sent** entry has no such assurance: it expired while
    /// waiting for a usable connection and the client has received no response. Report that drop.
    pub async fn run_outbox_evict_tick(&self) {
        if let AckModel::Resend { retention_ms } = self.config.ack_model {
            let cutoff = Instant::now() - Duration::from_millis(retention_ms);
            let evicted = self.outbox.evict_older_than(cutoff).await;
            if !evicted.is_empty() {
                self.metrics
                    .outbox_evicted_total
                    .fetch_add(evicted.len() as u64, Ordering::Relaxed);
                // Wire-sent and not requested during retention: assume the peer accepted it.
                for e in evicted.iter().filter(|e| e.wire_sent) {
                    e.settle(AckOutcome::Acked);
                }
                let never_sent: Vec<OutboxEntry> = evicted.into_iter().filter(|e| !e.wire_sent).collect();
                self.notify_dropped(never_sent, DROP_REASON_OUTBOX_RETENTION_EXPIRED)
                    .await;
            }
        }
    }

    /// Checks fallback conditions; when met, enters Draining, sends the outbox over HTTP,
    /// then enters Http mode.
    pub async fn maybe_trigger_fallback(&self, all_slots_down_since: Option<Instant>) -> bool {
        let current_state = *self.fallback_state.read().await;
        if current_state != FallbackState::Wire {
            return false;
        }
        let (_depth, _bytes, age_ms) = self.outbox.snapshot_depth_bytes_age().await;
        let down_long_enough = all_slots_down_since
            .map(|t| t.elapsed().as_millis() as u64 >= self.config.outbox_deadline_ms)
            .unwrap_or(false);
        let outbox_too_old = age_ms >= self.config.outbox_deadline_ms;
        if !(down_long_enough || outbox_too_old) {
            return false;
        }
        if self.fallback.is_none() {
            return false;
        }
        // Enter Draining.
        {
            let mut g = self.fallback_state.write().await;
            if *g != FallbackState::Wire {
                return false;
            }
            *g = FallbackState::Draining;
        }
        self.metrics
            .http_fallback_drain_started_total
            .fetch_add(1, Ordering::Relaxed);
        self.drain_outbox_to_http().await;
        {
            let mut g = self.fallback_state.write().await;
            *g = FallbackState::Http;
        }
        true
    }

    /// Passes every pending outbox entry to HttpFallback drain_one in sequence.
    async fn drain_outbox_to_http(&self) {
        let Some(fb) = self.fallback.clone() else {
            return;
        };
        let pending = self.outbox.iter_pending().await;
        for entry in pending {
            // Log drain failures for operators without panicking.
            if let Err(e) = fb.drain_one(entry.seq, entry.payload.clone()).await {
                warn!(
                    target: "redundant_channel",
                    channel = %self.config.channel_label,
                    seq = entry.seq,
                    err = %e,
                    "common.redundant.channel: http.fallback.drain.failed"
                );
            }
        }
        self.outbox.clear().await;
    }

    /// Send path while FallbackState is Http.
    async fn send_via_http(&self, payload: Bytes) -> Result<u64> {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let Some(fb) = self.fallback.clone() else {
            return Err(anyhow!("send_via_http: no fallback configured"));
        };
        fb.drain_one(seq, payload).await?;
        Ok(seq)
    }

    /// Checks without blocking whether any slot has entered Up state.
    ///
    /// At startup, the first send_request after singleton initialization may find all slots
    /// Connecting and trigger `failover: all standby down`. A caller can poll `any_slot_up`
    /// until true or timeout before sending to avoid a warning from this startup race.
    /// reconnect_loop still handles actual failures and reconnects.
    pub async fn any_slot_up(&self) -> bool {
        for s in self.slots.iter() {
            if s.state.read().await.is_up() {
                return true;
            }
        }
        false
    }

    /// Returns whether any slot has ever completed a handshake and entered Up; stays true thereafter.
    ///
    /// Complements the current state from `any_slot_up()`, distinguishing never connected
    /// since startup from disconnected after a successful connection.
    pub fn ever_up(&self) -> bool {
        self.ever_up.load(Ordering::Acquire)
    }

    /// Returns whether the startup quiet period applies: no slot has connected yet and
    /// `STARTUP_WARN_GRACE` has not elapsed.
    ///
    /// During this period, a connection failure likely means the peer listener is not ready;
    /// log at INFO and retry quickly with a low backoff cap. After a connection has succeeded
    /// or the grace period expires, elevate connection failures to WARN.
    pub(crate) fn startup_quiet(&self) -> bool {
        !self.ever_up.load(Ordering::Acquire) && self.started_at.elapsed() < STARTUP_WARN_GRACE
    }

    /// Returns a current-state snapshot for metrics and admin endpoints.
    pub async fn snapshot(&self) -> ChannelSnapshot {
        let (depth, bytes, age_ms) = self.outbox.snapshot_depth_bytes_age().await;
        let mut slots = Vec::with_capacity(self.slots.len());
        for s in self.slots.iter() {
            slots.push(s.snapshot().await);
        }
        ChannelSnapshot {
            channel_label: self.config.channel_label.clone(),
            outbox_depth: depth,
            outbox_bytes: bytes,
            outbox_oldest_age_ms: age_ms,
            last_acked: self.last_acked.load(Ordering::Acquire),
            current_seq: self.seq.load(Ordering::Acquire),
            slots,
            active_idx: self.active_idx.load(Ordering::Acquire),
            fallback_state: *self.fallback_state.read().await,
        }
    }

    // ---- Internal access for tests and connection tasks ----

    /// For tests: sets a slot's writer_tx and state directly to simulate an established connection.
    ///
    /// Also advances the slot's connection generation and returns its identity tag, matching
    /// the real connection path. Reinstalling a slot yields a new tag, so a simulated reconnect
    /// represents a distinct connection.
    #[cfg(test)]
    pub(crate) async fn install_slot_for_test(&self, idx: usize, tx: mpsc::Sender<OutboundFrame>) -> LinkTag {
        let slot = &self.slots[idx];
        let link = slot.begin_link();
        *slot.writer_tx.write().await = Some(tx);
        *slot.state.write().await = SlotState::Up;
        self.ever_up.store(true, Ordering::Release);
        link
    }

    /// For tests: returns the identity tag of a slot's current connection.
    #[doc(hidden)]
    pub fn current_link_for_test(&self, idx: usize) -> LinkTag {
        self.slots[idx].current_link()
    }

    /// For tests: forces a slot Down and closes its writer_tx.
    #[doc(hidden)]
    pub async fn kill_slot_for_test(&self, idx: usize, reason: &str) {
        let slot = &self.slots[idx];
        *slot.writer_tx.write().await = None;
        *slot.state.write().await = SlotState::Down {
            last_err: reason.to_string(),
        };
    }

    /// For tests: returns the current active_idx.
    #[doc(hidden)]
    pub fn active_idx_for_test(&self) -> usize {
        self.active_idx.load(Ordering::Acquire)
    }

    /// For tests: returns the current sequence-numbering generation.
    #[doc(hidden)]
    pub fn seq_epoch_for_test(&self) -> u32 {
        self.seq_epoch.load(Ordering::Acquire)
    }

    /// For tests: advances the sequence generation to simulate old-numbered frames left in mpsc after rebase.
    #[doc(hidden)]
    pub fn bump_seq_epoch_for_test(&self) {
        self.seq_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// For tests: simulates the active slot writer taking and marking a frame wire-sent in the current epoch.
    #[doc(hidden)]
    pub async fn mark_wire_sent_for_test(&self, seq: u64) -> bool {
        let idx = self.active_idx.load(Ordering::Acquire);
        self.mark_wire_sent_on_link_for_test(seq, self.slots[idx].current_link())
            .await
    }

    /// For tests: specifies the sending connection to simulate a frame sent on an old link and a NACK on a new one.
    #[doc(hidden)]
    pub async fn mark_wire_sent_on_link_for_test(&self, seq: u64, link: LinkTag) -> bool {
        let epoch = self.seq_epoch.load(Ordering::Acquire);
        self.mark_frame_wire_sent(seq, epoch, link).await
    }

    /// For tests: returns outbox depth.
    pub async fn outbox_depth(&self) -> usize {
        let (d, _, _) = self.outbox.snapshot_depth_bytes_age().await;
        d
    }

    /// For tests: returns outbox bytes.
    pub async fn outbox_bytes(&self) -> usize {
        let (_, b, _) = self.outbox.snapshot_depth_bytes_age().await;
        b
    }
}

// ============================================================
// Reconnect loop / handshake / heartbeat / writer task
// ============================================================
