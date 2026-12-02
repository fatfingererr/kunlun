//! Lightweight connection protection.
//!
//! - Enforce global concurrency, per-IP concurrency, and per-IP new-connection rates with RAII
//!   permits returned when connections end.
//! - After N failures within a window (non-Login first frame, oversized frame, TLS failure,
//!   timeout, protocol violation during relay, or a manager login refused for its credentials),
//!   block the IP for T seconds. Silently close blocked connections after a randomized delay
//!   without sending bytes.
//!
//! Reuse the `ip_defense` blocklist and connection gate, with `ban_secs` at every layer.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use kunlun_common::ip_defense::{
    BlacklistConfig, BlacklistDecision, BlacklistThresholds, ConnectionGuard, ConnectionGuardConfig, ConnectionPermit,
    FailureKind, GuardDeny, IpBlacklist, SilentRejectReason,
};

use crate::config::GuardSection;

/// Connection protection.
pub struct Guard {
    blacklist: Arc<IpBlacklist>,
    conn: Arc<ConnectionGuard>,
    failures: AtomicU64,
}

impl Guard {
    /// Create from configuration.
    pub fn new(cfg: &GuardSection) -> Self {
        let ttl = cfg.ban_secs.max(1);
        let thresholds = BlacklistThresholds {
            tier1_count: cfg.ban_after_failures.max(1),
            tier1_ttl_secs: ttl,
            tier2_ttl_secs: ttl,
            tier3_ttl_secs: ttl,
            window_secs: cfg.failure_window_secs.max(1),
            ..BlacklistThresholds::default()
        };
        let blacklist = Arc::new(IpBlacklist::from_config(&BlacklistConfig {
            max_entries: 100_000,
            thresholds,
            ..BlacklistConfig::default()
        }));
        let conn = ConnectionGuard::new(
            &(ConnectionGuardConfig {
                enabled: true,
                global_max_connections: cfg.max_connections,
                per_ip_max_concurrent: cfg.per_ip_max_concurrent,
                per_ip_rate_window_ms: 1_000,
                per_ip_rate_max_new: cfg.per_ip_new_per_sec,
                trusted_ips: cfg.trusted_ips.clone(),
                ..ConnectionGuardConfig::default()
            }),
        );
        Self {
            blacklist,
            conn,
            failures: AtomicU64::new(0),
        }
    }

    /// Blocklist for background cleanup.
    pub fn blacklist(&self) -> &Arc<IpBlacklist> {
        &self.blacklist
    }

    /// Admit a new connection or return the reason for silent rejection.
    pub fn admit(&self, ip: IpAddr) -> Result<ConnectionPermit, SilentRejectReason> {
        let ip = ip.to_canonical();
        if let BlacklistDecision::Deny { .. } = self.blacklist.check(ip) {
            return Err(SilentRejectReason::Blacklisted {
                ip,
                reason_label: "blacklisted",
            });
        }
        self.conn.admit(ip).map_err(|deny| match deny {
            GuardDeny::GlobalLimitExceeded => SilentRejectReason::ConnGuardGlobal,
            GuardDeny::PerIpLimitExceeded(used) => SilentRejectReason::ConnGuardPerIp { ip, used },
            GuardDeny::PerIpRateExceeded(retry_after_ms) => SilentRejectReason::ConnGuardRate { ip, retry_after_ms },
        })
    }

    /// Record a failure and return whether it triggered a block.
    pub fn record_failure(&self, ip: IpAddr, kind: FailureKind) -> bool {
        self.failures.fetch_add(1, Ordering::Relaxed);
        self.blacklist
            .record_failure(ip.to_canonical(), kind)
            .blacklist_after_this
    }

    /// Accumulated failures.
    pub fn failures(&self) -> u64 {
        self.failures.load(Ordering::Relaxed)
    }

    /// Current concurrent connection count.
    pub fn active(&self) -> u64 {
        self.conn.metrics().global_active.load(Ordering::Relaxed)
    }

    /// Number of blocklist entries.
    pub fn banned(&self) -> usize {
        self.blacklist.count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GuardSection {
        GuardSection {
            max_connections: 3,
            per_ip_max_concurrent: 2,
            per_ip_new_per_sec: 100,
            trusted_ips: Vec::new(),
            ban_after_failures: 2,
            ban_secs: 60,
            failure_window_secs: 60,
        }
    }

    #[test]
    fn limits_and_raii() {
        let g = Guard::new(&cfg());
        let a: IpAddr = "192.0.2.1".parse().unwrap();
        let b: IpAddr = "192.0.2.2".parse().unwrap();
        let p1 = g.admit(a).unwrap();
        let _p2 = g.admit(a).unwrap();
        assert!(matches!(g.admit(a), Err(SilentRejectReason::ConnGuardPerIp { .. })));
        let _p3 = g.admit(b).unwrap();
        assert!(matches!(g.admit(b), Err(SilentRejectReason::ConnGuardGlobal)));
        assert_eq!(g.active(), 3);
        drop(p1);
        assert!(g.admit(b).is_ok());
    }

    #[test]
    fn ban_after_n_failures() {
        let g = Guard::new(&cfg());
        let a: IpAddr = "192.0.2.9".parse().unwrap();
        assert!(!g.record_failure(a, FailureKind::BadFrame));
        assert!(g.record_failure(a, FailureKind::BadFrame));
        assert!(matches!(g.admit(a), Err(SilentRejectReason::Blacklisted { .. })));
        assert_eq!(g.banned(), 1);
        assert_eq!(g.failures(), 2);
    }
}
