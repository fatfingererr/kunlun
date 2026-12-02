//! Account-level backoff of password logins (`[login_backoff]`).
//!
//! After `free_failures` consecutive failed password logins of one account, from any source,
//! every further password login of that account waits before its password is checked:
//! `initial_delay_ms`, twice as long after each further failure, at most `max_delay_ms`.
//!
//! - The wait comes before the check and whatever its outcome, so the answer time does not tell
//!   whether the password was right; an attacker who stops waiting learns nothing.
//! - The account is never locked: the right password still logs in after the wait, and a
//!   success clears the count. A count without a new failure for `reset_after_ms` starts again.
//! - Only wrong credentials count ([`AuthError::InvalidCredentials`]); a disabled account with
//!   the right password, a refused DMA credential or an unready service do not.
//! - Counts are kept per account number whether the account exists or not, so the waits do not
//!   tell either. At most [`MAX_ACCOUNTS`] counts are kept: beyond, the expired ones go first,
//!   then the oldest.
//!
//! Source addresses are limited separately by the blocklist of failed logins.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AuthError;
use parking_lot::Mutex;

use crate::config::LoginBackoffConfig;

/// Most accounts with a failure count kept at once.
pub const MAX_ACCOUNTS: usize = 100_000;

#[derive(Debug, Clone, Copy)]
struct Streak {
    failures: u32,
    last: Instant,
}

/// Failure counts of password logins per account.
#[derive(Debug)]
pub struct LoginBackoff {
    cfg: LoginBackoffConfig,
    accounts: Mutex<HashMap<FullAccount, Streak>>,
}

impl LoginBackoff {
    /// Backoff with the settings of `[login_backoff]`.
    pub fn new(cfg: &LoginBackoffConfig) -> Self {
        Self {
            cfg: cfg.clone(),
            accounts: Mutex::new(HashMap::new()),
        }
    }

    fn reset_after(&self) -> Duration {
        Duration::from_millis(self.cfg.reset_after_ms)
    }

    fn live(&self, s: &Streak, now: Instant) -> bool {
        now.saturating_duration_since(s.last) < self.reset_after()
    }

    /// How long a password login of `account` waits at `now` before its password is checked.
    pub fn delay(&self, account: &FullAccount, now: Instant) -> Duration {
        if !self.cfg.enabled {
            return Duration::ZERO;
        }
        let failures = match self.accounts.lock().get(account) {
            Some(s) if self.live(s, now) => s.failures,
            _ => 0,
        };
        if failures < self.cfg.free_failures {
            return Duration::ZERO;
        }
        let doublings = (failures - self.cfg.free_failures).min(32);
        let ms = self
            .cfg
            .initial_delay_ms
            .saturating_mul(1u64 << doublings)
            .min(self.cfg.max_delay_ms);
        Duration::from_millis(ms)
    }

    /// Records the outcome of a checked password login of `account` at `now`.
    pub fn record(&self, account: &FullAccount, outcome: &Result<(), AuthError>, now: Instant) {
        if !self.cfg.enabled {
            return;
        }
        match outcome {
            Ok(()) => {
                self.accounts.lock().remove(account);
            }
            Err(AuthError::InvalidCredentials) => {
                let mut g = self.accounts.lock();
                if g.len() >= MAX_ACCOUNTS && !g.contains_key(account) {
                    g.retain(|_, s| now.saturating_duration_since(s.last) < self.reset_after());
                    if g.len() >= MAX_ACCOUNTS {
                        if let Some(oldest) = g.iter().min_by_key(|(_, s)| s.last).map(|(a, _)| *a) {
                            g.remove(&oldest);
                        }
                    }
                }
                let s = g.entry(*account).or_insert(Streak { failures: 0, last: now });
                if !self.live(s, now) {
                    s.failures = 0;
                }
                s.failures = s.failures.saturating_add(1);
                s.last = now;
            }
            Err(_) => {}
        }
    }

    /// Accounts with a failure count kept.
    pub fn len(&self) -> usize {
        self.accounts.lock().len()
    }

    /// Whether no failure count is kept.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(enabled: bool) -> LoginBackoffConfig {
        LoginBackoffConfig {
            enabled,
            free_failures: 2,
            initial_delay_ms: 100,
            max_delay_ms: 500,
            reset_after_ms: 60_000,
        }
    }

    fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    const FAILED: Result<(), AuthError> = Err(AuthError::InvalidCredentials);

    #[test]
    fn waits_start_after_the_free_failures_and_double_up_to_the_maximum() {
        let b = LoginBackoff::new(&cfg(true));
        let a = fa("A0010000001");
        let t = Instant::now();
        let mut waits = Vec::new();
        for i in 0..7 {
            waits.push(b.delay(&a, t).as_millis());
            b.record(&a, &FAILED, t + Duration::from_millis(i));
        }
        assert_eq!(waits, [0, 0, 100, 200, 400, 500, 500]);
        // Another account is not slowed.
        assert_eq!(b.delay(&fa("A0010000002"), t), Duration::ZERO);
        // The right password logs in (after the wait) and clears the count.
        b.record(&a, &Ok(()), t);
        assert_eq!(b.delay(&a, t), Duration::ZERO);
        assert!(b.is_empty());
    }

    #[test]
    fn only_wrong_credentials_count_and_unknown_accounts_count_alike() {
        let b = LoginBackoff::new(&cfg(true));
        let known = fa("A0010000001");
        let unknown = fa("Z9990000009");
        let t = Instant::now();
        for e in [
            AuthError::AccountDisabled,
            AuthError::NotReady,
            AuthError::DmaNotPermitted,
            AuthError::Backend("x".into()),
        ] {
            b.record(&known, &Err(e), t);
        }
        assert!(b.is_empty());
        for _ in 0..3 {
            b.record(&known, &FAILED, t);
            b.record(&unknown, &FAILED, t);
        }
        assert_eq!(b.delay(&known, t), b.delay(&unknown, t));
        assert_eq!(b.delay(&unknown, t), Duration::from_millis(200));
    }

    #[test]
    fn an_idle_count_starts_again_and_off_never_waits() {
        let b = LoginBackoff::new(&cfg(true));
        let a = fa("A0010000001");
        let t = Instant::now();
        for _ in 0..4 {
            b.record(&a, &FAILED, t);
        }
        assert!(b.delay(&a, t) > Duration::ZERO);
        let later = t + Duration::from_millis(60_000);
        assert_eq!(b.delay(&a, later), Duration::ZERO);
        b.record(&a, &FAILED, later);
        assert_eq!(b.delay(&a, later), Duration::ZERO, "one failure of a new count");

        let off = LoginBackoff::new(&cfg(false));
        for _ in 0..10 {
            off.record(&a, &FAILED, t);
        }
        assert_eq!(off.delay(&a, t), Duration::ZERO);
        assert!(off.is_empty());
    }

    #[test]
    fn the_counts_stay_bounded() {
        let b = LoginBackoff::new(&cfg(true));
        let t = Instant::now();
        for i in 0..(MAX_ACCOUNTS as u64 + 5) {
            let a: FullAccount = format!("A001{i:07}").parse().unwrap();
            b.record(&a, &FAILED, t);
        }
        assert!(b.len() <= MAX_ACCOUNTS, "{}", b.len());
    }
}
