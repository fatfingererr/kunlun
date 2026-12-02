//! The dispatch <-> account K4 link.
//!
//! - Transport: `RedundantChannel<TcpTransport>` (label `account_link`, cumulative ack); dispatch is the client.
//! - Upstream: `LinkUp::encode()` as the envelope payload (orders, session events, `ReplyForward`, Hello).
//! - Downstream: account sends `LinkDown::encode()` via server push; [`ServerPushHandler`] hands it
//!   to a single task that decodes and fans out by target.
//!
//! # Readiness
//!
//! Every time the RedundantChannel completes a new handshake (reconnect), a `Hello{boot_id}` is sent;
//! the link is considered ready only after `HelloAck` arrives, and orders and reply forwarding are
//! accepted only from then on. If the account boot_id carried back by HelloAck differs from the last
//! one (account restarted, or the first connect), all online sessions are marked unannounced and
//! `SessionOpened` is resent for each.
//!
//! # Upstream sequence numbers and ack
//!
//! `RedundantChannel::send_*` returns the K4 seq it assigned; ack progress is published by the
//! channel's own watch (`subscribe_acked`). The reply ingress forwards each `ReplyForward` with a
//! per-message ack ticket ([`AckTicket`]) and commits on K6b only after account confirms it; the
//! ticket follows the message itself, so a sequence rebase cannot make the commit early or late.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use kunlun_common::redundant_channel::{
    run_reconnect_loop, AckModel, AckTicket, RedundantChannel, RedundantConfig, ServerPushHandler,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_OK};
use kunlun_common::wire::link::{DownBody, Hello, LinkDown, LinkUp, UpBody, LINK_PROTOCOL_VERSION};
use kunlun_common::wire::WireError;
use parking_lot::Mutex;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::config::AccountLinkConfig;
use crate::fanout::Fanout;
use crate::metrics::Metrics;
use crate::session::{ClosedEvent, SessionHandle, SessionTable};

/// Channel label.
pub const CHANNEL_LABEL: &str = "account_link";
/// Local role (8 bytes ASCII).
pub const CLIENT_ROLE: &str = "dispatch";

/// Upstream send error.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// No slot of the channel is connected
    #[error("account link is not connected")]
    Down,
    /// Connected but no HelloAck received yet
    #[error("account link has not completed the Hello handshake")]
    NotReady,
    /// upstream encode failure
    #[error("upstream encode failed: {0}")]
    Encode(#[from] WireError),
    /// channel rejected the send (outbox full, slot down, etc.)
    #[error("send failed: {0}")]
    Send(String),
}

/// The K4 link.
pub struct AccountLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    boot_id: u64,
    send_timeout: Duration,
    hello_retry: Duration,
    up: AtomicBool,
    hello_acked: AtomicBool,
    account_boot_id: Mutex<Option<u64>>,
    sessions: Arc<SessionTable>,
    fanout: Fanout,
    metrics: Arc<Metrics>,
    sent_total: AtomicU64,
}

impl std::fmt::Debug for AccountLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountLink")
            .field("boot_id", &self.boot_id)
            .field("up", &self.up.load(Ordering::Relaxed))
            .field("hello_acked", &self.hello_acked.load(Ordering::Relaxed))
            .finish()
    }
}

struct PushSink(mpsc::UnboundedSender<Vec<u8>>);

impl ServerPushHandler for PushSink {
    fn handle(&self, seq: u64, status: u8, payload: Vec<u8>) {
        if status != STATUS_OK {
            warn!(
                "dispatch.link: push.status.not_ok seq={seq} status={status:#04x} len={}",
                payload.len()
            );
            return;
        }
        let _ = self.0.send(payload);
    }
}

impl AccountLink {
    /// Create the channel and start the background tasks: reconnect, Hello, downlink, and session closed events.
    pub fn start(
        cfg: &AccountLinkConfig,
        boot_id: u64,
        sessions: Arc<SessionTable>,
        fanout: Fanout,
        metrics: Arc<Metrics>,
        closed_rx: mpsc::UnboundedReceiver<ClosedEvent>,
    ) -> Arc<Self> {
        let rc = RedundantConfig {
            channel_label: CHANNEL_LABEL.into(),
            slot_count: cfg.slot_count.max(1),
            ack_model: AckModel::Cumulative,
            outbox_high_water_bytes: cfg.outbox_high_water_bytes,
            heartbeat_interval_ms: cfg.heartbeat_interval_ms,
            heartbeat_timeout_ms: cfg.heartbeat_timeout_ms,
            heartbeat_miss_threshold: cfg.heartbeat_miss_threshold,
            reconnect_backoff_initial_us: cfg.reconnect_backoff_initial_ms.saturating_mul(1000),
            reconnect_backoff_max_us: cfg.reconnect_backoff_max_ms.saturating_mul(1000),
            client_role: CLIENT_ROLE.into(),
            shard_id: SHARD_ID_NONE,
            ..RedundantConfig::default()
        };
        let transport = TcpTransport::new(cfg.addr.clone())
            .with_connect_timeout(Duration::from_millis(cfg.connect_timeout_ms.max(1)));
        let channel = RedundantChannel::new(ChannelId::new_v4(), Arc::new(transport), rc, None, None);
        let (push_tx, push_rx) = mpsc::unbounded_channel();
        channel.set_server_push_handler(Arc::new(PushSink(push_tx)));
        for slot in 0..channel.config.slot_count {
            tokio::spawn(run_reconnect_loop(channel.clone(), slot));
        }
        let link = Arc::new(Self {
            channel,
            boot_id,
            send_timeout: Duration::from_millis(cfg.send_timeout_ms.max(1)),
            hello_retry: Duration::from_millis(cfg.hello_retry_ms.max(100)),
            up: AtomicBool::new(false),
            hello_acked: AtomicBool::new(false),
            account_boot_id: Mutex::new(None),
            sessions,
            fanout,
            metrics,
            sent_total: AtomicU64::new(0),
        });
        info!(
            "dispatch.link: start addr=\"{}\" boot_id={boot_id:#018x} slots={}",
            cfg.addr, cfg.slot_count
        );
        tokio::spawn(link.clone().supervise());
        tokio::spawn(link.clone().downlink(push_rx));
        tokio::spawn(link.clone().closed_events(closed_rx));
        link
    }

    /// Local boot_id.
    pub fn boot_id(&self) -> u64 {
        self.boot_id
    }

    /// Whether the channel has a connected slot (sampled value).
    pub fn is_up(&self) -> bool {
        self.up.load(Ordering::Acquire)
    }

    /// Whether the Hello handshake has completed and orders can be sent.
    pub fn is_ready(&self) -> bool {
        self.is_up() && self.hello_acked.load(Ordering::Acquire)
    }

    /// The account boot_id carried back by the most recent HelloAck.
    pub fn account_boot_id(&self) -> Option<u64> {
        *self.account_boot_id.lock()
    }

    /// The largest K4 seq acked by account.
    pub fn last_acked(&self) -> u64 {
        self.channel.last_acked()
    }

    /// Subscribe to ack progress.
    pub fn ack_receiver(&self) -> watch::Receiver<u64> {
        self.channel.subscribe_acked()
    }

    /// Wait until account has acked up to `seq`.
    pub async fn wait_acked(&self, seq: u64) {
        let mut rx = self.channel.subscribe_acked();
        let _ = rx.wait_for(|v| *v >= seq).await;
    }

    /// Number of upstream messages not yet acked by account.
    pub async fn outbox_depth(&self) -> usize {
        self.channel.outbox_depth().await
    }

    /// Total upstream messages sent.
    pub fn sent_total(&self) -> u64 {
        self.sent_total.load(Ordering::Relaxed)
    }

    /// Send one upstream message (requires only that the channel is connected); on success returns its K4 seq.
    ///
    /// On `Err` this message is guaranteed never to appear on the wire, so the caller can safely reject or retry.
    pub async fn send(&self, up: &LinkUp) -> Result<u64, LinkError> {
        if !self.channel.any_slot_up().await {
            return Err(LinkError::Down);
        }
        let payload = Bytes::from(up.encode()?);
        let seq = self
            .channel
            .send_bounded(payload, self.send_timeout)
            .await
            .map_err(|e| LinkError::Send(e.to_string()))?;
        self.sent_total.fetch_add(1, Ordering::Relaxed);
        Ok(seq)
    }

    /// Send one upstream message (requires the Hello handshake to have completed).
    pub async fn send_ready(&self, up: &LinkUp) -> Result<u64, LinkError> {
        self.ensure_ready()?;
        self.send(up).await
    }

    /// Send one upstream message (requires the Hello handshake to have completed) and return
    /// the ticket that resolves once account confirms it.
    pub async fn send_ready_tracked(&self, up: &LinkUp) -> Result<AckTicket, LinkError> {
        self.ensure_ready()?;
        if !self.channel.any_slot_up().await {
            return Err(LinkError::Down);
        }
        let payload = Bytes::from(up.encode()?);
        let ticket = self
            .channel
            .send_bounded_with_ack(payload, self.send_timeout)
            .await
            .map_err(|e| LinkError::Send(e.to_string()))?;
        self.sent_total.fetch_add(1, Ordering::Relaxed);
        Ok(ticket)
    }

    fn ensure_ready(&self) -> Result<(), LinkError> {
        if self.is_ready() {
            Ok(())
        } else {
            Err(if self.is_up() {
                LinkError::NotReady
            } else {
                LinkError::Down
            })
        }
    }

    /// Notify account of a new session; if not ready yet, it is deferred until after HelloAck. Returns whether it was announced.
    pub async fn announce(&self, handle: &SessionHandle) -> bool {
        if handle.close_reason().is_some() {
            return false;
        }
        if !self.is_ready() {
            return false;
        }
        if !handle.claim_announce() {
            return true;
        }
        let up = LinkUp {
            session_id: handle.id(),
            full_account: Some(*handle.full_account()),
            body: UpBody::SessionOpened(handle.meta().to_info()),
        };
        match self.send(&up).await {
            Ok(_) => {
                self.metrics.inc(&self.metrics.session_opened_sent);
                true
            }
            Err(e) => {
                handle.mark_unannounced();
                debug!(
                    "dispatch.link: session.opened.deferred session_id={} err=\"{e}\"",
                    handle.id()
                );
                false
            }
        }
    }

    async fn announce_pending(&self) {
        for s in self.sessions.all() {
            if !s.is_announced() {
                self.announce(&s).await;
            }
        }
    }

    async fn on_hello_ack(&self, h: Hello) {
        // A peer with another K4 version would misparse order frames: the link stays not ready.
        if h.protocol_version != LINK_PROTOCOL_VERSION {
            warn!(
                "dispatch.link: hello.ack.version.mismatch local={LINK_PROTOCOL_VERSION} remote={} hint=\"dispatch and account must be built from the same release\"",
                h.protocol_version
            );
            return;
        }
        let changed = {
            let mut g = self.account_boot_id.lock();
            let changed = *g != Some(h.boot_id);
            *g = Some(h.boot_id);
            changed
        };
        if changed {
            for s in self.sessions.all() {
                s.mark_unannounced();
            }
        }
        let was = self.hello_acked.swap(true, Ordering::AcqRel);
        self.metrics.inc(&self.metrics.link_hello_acked);
        if !was || changed {
            info!(
                "dispatch.link: ready account.boot_id={:#018x} account.restarted={changed} sessions={}",
                h.boot_id,
                self.sessions.len()
            );
        }
        self.announce_pending().await;
    }

    /// Watch the connection state: send Hello on every new handshake, resend if HelloAck does not arrive in time.
    async fn supervise(self: Arc<Self>) {
        let mut hello_handshake: u64 = 0;
        let mut hello_sent_at: Option<Instant> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let up = self.channel.any_slot_up().await;
            let was_up = self.up.swap(up, Ordering::AcqRel);
            if !up {
                if was_up {
                    warn!("dispatch.link: down sessions={}", self.sessions.len());
                }
                self.hello_acked.store(false, Ordering::Release);
                hello_sent_at = None;
                continue;
            }
            let hs = self.channel.link_up_count();
            let new_connection = hs != hello_handshake;
            if new_connection {
                self.hello_acked.store(false, Ordering::Release);
            }
            let retry_due = !self.hello_acked.load(Ordering::Acquire)
                && hello_sent_at.is_none_or(|t| t.elapsed() >= self.hello_retry);
            if !new_connection && !retry_due {
                continue;
            }
            let hello = LinkUp {
                session_id: 0,
                full_account: None,
                body: UpBody::Hello(Hello {
                    boot_id: self.boot_id,
                    protocol_version: LINK_PROTOCOL_VERSION,
                }),
            };
            match self.send(&hello).await {
                Ok(seq) => {
                    hello_handshake = hs;
                    hello_sent_at = Some(Instant::now());
                    self.metrics.inc(&self.metrics.link_hello_sent);
                    info!("dispatch.link: hello.sent seq={seq} handshake={hs}");
                }
                Err(e) => debug!("dispatch.link: hello.send.failed err=\"{e}\""),
            }
        }
    }

    /// Handle server push from account.
    async fn downlink(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
        while let Some(payload) = rx.recv().await {
            self.metrics.inc(&self.metrics.link_down_messages);
            let msg = match LinkDown::decode(&payload) {
                Ok(m) => m,
                Err(e) => {
                    self.metrics.inc(&self.metrics.link_down_decode_errors);
                    warn!(
                        "dispatch.link: downlink.decode.failed len={} err=\"{e}\"",
                        payload.len()
                    );
                    continue;
                }
            };
            match &msg.body {
                DownBody::HelloAck(h) => self.on_hello_ack(*h).await,
                DownBody::HeartbeatAck(_) => {}
                body => {
                    let Some(ds) = body.to_client() else {
                        continue;
                    };
                    match ds.to_frame() {
                        Ok(frame) => {
                            self.fanout.deliver(&msg.target, Bytes::from(frame));
                        }
                        Err(e) => warn!("dispatch.link: downlink.encode.failed err=\"{e}\""),
                    }
                }
            }
        }
    }

    /// Turn session closed events into `SessionClosed` upstream messages.
    async fn closed_events(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<ClosedEvent>) {
        while let Some(ev) = rx.recv().await {
            info!(
                "dispatch.session: closed session_id={} account={} reason={:?}",
                ev.session_id, ev.full_account, ev.reason
            );
            if !ev.announced {
                continue;
            }
            let up = LinkUp {
                session_id: ev.session_id,
                full_account: Some(ev.full_account),
                body: UpBody::SessionClosed(ev.reason),
            };
            match self.send(&up).await {
                Ok(_) => self.metrics.inc(&self.metrics.session_closed_sent),
                Err(e) => debug!(
                    "dispatch.link: session.closed.dropped session_id={} err=\"{e}\"",
                    ev.session_id
                ),
            }
        }
    }
}
