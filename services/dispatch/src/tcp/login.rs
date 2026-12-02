//! Shared login: the first frame must be Login, with authentication selected by source.
//!
//! | Source | Credentials | Verification |
//! |---|---|---|
//! | Relay (Internet through gateway) | full_account + password | [`Authenticator`] (Argon2) |
//! | DMA (direct) | full_account + user_id + API-key signature | [`DmaAccessList`] (source IP, user_id, clock skew, HMAC) |
//!
//! Each session binds to one full_account. Unknown accounts, wrong passwords, and bad signatures
//! return the same rejection code to prevent account enumeration; a disabled account is reported
//! (2201) only to the right password or a valid signature. A password login first waits for the
//! account's backoff ([`LoginBackoff`]) and records its outcome there.

use std::net::IpAddr;
use std::time::Instant;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::{Authenticator, DmaAccessList};
use kunlun_common::error::RejectCode;
use kunlun_common::ip_defense::FailureKind;
use kunlun_common::wire::client::{Credential, Login, MsgType, RawFrame, Upstream};
use kunlun_common::wire::link::SessionOrigin;
use tracing::debug;

use crate::login_backoff::LoginBackoff;
use crate::metrics::Metrics;

/// Successful login result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOk {
    /// Bound account.
    pub full_account: FullAccount,
    /// DMA user ID, or an empty string for Internet clients.
    pub user_id: String,
    /// Per-second order limit from client data.
    pub rate_limit_per_sec: Option<u32>,
}

/// Failed login result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginFailure {
    /// Rejection code sent to the client.
    pub code: RejectCode,
    /// Account in the Login message; `None` when undecodable, in which case disconnect without a login response.
    pub full_account: Option<FullAccount>,
    /// Description.
    pub text: String,
    /// Failure category counted toward the blocklist.
    pub failure: FailureKind,
}

impl LoginFailure {
    fn new(code: RejectCode, full_account: Option<FullAccount>, text: impl Into<String>, failure: FailureKind) -> Self {
        Self {
            code,
            full_account,
            text: text.into(),
            failure,
        }
    }
}

/// Login checks shared by every connection.
#[derive(Clone, Copy)]
pub struct Verifiers<'a> {
    /// Password logins (relay).
    pub auth: &'a dyn Authenticator,
    /// DMA logins.
    pub dma_acl: &'a dyn DmaAccessList,
    /// Account-level backoff of password logins.
    pub backoff: &'a LoginBackoff,
    /// Counters (`login_delayed`).
    pub metrics: &'a Metrics,
}

/// Authenticate the first frame; a password login waits for the account's backoff and records
/// its outcome there.
pub async fn authenticate(
    v: Verifiers<'_>,
    origin: SessionOrigin,
    peer_ip: IpAddr,
    now_ms: u64,
    frame: &RawFrame,
) -> Result<LoginOk, LoginFailure> {
    let login = decode_login(frame)?;
    match origin {
        SessionOrigin::Relay => verify_password(v, &login).await,
        SessionOrigin::Dma => crate::dma_login::verify(v.dma_acl, peer_ip, &login, now_ms).await,
    }
}

/// Decode the first frame as Login.
pub fn decode_login(frame: &RawFrame) -> Result<Login, LoginFailure> {
    if frame.msg_type != MsgType::Login.as_u8() {
        return Err(LoginFailure::new(
            RejectCode::NotLoggedIn,
            None,
            format!("first frame must be Login, got 0x{:02X}", frame.msg_type),
            FailureKind::BadFrame,
        ));
    }
    match Upstream::from_raw(frame) {
        Ok(Upstream::Login(l)) => Ok(l),
        Ok(other) => Err(LoginFailure::new(
            RejectCode::NotLoggedIn,
            None,
            format!("first frame must be Login, got {:?}", other.msg_type()),
            FailureKind::BadFrame,
        )),
        Err(e) => {
            // Extract the account even from malformed input when possible so the client can receive a login response.
            let fa = frame.payload.get(1..12).and_then(|b| FullAccount::from_wire(b).ok());
            Err(LoginFailure::new(
                e.reject_code(),
                fa,
                format!("malformed login: {e}"),
                FailureKind::ProtocolAbuse,
            ))
        }
    }
}

async fn verify_password(v: Verifiers<'_>, login: &Login) -> Result<LoginOk, LoginFailure> {
    let fa = login.full_account;
    let Credential::Password(password) = &login.credential else {
        return Err(LoginFailure::new(
            RejectCode::LoginFailed,
            Some(fa),
            "Internet login requires a password",
            FailureKind::LoginFail,
        ));
    };
    let wait = v.backoff.delay(&fa, Instant::now());
    if !wait.is_zero() {
        v.metrics.inc(&v.metrics.login_delayed);
        debug!("dispatch.login: backoff account={fa} wait_ms={}", wait.as_millis());
        tokio::time::sleep(wait).await;
    }
    let outcome = v.auth.authenticate(&fa, password).await;
    v.backoff.record(&fa, &outcome, Instant::now());
    outcome.map_err(|e| LoginFailure::new(e.reject_code(), Some(fa), e.to_string(), FailureKind::LoginFail))?;
    Ok(LoginOk {
        full_account: fa,
        user_id: String::new(),
        rate_limit_per_sec: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use kunlun_common::customer::{hash_password_with, FileClientRepository};

    use crate::config::LoginBackoffConfig;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn repo() -> FileClientRepository {
        let params = argon2::Params::new(8, 1, 1, None).unwrap();
        let hash = hash_password_with("secret-pw", params).unwrap();
        FileClientRepository::from_toml_str(&format!(
            r#"
[[client]]
full_account = "A0010000001"
status = "active"
markets = ["fx"]
password_hash = "{hash}"

[[client]]
full_account = "A0010000002"
status = "suspended"
markets = ["fx"]
password_hash = "{hash}"
"#
        ))
        .unwrap()
    }

    fn login_of(account: &str, cred: Credential) -> RawFrame {
        let up = Upstream::Login(Login {
            full_account: account.parse().unwrap(),
            credential: cred,
        });
        RawFrame {
            msg_type: 0x01,
            payload: Bytes::from(up.encode_payload().unwrap()),
        }
    }

    fn login_frame(cred: Credential) -> RawFrame {
        login_of("A0010000001", cred)
    }

    fn password(pw: &str) -> Credential {
        Credential::Password(pw.into())
    }

    struct Setup {
        repo: FileClientRepository,
        backoff: LoginBackoff,
        metrics: Metrics,
    }

    impl Setup {
        fn new(backoff: LoginBackoffConfig) -> Self {
            Self {
                repo: repo(),
                backoff: LoginBackoff::new(&backoff),
                metrics: Metrics::default(),
            }
        }

        fn v(&self) -> Verifiers<'_> {
            Verifiers {
                auth: &self.repo,
                dma_acl: &self.repo,
                backoff: &self.backoff,
                metrics: &self.metrics,
            }
        }

        async fn relay(&self, frame: &RawFrame) -> Result<LoginOk, LoginFailure> {
            authenticate(self.v(), SessionOrigin::Relay, "127.0.0.1".parse().unwrap(), 0, frame).await
        }
    }

    #[tokio::test]
    async fn relay_password_login() {
        let s = Setup::new(LoginBackoffConfig::default());
        let ok = s.relay(&login_frame(password("secret-pw"))).await;
        assert_eq!(ok.unwrap().full_account, fa());

        let bad = s.relay(&login_frame(password("nope"))).await;
        let bad = bad.unwrap_err();
        assert_eq!(bad.code, RejectCode::LoginFailed);
        assert_eq!(bad.full_account, Some(fa()));

        // Relay does not accept API keys.
        let api = Credential::ApiKey {
            user_id: "u1".into(),
            ts_ms: 1,
            signature: [0; 32],
        };
        let e = s.relay(&login_frame(api)).await.unwrap_err();
        assert_eq!(e.code, RejectCode::LoginFailed);
    }

    #[tokio::test]
    async fn unknown_and_disabled_accounts_look_alike_until_the_password_is_right() {
        let s = Setup::new(LoginBackoffConfig::default());
        let unknown = s
            .relay(&login_of("Z9990000009", password("secret-pw")))
            .await
            .unwrap_err();
        let wrong = s.relay(&login_of("A0010000001", password("nope"))).await.unwrap_err();
        let disabled_wrong = s.relay(&login_of("A0010000002", password("nope"))).await.unwrap_err();
        assert_eq!(
            (unknown.code, wrong.code, disabled_wrong.code),
            (
                RejectCode::LoginFailed,
                RejectCode::LoginFailed,
                RejectCode::LoginFailed
            )
        );
        assert_eq!(
            (unknown.text.as_str(), disabled_wrong.text.as_str()),
            (wrong.text.as_str(), wrong.text.as_str()),
            "the same text too"
        );
        let disabled_right = s
            .relay(&login_of("A0010000002", password("secret-pw")))
            .await
            .unwrap_err();
        assert_eq!(
            disabled_right.code,
            RejectCode::AccountDisabled,
            "2201 only with the right password"
        );
        assert_eq!(RejectCode::AccountDisabled.as_u16(), 2201);
    }

    #[tokio::test]
    async fn repeated_failures_delay_the_next_logins_of_the_account_without_locking_it() {
        let s = Setup::new(LoginBackoffConfig {
            enabled: true,
            free_failures: 2,
            initial_delay_ms: 300,
            max_delay_ms: 1_200,
            reset_after_ms: 600_000,
        });
        for _ in 0..2 {
            assert!(s.relay(&login_frame(password("nope"))).await.is_err());
        }
        assert_eq!(
            s.metrics.login_delayed.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "the free failures wait nothing"
        );
        // The third login waits 300 ms before its check, the fourth 600 ms; the right password
        // still logs in.
        let t = tokio::time::Instant::now();
        assert!(s.relay(&login_frame(password("nope"))).await.is_err());
        assert!(
            t.elapsed() >= std::time::Duration::from_millis(300),
            "{:?}",
            t.elapsed()
        );
        let t = tokio::time::Instant::now();
        assert_eq!(
            s.relay(&login_frame(password("secret-pw"))).await.unwrap().full_account,
            fa()
        );
        assert!(
            t.elapsed() >= std::time::Duration::from_millis(600),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(s.metrics.login_delayed.load(std::sync::atomic::Ordering::Relaxed), 2);
        // The success cleared the count; another account was never slowed.
        let t = tokio::time::Instant::now();
        assert!(s.relay(&login_frame(password("nope"))).await.is_err());
        assert!(s.relay(&login_of("A0010000002", password("nope"))).await.is_err());
        assert!(t.elapsed() < std::time::Duration::from_millis(300), "{:?}", t.elapsed());
    }

    #[test]
    fn first_frame_must_be_login() {
        let f = RawFrame {
            msg_type: 0x10,
            payload: Bytes::new(),
        };
        let e = decode_login(&f).unwrap_err();
        assert_eq!(e.code, RejectCode::NotLoggedIn);
        assert_eq!(e.full_account, None);
        assert_eq!(e.failure, FailureKind::BadFrame);

        // A truncated Login may still contain the account.
        let mut payload = vec![1u8];
        payload.extend_from_slice(b"A0010000001");
        let f = RawFrame {
            msg_type: 0x01,
            payload: Bytes::from(payload),
        };
        let e = decode_login(&f).unwrap_err();
        assert_eq!(e.full_account, Some(fa()));
    }
}
