//! Ver=6 heartbeat protocol: liveness reports and order intake STOP signals from system to order (K8).
//!
//! Fixed six-byte frame: `[4B len=2 BE u32][1B ver=6][1B status]`.
//!
//! - Uses a separate TCP connection sharing the order listener's port; disconnection
//!   does not affect order traffic.
//! - The payload carries no source ID; order distinguishes system instances by peer address.
//! - Sends without waiting for an ACK; the sender's reconnect logic handles failures.
//!   Order sends status (such as STOP) back in the same format.

use anyhow::{anyhow, Result};

/// Ver=6 heartbeat version.
pub const VER_HEARTBEAT: u8 = 6;

/// Heartbeat body size, excluding the four-byte length prefix.
pub const HEARTBEAT_BODY_LEN: usize = 2;

/// Full frame size, including the length prefix.
pub const HEARTBEAT_FRAME_LEN: usize = 4 + HEARTBEAT_BODY_LEN; // 6

/// System status encoded as u8.
///
/// - 0x00 through 0x7F: Normal operating states.
/// - 0x80 through 0xFF: Error or warning states. The high bit flags a warning,
///   allowing receivers to filter with `status & 0x80`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatStatus {
    /// 0x00: Alive; periodic heartbeat.
    Alive = 0x00,
    /// 0x01: Service startup completed.
    Start = 0x01,
    /// 0x02: Service is about to shut down normally.
    Stop = 0x02,
    /// 0x03: Service is about to restart (reserved).
    Restart = 0x03,
    /// 0x04: Configuration reload in progress (reserved).
    Reload = 0x04,
    /// 0x05: Entering drain state (reserved).
    Drain = 0x05,
    /// 0x06: Degraded but alive (reserved).
    Degraded = 0x06,
}

impl HeartbeatStatus {
    /// Decodes u8 to an enum variant, returning `None` for unknown codes.
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x00 => Some(Self::Alive),
            0x01 => Some(Self::Start),
            0x02 => Some(Self::Stop),
            0x03 => Some(Self::Restart),
            0x04 => Some(Self::Reload),
            0x05 => Some(Self::Drain),
            0x06 => Some(Self::Degraded),
            _ => None,
        }
    }

    /// Whether to write an info log entry; all statuses other than ALIVE are logged.
    pub fn is_loggable(&self) -> bool {
        !matches!(self, Self::Alive)
    }
}

/// Serializes a complete six-byte frame, including the four-byte length prefix.
///
/// The returned array can be passed directly to `TcpStream::write_all`.
pub fn build_heartbeat_frame(status: HeartbeatStatus) -> [u8; HEARTBEAT_FRAME_LEN] {
    let mut buf = [0u8; HEARTBEAT_FRAME_LEN];
    buf[0..4].copy_from_slice(&(HEARTBEAT_BODY_LEN as u32).to_be_bytes());
    buf[4] = VER_HEARTBEAT;
    buf[5] = status as u8;
    buf
}

/// Parses status from a body without the length prefix.
///
/// Receiver procedure:
/// 1. Read the four-byte length from the socket into `total_len`.
/// 2. Read `total_len` bytes into a buffer.
/// 3. If `buffer[0] == VER_HEARTBEAT`, pass the entire buffer here.
pub fn parse_heartbeat_body(body: &[u8]) -> Result<HeartbeatStatus> {
    if body.len() != HEARTBEAT_BODY_LEN {
        return Err(anyhow!(
            "heartbeat body length mismatch: expected {}, actual {}",
            HEARTBEAT_BODY_LEN,
            body.len()
        ));
    }
    if body[0] != VER_HEARTBEAT {
        return Err(anyhow!("not a heartbeat packet: ver={}", body[0]));
    }
    HeartbeatStatus::from_u8(body[1]).ok_or_else(|| anyhow!("unknown heartbeat status code: 0x{:02x}", body[1]))
}

/// Parses status from a complete six-byte frame with a four-byte length prefix.
///
/// The peer replies in the same format: `[4B len=2 BE][1B ver][1B status]`.
/// Once the reader has a complete frame, this checks its total size and declared
/// body length, then passes the body to [`parse_heartbeat_body`] to decode version
/// and status. Errors are in English for direct comparison with logs.
pub fn parse_heartbeat_frame(frame: &[u8]) -> Result<HeartbeatStatus> {
    if frame.len() != HEARTBEAT_FRAME_LEN {
        return Err(anyhow!(
            "heartbeat frame length mismatch: expected {}, actual {}",
            HEARTBEAT_FRAME_LEN,
            frame.len()
        ));
    }
    let declared = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    if declared != HEARTBEAT_BODY_LEN {
        return Err(anyhow!(
            "heartbeat length prefix mismatch: expected {}, actual {}",
            HEARTBEAT_BODY_LEN,
            declared
        ));
    }
    parse_heartbeat_body(&frame[4..])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Complete frame round trip: build and parse ALIVE and STOP.
    #[test]
    fn parse_frame_roundtrip() {
        for st in [HeartbeatStatus::Alive, HeartbeatStatus::Start, HeartbeatStatus::Stop] {
            let frame = build_heartbeat_frame(st);
            assert_eq!(parse_heartbeat_frame(&frame).unwrap(), st);
        }
    }

    /// A frame shorter than six bytes yields a frame length mismatch.
    #[test]
    fn parse_frame_rejects_wrong_total_len() {
        let err = parse_heartbeat_frame(&[0, 0, 0, 2, 6]).unwrap_err().to_string();
        assert!(err.contains("frame length mismatch"), "got: {err}");
    }

    /// A declared length other than two yields a length prefix mismatch.
    #[test]
    fn parse_frame_rejects_bad_length_prefix() {
        let err = parse_heartbeat_frame(&[0, 0, 0, 3, 6, 0]).unwrap_err().to_string();
        assert!(err.contains("length prefix mismatch"), "got: {err}");
    }

    /// A version byte other than six is not a heartbeat packet.
    #[test]
    fn parse_frame_rejects_bad_ver() {
        let err = parse_heartbeat_frame(&[0, 0, 0, 2, 7, 0]).unwrap_err().to_string();
        assert!(err.contains("not a heartbeat packet"), "got: {err}");
    }

    /// An unknown status code yields an unknown heartbeat status error.
    #[test]
    fn parse_frame_rejects_unknown_status() {
        let err = parse_heartbeat_frame(&[0, 0, 0, 2, 6, 0x42]).unwrap_err().to_string();
        assert!(err.contains("unknown heartbeat status code"), "got: {err}");
    }

    /// Body parse errors are in English.
    #[test]
    fn parse_body_error_messages_are_english() {
        let err = parse_heartbeat_body(&[6, 0, 0]).unwrap_err().to_string();
        assert!(err.contains("body length mismatch"), "got: {err}");
    }
}
