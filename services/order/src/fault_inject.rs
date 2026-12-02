//! Test-environment fault injection: reject one in every N business packets with an envelope Reject.
//!
//! Downstream rejects are rare in normal operation, making account's rejection finalization
//! path (restore buying power, notify client, and stop resending) hard to trigger. When enabled,
//! this service consumes the sequence number, skips business processing, and returns Reject for
//! every Nth packet, following the same wire semantics as a real rejection.
//!
//! [`ENV_REJECT_EVERY_N`] takes precedence over `[order] fault_reject_every_n`. Zero or an
//! unparseable value disables injection. Startup logs a WARN when enabled.

use std::sync::atomic::{AtomicU64, Ordering};

use tracing::warn;

/// Environment variable for rejecting one in every N packets.
pub const ENV_REJECT_EVERY_N: &str = "KUNLUN_ORDER_FAULT_REJECT_EVERY_N";

/// Injected rejection reason, prefixed by `K6003 downstream_unavailable` so account returns code 6003 to clients.
pub const INJECTED_REJECT_REASON: &str = "K6003 downstream_unavailable fault injection: rejected by order service";

/// Fault injector.
#[derive(Debug, Default)]
pub struct FaultInjector {
    every_n: u64,
    seen: AtomicU64,
}

impl FaultInjector {
    /// Set N, with zero disabling injection.
    pub fn new(every_n: u64) -> Self {
        if every_n > 0 {
            warn!("order.envelope: order.fault.reject.enabled every.n={every_n}");
        }
        Self {
            every_n,
            seen: AtomicU64::new(0),
        }
    }

    /// Prefer the environment variable, then the configuration value.
    pub fn from_env_or(config_value: u64) -> Self {
        let env = parse_every_n(std::env::var(ENV_REJECT_EVERY_N).ok().as_deref());
        Self::new(if env > 0 { env } else { config_value })
    }

    /// Count a business packet and return whether to reject it.
    pub fn reject_due(&self) -> bool {
        if self.every_n == 0 {
            return false;
        }
        let seen = self.seen.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        seen.is_multiple_of(self.every_n)
    }
}

fn parse_every_n(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injected_reason_starts_with_reject_code() {
        let code = kunlun_common::error::RejectCode::DownstreamUnavailable.fix_text();
        assert!(
            INJECTED_REJECT_REASON.starts_with(&code),
            "{INJECTED_REJECT_REASON} / {code}"
        );
    }

    #[test]
    fn parse_values() {
        assert_eq!(parse_every_n(None), 0);
        assert_eq!(parse_every_n(Some("")), 0);
        assert_eq!(parse_every_n(Some("abc")), 0);
        assert_eq!(parse_every_n(Some(" 3 ")), 3);
    }

    #[test]
    fn every_nth_is_rejected() {
        let f = FaultInjector::new(3);
        let due: Vec<bool> = (0..6).map(|_| f.reject_due()).collect();
        assert_eq!(due, vec![false, false, true, false, false, true]);
        let off = FaultInjector::new(0);
        assert!((0..10).all(|_| !off.reject_due()));
    }
}
