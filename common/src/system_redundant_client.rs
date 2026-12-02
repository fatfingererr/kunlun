//! Shared persistent client connection to system (`RedundantChannel<TcpTransport>`).
//!
//! A process opens one channel (one active and one standby connection) shared by all
//! callers that need system: order ID and reply sequence range requests, heartbeats,
//! subscriptions and reports for market-specific order intake controls, and directory
//! snapshot subscriptions and acknowledgments ([`crate::directory`]). The first
//! payload byte (`KIND_PREFIX_*`) routes each message type.
//!
//! | Method | Purpose |
//! |---|---|
//! | [`SystemClient::spawn`] | Creates the channel and starts the reconnect loop |
//! | [`SystemClient::query_with_reply`] | Request/response (such as range allocation); peer responds with ProcessReply |
//! | [`SystemClient::risk_baseline`] | Request/response `risk_baseline`: the cash and positions a risk day starts from ([`crate::risk::baseline`]) |
//! | [`SystemClient::send_heartbeat`] | Sends a heartbeat without waiting for a reply |
//! | [`SystemClient::subscribe`] | Subscribes to the control channel and registers a server push handler (such as an order halt broadcast) |
//! | [`SystemClient::subscribe_directory`] | Subscribes to directory snapshots and registers the handler of directory pushes (`0x06`) |
//! | [`SystemClient::send_ready`] | Reports completion of order intake drain |
//! | [`SystemClient::send_directory_ack`] | Acknowledges a directory push (`0x06`) with `0x07` |
//! | [`SystemClient::subscribe_announcements`] | Subscribes to system announcements and registers the handler of announcement pushes (`0x08`) |
//! | [`SystemClient::send_announce_ack`] | Acknowledges an announcement push (`0x08`) with `0x09` |
//! | [`SystemClient::subscribe_reconnects`] | Connection establishment events, used to resubscribe after reconnecting |
//!
//! Queries, subscriptions, and ready reports use cumulative acknowledgments to preserve
//! order. Heartbeats use the same channel.
//!
//! One channel has one server push callback, so the client installs a router that hands a push
//! whose first byte is `0x06` to the directory handler, `0x08` to the announcement handler and
//! every other push to the control handler; each subscription replaces only its own handler.

use std::sync::Arc;

use anyhow::{anyhow, Result};
use bytes::{BufMut, Bytes, BytesMut};

use crate::redundant_channel::{run_reconnect_loop, RedundantChannel, RedundantConfig, ServerPushHandler};
use crate::redundant_channel_config::ResolvedRedundantChannelConfig;
use crate::risk::baseline::{RiskBaselineReply, RiskBaselineRequest};
use crate::transport_tcp::TcpTransport;
use crate::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};

/// Request/response message.
pub const KIND_PREFIX_QUERY: u8 = 0x01;
/// Heartbeat.
pub const KIND_PREFIX_HEARTBEAT: u8 = 0x02;
/// Control channel subscription request.
pub const KIND_PREFIX_SUBSCRIBE: u8 = 0x03;
/// Order intake halt broadcast (server → client push).
pub const KIND_PREFIX_STOP_SENDING: u8 = 0x04;
/// Order intake drain completion report (client → server).
pub const KIND_PREFIX_READY: u8 = 0x05;
/// Directory snapshot of one view (server → client push; see [`crate::directory`]).
pub const KIND_PREFIX_DIRECTORY_PUSH: u8 = 0x06;
/// Acknowledgment of a directory push (client → server; see [`crate::directory`]).
pub const KIND_PREFIX_DIRECTORY_ACK: u8 = 0x07;
/// System announcements: the whole set or one instant announcement (server → client push; see
/// [`crate::announce::wire`]).
pub const KIND_PREFIX_ANNOUNCE_PUSH: u8 = 0x08;
/// Acknowledgment of an announcement push (client → server; see [`crate::announce::wire`]).
pub const KIND_PREFIX_ANNOUNCE_ACK: u8 = 0x09;

/// Shared persistent client; one channel per process with one active and one standby connection.
pub struct SystemClient {
    channel: Arc<RedundantChannel<TcpTransport>>,
    router: Arc<PushRouter>,
}

/// The channel's push callback: directory pushes to one handler, announcement pushes to
/// another, everything else to the control handler.
#[derive(Default)]
struct PushRouter {
    control: std::sync::Mutex<Option<Arc<dyn ServerPushHandler>>>,
    directory: std::sync::Mutex<Option<Arc<dyn ServerPushHandler>>>,
    announce: std::sync::Mutex<Option<Arc<dyn ServerPushHandler>>>,
}

impl PushRouter {
    fn set(slot: &std::sync::Mutex<Option<Arc<dyn ServerPushHandler>>>, handler: Arc<dyn ServerPushHandler>) {
        *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(handler);
    }
}

impl ServerPushHandler for PushRouter {
    fn handle(&self, seq: u64, status: u8, payload: Vec<u8>) {
        let (slot, name) = match payload.first() {
            Some(&KIND_PREFIX_DIRECTORY_PUSH) => (&self.directory, "directory"),
            Some(&KIND_PREFIX_ANNOUNCE_PUSH) => (&self.announce, "announce"),
            _ => (&self.control, "control"),
        };
        let handler = slot.lock().unwrap_or_else(|p| p.into_inner()).clone();
        match handler {
            Some(h) => h.handle(seq, status, payload),
            None => tracing::debug!("common.sysclient: push.unhandled kind={name} len={}", payload.len()),
        }
    }
}

impl SystemClient {
    /// Creates the client and starts the reconnect loop. `addr` is `host:port`;
    /// `role` is eight ASCII bytes, such as `"account "` or `"reply   "`.
    pub fn spawn(
        addr: impl Into<String>,
        role: impl Into<String>,
        resolved: ResolvedRedundantChannelConfig,
    ) -> Arc<Self> {
        let transport = Arc::new(TcpTransport::new(addr));
        let runtime_cfg: RedundantConfig = resolved.to_runtime(role, SHARD_ID_NONE);
        let slot_count = runtime_cfg.slot_count;
        let channel = RedundantChannel::new(ChannelId::new_v4(), transport, runtime_cfg, None, None);
        let router = Arc::new(PushRouter::default());
        channel.set_server_push_handler(router.clone());
        for slot_idx in 0..slot_count {
            let ch_clone = channel.clone();
            tokio::spawn(async move {
                run_reconnect_loop(ch_clone, slot_idx).await;
            });
        }
        Arc::new(Self { channel, router })
    }

    /// Sends a query payload without waiting, prefixing it with KIND_PREFIX_QUERY.
    /// Callers needing a request/response exchange should use `query_with_reply`.
    pub async fn send_query(&self, payload: &[u8]) -> Result<()> {
        let mut buf = BytesMut::with_capacity(1 + payload.len());
        buf.put_u8(KIND_PREFIX_QUERY);
        buf.put_slice(payload);
        self.channel.send(buf.freeze()).await.map(|_| ())
    }

    /// Sends a query payload and waits for the peer's ProcessReply.
    pub async fn query_with_reply(&self, payload: &[u8], timeout: std::time::Duration) -> Result<Bytes> {
        let mut buf = BytesMut::with_capacity(1 + payload.len());
        buf.put_u8(KIND_PREFIX_QUERY);
        buf.put_slice(payload);
        self.channel.send_request(buf.freeze(), timeout).await
    }

    /// Asks for the risk baseline of `request.day` (`{"action":"risk_baseline",…}` on
    /// KIND_PREFIX_QUERY) and decodes the answer: the baseline, or `not_ready` / `unavailable`
    /// with the wait kunlun-system suggests. An invalid request, a channel failure or timeout, a
    /// refusal (`{"ok":false,…}`, for example from a kunlun-system without the action) and an
    /// answer that does not decode are errors; the caller retries after its own interval.
    pub async fn risk_baseline(
        &self,
        request: &RiskBaselineRequest,
        timeout: std::time::Duration,
    ) -> Result<RiskBaselineReply> {
        request
            .validate()
            .map_err(|e| anyhow!("invalid risk_baseline request: {e}"))?;
        let body = request.to_json()?;
        let reply = self.query_with_reply(&body, timeout).await?;
        Ok(RiskBaselineReply::from_json(&reply)?)
    }

    /// Sends a heartbeat payload without waiting, prefixing it with KIND_PREFIX_HEARTBEAT.
    pub async fn send_heartbeat(&self, payload: &[u8]) -> Result<()> {
        let mut buf = BytesMut::with_capacity(1 + payload.len());
        buf.put_u8(KIND_PREFIX_HEARTBEAT);
        buf.put_slice(payload);
        self.channel.send(buf.freeze()).await.map(|_| ())
    }

    /// Subscribes to the control channel and registers a server push handler.
    ///
    /// - `subscribe_payload`: Subscription request content; the peer reports the result
    ///   through ProcessReply.
    /// - `handler`: Receives server-initiated messages such as order halt broadcasts,
    ///   whose first payload byte identifies the type (for example, `KIND_PREFIX_STOP_SENDING`).
    pub async fn subscribe(
        &self,
        subscribe_payload: &[u8],
        handler: Arc<dyn ServerPushHandler>,
        timeout: std::time::Duration,
    ) -> Result<Bytes> {
        PushRouter::set(&self.router.control, handler);
        self.send_subscribe(subscribe_payload, timeout).await
    }

    /// Subscribes to directory snapshots (`{"action":"subscribe_directory",…}`, see
    /// [`crate::directory::SubscribeDirectory`]) and registers the handler of directory pushes
    /// (`0x06`); control pushes keep going to the handler of [`SystemClient::subscribe`].
    pub async fn subscribe_directory(
        &self,
        subscribe_payload: &[u8],
        handler: Arc<dyn ServerPushHandler>,
        timeout: std::time::Duration,
    ) -> Result<Bytes> {
        PushRouter::set(&self.router.directory, handler);
        self.send_subscribe(subscribe_payload, timeout).await
    }

    /// Subscribes to system announcements (`{"action":"subscribe_announcements",…}`, see
    /// [`crate::announce::wire::AnnounceSubscribe`]) and registers the handler of announcement
    /// pushes (`0x08`); the other pushes keep going to their own handlers.
    pub async fn subscribe_announcements(
        &self,
        subscribe_payload: &[u8],
        handler: Arc<dyn ServerPushHandler>,
        timeout: std::time::Duration,
    ) -> Result<Bytes> {
        PushRouter::set(&self.router.announce, handler);
        self.send_subscribe(subscribe_payload, timeout).await
    }

    async fn send_subscribe(&self, subscribe_payload: &[u8], timeout: std::time::Duration) -> Result<Bytes> {
        let mut buf = BytesMut::with_capacity(1 + subscribe_payload.len());
        buf.put_u8(KIND_PREFIX_SUBSCRIBE);
        buf.put_slice(subscribe_payload);
        self.channel.send_request(buf.freeze(), timeout).await
    }

    /// Reports ready after order intake has drained.
    pub async fn send_ready(&self, ready_payload: &[u8]) -> Result<()> {
        let mut buf = BytesMut::with_capacity(1 + ready_payload.len());
        buf.put_u8(KIND_PREFIX_READY);
        buf.put_slice(ready_payload);
        self.channel.send(buf.freeze()).await.map(|_| ())
    }

    /// Acknowledges a directory push without waiting, prefixing the JSON with
    /// KIND_PREFIX_DIRECTORY_ACK; cumulative acknowledgment keeps it in order with the other
    /// messages of the channel.
    pub async fn send_directory_ack(&self, ack_json: &[u8]) -> Result<()> {
        let mut buf = BytesMut::with_capacity(1 + ack_json.len());
        buf.put_u8(KIND_PREFIX_DIRECTORY_ACK);
        buf.put_slice(ack_json);
        self.channel.send(buf.freeze()).await.map(|_| ())
    }

    /// Acknowledges an announcement push without waiting, prefixing the JSON with
    /// KIND_PREFIX_ANNOUNCE_ACK.
    pub async fn send_announce_ack(&self, ack_json: &[u8]) -> Result<()> {
        let mut buf = BytesMut::with_capacity(1 + ack_json.len());
        buf.put_u8(KIND_PREFIX_ANNOUNCE_ACK);
        buf.put_slice(ack_json);
        self.channel.send(buf.freeze()).await.map(|_| ())
    }

    /// Subscribes to connection establishment events. The count increments after
    /// each successful handshake, including first connect, system restart, or recovery
    /// from a network interruption.
    ///
    /// Control channel push targets are connection-scoped; subscribers should send
    /// a new subscription request after every event.
    pub fn subscribe_reconnects(&self) -> tokio::sync::watch::Receiver<u64> {
        self.channel.subscribe_link_up()
    }

    /// Whether any connection is currently online.
    pub async fn is_up(&self) -> bool {
        self.channel.any_slot_up().await
    }

    /// Returns current outbox depth for metrics.
    pub async fn outbox_depth(&self) -> usize {
        self.channel.outbox_depth().await
    }

    /// Returns channel_id for debugging.
    pub fn channel_id(&self) -> ChannelId {
        self.channel.channel_id
    }

    /// Waits until at least one slot is Up; returns `false` on timeout.
    ///
    /// Waiting for an Up slot before the first request avoids a failover warning while
    /// the slot is still connecting. The outbox would resend automatically, so the
    /// warning is harmless. Polls every 20 ms and can be canceled safely.
    pub async fn wait_for_slot_up(&self, timeout: std::time::Duration) -> bool {
        let start = std::time::Instant::now();
        loop {
            if self.channel.any_slot_up().await {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redundant_channel::AckModel;

    fn make_resolved() -> ResolvedRedundantChannelConfig {
        ResolvedRedundantChannelConfig {
            label: "system".to_string(),
            ack_model: AckModel::Cumulative,
            slot_count: 2,
            heartbeat_interval_ms: 500,
            heartbeat_timeout_ms: 1500,
            heartbeat_miss_threshold: 3,
            reconnect_backoff_initial_us: 100_000,
            reconnect_backoff_max_us: 10_000_000,
            writer_mpsc_capacity: 512,
            outbox_high_water_bytes: 64 * 1024 * 1024,
            outbox_deadline_ms: 30_000,
            ack_batch_size: 16,
            ack_batch_interval_ms: 5,
            keep_sending_on_seq_desync: true,
            seq_rebase_resend_sent_frames: false,
            seq_rebase_resend_same_link_frames: true,
            seq_rebase_min_interval_ms: 500,
            seq_rebase_max_per_min: 12,
            shards: 0,
            slots_per_shard: 2,
        }
    }

    #[tokio::test]
    async fn spawn_returns_client_with_zero_depth() {
        let c = SystemClient::spawn("127.0.0.1:65535", "account ", make_resolved());
        assert_eq!(c.outbox_depth().await, 0);
    }

    struct Collect(std::sync::Mutex<Vec<u8>>);

    impl ServerPushHandler for Collect {
        fn handle(&self, _seq: u64, _status: u8, payload: Vec<u8>) {
            self.0.lock().unwrap().push(payload[0]);
        }
    }

    #[test]
    fn pushes_are_routed_by_their_first_byte() {
        let router = PushRouter::default();
        // Nothing registered: dropped.
        router.handle(1, 0, vec![KIND_PREFIX_DIRECTORY_PUSH, b'{']);
        let control = Arc::new(Collect(std::sync::Mutex::new(Vec::new())));
        let directory = Arc::new(Collect(std::sync::Mutex::new(Vec::new())));
        // No announcement handler yet: an announcement push is dropped, not sent to control.
        router.handle(2, 0, vec![KIND_PREFIX_ANNOUNCE_PUSH, b'{']);
        PushRouter::set(&router.control, control.clone());
        PushRouter::set(&router.directory, directory.clone());
        router.handle(2, 0, vec![KIND_PREFIX_STOP_SENDING, b'{']);
        router.handle(3, 0, vec![KIND_PREFIX_DIRECTORY_PUSH, b'{']);
        router.handle(4, 0, b"{}".to_vec());
        let announce = Arc::new(Collect(std::sync::Mutex::new(Vec::new())));
        PushRouter::set(&router.announce, announce.clone());
        router.handle(5, 0, vec![KIND_PREFIX_ANNOUNCE_PUSH, b'{']);
        assert_eq!(*control.0.lock().unwrap(), vec![KIND_PREFIX_STOP_SENDING, b'{']);
        assert_eq!(*directory.0.lock().unwrap(), vec![KIND_PREFIX_DIRECTORY_PUSH]);
        assert_eq!(*announce.0.lock().unwrap(), vec![KIND_PREFIX_ANNOUNCE_PUSH]);
        assert_eq!((KIND_PREFIX_ANNOUNCE_PUSH, KIND_PREFIX_ANNOUNCE_ACK), (0x08, 0x09));
    }
}
