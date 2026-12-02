//! Per-account token bucket.
//!
//! - Internet and DMA sessions for the same account share a bucket, so extra connections cannot bypass the limit.
//! - Use DMA `rate_limit_per_sec` from client data or `[rate_limit] default_per_sec`; zero means unlimited.
//! - Capacity is `burst`; zero uses the per-second rate and permits up to one second of burst traffic.
//! - Count new, cancel, and replace orders and target changes (`TargetSet`); queries and heartbeats do not count.

use std::time::Instant;

use dashmap::DashMap;
use kunlun_common::account_id::FullAccount;
use parking_lot::Mutex;

use crate::config::RateLimitConfig;

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

/// Per-account order rate limiter.
#[derive(Debug)]
pub struct RateLimiter {
    enabled: bool,
    default_per_sec: u32,
    burst: u32,
    buckets: DashMap<FullAccount, Mutex<Bucket>>,
}

impl RateLimiter {
    /// Create from configuration.
    pub fn new(cfg: &RateLimitConfig) -> Self {
        Self {
            enabled: cfg.enabled,
            default_per_sec: cfg.default_per_sec,
            burst: cfg.burst,
            buckets: DashMap::new(),
        }
    }

    /// Per-second rate applicable to a session.
    pub fn rate_for(&self, session_override: Option<u32>) -> u32 {
        session_override.unwrap_or(self.default_per_sec)
    }

    /// Try to consume a token; return `true` if sending is permitted.
    pub fn try_acquire(&self, fa: &FullAccount, session_override: Option<u32>) -> bool {
        self.try_acquire_at(fa, session_override, Instant::now())
    }

    /// [`Self::try_acquire`] at a specified instant for tests.
    pub fn try_acquire_at(&self, fa: &FullAccount, session_override: Option<u32>, now: Instant) -> bool {
        if !self.enabled {
            return true;
        }
        let rate = self.rate_for(session_override);
        if rate == 0 {
            return true;
        }
        let capacity = f64::from(if self.burst == 0 { rate } else { self.burst });
        let entry = self.buckets.entry(*fa).or_insert_with(|| {
            Mutex::new(Bucket {
                tokens: capacity,
                last: now,
            })
        });
        let mut b = entry.value().lock();
        let elapsed = now.saturating_duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + elapsed * f64::from(rate)).min(capacity);
        b.last = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Number of accounts with buckets.
    pub fn tracked_accounts(&self) -> usize {
        self.buckets.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    fn limiter(enabled: bool, per_sec: u32, burst: u32) -> RateLimiter {
        RateLimiter::new(&RateLimitConfig {
            enabled,
            default_per_sec: per_sec,
            burst,
        })
    }

    #[test]
    fn burst_then_refill() {
        let rl = limiter(true, 5, 0);
        let a = fa("A0010000001");
        let t0 = Instant::now();
        for _ in 0..5 {
            assert!(rl.try_acquire_at(&a, None, t0));
        }
        assert!(!rl.try_acquire_at(&a, None, t0));
        // Refill one token after 0.2 seconds.
        assert!(rl.try_acquire_at(&a, None, t0 + Duration::from_millis(200)));
        assert!(!rl.try_acquire_at(&a, None, t0 + Duration::from_millis(200)));
        // Refilling never exceeds capacity.
        let later = t0 + Duration::from_secs(10);
        for _ in 0..5 {
            assert!(rl.try_acquire_at(&a, None, later));
        }
        assert!(!rl.try_acquire_at(&a, None, later));
    }

    #[test]
    fn accounts_are_independent() {
        let rl = limiter(true, 1, 0);
        let t0 = Instant::now();
        assert!(rl.try_acquire_at(&fa("A0010000001"), None, t0));
        assert!(!rl.try_acquire_at(&fa("A0010000001"), None, t0));
        assert!(rl.try_acquire_at(&fa("B0010000002"), None, t0));
        assert_eq!(rl.tracked_accounts(), 2);
    }

    #[test]
    fn override_and_explicit_burst() {
        let rl = limiter(true, 1, 3);
        let a = fa("A0010000001");
        let t0 = Instant::now();
        // Client data sets 100/s, while capacity remains fixed at burst = 3.
        for _ in 0..3 {
            assert!(rl.try_acquire_at(&a, Some(100), t0));
        }
        assert!(!rl.try_acquire_at(&a, Some(100), t0));
        assert!(rl.try_acquire_at(&a, Some(100), t0 + Duration::from_millis(10)));
    }

    #[test]
    fn disabled_or_zero_rate_is_unlimited() {
        let a = fa("A0010000001");
        let t0 = Instant::now();
        let off = limiter(false, 1, 0);
        let zero = limiter(true, 0, 0);
        for _ in 0..100 {
            assert!(off.try_acquire_at(&a, None, t0));
            assert!(zero.try_acquire_at(&a, None, t0));
        }
        let rl = limiter(true, 1, 0);
        for _ in 0..100 {
            assert!(rl.try_acquire_at(&a, Some(0), t0));
        }
    }
}
