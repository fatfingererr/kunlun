//! TCP envelope — the wrapper `RedundantChannel` uses on plain TCP channels.
//!
//! UDS channels use `uds_mux_protocol` directly; TCP channels wrap an envelope
//! layer to unify the upper-layer code, with the inner kind aligned to the mux
//! frame kind numbering. Every envelope starts with `total_len`, providing
//! wire-side framing and length guarding in one shot.
//!
//! # Frame layout
//!
//! ```text
//! [u32 BE total_len]          // excludes these 4 bytes themselves
//! [u8 magic = 0xC4]
//! [u8 version = 0x01]
//! [u8 kind]                   // mirrors the mux FrameKind byte
//! [u16 BE channel_id_len]     // defaults to 16; 0 means no channel_id (Heartbeat)
//! [channel_id bytes]
//! [u64 LE seq]                // for Data; Heartbeat / Ack fill 0
//! [u32 BE payload_len]
//! [payload bytes]
//! ```
//!
//! `total_len` = 1(magic) + 1(version) + 1(kind) + 2(channel_id_len)
//!             + channel_id_len + 8(seq) + 4(payload_len) + payload_len
//!
//! # Byte order
//!
//! - `total_len` / `channel_id_len` / `payload_len`: big-endian
//! - `seq`: little-endian (aligned with mux)
//! - `magic` / `version` / `kind` / `channel_id`: raw byte sequences

use anyhow::{anyhow, Result};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::uds_mux_protocol::{ChannelId, FrameKind, CHANNEL_ID_LEN, MAX_PAYLOAD_LEN};

/// Magic byte at the start of an envelope
pub const ENVELOPE_MAGIC: u8 = 0xc4;

/// Envelope version byte
pub const ENVELOPE_VERSION: u8 = 0x01;

/// Upper limit of `total_len` (256 MiB), for wire guarding
pub const MAX_TOTAL_LEN: u32 = 256 * 1024 * 1024;

/// Marker for no channel_id in an envelope (used by connection-level frames
/// such as Heartbeat)
pub const NO_CHANNEL_ID: u16 = 0;

/// Structured decode error when the first byte of an envelope is not
/// [`ENVELOPE_MAGIC`].
///
/// Returned via `anyhow` so the server can downcast it to recognize "the peer
/// is not speaking the envelope protocol" (e.g. a packet from some other
/// length-prefixed protocol was sent to the wrong port) and log an actionable
/// hint, instead of leaving only a generic rejection that needs manual
/// investigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeMagicMismatch {
    /// The byte actually read at the magic position
    pub got: u8,
    /// The magic required by this protocol (always [`ENVELOPE_MAGIC`])
    pub expected: u8,
}

impl std::fmt::Display for EnvelopeMagicMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "envelope magic mismatch: got {:#04x}, expected {:#04x}",
            self.got, self.expected
        )
    }
}

impl std::error::Error for EnvelopeMagicMismatch {}

/// A decoded envelope frame.
///
/// The corresponding `payload` is the payload portion of the original mux
/// frame; `kind` aligns with `FrameKind` but is kept as the raw byte so upper
/// layers can validate it themselves (e.g. on receiving a Handshake envelope
/// the handshake payload still needs further decoding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeFrame {
    pub kind: FrameKind,
    pub channel_id: Option<ChannelId>,
    pub seq: u64,
    pub payload: Vec<u8>,
}

impl EnvelopeFrame {
    /// Compute the encoded `total_len` of this frame (excluding the leading
    /// 4-byte length itself)
    pub fn total_len(&self) -> u32 {
        let cid_len = self.channel_id.map(|_| CHANNEL_ID_LEN).unwrap_or(0) as u32;
        // magic(1) + ver(1) + kind(1) + cid_len(2) + cid + seq(8) + payload_len(4) + payload
        1 + 1 + 1 + 2 + cid_len + 8 + 4 + (self.payload.len() as u32)
    }

    /// Serialize to bytes
    pub fn encode(&self) -> Result<Vec<u8>> {
        if (self.payload.len() as u64) > (MAX_PAYLOAD_LEN as u64) {
            return Err(anyhow!(
                "envelope payload_len={} exceeds limit {}",
                self.payload.len(),
                MAX_PAYLOAD_LEN
            ));
        }
        let total = self.total_len();
        if total > MAX_TOTAL_LEN {
            return Err(anyhow!("envelope total_len={} exceeds limit {}", total, MAX_TOTAL_LEN));
        }
        let mut buf = Vec::with_capacity((4 + total) as usize);
        buf.extend_from_slice(&total.to_be_bytes());
        buf.push(ENVELOPE_MAGIC);
        buf.push(ENVELOPE_VERSION);
        buf.push(self.kind.as_u8());
        match self.channel_id {
            Some(cid) => {
                let cid_len = CHANNEL_ID_LEN as u16;
                buf.extend_from_slice(&cid_len.to_be_bytes());
                buf.extend_from_slice(cid.as_bytes());
            }
            None => {
                buf.extend_from_slice(&NO_CHANNEL_ID.to_be_bytes());
            }
        }
        buf.extend_from_slice(&self.seq.to_le_bytes());
        let payload_len = self.payload.len() as u32;
        buf.extend_from_slice(&payload_len.to_be_bytes());
        buf.extend_from_slice(&self.payload);
        Ok(buf)
    }
}

/// Read one complete envelope from a reader. Returns `Ok(None)` on EOF at a
/// frame boundary.
pub async fn read_envelope<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<EnvelopeFrame>> {
    // total_len
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(ref e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Ok(None);
        }
        Err(e) => {
            return Err(e.into());
        }
    }
    let total_len = u32::from_be_bytes(len_buf);
    if total_len > MAX_TOTAL_LEN {
        return Err(anyhow!(
            "envelope total_len={} exceeds limit {}",
            total_len,
            MAX_TOTAL_LEN
        ));
    }
    // Minimum envelope: magic(1)+ver(1)+kind(1)+cid_len(2)+seq(8)+payload_len(4) = 17 bytes
    if total_len < 17 {
        return Err(anyhow!(
            "envelope total_len={} too small, need at least 17 bytes",
            total_len
        ));
    }

    let mut body = vec![0u8; total_len as usize];
    reader.read_exact(&mut body).await?;

    let magic = body[0];
    if magic != ENVELOPE_MAGIC {
        return Err(anyhow::Error::new(EnvelopeMagicMismatch {
            got: magic,
            expected: ENVELOPE_MAGIC,
        }));
    }
    let version = body[1];
    if version != ENVELOPE_VERSION {
        return Err(anyhow!(
            "envelope version mismatch: got {:#04x}, expected {:#04x}",
            version,
            ENVELOPE_VERSION
        ));
    }
    let kind = FrameKind::from_u8(body[2])?;

    let cid_len = u16::from_be_bytes([body[3], body[4]]);
    let cid_end = 5 + (cid_len as usize);
    if cid_end + 8 + 4 > body.len() {
        return Err(anyhow!("envelope cid_len={} inconsistent with total_len", cid_len));
    }
    let channel_id = if cid_len == 0 {
        None
    } else if (cid_len as usize) == CHANNEL_ID_LEN {
        let mut id = [0u8; CHANNEL_ID_LEN];
        id.copy_from_slice(&body[5..cid_end]);
        Some(ChannelId::from_bytes(id))
    } else {
        return Err(anyhow!(
            "envelope channel_id_len={} out of supported range (0 or {})",
            cid_len,
            CHANNEL_ID_LEN
        ));
    };

    let seq = u64::from_le_bytes([
        body[cid_end],
        body[cid_end + 1],
        body[cid_end + 2],
        body[cid_end + 3],
        body[cid_end + 4],
        body[cid_end + 5],
        body[cid_end + 6],
        body[cid_end + 7],
    ]);
    let pl_off = cid_end + 8;
    let payload_len = u32::from_be_bytes([body[pl_off], body[pl_off + 1], body[pl_off + 2], body[pl_off + 3]]);
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(anyhow!(
            "envelope payload_len={} exceeds limit {}",
            payload_len,
            MAX_PAYLOAD_LEN
        ));
    }
    let p_off = pl_off + 4;
    if p_off + (payload_len as usize) != body.len() {
        return Err(anyhow!("envelope total_len inconsistent with payload_len"));
    }
    let payload = body[p_off..].to_vec();

    Ok(Some(EnvelopeFrame {
        kind,
        channel_id,
        seq,
        payload,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cid() -> ChannelId {
        ChannelId::from_bytes([
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x47, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
        ])
    }

    #[tokio::test]
    async fn test_envelope_with_channel_id_roundtrip() {
        let frame = EnvelopeFrame {
            kind: FrameKind::Request,
            channel_id: Some(sample_cid()),
            seq: 42,
            payload: vec![1, 2, 3, 4, 5],
        };
        let bytes = frame.encode().unwrap();
        let mut reader = &bytes[..];
        let decoded = read_envelope(&mut reader).await.unwrap().unwrap();
        assert_eq!(decoded, frame);
    }

    #[tokio::test]
    async fn test_envelope_heartbeat_no_channel_id() {
        let frame = EnvelopeFrame {
            kind: FrameKind::Heartbeat,
            channel_id: None,
            seq: 0,
            payload: vec![],
        };
        let bytes = frame.encode().unwrap();
        let mut reader = &bytes[..];
        let decoded = read_envelope(&mut reader).await.unwrap().unwrap();
        assert_eq!(decoded, frame);
    }

    #[tokio::test]
    async fn test_envelope_eof_returns_none() {
        let empty: [u8; 0] = [];
        let mut reader = &empty[..];
        assert!(read_envelope(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_envelope_total_len_self_consistent() {
        let frame = EnvelopeFrame {
            kind: FrameKind::Nack,
            channel_id: Some(sample_cid()),
            seq: 7,
            payload: vec![0xab; 100],
        };
        let bytes = frame.encode().unwrap();
        let total_len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert_eq!(total_len as usize, bytes.len() - 4);
        assert_eq!(total_len, frame.total_len());
    }

    #[tokio::test]
    async fn test_envelope_bad_magic_rejected() {
        let frame = EnvelopeFrame {
            kind: FrameKind::Request,
            channel_id: Some(sample_cid()),
            seq: 0,
            payload: vec![],
        };
        let mut bytes = frame.encode().unwrap();
        bytes[4] = 0xff;
        let mut reader = &bytes[..];
        assert!(read_envelope(&mut reader).await.is_err());
    }
}
