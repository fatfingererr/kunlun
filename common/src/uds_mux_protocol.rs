//! UDS multiplexing protocol.
//!
//! Wire format for `RedundantChannel` active/standby connections. It provides a
//! channel ID shared across connections, per-channel cumulative sequence numbers,
//! application-level ACK/NACK/Reject, and handshake and heartbeat messages.
//!
//! # Frame types
//!
//! | Kind | Name | Direction | Purpose |
//! |------|------|------|------|
//! | `0x00` | `Request` | client to server | Business payload with `seq` |
//! | `0x01` | `ProcessReply` | server to client | Result for one request (OK/ERR) |
//! | `0x02` | `CumulativeAck` | server → client | cumulative ack up to seq |
//! | `0x03` | `Handshake` | client to server | First message after connection, with channel ID |
//! | `0x04` | `HandshakeAck` | server to client | Returns `server_last_acked` |
//! | `0x05` | `Heartbeat` | bidirectional | Connection liveness |
//! | `0x06` | `HeartbeatAck` | peer response | Heartbeat acknowledgment |
//! | `0x07` | `Nack` | server to client | RESEND model: list of missing sequences |
//! | `0x08` | `Reject` | server to client | RESEND model: business rejection |
//!
//! # Byte order
//!
//! - magic / version / kind / channel_id_len / count / reason_len /
//!   payload_len, err_len, and shard_id use big-endian network byte order.
//! - seq / client_last_acked / server_last_acked / ack_up_to /
//!   client_ts and server_ts use little-endian.
//! - channel_id (UUID v4), client_role, and server_role are fixed byte arrays
//!   without endianness concerns.
//!
//! # Concurrency safety
//!
//! One task owns the reader and one owns the writer for a stream. Encoding and
//! decoding are stateless pure functions.
//!
//! # PayloadKind
//!
//! `PayloadKind` for business routing is defined in `crate::payload_kind` and
//! re-exported here so callers can use either path.

use anyhow::{anyhow, Result};
use tokio::io::{AsyncRead, AsyncReadExt};

pub use crate::payload_kind::PayloadKind;

// ---------- Magic and version constants ----------

/// Request frame magic
pub const MAGIC_REQUEST: [u8; 2] = [0xc3, 0xf0];
/// ProcessReply frame magic
pub const MAGIC_PROCESS_REPLY: [u8; 2] = [0xc3, 0xf1];
/// CumulativeAck frame magic
pub const MAGIC_CUMULATIVE_ACK: [u8; 2] = [0xc3, 0xf2];
/// Nack frame magic
pub const MAGIC_NACK: [u8; 2] = [0xc3, 0xf3];
/// Reject frame magic
pub const MAGIC_REJECT: [u8; 2] = [0xc3, 0xf4];
/// Magic shared by Heartbeat and HeartbeatAck; the kind byte distinguishes them.
pub const MAGIC_HEARTBEAT: [u8; 2] = [0xc3, 0xfc];
/// HandshakeAck frame magic
pub const MAGIC_HANDSHAKE_ACK: [u8; 2] = [0xc3, 0xfd];
/// Handshake frame magic
pub const MAGIC_HANDSHAKE: [u8; 2] = [0xc3, 0xfe];

/// Multiplexing protocol version byte.
pub const PROTO_VERSION: u8 = 0x04;

// ---------- Size constants ----------

/// Fixed channel ID length as UUID v4 bytes.
pub const CHANNEL_ID_LEN: usize = 16;

/// Fixed ASCII role label length, right-padded with `0x20`.
pub const ROLE_LABEL_LEN: usize = 8;

/// Maximum payload length (64 MiB).
pub const MAX_PAYLOAD_LEN: u32 = 64 * 1024 * 1024;

/// Maximum missing sequence count in a Nack frame.
pub const MAX_NACK_COUNT: u16 = 1024;

/// Maximum reason length in a Reject frame.
pub const MAX_REJECT_REASON_LEN: u16 = 1024;

/// Maximum error length in a HandshakeAck frame.
pub const MAX_HANDSHAKE_ERR_LEN: u16 = 1024;

/// Sentinel shard ID indicating no shard.
pub const SHARD_ID_NONE: u16 = 0xffff;

/// Fixed Request header (32 bytes): magic(2)+ver(1)+kind(1)+channel_id(16)+seq(8)+payload_len(4).
pub const REQUEST_HEADER_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 8 + 4;

/// Fixed ProcessReply header (33 bytes): magic(2)+ver(1)+kind(1)+channel_id(16)+seq(8)+status(1)+payload_len(4).
pub const PROCESS_REPLY_HEADER_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 8 + 1 + 4;

/// Fixed CumulativeAck size (28 bytes).
pub const CUMULATIVE_ACK_FRAME_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 8;

/// Fixed Nack header (22 bytes), followed by `count` eight-byte values.
pub const NACK_HEADER_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 2;

/// Fixed Reject header (30 bytes), followed by the reason.
pub const REJECT_HEADER_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 8 + 2;

/// Fixed Handshake size (38 bytes).
pub const HANDSHAKE_FRAME_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 8 + ROLE_LABEL_LEN + 2;

/// Fixed HandshakeAck header (39 bytes), followed by the error.
pub const HANDSHAKE_ACK_HEADER_LEN: usize = 2 + 1 + 1 + CHANNEL_ID_LEN + 8 + ROLE_LABEL_LEN + 1 + 2;

/// Fixed Heartbeat/HeartbeatAck size (20 bytes), without a channel ID.
pub const HEARTBEAT_FRAME_LEN: usize = 2 + 1 + 1 + 8 + 8;

// ---------- Kind values ----------

/// Frame kind enumeration.
///
/// `0x00` identifies a business `Request`; its business meaning (for example,
/// `PayloadKind::FixReport`) is carried in the first payload byte, independently
/// of this frame kind.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Request = 0x00,
    ProcessReply = 0x01,
    CumulativeAck = 0x02,
    Handshake = 0x03,
    HandshakeAck = 0x04,
    Heartbeat = 0x05,
    HeartbeatAck = 0x06,
    Nack = 0x07,
    Reject = 0x08,
}

impl FrameKind {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0x00 => Ok(Self::Request),
            0x01 => Ok(Self::ProcessReply),
            0x02 => Ok(Self::CumulativeAck),
            0x03 => Ok(Self::Handshake),
            0x04 => Ok(Self::HandshakeAck),
            0x05 => Ok(Self::Heartbeat),
            0x06 => Ok(Self::HeartbeatAck),
            0x07 => Ok(Self::Nack),
            0x08 => Ok(Self::Reject),
            other => Err(anyhow!("unknown FrameKind: {:#04x}", other)),
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Status field for ProcessReply.
pub const STATUS_OK: u8 = 0x00;
/// Status field for ProcessReply.
pub const STATUS_ERR: u8 = 0x01;

/// Status field for HandshakeAck.
pub const HANDSHAKE_STATUS_OK: u8 = 0x00;
/// HandshakeAck status for server rejection: channel ID in use or role mismatch.
pub const HANDSHAKE_STATUS_REJECT: u8 = 0x01;

// ---------- ChannelId ----------

/// Sixteen-byte channel identifier represented as UUID v4 bytes.
///
/// Shared across connections. The server keys deduplication and sequencer state by
/// this ID. The client's active and standby slots use the same ID so the server can
/// align `last_seen_seq` after failover.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ChannelId(pub [u8; CHANNEL_ID_LEN]);

impl ChannelId {
    /// Construct from 16 bytes.
    pub const fn from_bytes(bytes: [u8; CHANNEL_ID_LEN]) -> Self {
        Self(bytes)
    }

    /// Generate a random UUID v4 channel ID.
    ///
    /// Draw 16 bytes from `rand::thread_rng`, set the high four bits of byte 6
    /// to `0100`, and the high two bits of byte 8 to `10` (RFC 4122 variant 1).
    pub fn new_v4() -> Self {
        use rand::RngCore;
        let mut buf = [0u8; CHANNEL_ID_LEN];
        rand::thread_rng().fill_bytes(&mut buf);
        buf[6] = (buf[6] & 0x0f) | 0x40;
        buf[8] = (buf[8] & 0x3f) | 0x80;
        Self(buf)
    }

    pub fn as_bytes(&self) -> &[u8; CHANNEL_ID_LEN] {
        &self.0
    }

    /// Return the first four bytes as an eight-character hexadecimal ID for logs.
    ///
    /// The full 16-byte UUID is verbose; four bytes distinguish most log cases.
    pub fn short_hex(&self) -> String {
        format!("{:02x}{:02x}{:02x}{:02x}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}

/// Return the first four bytes of a channel ID as hexadecimal for logs.
///
/// Standalone form for callers holding raw `&[u8; 16]` bytes, such as a Frame
/// field, before wrapping them in [`ChannelId`].
pub fn channel_id_short_hex(bytes: &[u8; CHANNEL_ID_LEN]) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2], bytes[3])
}

// ---------- frame struct ----------

/// Business frame (kind=0x00).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestFrame {
    /// Business `PayloadKind` byte, parsed by the upper layer.
    pub payload_kind: u8,
    pub channel_id: ChannelId,
    pub seq: u64,
    pub payload: Vec<u8>,
}

/// Server-to-client result for one business frame (kind=0x01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessReplyFrame {
    pub channel_id: ChannelId,
    pub seq: u64,
    pub status: u8,
    pub payload: Vec<u8>,
}

/// Advance `last_acked` (kind=0x02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CumulativeAckFrame {
    pub channel_id: ChannelId,
    pub ack_up_to: u64,
}

/// First client message after connection establishment (kind=0x03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandshakeFrame {
    pub channel_id: ChannelId,
    /// Highest sequence acknowledged by the client, used to align server state after a restart.
    pub client_last_acked: u64,
    /// Eight-byte ASCII role label, right-padded with `0x20`: "dispatch", "account ", "reply   ", etc.
    pub client_role: [u8; ROLE_LABEL_LEN],
    /// Shard ID; `SHARD_ID_NONE` (0xFFFF) means no shard.
    pub shard_id: u16,
}

/// Server handshake response (kind=0x04).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeAckFrame {
    pub channel_id: ChannelId,
    /// Highest sequence processed by the server on this channel; zero under the RESEND model.
    pub server_last_acked: u64,
    pub server_role: [u8; ROLE_LABEL_LEN],
    pub status: u8,
    /// Meaningful only when status is REJECT.
    pub err: Vec<u8>,
}

/// Connection-level heartbeat (kind=0x05/0x06), without a channel ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeartbeatFrame {
    /// Kind: 0x05 for Heartbeat, 0x06 for HeartbeatAck.
    pub kind: FrameKind,
    /// Client send time in Unix milliseconds.
    pub client_ts: u64,
    /// Meaningful only for HeartbeatAck; zero for Heartbeat.
    pub server_ts: u64,
}

/// RESEND model: server requests retransmission of specific sequences (kind=0x07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NackFrame {
    pub channel_id: ChannelId,
    pub missing_seqs: Vec<u64>,
}

/// RESEND model: server rejects a specific business sequence (kind=0x08).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectFrame {
    pub channel_id: ChannelId,
    pub seq: u64,
    /// UTF-8 rejection reason, bounded by `MAX_REJECT_REASON_LEN`.
    pub reason: String,
}

// ---------- Encoding functions ----------

/// Encode a Request frame.
pub fn encode_request(payload_kind: u8, channel_id: ChannelId, seq: u64, payload: &[u8]) -> Vec<u8> {
    let payload_len = payload.len() as u32;
    let mut buf = Vec::with_capacity(REQUEST_HEADER_LEN + payload.len());
    buf.extend_from_slice(&MAGIC_REQUEST);
    buf.push(PROTO_VERSION);
    buf.push(payload_kind);
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(&payload_len.to_be_bytes());
    buf.extend_from_slice(payload);
    buf
}

/// Encode a ProcessReply frame.
pub fn encode_process_reply(channel_id: ChannelId, seq: u64, status: u8, payload: &[u8]) -> Vec<u8> {
    let payload_len = payload.len() as u32;
    let mut buf = Vec::with_capacity(PROCESS_REPLY_HEADER_LEN + payload.len());
    buf.extend_from_slice(&MAGIC_PROCESS_REPLY);
    buf.push(PROTO_VERSION);
    buf.push(FrameKind::ProcessReply.as_u8());
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.push(status);
    buf.extend_from_slice(&payload_len.to_be_bytes());
    buf.extend_from_slice(payload);
    buf
}

/// Encode a CumulativeAck frame.
pub fn encode_cumulative_ack(channel_id: ChannelId, ack_up_to: u64) -> Vec<u8> {
    let mut buf = Vec::with_capacity(CUMULATIVE_ACK_FRAME_LEN);
    buf.extend_from_slice(&MAGIC_CUMULATIVE_ACK);
    buf.push(PROTO_VERSION);
    buf.push(FrameKind::CumulativeAck.as_u8());
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&ack_up_to.to_le_bytes());
    buf
}

/// Encode a Handshake frame.
pub fn encode_handshake(
    channel_id: ChannelId,
    client_last_acked: u64,
    client_role: [u8; ROLE_LABEL_LEN],
    shard_id: u16,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(HANDSHAKE_FRAME_LEN);
    buf.extend_from_slice(&MAGIC_HANDSHAKE);
    buf.push(PROTO_VERSION);
    buf.push(FrameKind::Handshake.as_u8());
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&client_last_acked.to_le_bytes());
    buf.extend_from_slice(&client_role);
    buf.extend_from_slice(&shard_id.to_be_bytes());
    buf
}

/// Encode a HandshakeAck frame.
pub fn encode_handshake_ack(
    channel_id: ChannelId,
    server_last_acked: u64,
    server_role: [u8; ROLE_LABEL_LEN],
    status: u8,
    err: &[u8],
) -> Result<Vec<u8>> {
    if err.len() > (MAX_HANDSHAKE_ERR_LEN as usize) {
        return Err(anyhow!(
            "HandshakeAck error length {} exceeds limit {}",
            err.len(),
            MAX_HANDSHAKE_ERR_LEN
        ));
    }
    let err_len = err.len() as u16;
    let mut buf = Vec::with_capacity(HANDSHAKE_ACK_HEADER_LEN + err.len());
    buf.extend_from_slice(&MAGIC_HANDSHAKE_ACK);
    buf.push(PROTO_VERSION);
    buf.push(FrameKind::HandshakeAck.as_u8());
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&server_last_acked.to_le_bytes());
    buf.extend_from_slice(&server_role);
    buf.push(status);
    buf.extend_from_slice(&err_len.to_be_bytes());
    buf.extend_from_slice(err);
    Ok(buf)
}

/// Encode a Heartbeat or HeartbeatAck frame.
pub fn encode_heartbeat(kind: FrameKind, client_ts: u64, server_ts: u64) -> Result<Vec<u8>> {
    if !matches!(kind, FrameKind::Heartbeat | FrameKind::HeartbeatAck) {
        return Err(anyhow!("encode_heartbeat: unsupported kind {:?}", kind));
    }
    let mut buf = Vec::with_capacity(HEARTBEAT_FRAME_LEN);
    buf.extend_from_slice(&MAGIC_HEARTBEAT);
    buf.push(PROTO_VERSION);
    buf.push(kind.as_u8());
    buf.extend_from_slice(&client_ts.to_le_bytes());
    buf.extend_from_slice(&server_ts.to_le_bytes());
    Ok(buf)
}

/// Encode a Nack frame.
pub fn encode_nack(channel_id: ChannelId, missing_seqs: &[u64]) -> Result<Vec<u8>> {
    if missing_seqs.len() > (MAX_NACK_COUNT as usize) {
        return Err(anyhow!(
            "Nack missing_seqs count {} exceeds limit {}",
            missing_seqs.len(),
            MAX_NACK_COUNT
        ));
    }
    let count = missing_seqs.len() as u16;
    let mut buf = Vec::with_capacity(NACK_HEADER_LEN + 8 * missing_seqs.len());
    buf.extend_from_slice(&MAGIC_NACK);
    buf.push(PROTO_VERSION);
    buf.push(FrameKind::Nack.as_u8());
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&count.to_be_bytes());
    for seq in missing_seqs {
        buf.extend_from_slice(&seq.to_le_bytes());
    }
    Ok(buf)
}

/// Encode a Reject frame.
pub fn encode_reject(channel_id: ChannelId, seq: u64, reason: &str) -> Result<Vec<u8>> {
    let reason_bytes = reason.as_bytes();
    if reason_bytes.len() > (MAX_REJECT_REASON_LEN as usize) {
        return Err(anyhow!(
            "Reject reason length {} exceeds limit {}",
            reason_bytes.len(),
            MAX_REJECT_REASON_LEN
        ));
    }
    let reason_len = reason_bytes.len() as u16;
    let mut buf = Vec::with_capacity(REJECT_HEADER_LEN + reason_bytes.len());
    buf.extend_from_slice(&MAGIC_REJECT);
    buf.push(PROTO_VERSION);
    buf.push(FrameKind::Reject.as_u8());
    buf.extend_from_slice(channel_id.as_bytes());
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(&reason_len.to_be_bytes());
    buf.extend_from_slice(reason_bytes);
    Ok(buf)
}

// ---------- Unified decoding entry point selected by magic ----------

/// Decoded frame variant for reader-side dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnyFrame {
    Request(RequestFrame),
    ProcessReply(ProcessReplyFrame),
    CumulativeAck(CumulativeAckFrame),
    Handshake(HandshakeFrame),
    HandshakeAck(HandshakeAckFrame),
    Heartbeat(HeartbeatFrame),
    Nack(NackFrame),
    Reject(RejectFrame),
}

/// Read the next frame from a reader.
///
/// Read the two-byte magic to select a frame type, then read its remaining bytes.
/// `Ok(None)` means the peer closed cleanly at a frame boundary. `Err` indicates
/// a protocol or I/O error, and the caller should close the connection.
pub async fn read_any_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<AnyFrame>> {
    let mut magic = [0u8; 2];
    match reader.read_exact(&mut magic).await {
        Ok(_) => {}
        Err(ref e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Ok(None);
        }
        Err(e) => {
            return Err(e.into());
        }
    }

    match magic {
        MAGIC_REQUEST => decode_request_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::Request(f))),
        MAGIC_PROCESS_REPLY => decode_process_reply_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::ProcessReply(f))),
        MAGIC_CUMULATIVE_ACK => decode_cumulative_ack_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::CumulativeAck(f))),
        MAGIC_HANDSHAKE => decode_handshake_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::Handshake(f))),
        MAGIC_HANDSHAKE_ACK => decode_handshake_ack_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::HandshakeAck(f))),
        MAGIC_HEARTBEAT => decode_heartbeat_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::Heartbeat(f))),
        MAGIC_NACK => decode_nack_after_magic(reader).await.map(|f| Some(AnyFrame::Nack(f))),
        MAGIC_REJECT => decode_reject_after_magic(reader)
            .await
            .map(|f| Some(AnyFrame::Reject(f))),
        _ => Err(anyhow!("unknown mux magic: [{:#04x}, {:#04x}]", magic[0], magic[1])),
    }
}

// ---------- Internal decoding helpers ----------

async fn read_version_and_kind<R: AsyncRead + Unpin>(reader: &mut R, expected_kind: FrameKind) -> Result<()> {
    let mut buf = [0u8; 2];
    reader.read_exact(&mut buf).await?;
    if buf[0] != PROTO_VERSION {
        return Err(anyhow!(
            "mux version mismatch: got {:#04x}, expected {:#04x}",
            buf[0],
            PROTO_VERSION
        ));
    }
    let kind = FrameKind::from_u8(buf[1])?;
    if kind != expected_kind {
        return Err(anyhow!(
            "mux kind mismatch: got {:?}, expected {:?}",
            kind,
            expected_kind
        ));
    }
    Ok(())
}

async fn read_channel_id<R: AsyncRead + Unpin>(reader: &mut R) -> Result<ChannelId> {
    let mut buf = [0u8; CHANNEL_ID_LEN];
    reader.read_exact(&mut buf).await?;
    Ok(ChannelId::from_bytes(buf))
}

async fn read_u64_le<R: AsyncRead + Unpin>(reader: &mut R) -> Result<u64> {
    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf).await?;
    Ok(u64::from_le_bytes(buf))
}

async fn read_u32_be<R: AsyncRead + Unpin>(reader: &mut R) -> Result<u32> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf).await?;
    Ok(u32::from_be_bytes(buf))
}

async fn read_u16_be<R: AsyncRead + Unpin>(reader: &mut R) -> Result<u16> {
    let mut buf = [0u8; 2];
    reader.read_exact(&mut buf).await?;
    Ok(u16::from_be_bytes(buf))
}

async fn read_u8_byte<R: AsyncRead + Unpin>(reader: &mut R) -> Result<u8> {
    let mut buf = [0u8; 1];
    reader.read_exact(&mut buf).await?;
    Ok(buf[0])
}

async fn read_role_label<R: AsyncRead + Unpin>(reader: &mut R) -> Result<[u8; ROLE_LABEL_LEN]> {
    let mut buf = [0u8; ROLE_LABEL_LEN];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

// ---------- Decode individual frames after consuming magic ----------

async fn decode_request_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<RequestFrame> {
    // version + kind=0x00
    let mut buf = [0u8; 2];
    reader.read_exact(&mut buf).await?;
    if buf[0] != PROTO_VERSION {
        return Err(anyhow!("Request version mismatch: {:#04x}", buf[0]));
    }
    // Accept the business payload_kind byte without validation; the upper layer parses it.
    let payload_kind = buf[1];

    let channel_id = read_channel_id(reader).await?;
    let seq = read_u64_le(reader).await?;
    let payload_len = read_u32_be(reader).await?;
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(anyhow!(
            "Request payload_len={} exceeds limit {}",
            payload_len,
            MAX_PAYLOAD_LEN
        ));
    }
    let mut payload = vec![0u8; payload_len as usize];
    if payload_len > 0 {
        reader.read_exact(&mut payload).await?;
    }
    Ok(RequestFrame {
        payload_kind,
        channel_id,
        seq,
        payload,
    })
}

async fn decode_process_reply_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<ProcessReplyFrame> {
    read_version_and_kind(reader, FrameKind::ProcessReply).await?;
    let channel_id = read_channel_id(reader).await?;
    let seq = read_u64_le(reader).await?;
    let status = read_u8_byte(reader).await?;
    let payload_len = read_u32_be(reader).await?;
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(anyhow!(
            "ProcessReply payload_len={} exceeds limit {}",
            payload_len,
            MAX_PAYLOAD_LEN
        ));
    }
    let mut payload = vec![0u8; payload_len as usize];
    if payload_len > 0 {
        reader.read_exact(&mut payload).await?;
    }
    Ok(ProcessReplyFrame {
        channel_id,
        seq,
        status,
        payload,
    })
}

async fn decode_cumulative_ack_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<CumulativeAckFrame> {
    read_version_and_kind(reader, FrameKind::CumulativeAck).await?;
    let channel_id = read_channel_id(reader).await?;
    let ack_up_to = read_u64_le(reader).await?;
    Ok(CumulativeAckFrame { channel_id, ack_up_to })
}

async fn decode_handshake_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<HandshakeFrame> {
    read_version_and_kind(reader, FrameKind::Handshake).await?;
    let channel_id = read_channel_id(reader).await?;
    let client_last_acked = read_u64_le(reader).await?;
    let client_role = read_role_label(reader).await?;
    let shard_id = read_u16_be(reader).await?;
    Ok(HandshakeFrame {
        channel_id,
        client_last_acked,
        client_role,
        shard_id,
    })
}

async fn decode_handshake_ack_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<HandshakeAckFrame> {
    read_version_and_kind(reader, FrameKind::HandshakeAck).await?;
    let channel_id = read_channel_id(reader).await?;
    let server_last_acked = read_u64_le(reader).await?;
    let server_role = read_role_label(reader).await?;
    let status = read_u8_byte(reader).await?;
    let err_len = read_u16_be(reader).await?;
    if err_len > MAX_HANDSHAKE_ERR_LEN {
        return Err(anyhow!(
            "HandshakeAck err_len={} exceeds limit {}",
            err_len,
            MAX_HANDSHAKE_ERR_LEN
        ));
    }
    let mut err = vec![0u8; err_len as usize];
    if err_len > 0 {
        reader.read_exact(&mut err).await?;
    }
    Ok(HandshakeAckFrame {
        channel_id,
        server_last_acked,
        server_role,
        status,
        err,
    })
}

async fn decode_heartbeat_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<HeartbeatFrame> {
    let mut buf = [0u8; 2];
    reader.read_exact(&mut buf).await?;
    if buf[0] != PROTO_VERSION {
        return Err(anyhow!("Heartbeat version mismatch: {:#04x}", buf[0]));
    }
    let kind = FrameKind::from_u8(buf[1])?;
    if !matches!(kind, FrameKind::Heartbeat | FrameKind::HeartbeatAck) {
        return Err(anyhow!("Heartbeat magic paired with non-heartbeat kind: {:?}", kind));
    }
    let client_ts = read_u64_le(reader).await?;
    let server_ts = read_u64_le(reader).await?;
    Ok(HeartbeatFrame {
        kind,
        client_ts,
        server_ts,
    })
}

async fn decode_nack_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<NackFrame> {
    read_version_and_kind(reader, FrameKind::Nack).await?;
    let channel_id = read_channel_id(reader).await?;
    let count = read_u16_be(reader).await?;
    if count > MAX_NACK_COUNT {
        return Err(anyhow!("Nack count={} exceeds limit {}", count, MAX_NACK_COUNT));
    }
    let mut missing_seqs = Vec::with_capacity(count as usize);
    for _ in 0..count {
        missing_seqs.push(read_u64_le(reader).await?);
    }
    Ok(NackFrame {
        channel_id,
        missing_seqs,
    })
}

async fn decode_reject_after_magic<R: AsyncRead + Unpin>(reader: &mut R) -> Result<RejectFrame> {
    read_version_and_kind(reader, FrameKind::Reject).await?;
    let channel_id = read_channel_id(reader).await?;
    let seq = read_u64_le(reader).await?;
    let reason_len = read_u16_be(reader).await?;
    if reason_len > MAX_REJECT_REASON_LEN {
        return Err(anyhow!(
            "Reject reason_len={} exceeds limit {}",
            reason_len,
            MAX_REJECT_REASON_LEN
        ));
    }
    let mut reason_bytes = vec![0u8; reason_len as usize];
    if reason_len > 0 {
        reader.read_exact(&mut reason_bytes).await?;
    }
    let reason = String::from_utf8(reason_bytes).map_err(|e| anyhow!("Reject reason is not UTF-8: {}", e))?;
    Ok(RejectFrame {
        channel_id,
        seq,
        reason,
    })
}

// ---------- Role label helper ----------

/// Convert an ASCII string to an eight-byte label, right-padded with `0x20` or truncated.
pub fn role_label(role: &str) -> [u8; ROLE_LABEL_LEN] {
    let mut buf = [b' '; ROLE_LABEL_LEN];
    let bytes = role.as_bytes();
    let n = bytes.len().min(ROLE_LABEL_LEN);
    buf[..n].copy_from_slice(&bytes[..n]);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_channel_id() -> ChannelId {
        ChannelId::from_bytes([
            0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0x47, 0xa8, 0x99, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, 0xb0,
        ])
    }

    #[test]
    fn test_role_label_pads_with_space() {
        let label = role_label("reply");
        assert_eq!(&label, b"reply   ");
    }

    #[test]
    fn test_role_label_truncates_long_input() {
        let label = role_label("dispatch_long");
        assert_eq!(&label, b"dispatch");
    }

    #[test]
    fn test_channel_id_new_v4_sets_uuid_bits() {
        let id = ChannelId::new_v4();
        assert_eq!(id.0[6] & 0xf0, 0x40, "UUID v4 high four bits of byte 6 should be 0100");
        assert_eq!(
            id.0[8] & 0xc0,
            0x80,
            "RFC 4122 variant 1 high two bits of byte 8 should be 10"
        );
    }

    #[tokio::test]
    async fn test_request_frame_roundtrip() {
        let cid = sample_channel_id();
        let payload = vec![0xaa; 100];
        let encoded = encode_request(0x02, cid, 42, &payload);
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        match frame {
            AnyFrame::Request(f) => {
                assert_eq!(f.payload_kind, 0x02);
                assert_eq!(f.channel_id, cid);
                assert_eq!(f.seq, 42);
                assert_eq!(f.payload, payload);
            }
            other => panic!("expected Request, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_process_reply_roundtrip() {
        let cid = sample_channel_id();
        let encoded = encode_process_reply(cid, 7, STATUS_ERR, b"BAD");
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::ProcessReply(f) = frame {
            assert_eq!(f.channel_id, cid);
            assert_eq!(f.seq, 7);
            assert_eq!(f.status, STATUS_ERR);
            assert_eq!(&f.payload, b"BAD");
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_cumulative_ack_roundtrip() {
        let cid = sample_channel_id();
        let encoded = encode_cumulative_ack(cid, 12345);
        assert_eq!(encoded.len(), CUMULATIVE_ACK_FRAME_LEN);
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::CumulativeAck(f) = frame {
            assert_eq!(f.ack_up_to, 12345);
            assert_eq!(f.channel_id, cid);
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_handshake_roundtrip() {
        let cid = sample_channel_id();
        let role = role_label("account");
        let encoded = encode_handshake(cid, 99, role, 3);
        assert_eq!(encoded.len(), HANDSHAKE_FRAME_LEN);
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::Handshake(f) = frame {
            assert_eq!(f.channel_id, cid);
            assert_eq!(f.client_last_acked, 99);
            assert_eq!(f.client_role, role);
            assert_eq!(f.shard_id, 3);
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_handshake_ack_roundtrip_ok() {
        let cid = sample_channel_id();
        let role = role_label("order");
        let encoded = encode_handshake_ack(cid, 50, role, HANDSHAKE_STATUS_OK, &[]).unwrap();
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::HandshakeAck(f) = frame {
            assert_eq!(f.channel_id, cid);
            assert_eq!(f.server_last_acked, 50);
            assert_eq!(f.server_role, role);
            assert_eq!(f.status, HANDSHAKE_STATUS_OK);
            assert!(f.err.is_empty());
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_handshake_ack_roundtrip_reject() {
        let cid = sample_channel_id();
        let role = role_label("order");
        let err = b"channel_id_in_use";
        let encoded = encode_handshake_ack(cid, 0, role, HANDSHAKE_STATUS_REJECT, err).unwrap();
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::HandshakeAck(f) = frame {
            assert_eq!(f.status, HANDSHAKE_STATUS_REJECT);
            assert_eq!(&f.err, err);
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_heartbeat_roundtrip() {
        let encoded = encode_heartbeat(FrameKind::Heartbeat, 1_700_000_000_000, 0).unwrap();
        assert_eq!(encoded.len(), HEARTBEAT_FRAME_LEN);
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::Heartbeat(f) = frame {
            assert_eq!(f.kind, FrameKind::Heartbeat);
            assert_eq!(f.client_ts, 1_700_000_000_000);
            assert_eq!(f.server_ts, 0);
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_heartbeat_ack_roundtrip() {
        let encoded = encode_heartbeat(FrameKind::HeartbeatAck, 100, 200).unwrap();
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::Heartbeat(f) = frame {
            assert_eq!(f.kind, FrameKind::HeartbeatAck);
            assert_eq!(f.client_ts, 100);
            assert_eq!(f.server_ts, 200);
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_nack_roundtrip() {
        let cid = sample_channel_id();
        let missing = vec![5u64, 7, 9];
        let encoded = encode_nack(cid, &missing).unwrap();
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::Nack(f) = frame {
            assert_eq!(f.channel_id, cid);
            assert_eq!(f.missing_seqs, missing);
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_nack_empty_is_legal() {
        let cid = sample_channel_id();
        let encoded = encode_nack(cid, &[]).unwrap();
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::Nack(f) = frame {
            assert!(f.missing_seqs.is_empty());
        } else {
            panic!();
        }
    }

    #[test]
    fn test_nack_exceeds_max_rejected() {
        let cid = sample_channel_id();
        let big = vec![0u64; (MAX_NACK_COUNT as usize) + 1];
        assert!(encode_nack(cid, &big).is_err());
    }

    #[tokio::test]
    async fn test_reject_roundtrip() {
        let cid = sample_channel_id();
        let encoded = encode_reject(cid, 42, "INVALID_QTY").unwrap();
        let mut reader = &encoded[..];
        let frame = read_any_frame(&mut reader).await.unwrap().unwrap();
        if let AnyFrame::Reject(f) = frame {
            assert_eq!(f.channel_id, cid);
            assert_eq!(f.seq, 42);
            assert_eq!(f.reason, "INVALID_QTY");
        } else {
            panic!();
        }
    }

    #[tokio::test]
    async fn test_read_any_eof_returns_none() {
        let empty: [u8; 0] = [];
        let mut reader = &empty[..];
        let result = read_any_frame(&mut reader).await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_unknown_magic_is_err() {
        let bad = [0xffu8, 0xff, 0x04, 0x00];
        let mut reader = &bad[..];
        let result = read_any_frame(&mut reader).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_request_payload_too_large_rejected() {
        let cid = sample_channel_id();
        let mut bad = Vec::new();
        bad.extend_from_slice(&MAGIC_REQUEST);
        bad.push(PROTO_VERSION);
        bad.push(0x02);
        bad.extend_from_slice(cid.as_bytes());
        bad.extend_from_slice(&(0u64).to_le_bytes());
        bad.extend_from_slice(&(MAX_PAYLOAD_LEN + 1).to_be_bytes());
        let mut reader = &bad[..];
        assert!(read_any_frame(&mut reader).await.is_err());
    }
}
