//! Passwords, login locks and resume tokens of manager-app users.
//!
//! - Passwords are argon2id PHC strings; hashing and verifying run on blocking threads (they
//!   take tens of milliseconds by design). A username that does not exist is verified against a
//!   dummy hash, so the answer time does not tell whether it exists.
//! - [`LoginGuard`]: failed password logins are counted per username and source address (the
//!   client address of the gateway's relay header, or the loopback peer of a direct connection).
//!   `[manager] max_failed_logins` failures of one username from one address lock that username
//!   for that address for `[manager] lockout_ms`; the same username from another address still
//!   logs in, so nobody can lock a user out from elsewhere. Each address also backs off on its
//!   own: after `[manager] source_backoff_after` failures from it, whatever the usernames, it
//!   waits `[manager] source_backoff_ms` before its next attempt is checked, twice as long after
//!   each further failure, at most `lockout_ms`. A lock or a wait is checked before the
//!   password, so a locked or waiting address learns nothing about it. A count without a new
//!   failure for `lockout_ms` starts again. Failures and locks are kept in memory only: they are
//!   not written to the database, so they keep working while kunlun-data is down and start afresh
//!   when kunlun-system restarts. The guard also remembers each user's last login.
//! - [`ResumeTokens`]: every login issues a token that logs the same user in again without the
//!   password. It stays valid while its session's connection is open and for
//!   `[manager] resume_token_ttl_ms` after it closed; it can be used once (the new session gets a
//!   new token). Only its SHA-256 is kept.
//! - One-time passwords ([`temp_password`]): 16 characters of an alphabet without look-alike
//!   characters, from the OS random generator.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use argon2::password_hash::SaltString;
use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher as _, PasswordVerifier, Version};
use kunlun_common::manager::{ManagerError, ManagerErrorCode, Secret};
use password_hash::rand_core::OsRng;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::{Rng, RngExt};
use sha2::{Digest, Sha256};

/// Characters of one-time passwords: no `0/O`, `1/l/I`.
const TEMP_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz23456789";
/// Length of one-time passwords.
const TEMP_LEN: usize = 16;

/// A fresh one-time password.
pub fn temp_password() -> Secret {
    let mut rng = UnwrapErr(SysRng);
    Secret::new(
        (0..TEMP_LEN)
            .map(|_| char::from(TEMP_ALPHABET[rng.random_range(0..TEMP_ALPHABET.len())]))
            .collect::<String>(),
    )
}

/// Creates and checks password hashes.
#[derive(Debug, Clone)]
pub struct Passwords {
    params: Params,
    dummy: String,
}

impl Passwords {
    /// Hashes with `memory_kib` and `iterations` (one lane).
    pub fn new(memory_kib: u32, iterations: u32) -> Result<Self, String> {
        let params = Params::new(memory_kib, iterations, 1, None).map_err(|e| e.to_string())?;
        let dummy = hash_with(&params, "kunlun-system dummy password")?;
        Ok(Self { params, dummy })
    }

    /// Argon2id hash of `password`.
    pub async fn hash(&self, password: &Secret) -> Result<String, ManagerError> {
        let params = self.params.clone();
        let pw = password.expose().to_string();
        tokio::task::spawn_blocking(move || hash_with(&params, &pw))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r)
            .map_err(|e| ManagerError::from_code(9000, format!("password hashing failed: {e}")))
    }

    /// Whether `password` matches `hash`; `None` checks against the dummy hash and is `false`.
    pub async fn verify(&self, hash: Option<String>, password: &Secret) -> bool {
        let real = hash.is_some();
        let hash = hash.unwrap_or_else(|| self.dummy.clone());
        let pw = password.expose().to_string();
        let ok = tokio::task::spawn_blocking(move || verify(&hash, &pw))
            .await
            .unwrap_or(false);
        ok && real
    }
}

fn hash_with(params: &Params, password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone())
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

fn verify(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
}

/// The E2200 of a refused login.
pub fn login_failed(reason: &str, message: &str) -> ManagerError {
    ManagerError::from_code(2200, message).with_reason(reason)
}

/// Most username-and-address pairs, and most addresses, the guard keeps; beyond, the entries no
/// longer locked or counting go first, then the oldest.
const MAX_TRACKED: usize = 50_000;

/// How failed password logins are answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginPolicy {
    /// Failures of one username from one address that lock the pair.
    pub max_failures: u32,
    /// How long a pair stays locked; also the longest wait of an address and how long a count
    /// without a new failure lasts.
    pub lockout_us: i64,
    /// Failures from one address (any usernames) after which it waits between attempts; 0 never.
    pub source_backoff_after: u32,
    /// The first wait of an address; doubled by each further failure, at most `lockout_us`.
    pub source_backoff_us: i64,
}

#[derive(Debug, Default, Clone, Copy)]
struct Failures {
    count: u32,
    last_us: i64,
    locked_until_us: Option<i64>,
}

impl Failures {
    /// Whether the entry still matters at `now_us` (locked, or counting).
    fn live(&self, now_us: i64, lockout_us: i64) -> bool {
        self.locked_until_us.is_some_and(|t| t > now_us) || now_us.saturating_sub(self.last_us) < lockout_us
    }
}

#[derive(Debug, Default)]
struct GuardState {
    /// By lower-case username and source address.
    pairs: HashMap<(String, IpAddr), Failures>,
    /// By source address; `locked_until_us` is the end of the address's wait.
    sources: HashMap<IpAddr, Failures>,
}

/// Room for one more key in `map`: the entries that no longer matter go first, then the oldest.
fn make_room<K: Clone + Eq + std::hash::Hash>(map: &mut HashMap<K, Failures>, key: &K, now_us: i64, lockout_us: i64) {
    if map.len() < MAX_TRACKED || map.contains_key(key) {
        return;
    }
    map.retain(|_, f| f.live(now_us, lockout_us));
    if map.len() >= MAX_TRACKED {
        if let Some(oldest) = map.iter().min_by_key(|(_, f)| f.last_us).map(|(k, _)| k.clone()) {
            map.remove(&oldest);
        }
    }
}

/// Failed logins, locks and last logins, in memory.
#[derive(Debug)]
pub struct LoginGuard {
    policy: LoginPolicy,
    state: Mutex<GuardState>,
    last_login: Mutex<HashMap<u64, i64>>,
}

impl LoginGuard {
    /// A guard answering failures by `policy`.
    pub fn new(policy: LoginPolicy) -> Self {
        Self {
            policy,
            state: Mutex::new(GuardState::default()),
            last_login: Mutex::new(HashMap::new()),
        }
    }

    fn key(username: &str, source: IpAddr) -> (String, IpAddr) {
        (username.to_ascii_lowercase(), source.to_canonical())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, GuardState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// When the username's latest lock ends, if it is locked for any address at `now_us`.
    pub fn locked_until(&self, username: &str, now_us: i64) -> Option<i64> {
        let name = username.to_ascii_lowercase();
        self.state()
            .pairs
            .iter()
            .filter(|((n, _), _)| *n == name)
            .filter_map(|(_, f)| f.locked_until_us)
            .filter(|t| *t > now_us)
            .max()
    }

    /// The error of a login of `username` from `source` at `now_us` when the pair is locked or
    /// the address must still wait.
    pub fn check(&self, username: &str, source: IpAddr, now_us: i64) -> Result<(), ManagerError> {
        let key = Self::key(username, source);
        let g = self.state();
        if let Some(until) = g
            .pairs
            .get(&key)
            .and_then(|f| f.locked_until_us)
            .filter(|t| *t > now_us)
        {
            let wait = u64::try_from((until - now_us) / 1_000).unwrap_or(0);
            return Err(login_failed("locked", "too many failed logins; the username is locked")
                .with_retry_after_ms(wait)
                .with_since_us(until - self.policy.lockout_us));
        }
        if let Some(until) = g
            .sources
            .get(&key.1)
            .and_then(|f| f.locked_until_us)
            .filter(|t| *t > now_us)
        {
            let wait = u64::try_from((until - now_us) / 1_000).unwrap_or(0).max(1);
            return Err(
                login_failed("locked", "too many failed logins from this address; try again later")
                    .with_retry_after_ms(wait),
            );
        }
        Ok(())
    }

    /// Records a failure of `username` from `source`; returns the lock end when this failure
    /// locked the pair.
    pub fn fail(&self, username: &str, source: IpAddr, now_us: i64) -> Option<i64> {
        let p = self.policy;
        let key = Self::key(username, source);
        let ip = key.1;
        let mut g = self.state();
        make_room(&mut g.pairs, &key, now_us, p.lockout_us);
        let f = g.pairs.entry(key).or_default();
        if !f.live(now_us, p.lockout_us) || f.locked_until_us.is_some_and(|t| t <= now_us) {
            *f = Failures::default();
        }
        f.count += 1;
        f.last_us = now_us;
        let locked = if f.count >= p.max_failures {
            f.count = 0;
            let until = now_us.saturating_add(p.lockout_us);
            f.locked_until_us = Some(until);
            Some(until)
        } else {
            None
        };
        if p.source_backoff_after > 0 {
            make_room(&mut g.sources, &ip, now_us, p.lockout_us);
            let s = g.sources.entry(ip).or_default();
            if !s.live(now_us, p.lockout_us) {
                *s = Failures::default();
            }
            s.count = s.count.saturating_add(1);
            s.last_us = now_us;
            if s.count >= p.source_backoff_after {
                let doublings = (s.count - p.source_backoff_after).min(40);
                let wait = p.source_backoff_us.saturating_mul(1i64 << doublings).min(p.lockout_us);
                s.locked_until_us = Some(now_us.saturating_add(wait));
            }
        }
        locked
    }

    /// Records a successful login of `user_id` as `username` from `source`: the pair's failures
    /// and the address's count are cleared.
    pub fn succeed(&self, username: &str, source: IpAddr, user_id: u64, now_us: i64) {
        let key = Self::key(username, source);
        {
            let mut g = self.state();
            g.sources.remove(&key.1);
            g.pairs.remove(&key);
        }
        self.last_login
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(user_id, now_us);
    }

    /// Lifts every lock of a username (its password was reset or changed), and the waits of the
    /// addresses it failed from.
    pub fn clear(&self, username: &str) {
        let name = username.to_ascii_lowercase();
        let mut g = self.state();
        let sources: Vec<IpAddr> = g.pairs.keys().filter(|(n, _)| *n == name).map(|(_, ip)| *ip).collect();
        g.pairs.retain(|(n, _), _| *n != name);
        for ip in sources {
            g.sources.remove(&ip);
        }
    }

    /// Last login of `user_id` in this process.
    pub fn last_login(&self, user_id: u64) -> Option<i64> {
        self.last_login
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&user_id)
            .copied()
    }
}

#[derive(Debug, Clone)]
struct TokenEntry {
    user_id: u64,
    session_id: u64,
    /// `None` while the session's connection is open.
    expires_us: Option<i64>,
}

/// A redeemed resume token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resumed {
    /// The user.
    pub user_id: u64,
    /// The session the token belonged to (closed by the new login).
    pub old_session: u64,
}

/// Resume tokens by SHA-256.
#[derive(Debug)]
pub struct ResumeTokens {
    ttl_us: i64,
    map: Mutex<HashMap<String, TokenEntry>>,
}

fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

impl ResumeTokens {
    /// Tokens valid for `ttl_us` after their connection closed.
    pub fn new(ttl_us: i64) -> Self {
        Self {
            ttl_us,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// How long a token stays valid after its connection closed.
    pub fn ttl_us(&self) -> i64 {
        self.ttl_us
    }

    /// A new token of `session_id` of `user_id`.
    pub fn issue(&self, user_id: u64, session_id: u64, now_us: i64) -> Secret {
        let mut bytes = [0u8; 32];
        UnwrapErr(SysRng).fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let mut g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        g.retain(|_, e| e.expires_us.is_none_or(|t| t > now_us));
        g.insert(
            digest(&token),
            TokenEntry {
                user_id,
                session_id,
                expires_us: None,
            },
        );
        Secret::new(token)
    }

    /// Uses `token` at `now_us`.
    pub fn redeem(&self, token: &Secret, now_us: i64) -> Option<Resumed> {
        let mut g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        let e = g.remove(&digest(token.expose()))?;
        if e.expires_us.is_some_and(|t| t <= now_us) {
            return None;
        }
        Some(Resumed {
            user_id: e.user_id,
            old_session: e.session_id,
        })
    }

    /// The connection of `session_id` closed at `now_us`: its token now expires.
    pub fn release(&self, session_id: u64, now_us: i64) {
        let mut g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        for e in g
            .values_mut()
            .filter(|e| e.session_id == session_id && e.expires_us.is_none())
        {
            e.expires_us = Some(now_us + self.ttl_us);
        }
    }

    /// Removes the tokens of `session_id` (logout) or, with `user_id`, of every session of the
    /// user (disabled, password reset).
    pub fn revoke(&self, session_id: Option<u64>, user_id: Option<u64>) {
        let mut g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        g.retain(|_, e| !(session_id == Some(e.session_id) || user_id == Some(e.user_id)));
    }
}

/// The E2302 of a user who must change the password first.
pub fn change_required() -> ManagerError {
    ManagerError::new(
        ManagerErrorCode::PasswordChangeRequired,
        "the password must be changed first (session.change_password)",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_verify_and_unknown_users_never_match() {
        let p = Passwords::new(256, 1).unwrap();
        let h = p.hash(&Secret::new("correct horse")).await.unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(p.verify(Some(h.clone()), &Secret::new("correct horse")).await);
        assert!(!p.verify(Some(h), &Secret::new("wrong horse")).await);
        assert!(!p.verify(None, &Secret::new("kunlun-system dummy password")).await);
        assert!(!p.verify(Some("not a hash".into()), &Secret::new("x")).await);
        let t = temp_password();
        assert_eq!(t.expose().len(), TEMP_LEN);
        kunlun_common::manager::check::password_policy(t.expose()).unwrap();
    }

    const A: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 7));
    const B: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 8));

    fn policy(max_failures: u32, lockout_us: i64, source_backoff_after: u32, source_backoff_us: i64) -> LoginPolicy {
        LoginPolicy {
            max_failures,
            lockout_us,
            source_backoff_after,
            source_backoff_us,
        }
    }

    #[test]
    fn failures_lock_then_expire() {
        let g = LoginGuard::new(policy(3, 1_000, 0, 0));
        assert_eq!(g.fail("Mgr01", A, 10), None);
        assert_eq!(g.fail("mgr01", A, 11), None);
        assert_eq!(g.fail("MGR01", A, 12), Some(1_012));
        let e = g.check("mgr01", A, 500).unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref(), e.retry_after_ms),
            (2200, Some("locked"), Some(0))
        );
        assert_eq!(g.locked_until("MGR01", 500), Some(1_012));
        assert!(g.check("mgr01", A, 1_013).is_ok());
        assert_eq!(g.fail("mgr01", A, 1_013), None, "an expired lock starts a new count");
        g.succeed("mgr01", A, 7, 2_000);
        assert_eq!(g.last_login(7), Some(2_000));
        assert_eq!(g.fail("mgr01", A, 2_001), None);
    }

    #[test]
    fn a_lock_holds_only_for_the_address_it_was_earned_from() {
        let g = LoginGuard::new(policy(3, 1_000_000, 0, 0));
        for t in 0..3 {
            g.fail("admin", A, t);
        }
        assert!(g.check("admin", A, 10).is_err(), "the attacker's address is locked");
        assert!(
            g.check("admin", B, 10).is_ok(),
            "the owner logs in from another address"
        );
        // An IPv4-mapped IPv6 address is the same source.
        assert!(g.check("admin", "::ffff:198.51.100.7".parse().unwrap(), 10).is_err());
        g.succeed("admin", B, 1, 20);
        assert!(
            g.check("admin", A, 30).is_err(),
            "a success elsewhere does not lift the attacker's lock"
        );
        assert_eq!(g.locked_until("admin", 30), Some(1_000_002));
        // Changing or resetting the password lifts every lock of the username.
        g.clear("ADMIN");
        assert!(g.check("admin", A, 40).is_ok());
        assert_eq!(g.locked_until("admin", 40), None);
    }

    #[test]
    fn a_count_without_new_failures_starts_again() {
        let g = LoginGuard::new(policy(3, 1_000, 0, 0));
        g.fail("mgr01", A, 0);
        g.fail("mgr01", A, 10);
        assert_eq!(g.fail("mgr01", A, 1_010), None, "the two old failures are forgotten");
        assert_eq!(g.fail("mgr01", A, 1_020), None);
        assert_eq!(g.fail("mgr01", A, 1_030), Some(2_030));
    }

    #[test]
    fn an_address_backs_off_across_usernames_doubling_up_to_the_lockout() {
        let g = LoginGuard::new(policy(5, 100_000, 3, 1_000));
        g.fail("u1", A, 0);
        g.fail("u2", A, 0);
        assert!(g.check("u3", A, 0).is_ok(), "two failures: no wait yet");
        g.fail("u3", A, 0);
        let e = g.check("u4", A, 0).unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref(), e.retry_after_ms),
            (2200, Some("locked"), Some(1)),
            "a 1 ms wait after the third failure"
        );
        assert!(g.check("u4", B, 0).is_ok(), "other addresses do not wait");
        assert!(g.check("u4", A, 1_000).is_ok());
        g.fail("u4", A, 1_000);
        assert!(
            g.check("u5", A, 2_999).is_err() && g.check("u5", A, 3_000).is_ok(),
            "then 2 ms"
        );
        g.fail("u5", A, 3_000);
        assert!(
            g.check("u6", A, 6_999).is_err() && g.check("u6", A, 7_000).is_ok(),
            "then 4 ms"
        );
        for i in 0..20 {
            g.fail("u7", A, 7_000 + i);
        }
        let e = g.check("u8", A, 7_100).unwrap_err();
        assert!(e.retry_after_ms.unwrap() <= 100, "never longer than the lockout: {e:?}");
        // A success from the address ends its wait.
        g.succeed("u8", A, 8, 7_200);
        assert!(g.check("u9", A, 7_200).is_ok());
    }

    #[test]
    fn no_source_backoff_when_switched_off() {
        let g = LoginGuard::new(policy(1_000, 1_000_000, 0, 1_000));
        for i in 0..100 {
            g.fail(&format!("user{i}"), A, i);
        }
        assert!(g.check("other", A, 100).is_ok());
    }

    #[test]
    fn the_guard_keeps_a_bounded_number_of_entries() {
        let g = LoginGuard::new(policy(5, 1_000, 2, 10));
        for i in 0..(MAX_TRACKED as u32 + 10) {
            let ip = IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0000 + i));
            g.fail("admin", ip, i64::from(i));
        }
        let st = g.state();
        assert!(
            st.pairs.len() <= MAX_TRACKED && st.sources.len() <= MAX_TRACKED,
            "{} {}",
            st.pairs.len(),
            st.sources.len()
        );
    }

    #[test]
    fn tokens_live_while_connected_and_for_the_ttl_after() {
        let t = ResumeTokens::new(100);
        let a = t.issue(7, 1, 0);
        let b = t.issue(7, 2, 0);
        assert_eq!(
            t.redeem(&a, 1_000_000),
            Some(Resumed {
                user_id: 7,
                old_session: 1
            }),
            "an open session's token does not expire"
        );
        assert_eq!(t.redeem(&a, 1_000_000), None, "a token is used once");
        t.release(2, 50);
        assert_eq!(t.redeem(&b.clone(), 151), None);
        let c = t.issue(8, 3, 0);
        t.release(3, 50);
        assert!(t.redeem(&c, 149).is_some());
        let d = t.issue(9, 4, 0);
        t.revoke(None, Some(9));
        assert!(t.redeem(&d, 0).is_none());
        assert!(t.redeem(&Secret::new("unknown"), 0).is_none());
    }
}
