//! Pure first-frame protocol selection for a new connection.
//!
//! K5 envelopes and K8 Ver=6 heartbeats share a port. Both start with `[u32 BE len]` and differ at byte 5:
//!
//! | Byte 5 | Protocol | Length |
//! |---|---|---|
//! | `0xC4` | RedundantChannel envelope（K5） | ≥ 17 |
//! | `6` | Ver=6 heartbeat (K8) | Always 2 |
//!
//! Other values are logged and the connection is closed.

use kunlun_common::heartbeat_protocol::{HEARTBEAT_BODY_LEN, VER_HEARTBEAT};
use kunlun_common::redundant_envelope_tcp::ENVELOPE_MAGIC;

/// Prefix length needed for selection.
pub const PREFIX_LEN: usize = 5;

/// Maximum first-frame length; exceeding it indicates an abnormal connection.
pub const MAX_FIRST_FRAME_LEN: u32 = 16 * 1024 * 1024;

/// Protocol selection result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstFrame {
    /// K5 envelope
    Envelope,
    /// K8 Ver=6 heartbeat.
    Heartbeat,
    /// Unsupported protocol.
    Unsupported {
        /// Fifth byte.
        first_byte: u8,
    },
    /// Invalid length field.
    BadLength(u32),
}

/// Select a protocol from the first five bytes.
pub fn classify_prefix(prefix: &[u8; PREFIX_LEN]) -> FirstFrame {
    let len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]);
    if len == 0 || len > MAX_FIRST_FRAME_LEN {
        return FirstFrame::BadLength(len);
    }
    match prefix[4] {
        ENVELOPE_MAGIC => FirstFrame::Envelope,
        VER_HEARTBEAT if len as usize == HEARTBEAT_BODY_LEN => FirstFrame::Heartbeat,
        VER_HEARTBEAT => FirstFrame::BadLength(len),
        b => FirstFrame::Unsupported { first_byte: b },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::heartbeat_protocol::{build_heartbeat_frame, HeartbeatStatus};

    #[test]
    fn classify_known_prefixes() {
        let hb = build_heartbeat_frame(HeartbeatStatus::Start);
        assert_eq!(classify_prefix(&hb[..5].try_into().unwrap()), FirstFrame::Heartbeat);
        assert_eq!(classify_prefix(&[0, 0, 0, 40, 0xc4]), FirstFrame::Envelope);
        assert_eq!(classify_prefix(&[0, 0, 0, 9, 6]), FirstFrame::BadLength(9));
        assert_eq!(classify_prefix(&[0, 0, 0, 0, 0xc4]), FirstFrame::BadLength(0));
        assert_eq!(
            classify_prefix(&[0xff, 0, 0, 0, 0xc4]),
            FirstFrame::BadLength(0xff00_0000)
        );
        assert_eq!(
            classify_prefix(&[0, 0, 0, 5, b'G']),
            FirstFrame::Unsupported { first_byte: b'G' }
        );
    }
}
