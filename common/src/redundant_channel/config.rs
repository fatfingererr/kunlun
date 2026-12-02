use crate::uds_mux_protocol::SHARD_ID_NONE;
use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};

// ============================================================
// Trait / public interface
// ============================================================

/// Abstract transport layer; the caller provides the concrete UDS / TCP
/// implementation.
///
/// Only `connect` and `peer_label` are exposed; the framework does not care whether
/// the underlying transport is UDS or TCP, only that it obtains a bidirectional
/// stream to begin the handshake.
///
/// `wire_codec()` defaults to `WireCodec::Mux` (for UDS channels); TCP channels,
/// whose peer may be a length-prefix raw frame server (such as the order service's
/// order-entry endpoint), must override it to return `WireCodec::Envelope` — in
/// that case the writer wraps each frame in an envelope
/// (`[4B BE total_len][magic 0xC4][...]`), and the reader decodes with the same
/// envelope.
#[async_trait]
pub trait Transport: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static;

    /// Establishes a new transport-level connection (includes the OS-level
    /// handshake, excludes the mux handshake)
    async fn connect(&self) -> Result<Self::Stream>;

    /// Externally readable peer identifier, used for logs / metrics
    fn peer_label(&self) -> &str;

    /// Our egress source address toward this peer, used for logs.
    ///
    /// When connect fails, no local socket has been configured yet, so the source
    /// address cannot be obtained from the failed connection; the TCP
    /// implementation uses a route lookup to derive "which local IP would egress
    /// toward this peer", letting the peer verify its source-IP whitelist. The
    /// default (e.g. same-host UDS, which has no IP concept) returns `"-"`.
    fn local_label(&self) -> String {
        "-".to_string()
    }

    /// After a connection **succeeds**, returns the actual local source address
    /// bound by the established stream (including the OS-assigned ephemeral source
    /// port), used for logs. Complements [`Transport::local_label`]: the latter is
    /// the route-based estimate used when connect fails (no socket yet) and can
    /// only yield the source IP; this one is the real `ip:port` once connected.
    /// The default (e.g. same-host UDS with no IP concept) returns `"-"`.
    fn stream_local_label(&self, _stream: &Self::Stream) -> String {
        "-".to_string()
    }

    /// The wire encoding used by this transport; defaults to UDS mux. TCP channels
    /// should override it to `WireCodec::Envelope` to support existing
    /// length-prefix raw frame servers.
    fn wire_codec(&self) -> WireCodec {
        WireCodec::Mux
    }
}

/// Wire encoding selection for the transport
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireCodec {
    /// Default for UDS channels; passes `uds_mux_protocol` codec output through
    /// directly
    Mux,
    /// For TCP channels; wraps each frame in a `redundant_envelope_tcp` envelope
    /// (`[4B BE total_len][0xC4 magic][...]`)
    Envelope,
}

/// Ack behavior model
#[derive(Clone, Debug)]
pub enum AckModel {
    /// The peer proactively replies with cumulative acks (K4, K6a, K6b, system
    /// queries)
    Cumulative,
    /// The peer only replies with a NACK on gaps; entries older than the retention
    /// period are considered processed (K5 order forwarding)
    Resend {
        /// Outbox retention period (milliseconds)
        retention_ms: u64,
    },
    /// Released immediately after send, without waiting for a response (heartbeats)
    FireAndForget,
}

/// Configuration: assembled by the caller from TOML or default values
#[derive(Clone, Debug)]
pub struct RedundantConfig {
    /// log / metrics label, e.g. "order_forward" / "account_link.shard_0"
    pub channel_label: String,
    /// 1 active + (slot_count - 1) standby, typically 2
    pub slot_count: usize,
    pub ack_model: AckModel,
    /// Outbox accumulated byte limit; when reached, `send` blocks with backpressure;
    /// defaults to 64 MiB
    pub outbox_high_water_bytes: usize,
    /// After the oldest outbox entry exceeds this age, combined with
    /// `all_slots_down`, triggers the HTTP fallback
    pub outbox_deadline_ms: u64,
    /// Heartbeat send interval; defaults to 500ms
    pub heartbeat_interval_ms: u64,
    /// Heartbeat timeout (per attempt); defaults to 1500ms
    pub heartbeat_timeout_ms: u64,
    /// Number of consecutive unresponsive heartbeats before marking Down; defaults
    /// to 3
    pub heartbeat_miss_threshold: u32,
    /// Initial reconnect backoff value (us)
    pub reconnect_backoff_initial_us: u64,
    /// Reconnect backoff upper bound (us)
    pub reconnect_backoff_max_us: u64,
    /// Writer mpsc capacity per slot
    pub writer_mpsc_capacity: usize,
    /// ASCII label of the role this channel belongs to (8B, right-padded with
    /// spaces if shorter)
    pub client_role: String,
    /// Shard id in a sharded topology; use `SHARD_ID_NONE` when unsharded
    pub shard_id: u16,
    /// Whether to rebase the local sequence and keep sending when the sequence
    /// desynchronizes from the peer.
    ///
    /// Desync = the first missing sequence the peer requests (its expected) is no
    /// longer in our pending queue. In this state the peer judges every frame we
    /// send as a gap and drops it; resending only produces the next round of NACKs.
    ///
    /// - `true`: rebase the local sequence to the value the peer expects and keep
    ///   sending. Uses "at-most-once processing" — frames that were written onto
    ///   the wire are in principle dropped with a reject report; only frames that
    ///   never went onto the wire, and those
    ///   [`Self::seq_rebase_resend_same_link_frames`] deems provably unprocessed,
    ///   are renumbered and sent.
    /// - `false`: tear down and rebuild the connection; after the reset budget
    ///   within the rolling window is exhausted, enter the degraded state and
    ///   reject all sends.
    pub keep_sending_on_seq_desync: bool,
    /// Whether rebase should **unconditionally** renumber and resend even frames
    /// that "were already written onto the wire".
    ///
    /// Defaults to false: makes no assumptions about the downstream endpoint's
    /// idempotency — better to lose one order and clearly inform the client than to
    /// risk a duplicate order. Only set this to true when the downstream endpoint
    /// is strictly idempotent on the order ID.
    ///
    /// This is a different thing from [`Self::seq_rebase_resend_same_link_frames`]:
    /// this switch requires no proof, while that one only allows resending when
    /// proof exists.
    pub seq_rebase_resend_sent_frames: bool,
    /// Whether rebase should treat frames "written on the same connection that
    /// produced this NACK, with the resend also going over the same connection" as
    /// provably unprocessed by the peer, renumbering and resending them instead of
    /// dropping them.
    ///
    /// The criterion that triggers a rebase is "the first missing sequence the peer
    /// requests is below the pending queue's low-water mark", which implies the
    /// peer's highest processed sequence is lower than every entry in the queue —
    /// the peer has never processed any frame written on this connection. A peer
    /// process restart necessarily tears down the TCP connection, so frames
    /// "processed before the restart" cannot fall within this connection's scope.
    /// The three connections (write-out, NACK-producing, resend) must be one and
    /// the same, so that the old and new copies flow through the same sequencer in
    /// order, and the peer necessarily drops the old copy as a gap before
    /// processing the new one.
    ///
    /// Defaults to true: this is the only solution to "the first order after a peer
    /// reconnect always dies" that requires no change on the peer. Setting it to
    /// false falls back to "drop everything that ever went onto the wire",
    /// behaving exactly as if this proof did not exist.
    pub seq_rebase_resend_same_link_frames: bool,
    /// Minimum interval (ms) between two rebases. When the peer floods NACKs on an
    /// RTT cycle, this switch determines the rebase cadence.
    pub seq_rebase_min_interval_ms: u64,
    /// Soft cap on the number of rebases within a rolling one-minute window.
    ///
    /// Exceeding it does **not** stop rebasing (that would amount to suspending
    /// sends); it only escalates logging to ERROR, enlarges the minimum interval,
    /// and accumulates the throttle counter. The cap governs observability and
    /// cadence, not "whether to send".
    pub seq_rebase_max_per_min: u32,
}

impl Default for RedundantConfig {
    fn default() -> Self {
        Self {
            channel_label: "default".to_string(),
            slot_count: 2,
            ack_model: AckModel::Cumulative,
            outbox_high_water_bytes: 64 * 1024 * 1024,
            outbox_deadline_ms: 30_000,
            heartbeat_interval_ms: 500,
            heartbeat_timeout_ms: 1500,
            heartbeat_miss_threshold: 3,
            reconnect_backoff_initial_us: 100_000,
            reconnect_backoff_max_us: 10_000_000,
            writer_mpsc_capacity: 512,
            client_role: "unknown".to_string(),
            shard_id: SHARD_ID_NONE,
            keep_sending_on_seq_desync: true,
            seq_rebase_resend_sent_frames: false,
            seq_rebase_resend_same_link_frames: true,
            seq_rebase_min_interval_ms: 500,
            seq_rebase_max_per_min: 12,
        }
    }
}

/// HTTP fallback interface — `RedundantChannel` knows nothing about HTTP details;
/// injected by the caller.
#[async_trait]
pub trait HttpFallback: Send + Sync + 'static {
    /// Drains a single outbox entry over HTTP. The implementation is responsible
    /// for ordered delivery.
    async fn drain_one(&self, seq: u64, payload: Bytes) -> Result<()>;
}

/// Business-layer rejection notification (RESEND model)
#[async_trait]
pub trait RejectNotifier: Send + Sync + 'static {
    /// The peer explicitly rejected a sequence number.
    ///
    /// `payload` is the original payload of the rejected entry; the channel layer
    /// only provides it after confirming ownership, and by the time it is given the
    /// entry has been removed from the pending queue and will no longer be resent
    /// or replayed. It is `None` when ownership is unclear or the entry can no
    /// longer be recovered — the business layer cannot tell which order it was and
    /// can only leave clues for manual cleanup. `reason` is the peer's original
    /// text, unsanitized.
    async fn on_reject(&self, seq: u64, payload: Option<Bytes>, reason: String);

    /// The channel side proactively dropped a frame the peer has not yet processed
    /// (sequence rebase, pending queue expiry, etc.).
    ///
    /// Carries the full payload rather than just the sequence number: the channel
    /// layer has no "sequence -> order" mapping, so the business layer must decode
    /// the order ID from the payload itself to issue the reject report and restore
    /// the quota. Without this exit path, a dropped order becomes a phantom order
    /// where "risk management deducted quota and the client received nothing".
    ///
    /// `reason` is a stable machine-readable short code (see
    /// [`crate::redundant_channel::DROP_REASON_SEQ_DESYNC_REBASE`] and
    /// [`crate::redundant_channel::DROP_REASON_OUTBOX_RETENTION_EXPIRED`]) for
    /// business-layer routing; it is not presented externally.
    async fn on_dropped(&self, seq: u64, payload: Bytes, reason: &str);
}

// ============================================================
// Outbox
// ============================================================
