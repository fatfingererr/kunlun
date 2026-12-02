// Silent rejection: a common close path for all rejected connections.
//
// Behavior:
//   1. Log full details through `warn!` (peer IP, reason, trigger, and blacklist time remaining).
//   2. Add 5–50 ms of uniform jitter with thread_rng to blur timing differences among reject paths.
//   3. Gracefully shut down both directions with FIN rather than RST, avoiding a
//      distinguishable close behavior for different paths.
//   4. Send zero response bytes to the peer.
//
// Design notes:
//   - The 5–50 ms range balances timing concealment against task-slot exhaustion under
//     high concurrency, informed by OpenSSH `fake_password_response` and internal load tests.
//   - Uniform rather than normal jitter avoids a prominent statistical peak.
//   - `tokio::time::sleep` yields to the runtime instead of blocking a worker thread.

use rand::Rng;
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tracing::warn;

/// Rejection reason, used internally and not exposed to the peer.
#[derive(Debug, Clone)]
pub enum SilentRejectReason {
    /// IP address matched the blacklist.
    Blacklisted {
        ip: IpAddr,
        /// Machine-readable label, such as "static_config" or "escalated".
        reason_label: &'static str,
    },
    /// Invalid length or message type in the first frame.
    BadFrame { ip: IpAddr, got: u8 },
    /// TLS handshake failed.
    TlsHandshakeFail {
        ip: IpAddr,
        /// Detail label, such as "alert", "eof", or "timeout".
        kind: &'static str,
    },
    /// Gateway relay header parse failed.
    RelayHeaderFail { ip: IpAddr },
    /// Protocol violation before login, such as a non-ASCII field, invalid length,
    /// or expired timestamp.
    ProtocolAbuse { ip: IpAddr, kind: &'static str },
    /// Handshake timed out.
    HandshakeTimeout { ip: IpAddr },
    /// Connection guard: global connection limit.
    ConnGuardGlobal,
    /// Connection guard: per-IP concurrency limit.
    ConnGuardPerIp { ip: IpAddr, used: u32 },
    /// Connection guard: per-IP rate limit, with a suggested retry delay.
    ConnGuardRate { ip: IpAddr, retry_after_ms: u32 },
}

impl SilentRejectReason {
    /// Machine-readable label for metric tags and log keys.
    pub const fn label(&self) -> &'static str {
        match self {
            SilentRejectReason::Blacklisted { .. } => "blacklisted",
            SilentRejectReason::BadFrame { .. } => "bad_frame",
            SilentRejectReason::TlsHandshakeFail { .. } => "tls_handshake_fail",
            SilentRejectReason::RelayHeaderFail { .. } => "relay_header_fail",
            SilentRejectReason::ProtocolAbuse { .. } => "protocol_abuse",
            SilentRejectReason::HandshakeTimeout { .. } => "handshake_timeout",
            SilentRejectReason::ConnGuardGlobal => "guard_global",
            SilentRejectReason::ConnGuardPerIp { .. } => "guard_per_ip",
            SilentRejectReason::ConnGuardRate { .. } => "guard_per_ip_rate",
        }
    }

    /// Peer IP; global-limit cases have no peer identifier and return `0.0.0.0` as a sentinel.
    pub fn peer_ip(&self) -> IpAddr {
        match self {
            SilentRejectReason::Blacklisted { ip, .. }
            | SilentRejectReason::BadFrame { ip, .. }
            | SilentRejectReason::TlsHandshakeFail { ip, .. }
            | SilentRejectReason::RelayHeaderFail { ip }
            | SilentRejectReason::ProtocolAbuse { ip, .. }
            | SilentRejectReason::HandshakeTimeout { ip }
            | SilentRejectReason::ConnGuardPerIp { ip, .. }
            | SilentRejectReason::ConnGuardRate { ip, .. } => *ip,
            SilentRejectReason::ConnGuardGlobal => IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
        }
    }

    /// Formats variant-specific fields as key-value pairs, excluding peer_ip already
    /// included by the outer log.
    ///
    /// Returns a fragment such as ` reason_label=escalated` or ` got=0x04`, including
    /// a leading space for direct appending to a log line. Variants without extra
    /// fields (such as ConnGuardGlobal, RelayHeaderFail, or HandshakeTimeout) return
    /// an empty string. Values are known tokens without spaces or quotes.
    pub fn extra_kv(&self) -> String {
        match self {
            SilentRejectReason::Blacklisted { reason_label, .. } => {
                format!(" reason_label={reason_label}")
            }
            SilentRejectReason::BadFrame { got, .. } => {
                format!(" got=0x{got:02x}")
            }
            SilentRejectReason::TlsHandshakeFail { kind, .. } | SilentRejectReason::ProtocolAbuse { kind, .. } => {
                format!(" kind={kind}")
            }
            SilentRejectReason::ConnGuardPerIp { used, .. } => {
                format!(" used={used}")
            }
            SilentRejectReason::ConnGuardRate { retry_after_ms, .. } => {
                format!(" retry_after_ms={retry_after_ms}")
            }
            SilentRejectReason::RelayHeaderFail { .. }
            | SilentRejectReason::HandshakeTimeout { .. }
            | SilentRejectReason::ConnGuardGlobal => String::new(),
        }
    }
}

/// Inclusive jitter range in milliseconds.
const JITTER_MIN_MS: u64 = 5;
const JITTER_MAX_MS: u64 = 50;

/// Silent rejection entry point: sends no bytes while logging the full internal reason.
///
/// Takes ownership of `TcpStream` so dropping it performs OS-level cleanup.
pub async fn silent_reject(mut stream: TcpStream, reason: SilentRejectReason) {
    let ip = reason.peer_ip();
    let label = reason.label();
    // Use flat key-value logs. SilentRejectReason::extra_kv() exposes variant fields;
    // avoid Debug formatting (`{:?}`) so machines can parse the result.
    let extra = reason.extra_kv();
    warn!("common.silent: silent.reject peer.ip={ip} reason={label}{extra}");

    // Apply 5–50 ms uniform jitter to blur timing differences among rejection paths.
    let jitter_ms = rand::thread_rng().gen_range(JITTER_MIN_MS..=JITTER_MAX_MS);
    tokio::time::sleep(Duration::from_millis(jitter_ms)).await;

    // Graceful shutdown sends FIN, which the peer sees as a normal connection close.
    let _ = stream.shutdown().await;
    drop(stream);
}

/// Exposes the jitter range as constants for metrics and tests.
pub const fn jitter_range_ms() -> (u64, u64) {
    (JITTER_MIN_MS, JITTER_MAX_MS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::Rng;
    use std::net::Ipv4Addr;

    #[test]
    fn jitter_range_is_5_to_50_ms() {
        let (lo, hi) = jitter_range_ms();
        assert_eq!(lo, 5);
        assert_eq!(hi, 50);
        // Sample repeatedly to confirm all values lie in [5, 50].
        let mut rng = rand::thread_rng();
        for _ in 0..1000 {
            let v: u64 = rng.gen_range(lo..=hi);
            assert!(v >= lo && v <= hi);
        }
    }

    #[test]
    fn reason_label_stable() {
        let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1));
        assert_eq!(
            SilentRejectReason::Blacklisted {
                ip,
                reason_label: "static_config"
            }
            .label(),
            "blacklisted"
        );
        assert_eq!(SilentRejectReason::BadFrame { ip, got: 0x05 }.label(), "bad_frame");
        assert_eq!(
            SilentRejectReason::TlsHandshakeFail { ip, kind: "alert" }.label(),
            "tls_handshake_fail"
        );
        assert_eq!(SilentRejectReason::RelayHeaderFail { ip }.label(), "relay_header_fail");
        assert_eq!(
            SilentRejectReason::ProtocolAbuse {
                ip,
                kind: "field_not_ascii"
            }
            .label(),
            "protocol_abuse"
        );
        assert_eq!(SilentRejectReason::HandshakeTimeout { ip }.label(), "handshake_timeout");
        assert_eq!(SilentRejectReason::ConnGuardGlobal.label(), "guard_global");
        assert_eq!(
            SilentRejectReason::ConnGuardPerIp { ip, used: 100 }.label(),
            "guard_per_ip"
        );
        assert_eq!(
            SilentRejectReason::ConnGuardRate {
                ip,
                retry_after_ms: 500,
            }
            .label(),
            "guard_per_ip_rate"
        );
    }

    #[test]
    fn extra_kv_is_flat_key_value_form() {
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 0, 196));
        // Variants with extra fields produce flat key-value text with a leading space.
        assert_eq!(
            SilentRejectReason::Blacklisted {
                ip,
                reason_label: "escalated"
            }
            .extra_kv(),
            " reason_label=escalated"
        );
        assert_eq!(SilentRejectReason::BadFrame { ip, got: 0x04 }.extra_kv(), " got=0x04");
        assert_eq!(
            SilentRejectReason::TlsHandshakeFail { ip, kind: "eof" }.extra_kv(),
            " kind=eof"
        );
        assert_eq!(
            SilentRejectReason::ProtocolAbuse {
                ip,
                kind: "field_not_ascii"
            }
            .extra_kv(),
            " kind=field_not_ascii"
        );
        assert_eq!(
            SilentRejectReason::ConnGuardPerIp { ip, used: 100 }.extra_kv(),
            " used=100"
        );
        assert_eq!(
            SilentRejectReason::ConnGuardRate {
                ip,
                retry_after_ms: 500
            }
            .extra_kv(),
            " retry_after_ms=500"
        );
        // Variants without extra fields produce an empty string.
        assert_eq!(SilentRejectReason::RelayHeaderFail { ip }.extra_kv(), "");
        assert_eq!(SilentRejectReason::HandshakeTimeout { ip }.extra_kv(), "");
        assert_eq!(SilentRejectReason::ConnGuardGlobal.extra_kv(), "");
    }

    #[test]
    fn reason_peer_ip_round_trip() {
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let r = SilentRejectReason::TlsHandshakeFail { ip, kind: "timeout" };
        assert_eq!(r.peer_ip(), ip);
        let r2 = SilentRejectReason::ConnGuardPerIp { ip, used: 7 };
        assert_eq!(r2.peer_ip(), ip);
        // Global limits have no peer; use the 0.0.0.0 sentinel.
        assert_eq!(
            SilentRejectReason::ConnGuardGlobal.peer_ip(),
            IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        );
    }
}
