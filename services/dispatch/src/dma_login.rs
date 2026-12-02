//! DMA login: source IP, full_account, user_id triple plus API key HMAC.
//!
//! - At accept time, [`DmaIpGate`] blocks sources that are not on any DMA allowlist;
//!   rejected connections never get a single byte read.
//! - Login is verified by [`DmaAccessList::verify`]: the account exists and is active -> has
//!   DMA settings -> the source IP is on that account's allowlist -> user_id matches ->
//!   timestamp skew is within bounds -> constant-time comparison of the signature
//!   `HMAC-SHA256(api_secret, "{full_account}|{user_id}|{ts_ms}")`.
//! - On success, the per-second order rate limit from the client record is returned for
//!   the rate limiter.

use std::net::IpAddr;

use kunlun_common::customer::{AuthError, ClientRepository, DmaAccessList, DmaLogin, IpRule};
use kunlun_common::error::RejectCode;
use kunlun_common::ip_defense::FailureKind;
use kunlun_common::wire::client::{Credential, Login};

use crate::tcp::login::{LoginFailure, LoginOk};

/// DMA source gate at accept time: the union of all accounts' DMA allowed addresses. The
/// directory replaces the rules with every applied publication.
#[derive(Debug, Default)]
pub struct DmaIpGate {
    rules: std::sync::RwLock<Vec<IpRule>>,
}

fn rules_of(repo: &dyn ClientRepository) -> Vec<IpRule> {
    let mut rules: Vec<IpRule> = Vec::new();
    for rec in repo.all() {
        if let Some(dma) = &rec.dma {
            for r in &dma.allowed_ips {
                if !rules.contains(r) {
                    rules.push(*r);
                }
            }
        }
    }
    rules
}

impl DmaIpGate {
    /// Build from the client repository.
    pub fn from_repository(repo: &dyn ClientRepository) -> Self {
        Self::from_rules(rules_of(repo))
    }

    /// Build directly from rules.
    pub fn from_rules(rules: Vec<IpRule>) -> Self {
        Self {
            rules: std::sync::RwLock::new(rules),
        }
    }

    /// Replaces the rules with those of `repo`.
    pub fn replace_from(&self, repo: &dyn ClientRepository) {
        *self.rules.write().unwrap_or_else(|p| p.into_inner()) = rules_of(repo);
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Vec<IpRule>> {
        self.rules.read().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether the source could belong to some DMA client.
    pub fn allows(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.read().iter().any(|r| r.matches(ip))
    }

    /// Number of rules.
    pub fn len(&self) -> usize {
        self.read().len()
    }

    /// Whether there are no rules at all (the DMA entry point will reject all connections).
    pub fn is_empty(&self) -> bool {
        self.read().is_empty()
    }
}

/// Verify a DMA login.
pub async fn verify(
    acl: &dyn DmaAccessList,
    peer_ip: IpAddr,
    login: &Login,
    now_ms: u64,
) -> Result<LoginOk, LoginFailure> {
    let fa = login.full_account;
    let Credential::ApiKey {
        user_id,
        ts_ms,
        signature,
    } = &login.credential
    else {
        return Err(LoginFailure {
            code: RejectCode::LoginFailed,
            full_account: Some(fa),
            text: "DMA login must use an API key signature".into(),
            failure: FailureKind::LoginFail,
        });
    };
    let req = DmaLogin {
        full_account: fa,
        user_id: user_id.clone(),
        ts_ms: *ts_ms,
        signature: *signature,
    };
    match acl.verify(peer_ip.to_canonical(), &req, now_ms).await {
        Ok(grant) => Ok(LoginOk {
            full_account: grant.full_account,
            user_id: grant.user_id,
            rate_limit_per_sec: grant.rate_limit_per_sec,
        }),
        Err(e) => {
            let failure = match e {
                AuthError::TimestampSkew { .. } => FailureKind::ProtocolAbuse,
                _ => FailureKind::LoginFail,
            };
            Err(LoginFailure {
                code: e.reject_code(),
                full_account: Some(fa),
                text: e.to_string(),
                failure,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::customer::{dma_signature, FileClientRepository};

    const SECRET_HEX: &str = "6b756e6c756e2d746573742d736563726574";

    fn repo() -> FileClientRepository {
        FileClientRepository::from_toml_str(&format!(
            r#"
[settings]
dma_max_clock_skew_ms = 5000

[[client]]
full_account = "A0010000001"
status = "active"
markets = ["fx", "cna"]
[client.dma]
user_id = "dma01"
api_secret = "{SECRET_HEX}"
allowed_ips = ["127.0.0.1", "198.51.100.0/24"]
rate_limit_per_sec = 7

[[client]]
full_account = "B0010000002"
status = "suspended"
[client.dma]
user_id = "dma02"
api_secret = "{SECRET_HEX}"
allowed_ips = ["127.0.0.1"]
"#
        ))
        .unwrap()
    }

    fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    fn login(account: &str, user: &str, ts: u64, secret: &[u8]) -> Login {
        let f = fa(account);
        Login {
            full_account: f,
            credential: Credential::ApiKey {
                user_id: user.into(),
                ts_ms: ts,
                signature: dma_signature(secret, &f, user, ts),
            },
        }
    }

    fn secret() -> Vec<u8> {
        hex_decode(SECRET_HEX)
    }

    fn hex_decode(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn valid_signature_passes_with_rate() {
        let r = repo();
        let now = 1_700_000_000_000;
        let ok = verify(
            &r,
            "127.0.0.1".parse().unwrap(),
            &login("A0010000001", "dma01", now, &secret()),
            now,
        )
        .await
        .unwrap();
        assert_eq!(ok.full_account, fa("A0010000001"));
        assert_eq!(ok.user_id, "dma01");
        assert_eq!(ok.rate_limit_per_sec, Some(7));
        // subnet allowed
        assert!(verify(
            &r,
            "198.51.100.23".parse().unwrap(),
            &login("A0010000001", "dma01", now, &secret()),
            now
        )
        .await
        .is_ok());
    }

    #[tokio::test]
    async fn bad_signature_user_ip_skew_status() {
        let r = repo();
        let now = 1_700_000_000_000;
        let ip: IpAddr = "127.0.0.1".parse().unwrap();

        let e = verify(&r, ip, &login("A0010000001", "dma01", now, b"wrong-secret"), now)
            .await
            .unwrap_err();
        assert_eq!(e.code, RejectCode::LoginFailed);

        let e = verify(&r, ip, &login("A0010000001", "other", now, &secret()), now)
            .await
            .unwrap_err();
        assert_eq!(e.code, RejectCode::LoginFailed);

        let e = verify(
            &r,
            "192.0.2.1".parse().unwrap(),
            &login("A0010000001", "dma01", now, &secret()),
            now,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, RejectCode::DmaNotPermitted);

        let e = verify(&r, ip, &login("A0010000001", "dma01", now - 60_000, &secret()), now)
            .await
            .unwrap_err();
        assert_eq!(e.code, RejectCode::LoginTimestampSkew);
        assert_eq!(e.failure, FailureKind::ProtocolAbuse);

        let e = verify(&r, ip, &login("B0010000002", "dma02", now, &secret()), now)
            .await
            .unwrap_err();
        assert_eq!(e.code, RejectCode::AccountDisabled);

        let e = verify(&r, ip, &login("C0010000003", "dma03", now, &secret()), now)
            .await
            .unwrap_err();
        assert_eq!(e.code, RejectCode::LoginFailed);

        // password credentials cannot use DMA
        let pw = Login {
            full_account: fa("A0010000001"),
            credential: Credential::Password("x".into()),
        };
        assert_eq!(
            verify(&r, ip, &pw, now).await.unwrap_err().code,
            RejectCode::LoginFailed
        );
    }

    #[test]
    fn ip_gate_is_union_of_dma_rules() {
        let gate = DmaIpGate::from_repository(&repo());
        assert_eq!(gate.len(), 2);
        assert!(gate.allows("127.0.0.1".parse().unwrap()));
        assert!(gate.allows("198.51.100.204".parse().unwrap()));
        assert!(gate.allows("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!gate.allows("192.0.2.1".parse().unwrap()));
        assert!(DmaIpGate::default().is_empty());
    }
}
