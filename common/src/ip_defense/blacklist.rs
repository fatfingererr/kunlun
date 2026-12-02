// IP blacklist: ban list with TTL / LRU / sliding-window failure counter
//
// Core features:
//   - `DashMap<IpAddr, BlacklistEntry>` lock-free lookups, hot path < 1µs
//   - Each entry carries `expires_at` (None = permanent ban)
//   - LRU eviction (oldest added_at) when `max_entries` is reached, preventing state exhaustion
//   - A background task sweeps expired entries every 60 seconds
//   - Failure -> count -> ban only escalates once a threshold is reached (per-IP x FailureKind, each with its own fixed window)
//   - Escalation tiers: 5/20/100 failures -> 5min/1hr/24hr TTL
//   - Shared by all services (gateway, dispatch's DMA entry point)
//   - Failure counting is separate from banning, so a single failure never causes a permanent ban
//   - Full observability fields, making it easy to spot which IP / FailureKind accumulates fastest

use dashmap::DashMap;
use serde::Deserialize;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Reason for a blacklist ban (for audit / observability)
#[derive(Debug, Clone)]
pub enum BanReason {
    /// Permanent entry from the `[blacklist].static_ips` config
    StaticConfig,
    /// Manually added by an administrator (carries an admin identifier string)
    AdminManual(String),
    /// Escalation condition = `failures` consecutive failures of type `kind`
    Escalated { kind: FailureKind, failures: u32 },
}

/// Failure kind: each kind has its own sliding-window counter
///
/// Note: everything is routed by enum variant, avoiding "multiple failure kinds
/// from one IP mixing into the same counting window", which would cause false
/// bans of legitimate clients (e.g. a single TCP connection hitting both a frame
/// error and a handshake timeout should not be counted as two + two = four)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// Invalid frame length or message type
    BadFrame,
    /// TLS handshake failure
    TlsHandshakeFail,
    /// Gateway relay header parse failure
    RelayHeaderFail,
    /// Login failure (password, DMA signature, or allowlist)
    LoginFail,
    /// Handshake timeout (login not completed within the time limit)
    SlowHandshake,
    /// Other protocol abuse (e.g. stale timestamp, malformed fields)
    ProtocolAbuse,
}

impl FailureKind {
    /// Machine-readable label (for metrics / log labels)
    pub const fn as_str(&self) -> &'static str {
        match self {
            FailureKind::BadFrame => "bad_frame",
            FailureKind::TlsHandshakeFail => "tls_handshake_fail",
            FailureKind::RelayHeaderFail => "relay_header_fail",
            FailureKind::LoginFail => "login_fail",
            FailureKind::SlowHandshake => "slow_handshake",
            FailureKind::ProtocolAbuse => "protocol_abuse",
        }
    }
}

/// Blacklist entry
#[derive(Debug)]
pub struct BlacklistEntry {
    /// Time added (used for LRU eviction)
    pub added_at: Instant,
    /// Expiration time; None = permanent ban
    pub expires_at: Option<Instant>,
    /// Ban reason
    pub reason: BanReason,
    /// Number of times hit (observability)
    pub hit_count: AtomicU64,
}

impl BlacklistEntry {
    fn new(ttl: Option<Duration>, reason: BanReason) -> Self {
        let now = Instant::now();
        Self {
            added_at: now,
            expires_at: ttl.map(|d| now + d),
            reason,
            hit_count: AtomicU64::new(0),
        }
    }

    /// Whether the entry is still active (None = permanent, Some(t) -> not yet expired)
    fn is_active(&self, now: Instant) -> bool {
        match self.expires_at {
            Some(exp) => now < exp,
            None => true,
        }
    }

    /// Seconds remaining until expiration; permanent bans return `u32::MAX` as a sentinel
    fn remaining_secs(&self, now: Instant) -> u32 {
        match self.expires_at {
            Some(exp) if exp > now => exp.saturating_duration_since(now).as_secs() as u32,
            Some(_) => 0,
            None => u32::MAX,
        }
    }
}

/// External decision result (return value of `check`)
#[derive(Debug, Clone)]
pub enum BlacklistDecision {
    /// Allowed, not on the blacklist
    Allow,
    /// Blacklist hit; carries the reason for silent_reject to record
    Deny {
        reason: BanReason,
        /// Remaining seconds (u32::MAX = permanent)
        bl_remaining_s: u32,
    },
}

/// Failure escalation result (returned by `record_failure`)
#[derive(Debug, Clone)]
pub struct EscalationResult {
    /// Accumulated failures within the window
    pub escalate_count: u32,
    /// Window length (seconds)
    pub escalate_window_s: u32,
    /// Whether this failure triggered a ban
    pub blacklist_after_this: bool,
    /// If banned, for how long (seconds)
    pub ban_ttl_s: Option<u32>,
}

/// Observability snapshot (for admin / log)
#[derive(Debug, Clone)]
pub struct BlacklistSnapshot {
    pub ip: IpAddr,
    pub added_at_elapsed_s: u64,
    pub remaining_s: u32,
    pub hit_count: u64,
    pub reason_label: &'static str,
}

/// Repeat-offender counting state (per-IP)
///
/// Records "how many times this IP has been banned recently", used to decide the
/// tier of the next ban. The count resets to 0 after no new ban occurs for
/// `strike_decay_secs` (a repeat offender naturally decays back to a first offender).
#[derive(Debug)]
struct StrikeRecord {
    /// Time of the most recent ban trigger (unix ms)
    last_strike_at_ms: u64,
    /// Accumulated strike count (capped at 3, mapping to tier1/tier2/tier3)
    strike_count: u32,
}

/// Failure counting state (one per-IP x FailureKind, lock-free)
///
/// fixed-window style: `first_fail_at` records the start of the current window,
/// `count` is the accumulated count within the window; resets when `window_s`
/// elapses. Simpler than a sliding-window log, and uses the same approach as the
/// connection guard's rate window, reducing maintenance burden.
#[derive(Debug)]
struct FailureCounter {
    /// Window start (Unix epoch ms; AtomicU64 keeps it lock-free)
    first_fail_at_ms: AtomicU64,
    /// Accumulated failures within the window
    count: AtomicU64,
}

impl FailureCounter {
    fn new() -> Self {
        Self {
            first_fail_at_ms: AtomicU64::new(0),
            count: AtomicU64::new(0),
        }
    }

    /// Record one failure, returning "the accumulated value in the current window"
    fn bump(&self, now_ms: u64, window_ms: u64) -> u32 {
        let first = self.first_fail_at_ms.load(Ordering::Acquire);
        if first == 0 || now_ms.saturating_sub(first) >= window_ms {
            // Window rotate: CAS to advance; the winner is responsible for resetting count
            if self
                .first_fail_at_ms
                .compare_exchange(first, now_ms, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                self.count.store(0, Ordering::Release);
            }
        }
        (self.count.fetch_add(1, Ordering::AcqRel) + 1) as u32
    }
}

/// Blacklist threshold configuration
///
/// Tier escalation uses a "repeat-offense count (strike count)" model (aligned with fail2ban's `bantime.increment`):
///   - First offense (strike=1) -> tier1_ttl_secs
///   - Second offense (strike=2) -> tier2_ttl_secs
///   - Repeat offender (strike>=3) -> tier3_ttl_secs
///   - No new ban for `strike_decay_secs` consecutive seconds -> strike naturally decays back to 0
///
/// `tier1_count` is the "minimum failure count that triggers a ban" (only when failures
/// within the window reach tier1_count is a ban considered);
/// `tier2_count` / `tier3_count` no longer determine the tier under the current design
/// (kept in the schema for backward compatibility);
/// the real escalation logic goes through strike count, because while an IP is banned
/// `record_failure` is never called, the failure counting window rotates on expiry, and
/// an attacker restarting the attack can only ever accumulate up to tier1_count before
/// triggering again, never reaching tier2_count / tier3_count.
#[derive(Debug, Clone, Deserialize)]
pub struct BlacklistThresholds {
    /// Tier 1 trigger count (ban once reached; subsequent tier escalation is decided by strike count)
    pub tier1_count: u32,
    pub tier1_ttl_secs: u32,
    /// Tier 2 trigger count (legacy field; escalation actually goes through strike count)
    pub tier2_count: u32,
    pub tier2_ttl_secs: u32,
    /// Tier 3 trigger count (legacy field)
    pub tier3_count: u32,
    pub tier3_ttl_secs: u32,
    /// Failure counting window (seconds)
    pub window_secs: u32,
    /// Strike count decay window (seconds); no new ban within this period -> strike resets to 0.
    /// Default 86400 (24 hours): after a repeat offender stops for 24 hours, the next
    /// offense returns to the first-offender tier1
    #[serde(default = "default_strike_decay_secs")]
    pub strike_decay_secs: u32,
}

fn default_strike_decay_secs() -> u32 {
    24 * 60 * 60
}

impl Default for BlacklistThresholds {
    fn default() -> Self {
        Self {
            tier1_count: 5,
            tier1_ttl_secs: 5 * 60,
            tier2_count: 20,
            tier2_ttl_secs: 60 * 60,
            tier3_count: 100,
            tier3_ttl_secs: 24 * 60 * 60,
            window_secs: 60,
            strike_decay_secs: default_strike_decay_secs(),
        }
    }
}

/// Blacklist configuration (`[blacklist]`)
#[derive(Debug, Clone, Deserialize)]
pub struct BlacklistConfig {
    /// Static permanent blacklist IP list; comma-separated string (`"a,b"`), empty string means no entries
    #[serde(default, deserialize_with = "crate::config::deserialize_ip_csv")]
    pub static_ips: Vec<IpAddr>,
    /// Cap on dynamic entries (LRU eviction when reached)
    #[serde(default = "default_max_entries")]
    pub max_entries: usize,
    /// Background sweep interval
    #[serde(default = "default_cleanup_interval_secs")]
    pub cleanup_interval_secs: u32,
    /// Failure escalation thresholds
    #[serde(default)]
    pub thresholds: BlacklistThresholds,
}

fn default_max_entries() -> usize {
    1_000_000
}

fn default_cleanup_interval_secs() -> u32 {
    60
}

impl Default for BlacklistConfig {
    fn default() -> Self {
        Self {
            static_ips: Vec::new(),
            max_entries: default_max_entries(),
            cleanup_interval_secs: default_cleanup_interval_secs(),
            thresholds: BlacklistThresholds::default(),
        }
    }
}

/// Blacklist observability fields
#[derive(Debug, Default)]
pub struct BlacklistMetrics {
    /// Current entry count (gauge)
    pub size: AtomicUsize,
    /// Total hits (check returned Deny)
    pub hit_total: AtomicU64,
    /// Total escalations (record_failure triggered a ban)
    pub escalation_total: AtomicU64,
    /// Total LRU evictions
    pub lru_evict_total: AtomicU64,
    /// Total expired sweeps
    pub expired_evict_total: AtomicU64,
}

/// IP blacklist core structure
///
/// A single `Arc<IpBlacklist>` is shared by gateway / dispatch; failure counting
/// state is independent across services (i.e. failures gateway accumulates for an
/// IP do not automatically affect dispatch's counters, and vice versa).
pub struct IpBlacklist {
    /// Main table (IP -> entry)
    entries: Arc<DashMap<IpAddr, Arc<BlacklistEntry>>>,
    /// Failure counters: (IpAddr, FailureKind) -> FailureCounter
    failure_counters: Arc<DashMap<(IpAddr, FailureKind), Arc<FailureCounter>>>,
    /// Strike counters: IpAddr -> StrikeRecord; the real basis for ban tier escalation.
    /// Shared across FailureKind (no matter how the IP fails, it accumulates into the same strike)
    strike_counters: Arc<DashMap<IpAddr, StrikeRecord>>,
    /// Entry cap
    max_entries: usize,
    /// Thresholds
    thresholds: BlacklistThresholds,
    /// Observability
    metrics: Arc<BlacklistMetrics>,
}

impl IpBlacklist {
    /// Build the blacklist from configuration (with static entries preloaded)
    pub fn from_config(cfg: &BlacklistConfig) -> Self {
        let bl = Self {
            entries: Arc::new(DashMap::new()),
            failure_counters: Arc::new(DashMap::new()),
            strike_counters: Arc::new(DashMap::new()),
            max_entries: cfg.max_entries.max(1),
            thresholds: cfg.thresholds.clone(),
            metrics: Arc::new(BlacklistMetrics::default()),
        };
        for ip in &cfg.static_ips {
            bl.ban_internal(*ip, None, BanReason::StaticConfig, false);
        }
        info!(
            "common.bl: bl.init.ok entries={} max.entries={} static.ips={}",
            bl.metrics.size.load(Ordering::Relaxed),
            cfg.max_entries,
            cfg.static_ips.len()
        );
        bl
    }

    /// Build with default configuration (empty table, default thresholds); mainly for tests
    pub fn new() -> Self {
        Self::from_config(&BlacklistConfig::default())
    }

    /// Observability reference (lets the caller read counters for metrics export)
    pub fn metrics(&self) -> Arc<BlacklistMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Hot path: check whether an IP is blocked
    ///
    /// On a hit, increments hit_count + hit_total; hitting an expired entry automatically
    /// removes it and returns Allow.
    /// The lazy eviction path is aligned with cleanup_expired behavior: both write a
    /// `bl.ban.expired` log.
    pub fn check(&self, ip: IpAddr) -> BlacklistDecision {
        let now = Instant::now();
        let mut expired_reason_label: Option<&'static str> = None;
        let mut expired_held_s: u64 = 0;
        let decision = if let Some(entry) = self.entries.get(&ip) {
            if entry.is_active(now) {
                entry.hit_count.fetch_add(1, Ordering::Relaxed);
                self.metrics.hit_total.fetch_add(1, Ordering::Relaxed);
                let remaining = entry.remaining_secs(now);
                BlacklistDecision::Deny {
                    reason: entry.reason.clone(),
                    bl_remaining_s: remaining,
                }
            } else {
                expired_reason_label = Some(ban_reason_label(&entry.reason));
                expired_held_s = entry.added_at.elapsed().as_secs();
                BlacklistDecision::Allow
            }
        } else {
            BlacklistDecision::Allow
        };
        if let Some(reason_label) = expired_reason_label {
            if self.entries.remove(&ip).is_some() {
                self.metrics.size.fetch_sub(1, Ordering::Relaxed);
                self.metrics.expired_evict_total.fetch_add(1, Ordering::Relaxed);
                info!(
                    "common.bl: bl.ban.expired peer.ip={ip} reason={reason_label} held_s={expired_held_s} kind=lazy_evict"
                );
            }
        }
        decision
    }

    /// Add to the blacklist (with TTL); `ttl=None` = permanent
    pub fn ban(&self, ip: IpAddr, ttl: Option<Duration>, reason: BanReason) {
        self.ban_internal(ip, ttl, reason, true);
    }

    fn ban_internal(&self, ip: IpAddr, ttl: Option<Duration>, reason: BanReason, emit_log: bool) {
        // Overwrite directly when an entry already exists (e.g. a statically loaded IP whose TTL is later extended manually)
        let entry = Arc::new(BlacklistEntry::new(ttl, reason.clone()));
        let previously_existed = self.entries.insert(ip, Arc::clone(&entry)).is_some();

        if !previously_existed {
            self.metrics.size.fetch_add(1, Ordering::Relaxed);
            if self.metrics.size.load(Ordering::Relaxed) > self.max_entries {
                self.evict_oldest();
            }
        }
        let ttl_s = ttl.map(|d| d.as_secs()).unwrap_or(0);
        if emit_log {
            let reason_label = ban_reason_label(&reason);
            let unban_at = format_unban_at(ttl_s);
            warn!(
                "common.bl: bl.ip.added peer.ip={ip} reason={reason_label} ban.ttl.s={ttl_s} unban_at=\"{unban_at}\""
            );
        }
    }

    /// Manually unblocks an IP; returns true if an entry was removed.
    pub fn unban(&self, ip: IpAddr) -> bool {
        if self.entries.remove(&ip).is_some() {
            self.metrics.size.fetch_sub(1, Ordering::Relaxed);
            // Clear this IP's failure window after unblocking. Stale counts would
            // immediately block it again and make escalation require only the remaining
            // tier-one failures. Keep strike_counters to track repeat offenses across bans.
            self.failure_counters.retain(|key, _| key.0 != ip);
            info!("common.bl: bl.ip.removed peer.ip={ip}");
            true
        } else {
            false
        }
    }

    /// Records a failure in the matching sliding-window counter.
    ///
    /// At the threshold, automatically bans the IP and returns the escalation result;
    /// before the threshold, `blacklist_after_this=false`.
    pub fn record_failure(&self, ip: IpAddr, kind: FailureKind) -> EscalationResult {
        let counter_key = (ip, kind);
        let counter = self
            .failure_counters
            .entry(counter_key)
            .or_insert_with(|| Arc::new(FailureCounter::new()))
            .value()
            .clone();
        let window_ms = (self.thresholds.window_secs as u64).saturating_mul(1000).max(1000);
        let count = counter.bump(unix_now_ms(), window_ms);

        // Consider a ban after tier1_count failures in the window. Later tier
        // escalation uses strikes rather than the failure count.
        let trigger_ban = count >= self.thresholds.tier1_count;
        let mut result = EscalationResult {
            escalate_count: count,
            escalate_window_s: self.thresholds.window_secs,
            blacklist_after_this: false,
            ban_ttl_s: None,
        };
        if trigger_ban {
            // bump_strike updates strike_counters and returns (new strike, ttl_s, tier).
            let (strike, secs, tier) = self.bump_strike(ip);
            result.blacklist_after_this = true;
            result.ban_ttl_s = Some(secs);
            self.metrics.escalation_total.fetch_add(1, Ordering::Relaxed);
            let kind_label = kind.as_str();
            let unban_at = format_unban_at(secs as u64);
            warn!(
                "common.bl: bl.escalation peer.ip={ip} kind={kind_label} tier={tier} strike={strike} escalate.count={count} escalate.window.s={} ban.ttl.s={secs} unban_at=\"{unban_at}\"",
                self.thresholds.window_secs
            );
            self.ban(
                ip,
                Some(Duration::from_secs(secs as u64)),
                BanReason::Escalated { kind, failures: count },
            );
        }
        result
    }

    /// Increments the repeat-offense count and determines tier and TTL.
    ///
    /// Rules:
    ///   1. First offense (`strike_count == 0`) or no recurrence within the decay
    ///      period (`elapsed >= decay`): set strike to one.
    ///   2. Otherwise increment the strike, capped at three.
    ///
    /// Tier mapping: one → tier1, two → tier2, three or more → tier3.
    ///
    /// **No coalescing**: A concurrent attack (for example, 50 connections triggering
    /// record_failure) can reach tier3 within milliseconds, escalating a five-minute
    /// first ban to 24 hours. That behavior is intentional: a concurrent burst is
    /// stronger evidence of an attack. The 60-second failure window prevents slow,
    /// sustained attempts from accumulating strikes indefinitely.
    fn bump_strike(&self, ip: IpAddr) -> (u32, u32, u8) {
        let now_ms = unix_now_ms();
        // With strike_decay_secs = 0, strikes decay immediately; every ban starts at tier1.
        let decay_ms = (self.thresholds.strike_decay_secs as u64).saturating_mul(1000);
        let mut entry = self.strike_counters.entry(ip).or_insert_with(|| StrikeRecord {
            last_strike_at_ms: now_ms,
            strike_count: 0,
        });
        let elapsed = now_ms.saturating_sub(entry.last_strike_at_ms);
        let new_strike = if entry.strike_count == 0 || elapsed >= decay_ms {
            1
        } else {
            (entry.strike_count + 1).min(3)
        };
        entry.last_strike_at_ms = now_ms;
        entry.strike_count = new_strike;
        let (ttl_s, tier) = match new_strike {
            1 => (self.thresholds.tier1_ttl_secs, 1u8),
            2 => (self.thresholds.tier2_ttl_secs, 2u8),
            _ => (self.thresholds.tier3_ttl_secs, 3u8),
        };
        (new_strike, ttl_s, tier)
    }

    /// Evicts oldest LRU entries until size <= max_entries.
    fn evict_oldest(&self) {
        // Find one oldest entry per pass. The loop ensures size falls below the cap.
        // Limit each eviction to one entry to avoid repeated full-table walks on the
        // hot path; callers drive this at low frequency on bans, not during checks.
        while self.metrics.size.load(Ordering::Relaxed) > self.max_entries {
            let mut oldest_ip: Option<IpAddr> = None;
            let mut oldest_at: Option<Instant> = None;
            for kv in self.entries.iter() {
                let added = kv.value().added_at;
                if oldest_at.is_none_or(|t| added < t) {
                    oldest_at = Some(added);
                    oldest_ip = Some(*kv.key());
                }
            }
            if let Some(ip) = oldest_ip {
                if self.entries.remove(&ip).is_some() {
                    self.metrics.size.fetch_sub(1, Ordering::Relaxed);
                    self.metrics.lru_evict_total.fetch_add(1, Ordering::Relaxed);
                    info!("common.bl: bl.ip.removed peer.ip={ip} kind=lru_evict");
                }
            } else {
                break;
            }
        }
    }

    /// Cleans expired entries in the background every `cleanup_interval_secs`.
    ///
    /// Spawn as a background task from main at startup:
    /// ```ignore
    /// let bl = Arc::clone(&blacklist);
    /// tokio::spawn(async move { bl.run_cleanup_loop(Duration::from_secs(60)).await; });
    /// ```
    pub async fn run_cleanup_loop(self: Arc<Self>, interval: Duration) {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            self.cleanup_expired();
        }
    }

    /// Synchronously removes expired entries and idle failure counters in one pass.
    pub fn cleanup_expired(&self) {
        let now = Instant::now();
        let expired_ips: Vec<IpAddr> = self
            .entries
            .iter()
            .filter(|kv| !kv.value().is_active(now))
            .map(|kv| *kv.key())
            .collect();
        for ip in expired_ips {
            // remove returns (key, value). Include the original ban reason in the
            // expiration log so operators can correlate each unblock with its ban.
            if let Some((_, entry)) = self.entries.remove(&ip) {
                let reason_label = ban_reason_label(&entry.reason);
                let elapsed_s = entry.added_at.elapsed().as_secs();
                info!(
                    "common.bl: bl.ban.expired peer.ip={ip} reason={reason_label} held_s={elapsed_s} kind=cleanup_sweep"
                );
                self.metrics.size.fetch_sub(1, Ordering::Relaxed);
                self.metrics.expired_evict_total.fetch_add(1, Ordering::Relaxed);
            }
        }
        // Remove expired failure counters to prevent long-term memory growth.
        let now_ms = unix_now_ms();
        let window_ms = (self.thresholds.window_secs as u64).saturating_mul(1000).max(1000);
        let stale_keys: Vec<(IpAddr, FailureKind)> = self
            .failure_counters
            .iter()
            .filter_map(|kv| {
                let first = kv.value().first_fail_at_ms.load(Ordering::Relaxed);
                if first == 0 || now_ms.saturating_sub(first) >= window_ms * 2 {
                    Some(*kv.key())
                } else {
                    None
                }
            })
            .collect();
        for k in stale_keys {
            self.failure_counters.remove(&k);
        }
        // Remove strike records after strike_decay_secs without recurrence, returning
        // the IP to first-offense status. Zero means immediate decay and tier1 each time.
        let decay_ms = (self.thresholds.strike_decay_secs as u64).saturating_mul(1000);
        let stale_strikes: Vec<IpAddr> = self
            .strike_counters
            .iter()
            .filter_map(|kv| {
                let last = kv.value().last_strike_at_ms;
                if now_ms.saturating_sub(last) >= decay_ms {
                    Some(*kv.key())
                } else {
                    None
                }
            })
            .collect();
        for ip in stale_strikes {
            self.strike_counters.remove(&ip);
        }
    }

    /// Current entry count.
    pub fn count(&self) -> usize {
        self.metrics.size.load(Ordering::Relaxed)
    }

    /// Full-table snapshot for administration and logs; walks the entire table.
    pub fn snapshot(&self) -> Vec<BlacklistSnapshot> {
        let now = Instant::now();
        self.entries
            .iter()
            .map(|kv| BlacklistSnapshot {
                ip: *kv.key(),
                added_at_elapsed_s: kv.value().added_at.elapsed().as_secs(),
                remaining_s: kv.value().remaining_secs(now),
                hit_count: kv.value().hit_count.load(Ordering::Relaxed),
                reason_label: ban_reason_label(&kv.value().reason),
            })
            .collect()
    }
}

impl Default for IpBlacklist {
    fn default() -> Self {
        Self::new()
    }
}

/// Converts `ttl_s` seconds from now to a local-time `"yyyy/mm/dd HH:MM:SS"` string.
///
/// Used for the `unban_at=` log field so operators see when an IP will be unblocked
/// without calculating from TTL. A zero TTL means a permanent ban and returns
/// the `"permanent"` sentinel. `chrono::Local` uses the system's local time zone.
fn format_unban_at(ttl_s: u64) -> String {
    if ttl_s == 0 {
        return "permanent".to_string();
    }
    let now = chrono::Local::now();
    let at = now + chrono::Duration::seconds(ttl_s as i64);
    at.format("%Y/%m/%d %H:%M:%S").to_string()
}

fn ban_reason_label(r: &BanReason) -> &'static str {
    match r {
        BanReason::StaticConfig => "static_config",
        BanReason::AdminManual(_) => "admin_manual",
        BanReason::Escalated { .. } => "escalated",
    }
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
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

    #[test]
    fn format_unban_at_permanent_sentinel() {
        assert_eq!(format_unban_at(0), "permanent");
    }

    #[test]
    fn format_unban_at_yields_yyyymmdd_pattern() {
        // Example: "2026/05/16 14:23:45", including separators and two-digit fields.
        let s = format_unban_at(300);
        assert_eq!(s.len(), 19, "expected `yyyy/mm/dd HH:MM:SS` 19 chars, got {}", s);
        // Structure: 4 + 1 + 2 + 1 + 2 + 1 + 2 + 1 + 2 + 1 + 2 = 19.
        assert_eq!(&s[4..5], "/");
        assert_eq!(&s[7..8], "/");
        assert_eq!(&s[10..11], " ");
        assert_eq!(&s[13..14], ":");
        assert_eq!(&s[16..17], ":");
        // Each numeric field must contain only digits.
        for slice in [&s[0..4], &s[5..7], &s[8..10], &s[11..13], &s[14..16], &s[17..19]] {
            assert!(slice.chars().all(|c| c.is_ascii_digit()), "non-digit: {}", slice);
        }
    }

    #[test]
    fn allow_when_empty() {
        let bl = IpBlacklist::new();
        assert!(matches!(bl.check(ip4("203.0.113.1")), BlacklistDecision::Allow));
    }

    #[test]
    fn ban_then_check_deny() {
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.2");
        bl.ban(ip, Some(Duration::from_secs(60)), BanReason::AdminManual("test".into()));
        match bl.check(ip) {
            BlacklistDecision::Deny { bl_remaining_s, .. } => {
                assert!(bl_remaining_s > 0 && bl_remaining_s <= 60);
            }
            _ => panic!("expected Deny"),
        }
    }

    #[test]
    fn ttl_expiry_auto_evicts() {
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.3");
        bl.ban(ip, Some(Duration::from_millis(10)), BanReason::AdminManual("t".into()));
        std::thread::sleep(Duration::from_millis(50));
        assert!(matches!(bl.check(ip), BlacklistDecision::Allow));
        assert_eq!(bl.count(), 0);
    }

    #[test]
    fn permanent_ban_never_expires() {
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.4");
        bl.ban(ip, None, BanReason::StaticConfig);
        match bl.check(ip) {
            BlacklistDecision::Deny { bl_remaining_s, .. } => {
                assert_eq!(bl_remaining_s, u32::MAX);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn lru_evicts_oldest_when_over_max() {
        let cfg = BlacklistConfig {
            max_entries: 2,
            ..BlacklistConfig::default()
        };
        let bl = IpBlacklist::from_config(&cfg);
        bl.ban(ip4("203.0.113.10"), None, BanReason::AdminManual("a".into()));
        std::thread::sleep(Duration::from_millis(2));
        bl.ban(ip4("203.0.113.11"), None, BanReason::AdminManual("b".into()));
        std::thread::sleep(Duration::from_millis(2));
        bl.ban(ip4("203.0.113.12"), None, BanReason::AdminManual("c".into()));
        assert_eq!(bl.count(), 2);
        // The oldest entry should be evicted.
        assert!(matches!(bl.check(ip4("203.0.113.10")), BlacklistDecision::Allow));
    }

    #[test]
    fn record_failure_below_tier1_does_not_ban() {
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.20");
        for _ in 0..4 {
            let r = bl.record_failure(ip, FailureKind::BadFrame);
            assert!(!r.blacklist_after_this);
        }
        assert!(matches!(bl.check(ip), BlacklistDecision::Allow));
    }

    #[test]
    fn record_failure_reaches_tier1_triggers_ban() {
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.21");
        let mut banned = false;
        for _ in 0..5 {
            let r = bl.record_failure(ip, FailureKind::TlsHandshakeFail);
            if r.blacklist_after_this {
                banned = true;
                assert_eq!(r.ban_ttl_s, Some(5 * 60));
            }
        }
        assert!(banned);
        match bl.check(ip) {
            BlacklistDecision::Deny { .. } => {}
            _ => panic!("expected Deny after escalation"),
        }
    }

    #[test]
    fn strike_count_escalates_tier_on_repeat_offender() {
        // Repeated bans for one IP accumulate strikes. Both recurrence across ban
        // events and a large concurrent burst escalate; a burst reaching tier3 is intentional.
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.99");

        // Round one: five failures reach tier1 (first offense).
        let mut tier1_ttl: Option<u32> = None;
        for _ in 0..5 {
            let r = bl.record_failure(ip, FailureKind::BadFrame);
            if r.blacklist_after_this {
                tier1_ttl = r.ban_ttl_s;
            }
        }
        assert_eq!(tier1_ttl, Some(5 * 60), "first ban should be tier1 (5 min)");

        // Round two: five more failures after unblocking reach tier2.
        bl.unban(ip);
        let mut tier2_ttl: Option<u32> = None;
        for _ in 0..5 {
            let r = bl.record_failure(ip, FailureKind::BadFrame);
            if r.blacklist_after_this {
                tier2_ttl = r.ban_ttl_s;
            }
        }
        assert_eq!(tier2_ttl, Some(60 * 60), "second ban should be tier2 (1 hr)");

        // Round three reaches tier3.
        bl.unban(ip);
        let mut tier3_ttl: Option<u32> = None;
        for _ in 0..5 {
            let r = bl.record_failure(ip, FailureKind::BadFrame);
            if r.blacklist_after_this {
                tier3_ttl = r.ban_ttl_s;
            }
        }
        assert_eq!(tier3_ttl, Some(24 * 60 * 60), "third ban should be tier3 (24 hr)");

        // Round four stays at the tier3 cap.
        bl.unban(ip);
        let mut tier4_ttl: Option<u32> = None;
        for _ in 0..5 {
            let r = bl.record_failure(ip, FailureKind::BadFrame);
            if r.blacklist_after_this {
                tier4_ttl = r.ban_ttl_s;
            }
        }
        assert_eq!(tier4_ttl, Some(24 * 60 * 60), "fourth+ ban stays at tier3");
    }

    #[test]
    fn strike_count_jumps_tier_within_concurrent_burst() {
        // Concurrent burst: excess failures within one burst escalate strikes.
        // Five reach tier1, the sixth tier2, and the seventh tier3, modeling
        // an attacker opening many connections at once.
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.101");

        let mut ttls: Vec<u32> = Vec::new();
        for _ in 0..10 {
            let r = bl.record_failure(ip, FailureKind::SlowHandshake);
            if r.blacklist_after_this {
                ttls.push(r.ban_ttl_s.unwrap());
            }
        }
        // First trigger reaches tier1, then tier2, tier3, and the tier3 cap.
        assert!(ttls.len() >= 3, "expected multiple ban triggers, got {ttls:?}");
        assert_eq!(ttls[0], 5 * 60, "first trigger = tier1");
        assert_eq!(ttls[1], 60 * 60, "second trigger = tier2");
        assert_eq!(ttls[2], 24 * 60 * 60, "third+ trigger = tier3 (capped)");
    }

    #[test]
    fn strike_count_resets_after_decay_window() {
        // After strike_decay_secs, reset strikes so the next ban returns to tier1.
        let mut cfg = BlacklistConfig::default();
        cfg.thresholds.strike_decay_secs = 0; // Immediate decay makes every strike a first offense.
        let bl = IpBlacklist::from_config(&cfg);
        let ip = ip4("203.0.113.100");

        // Even consecutive bans remain tier1 because strikes decay immediately.
        for _ in 0..3 {
            let mut ttl: Option<u32> = None;
            for _ in 0..5 {
                let r = bl.record_failure(ip, FailureKind::BadFrame);
                if r.blacklist_after_this {
                    ttl = r.ban_ttl_s;
                }
            }
            assert_eq!(ttl, Some(5 * 60), "with decay_secs=0 every ban is tier1");
            bl.unban(ip);
        }
    }

    #[test]
    fn record_failure_per_kind_window_independent() {
        // Different FailureKind values for one IP have separate windows.
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.22");
        for _ in 0..4 {
            bl.record_failure(ip, FailureKind::BadFrame);
            bl.record_failure(ip, FailureKind::RelayHeaderFail);
        }
        // Four failures in each window are below the tier1 threshold of five.
        assert!(matches!(bl.check(ip), BlacklistDecision::Allow));
    }

    #[test]
    fn unban_removes_entry() {
        let bl = IpBlacklist::new();
        let ip = ip4("203.0.113.30");
        bl.ban(ip, None, BanReason::AdminManual("x".into()));
        assert!(bl.unban(ip));
        assert!(!bl.unban(ip));
        assert!(matches!(bl.check(ip), BlacklistDecision::Allow));
    }

    #[test]
    fn concurrent_check_and_ban_safe() {
        // Concurrent checks and bans from multiple threads must not panic.
        use std::sync::Arc;
        use std::thread;

        let bl = Arc::new(IpBlacklist::new());
        let mut handles = Vec::new();
        for tid in 0..8 {
            let bl = Arc::clone(&bl);
            handles.push(thread::spawn(move || {
                for j in 0..200 {
                    let ip = IpAddr::from([192, 168, tid as u8, j as u8]);
                    bl.ban(ip, Some(Duration::from_secs(60)), BanReason::AdminManual("c".into()));
                    let _ = bl.check(ip);
                    bl.record_failure(ip, FailureKind::BadFrame);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(bl.count() <= 1_600);
    }

    #[test]
    fn snapshot_contains_added_entries() {
        let bl = IpBlacklist::new();
        bl.ban(
            ip4("203.0.113.40"),
            Some(Duration::from_secs(120)),
            BanReason::AdminManual("z".into()),
        );
        bl.ban(ip4("203.0.113.41"), None, BanReason::StaticConfig);
        let snap = bl.snapshot();
        assert_eq!(snap.len(), 2);
        let permanent = snap.iter().find(|s| s.ip == ip4("203.0.113.41")).unwrap();
        assert_eq!(permanent.remaining_s, u32::MAX);
        assert_eq!(permanent.reason_label, "static_config");
    }

    #[test]
    fn from_config_loads_static_ips() {
        let cfg = BlacklistConfig {
            static_ips: vec![ip4("203.0.113.50"), ip4("203.0.113.51")],
            ..BlacklistConfig::default()
        };
        let bl = IpBlacklist::from_config(&cfg);
        assert_eq!(bl.count(), 2);
        assert!(matches!(bl.check(ip4("203.0.113.50")), BlacklistDecision::Deny { .. }));
    }

    #[test]
    fn cleanup_expired_drains_old_entries() {
        let bl = IpBlacklist::new();
        bl.ban(
            ip4("203.0.113.60"),
            Some(Duration::from_millis(1)),
            BanReason::AdminManual("e".into()),
        );
        bl.ban(ip4("203.0.113.61"), None, BanReason::StaticConfig);
        std::thread::sleep(Duration::from_millis(20));
        bl.cleanup_expired();
        assert_eq!(bl.count(), 1);
        assert!(matches!(bl.check(ip4("203.0.113.61")), BlacklistDecision::Deny { .. }));
    }
}
