// Connection admission guard with three gates: global, per-IP concurrent, and per-IP rate.
//
// Layer responsibilities:
//   - Layer 0: Global connection cap prevents file descriptor and task exhaustion.
//   - Layer 1: Per-IP concurrency cap limits connection floods from one address.
//   - Layer 2: Per-IP connection rate cap limits rapid reconnects from one address.
//
// Design notes:
//   - Lock-free style: DashMap and atomics, without Mutex or spin locks;
//     rate accounting uses fixed windows and CAS rotation.
//   - RAII permit: successful `admit()` returns a `ConnectionPermit`. Dropping it
//     releases global and per-IP concurrency capacity. Rate tokens expire with the window.
//   - Trusted IP bypass: configured addresses skip both per-IP gates for internal
//     loopback and relay aggregation points. They still count against Layer 0's
//     process file descriptor budget. Only individual IPs are supported, not CIDR.
//   - Reject without banning: a denial is immediate throttling and does not update
//     the blacklist. Callers may escalate via `IpBlacklist::record_failure`.
//   - `GuardDeny` carries the per-IP usage or retry delay for silent_reject logging.

use dashmap::DashMap;
use serde::Deserialize;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Connection admission configuration (`[connection_guard]`).
#[derive(Debug, Clone, Deserialize)]
pub struct ConnectionGuardConfig {
    /// Whether enabled; when disabled, `admit()` always allows a connection.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Layer 0 global connection cap (default 50,000); zero disables this check.
    #[serde(default = "default_global_max_connections")]
    pub global_max_connections: u64,
    /// Layer 1 per-IP concurrent connection cap (default 100); zero disables this check.
    #[serde(default = "default_per_ip_max_concurrent")]
    pub per_ip_max_concurrent: u32,
    /// Layer 2 per-IP rate window in milliseconds (default 1,000).
    #[serde(default = "default_per_ip_rate_window_ms")]
    pub per_ip_rate_window_ms: u32,
    /// Layer 2 maximum new connections per IP per window (default 20); zero disables this check.
    #[serde(default = "default_per_ip_rate_max_new")]
    pub per_ip_rate_max_new: u32,
    /// Handshake timeout in seconds (default 10), applied by the handshake_timeout wrapper.
    /// Callers read it from this shared configuration.
    #[serde(default = "default_handshake_timeout_secs")]
    pub handshake_timeout_secs: u32,
    /// Trusted IPs that bypass both per-IP gates (internal hosts and relay aggregation points).
    /// Comma-separated individual IPs (`"a,b"`); an empty string means no entries.
    #[serde(default, deserialize_with = "crate::config::deserialize_ip_csv")]
    pub trusted_ips: Vec<IpAddr>,
    /// Interval in seconds for file descriptor capacity logs during complete inactivity;
    /// zero disables idle logs.
    ///
    /// By default, connection metrics are logged only on activity. Set a longer
    /// interval to detect file descriptor growth unrelated to client connections.
    #[serde(default)]
    pub fdcap_idle_heartbeat_secs: u64,
}

fn default_enabled() -> bool {
    false
}
fn default_global_max_connections() -> u64 {
    50_000
}
fn default_per_ip_max_concurrent() -> u32 {
    100
}
fn default_per_ip_rate_window_ms() -> u32 {
    1_000
}
fn default_per_ip_rate_max_new() -> u32 {
    20
}
fn default_handshake_timeout_secs() -> u32 {
    10
}

impl Default for ConnectionGuardConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            global_max_connections: default_global_max_connections(),
            per_ip_max_concurrent: default_per_ip_max_concurrent(),
            per_ip_rate_window_ms: default_per_ip_rate_window_ms(),
            per_ip_rate_max_new: default_per_ip_rate_max_new(),
            handshake_timeout_secs: default_handshake_timeout_secs(),
            trusted_ips: Vec::new(),
            fdcap_idle_heartbeat_secs: 0,
        }
    }
}

/// Detailed reason for an `admit()` denial.
#[derive(Debug, Clone)]
pub enum GuardDeny {
    /// Global connection cap reached.
    GlobalLimitExceeded,
    /// Per-IP concurrency cap reached; includes current usage.
    PerIpLimitExceeded(u32),
    /// Per-IP rate cap reached; includes milliseconds until the next window (at least one).
    PerIpRateExceeded(u32),
}

impl GuardDeny {
    /// Machine-readable label for the log reason field and silent_reject.
    pub const fn reason_str(&self) -> &'static str {
        match self {
            GuardDeny::GlobalLimitExceeded => "guard_global",
            GuardDeny::PerIpLimitExceeded(_) => "guard_per_ip",
            GuardDeny::PerIpRateExceeded(_) => "guard_per_ip_rate",
        }
    }
}

/// Connection guard metrics.
#[derive(Debug, Default)]
pub struct GuardMetrics {
    /// Current global connection count (gauge), maintained by `ConnectionPermit` RAII.
    pub global_active: AtomicU64,
    /// Total admitted connections.
    pub admit_total: AtomicU64,
    /// Total denied connections across all three causes.
    pub reject_total: AtomicU64,
    /// Total denials due to the global cap.
    pub reject_global_total: AtomicU64,
    /// Total denials due to per-IP concurrency.
    pub reject_per_ip_total: AtomicU64,
    /// Total denials due to per-IP rate.
    pub reject_per_ip_rate_total: AtomicU64,
    /// Trusted-IP bypass count.
    pub trusted_bypass_total: AtomicU64,
    /// Distinct IPs seen in the latest window (sampler gauge), for detecting broad-source floods.
    pub distinct_ip_recent: AtomicU64,
}

/// Connection admission guard.
///
/// Shared per process; gateway and dispatch each use their own instance because
/// hot-path quotas are per process. Internal counters use lock-free operations.
pub struct ConnectionGuard {
    enabled: bool,
    global_max: u64,
    per_ip_max: u32,
    per_ip_rate_window_ms: u64,
    per_ip_rate_max: u32,
    handshake_timeout_secs: u32,
    trusted_ips: Arc<DashMap<IpAddr, ()>>,
    /// Per-IP concurrency count, released by the RAII permit.
    per_ip_active: Arc<DashMap<IpAddr, Arc<AtomicU32>>>,
    /// Per-IP fixed rate window: start time and count.
    per_ip_rate: Arc<DashMap<IpAddr, Arc<RateWindow>>>,
    metrics: Arc<GuardMetrics>,
}

/// Lock-free per-IP rate window.
#[derive(Debug)]
struct RateWindow {
    /// Window start in Unix milliseconds, aligned to the interval boundary.
    window_start_ms: AtomicU64,
    /// Tokens consumed in this window.
    count: AtomicU32,
}

impl RateWindow {
    fn new() -> Self {
        Self {
            window_start_ms: AtomicU64::new(0),
            count: AtomicU32::new(0),
        }
    }

    /// Try to acquire a token; on failure return `Err(retry_after_ms)`.
    fn try_acquire(&self, window_ms: u64, max: u32) -> Result<(), u32> {
        let now_ms = unix_now_ms();
        let new_start = (now_ms / window_ms.max(1)) * window_ms.max(1);
        let cur_start = self.window_start_ms.load(Ordering::Acquire);
        if new_start > cur_start
            && self
                .window_start_ms
                .compare_exchange(cur_start, new_start, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.count.store(0, Ordering::Release);
        }
        let prev = self.count.fetch_add(1, Ordering::AcqRel);
        if prev < max {
            Ok(())
        } else {
            // Restore this tentative deduction.
            self.count.fetch_sub(1, Ordering::Relaxed);
            let cur_start = self.window_start_ms.load(Ordering::Acquire);
            let retry_after_ms = (cur_start + window_ms).saturating_sub(now_ms) as u32;
            Err(retry_after_ms.max(1))
        }
    }
}

impl ConnectionGuard {
    /// Build a guard from its configuration.
    pub fn new(cfg: &ConnectionGuardConfig) -> Arc<Self> {
        let trusted: Arc<DashMap<IpAddr, ()>> = Arc::new(DashMap::new());
        for ip in &cfg.trusted_ips {
            trusted.insert(*ip, ());
        }
        Arc::new(Self {
            enabled: cfg.enabled,
            global_max: cfg.global_max_connections,
            per_ip_max: cfg.per_ip_max_concurrent,
            per_ip_rate_window_ms: cfg.per_ip_rate_window_ms as u64,
            per_ip_rate_max: cfg.per_ip_rate_max_new,
            handshake_timeout_secs: cfg.handshake_timeout_secs,
            trusted_ips: trusted,
            per_ip_active: Arc::new(DashMap::new()),
            per_ip_rate: Arc::new(DashMap::new()),
            metrics: Arc::new(GuardMetrics::default()),
        })
    }

    pub fn metrics(&self) -> Arc<GuardMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Configured handshake timeout in seconds.
    pub const fn handshake_timeout_secs(&self) -> u32 {
        self.handshake_timeout_secs
    }

    /// Hot path: attempt to admit a new connection.
    ///
    /// Order of checks:
    ///   1. If disabled, allow with an inert permit.
    ///   2. Apply Layer 0 global cap, including trusted IPs.
    ///   3. If trusted, allow and increment `trusted_bypass_total`, skipping steps 4 and 5.
    ///   4. Apply Layer 1 per-IP concurrency cap.
    ///   5. Apply Layer 2 per-IP rate cap.
    ///
    /// On success, return a `ConnectionPermit` that releases capacity on drop.
    pub fn admit(self: &Arc<Self>, ip: IpAddr) -> Result<ConnectionPermit, GuardDeny> {
        if !self.enabled {
            // Return an inert permit when disabled to preserve the same caller contract.
            return Ok(ConnectionPermit::disabled());
        }
        let trusted = self.trusted_ips.contains_key(&ip);

        // Layer 0: tentatively reserve global capacity and restore it if full.
        //
        // Trusted IPs also consume global capacity. Trust waives only per-IP quotas;
        // relay connections still consume the process's file descriptor budget.
        // Exempting them could exhaust descriptors, especially on busy relay paths.
        if self.global_max > 0 {
            let prev = self.metrics.global_active.fetch_add(1, Ordering::AcqRel);
            if prev >= self.global_max {
                self.metrics.global_active.fetch_sub(1, Ordering::Relaxed);
                self.metrics.reject_total.fetch_add(1, Ordering::Relaxed);
                self.metrics.reject_global_total.fetch_add(1, Ordering::Relaxed);
                return Err(GuardDeny::GlobalLimitExceeded);
            }
        } else {
            // Count active connections for the gauge even when the global cap is disabled.
            self.metrics.global_active.fetch_add(1, Ordering::Relaxed);
        }

        // A trusted IP has consumed global capacity and skips the two per-IP gates.
        if trusted {
            self.metrics.trusted_bypass_total.fetch_add(1, Ordering::Relaxed);
            self.metrics.admit_total.fetch_add(1, Ordering::Relaxed);
            return Ok(ConnectionPermit::trusted(Arc::clone(self)));
        }

        // Layer 1: per-IP concurrency.
        let per_ip_counter = if self.per_ip_max > 0 {
            let counter = self
                .per_ip_active
                .entry(ip)
                .or_insert_with(|| Arc::new(AtomicU32::new(0)))
                .value()
                .clone();
            let prev = counter.fetch_add(1, Ordering::AcqRel);
            if prev >= self.per_ip_max {
                counter.fetch_sub(1, Ordering::Relaxed);
                self.metrics.global_active.fetch_sub(1, Ordering::Relaxed);
                self.metrics.reject_total.fetch_add(1, Ordering::Relaxed);
                self.metrics.reject_per_ip_total.fetch_add(1, Ordering::Relaxed);
                return Err(GuardDeny::PerIpLimitExceeded(prev));
            }
            Some(counter)
        } else {
            None
        };

        // Layer 2: per-IP rate.
        if self.per_ip_rate_max > 0 && self.per_ip_rate_window_ms > 0 {
            let window = self
                .per_ip_rate
                .entry(ip)
                .or_insert_with(|| Arc::new(RateWindow::new()))
                .value()
                .clone();
            if let Err(retry_after_ms) = window.try_acquire(self.per_ip_rate_window_ms, self.per_ip_rate_max) {
                // Roll back Layer 1 and global reservations.
                if let Some(c) = &per_ip_counter {
                    c.fetch_sub(1, Ordering::Relaxed);
                }
                self.metrics.global_active.fetch_sub(1, Ordering::Relaxed);
                self.metrics.reject_total.fetch_add(1, Ordering::Relaxed);
                self.metrics.reject_per_ip_rate_total.fetch_add(1, Ordering::Relaxed);
                return Err(GuardDeny::PerIpRateExceeded(retry_after_ms));
            }
        }

        self.metrics.admit_total.fetch_add(1, Ordering::Relaxed);
        Ok(ConnectionPermit::active(ip, per_ip_counter, Arc::clone(self)))
    }

    /// Count distinct IPs in the current per-IP concurrency map for metrics.
    pub fn distinct_ip_count(&self) -> usize {
        self.per_ip_active.len()
    }

    /// Return the trusted-IP list length for metrics.
    pub fn trusted_ip_count(&self) -> usize {
        self.trusted_ips.len()
    }

    /// Sample the distinct-IP count into the metrics gauge.
    pub fn sample_distinct_ip_gauge(&self) {
        self.metrics
            .distinct_ip_recent
            .store(self.distinct_ip_count() as u64, Ordering::Relaxed);
    }
}

/// RAII permit returned by `admit()`; dropping it releases capacity.
pub struct ConnectionPermit {
    inner: PermitInner,
}

enum PermitInner {
    /// Guard disabled; dropping has no effect.
    Disabled,
    /// Trusted IP: skips per-IP gates but consumes global capacity, released on drop.
    Trusted { guard: Arc<ConnectionGuard> },
    /// Ordinary admission; releases global and per-IP concurrency on drop.
    Active {
        ip: IpAddr,
        per_ip_counter: Option<Arc<AtomicU32>>,
        guard: Arc<ConnectionGuard>,
    },
}

impl ConnectionPermit {
    fn disabled() -> Self {
        Self {
            inner: PermitInner::Disabled,
        }
    }

    fn trusted(guard: Arc<ConnectionGuard>) -> Self {
        Self {
            inner: PermitInner::Trusted { guard },
        }
    }

    fn active(ip: IpAddr, per_ip_counter: Option<Arc<AtomicU32>>, guard: Arc<ConnectionGuard>) -> Self {
        Self {
            inner: PermitInner::Active {
                ip,
                per_ip_counter,
                guard,
            },
        }
    }

    /// Identify the permit source, mainly for tests and observability.
    pub const fn is_active(&self) -> bool {
        matches!(self.inner, PermitInner::Active { .. })
    }

    pub const fn is_trusted_bypass(&self) -> bool {
        matches!(self.inner, PermitInner::Trusted { .. })
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        match &self.inner {
            PermitInner::Disabled => {}
            // Trusted IPs consume only global capacity; there is no per-IP count to release.
            PermitInner::Trusted { guard } => {
                guard.metrics.global_active.fetch_sub(1, Ordering::Relaxed);
            }
            PermitInner::Active {
                ip,
                per_ip_counter,
                guard,
            } => {
                if let Some(c) = per_ip_counter {
                    c.fetch_sub(1, Ordering::Relaxed);
                    // Remove a zero-count per-IP entry to avoid accumulating empty keys.
                    if c.load(Ordering::Acquire) == 0 {
                        guard.per_ip_active.remove_if(ip, |_, v| v.load(Ordering::Acquire) == 0);
                    }
                }
                guard.metrics.global_active.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn ip4(s: &str) -> IpAddr {
        IpAddr::from_str(s).expect("ipv4")
    }

    fn cfg() -> ConnectionGuardConfig {
        ConnectionGuardConfig {
            enabled: true,
            global_max_connections: 5,
            per_ip_max_concurrent: 3,
            per_ip_rate_window_ms: 60_000,
            per_ip_rate_max_new: 10,
            handshake_timeout_secs: 10,
            trusted_ips: Vec::new(),
            fdcap_idle_heartbeat_secs: 0,
        }
    }

    #[test]
    fn disabled_guard_always_admits() {
        let mut c = cfg();
        c.enabled = false;
        let g = ConnectionGuard::new(&c);
        for _ in 0..1000 {
            let p = g.admit(ip4("203.0.113.1")).expect("disabled always ok");
            assert!(!p.is_active());
            drop(p);
        }
    }

    #[test]
    fn trusted_ip_bypasses_per_ip_limits() {
        let mut c = cfg();
        // Set ample global capacity to isolate the trusted-IP bypass of both per-IP gates.
        c.global_max_connections = 0;
        c.per_ip_max_concurrent = 1;
        c.per_ip_rate_max_new = 1;
        c.trusted_ips.push(ip4("127.0.0.1"));
        let g = ConnectionGuard::new(&c);
        // All 1,000 connections from the same trusted IP are admitted.
        let mut permits = Vec::new();
        for _ in 0..1000 {
            permits.push(g.admit(ip4("127.0.0.1")).expect("trusted bypass"));
        }
        for p in &permits {
            assert!(p.is_trusted_bypass());
        }
        assert!(g.metrics().trusted_bypass_total.load(Ordering::Relaxed) >= 1000);
    }

    #[test]
    fn trusted_ip_still_counts_toward_global_limit() {
        let mut c = cfg();
        c.global_max_connections = 2;
        c.trusted_ips.push(ip4("127.0.0.1"));
        let g = ConnectionGuard::new(&c);

        // Trusted IPs still consume global capacity and are denied when it is full.
        let p1 = g.admit(ip4("127.0.0.1")).expect("first trusted");
        let _p2 = g.admit(ip4("127.0.0.1")).expect("second trusted");
        assert!(matches!(g.admit(ip4("127.0.0.1")), Err(GuardDeny::GlobalLimitExceeded)));
        assert_eq!(g.metrics().global_active.load(Ordering::Relaxed), 2);

        // Dropping a permit releases capacity for the next connection.
        drop(p1);
        assert_eq!(g.metrics().global_active.load(Ordering::Relaxed), 1);
        assert!(g.admit(ip4("127.0.0.1")).is_ok());
    }

    #[test]
    fn global_max_enforced() {
        let g = ConnectionGuard::new(&cfg());
        let mut permits = Vec::new();
        for i in 0..5 {
            // Use different IPs to avoid triggering the per-IP gate first.
            let ip = IpAddr::from([192, 168, 0, i as u8]);
            permits.push(g.admit(ip).expect("under global"));
        }
        // The sixth connection must fail with GlobalLimitExceeded.
        let r = g.admit(ip4("198.51.100.1"));
        assert!(matches!(r, Err(GuardDeny::GlobalLimitExceeded)));
        drop(permits);
        // Another connection should pass after capacity is released.
        let _p = g.admit(ip4("198.51.100.1")).expect("after release");
    }

    #[test]
    fn per_ip_concurrent_max_enforced() {
        let g = ConnectionGuard::new(&cfg());
        let ip = ip4("203.0.113.5");
        let p1 = g.admit(ip).expect("ok1");
        let p2 = g.admit(ip).expect("ok2");
        let p3 = g.admit(ip).expect("ok3");
        let r = g.admit(ip);
        match r {
            Err(GuardDeny::PerIpLimitExceeded(used)) => {
                assert!(used >= 3, "used should reflect concurrent count");
            }
            _ => panic!("expected PerIpLimitExceeded"),
        }
        drop(p1);
        let _p4 = g.admit(ip).expect("after release p1");
        drop(p2);
        drop(p3);
    }

    #[test]
    fn per_ip_rate_max_enforced() {
        let mut c = cfg();
        c.per_ip_max_concurrent = 1000;
        c.global_max_connections = 100_000;
        c.per_ip_rate_window_ms = 60_000;
        c.per_ip_rate_max_new = 3;
        let g = ConnectionGuard::new(&c);
        let ip = ip4("203.0.113.6");
        let _p1 = g.admit(ip).expect("r1");
        let _p2 = g.admit(ip).expect("r2");
        let _p3 = g.admit(ip).expect("r3");
        let r = g.admit(ip);
        match r {
            Err(GuardDeny::PerIpRateExceeded(retry_ms)) => {
                assert!((1..=60_000).contains(&retry_ms));
            }
            _ => panic!("expected PerIpRateExceeded"),
        }
    }

    #[test]
    fn permit_drop_releases_quota() {
        let g = ConnectionGuard::new(&cfg());
        let ip = ip4("203.0.113.7");
        {
            let _p = g.admit(ip).expect("ok");
            assert_eq!(g.metrics().global_active.load(Ordering::Relaxed), 1);
        }
        // Dropping the permit returns global_active to zero.
        assert_eq!(g.metrics().global_active.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn guard_deny_reason_str_stable() {
        assert_eq!(GuardDeny::GlobalLimitExceeded.reason_str(), "guard_global");
        assert_eq!(GuardDeny::PerIpLimitExceeded(7).reason_str(), "guard_per_ip");
        assert_eq!(GuardDeny::PerIpRateExceeded(500).reason_str(), "guard_per_ip_rate");
    }

    #[test]
    fn distinct_ip_count_reflects_active_set() {
        let g = ConnectionGuard::new(&cfg());
        let p1 = g.admit(ip4("203.0.113.10")).expect("ok");
        let p2 = g.admit(ip4("203.0.113.11")).expect("ok");
        assert!(g.distinct_ip_count() >= 2);
        drop(p1);
        drop(p2);
    }
}
