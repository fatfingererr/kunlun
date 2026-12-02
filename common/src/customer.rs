//! Client records, login authentication, and DMA access lists: interfaces and file-backed implementations.
//!
//! | Interface | Purpose | Consumers |
//! |---|---|---|
//! | [`ClientRepository`] | Look up account status, market access, and DMA settings by `FullAccount` | account, dispatch |
//! | [`Authenticator`] | Authenticate Internet clients with account and password (Argon2 hash) | dispatch relay login |
//! | [`DmaAccessList`] | Authenticate DMA clients by source IP, user ID, and API key signature | dispatch DMA login |
//!
//! File-backed [`FileClientRepository`] reads `clients.toml` and implements all three
//! interfaces, so callers need no changes if it is replaced by a database.
//! [`SwappableClients`] implements them too over records replaced as a whole while in use (the
//! directory publications of kunlun-system, [`crate::directory`]).
//! `AllowAll` (the `dev-stub` feature) accepts every login for local development only.
//!
//! ```toml
//! [settings]
//! dma_max_clock_skew_ms = 30000
//!
//! [[client]]
//! full_account = "A0010000001"
//! status = "active"                 # active | suspended | closed
//! markets = ["fx", "cna"]
//! password_hash = "${KUNLUN_CLIENT_A0010000001_PASSWORD_HASH}"   # argon2id PHC string
//! name = "Sample account"
//!
//! [client.dma]
//! user_id = "dma01"
//! api_secret = "${KUNLUN_DMA_A0010000001_API_SECRET}"           # hex-encoded HMAC key
//! allowed_ips = ["127.0.0.1", "${KUNLUN_DMA_CLIENT_IP:-127.0.0.1}"]
//! rate_limit_per_sec = 50
//! ```
//!
//! Secrets are not stored in the file: [`FileClientRepository::load`] reads it through
//! [`crate::config::read_config_file`], which fills the `${...}` references from the
//! process environment or the local `.env` file. `kunlun-secret hash-password` and
//! `kunlun-secret dma-secret` generate the values.
//!
//! DMA signature: `HMAC-SHA256(api_secret, "{full_account}|{user_id}|{ts_ms}")`;
//! see [`dma_signature`]. Authentication failures return the same
//! [`AuthError::InvalidCredentials`] to prevent account enumeration.
//!
//! A password login always runs one Argon2 verification: against the account's hash, or against
//! a dummy hash of the same shape when the account is unknown or has no hash, so the answer time
//! does not tell whether the account exists. The password is checked before the account status:
//! only the right password learns that an account is disabled ([`AuthError::AccountDisabled`]);
//! a wrong one gets [`AuthError::InvalidCredentials`] like an unknown account. A DMA login
//! likewise reports a disabled account only after a valid signature.
//!
//! Argon2 verification is CPU-intensive; the file-backed implementation uses
//! `spawn_blocking` so it does not block async executor threads.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::Sha256;

use crate::account_id::FullAccount;
use crate::config::ConfigError;
use crate::error::RejectCode;
use crate::market::Market;

/// Account status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AccountStatus {
    /// Active.
    #[default]
    Active,
    /// Trading suspended.
    Suspended,
    /// Closed.
    Closed,
}

/// IP rule matching one address, a CIDR network, or any address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IpRule {
    /// Any address (`*`).
    Any,
    /// One address.
    Exact(IpAddr),
    /// CIDR network.
    Net {
        /// Network address.
        addr: IpAddr,
        /// Prefix length.
        prefix: u8,
    },
}

impl IpRule {
    /// Parse `*`, `127.0.0.1`, `127.0.0.0/8`, `::1`, or `fd00::/8`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s == "*" {
            return Ok(IpRule::Any);
        }
        match s.split_once('/') {
            None => s
                .parse()
                .map(IpRule::Exact)
                .map_err(|e| format!("Invalid IP address {s:?}: {e}")),
            Some((addr, prefix)) => {
                let addr: IpAddr = addr
                    .parse()
                    .map_err(|e| format!("Invalid network address {s:?}: {e}"))?;
                let prefix: u8 = prefix
                    .parse()
                    .map_err(|e| format!("Invalid network prefix {s:?}: {e}"))?;
                let max = if addr.is_ipv4() { 32 } else { 128 };
                if prefix > max {
                    return Err(format!("Network prefix {s:?} exceeds {max}"));
                }
                Ok(IpRule::Net { addr, prefix })
            }
        }
    }

    /// Whether this rule matches the address.
    pub fn matches(&self, ip: IpAddr) -> bool {
        match *self {
            IpRule::Any => true,
            IpRule::Exact(a) => a == ip,
            IpRule::Net { addr, prefix } => match (addr, ip) {
                (IpAddr::V4(n), IpAddr::V4(i)) => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u32::MAX << (32 - u32::from(prefix))
                    };
                    (u32::from(n) & mask) == (u32::from(i) & mask)
                }
                (IpAddr::V6(n), IpAddr::V6(i)) => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u128::MAX << (128 - u32::from(prefix))
                    };
                    (u128::from(n) & mask) == (u128::from(i) & mask)
                }
                _ => false,
            },
        }
    }
}

impl<'de> Deserialize<'de> for IpRule {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        IpRule::parse(&s).map_err(serde::de::Error::custom)
    }
}

impl Serialize for IpRule {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            IpRule::Any => s.serialize_str("*"),
            IpRule::Exact(a) => s.collect_str(a),
            IpRule::Net { addr, prefix } => s.collect_str(&format_args!("{addr}/{prefix}")),
        }
    }
}

/// DMA settings. `Debug` does not show the HMAC key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DmaSettings {
    /// User ID.
    pub user_id: String,
    /// Hex-encoded HMAC key.
    pub api_secret: String,
    /// Allowed source addresses; an empty list denies all addresses.
    #[serde(default)]
    pub allowed_ips: Vec<IpRule>,
    /// Maximum orders per second.
    #[serde(default)]
    pub rate_limit_per_sec: Option<u32>,
    /// Tier reserved for fee schedules and rate limits.
    #[serde(default)]
    pub level: Option<u8>,
}

impl std::fmt::Debug for DmaSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DmaSettings")
            .field("user_id", &self.user_id)
            .field("api_secret", &"***")
            .field("allowed_ips", &self.allowed_ips)
            .field("rate_limit_per_sec", &self.rate_limit_per_sec)
            .field("level", &self.level)
            .finish()
    }
}

impl DmaSettings {
    /// Decode the HMAC key.
    pub fn secret_bytes(&self) -> Result<Vec<u8>, String> {
        hex::decode(&self.api_secret).map_err(|e| format!("api_secret is not valid hex: {e}"))
    }

    /// Whether the source address is allowed.
    pub fn ip_allowed(&self, ip: IpAddr) -> bool {
        self.allowed_ips.iter().any(|r| r.matches(ip))
    }
}

/// Client record. `Debug` shows whether a password hash is set, not the hash.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientRecord {
    /// Full account ID.
    pub full_account: FullAccount,
    /// Account status.
    #[serde(default)]
    pub status: AccountStatus,
    /// Markets permitted for trading.
    #[serde(default)]
    pub markets: Vec<Market>,
    /// Argon2 PHC password hash; password login is unavailable if absent.
    #[serde(default)]
    pub password_hash: Option<String>,
    /// DMA settings; DMA login is unavailable if absent.
    #[serde(default)]
    pub dma: Option<DmaSettings>,
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
}

impl std::fmt::Debug for ClientRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientRecord")
            .field("full_account", &self.full_account)
            .field("status", &self.status)
            .field("markets", &self.markets)
            .field("password_hash", &self.password_hash.as_ref().map(|_| "***"))
            .field("dma", &self.dma)
            .field("name", &self.name)
            .finish()
    }
}

impl ClientRecord {
    /// Whether this account may trade in the specified market.
    pub fn can_trade(&self, market: Market) -> bool {
        self.status == AccountStatus::Active && self.markets.contains(&market)
    }
}

/// Client repository.
pub trait ClientRepository: Send + Sync {
    /// Look up one account.
    fn get(&self, account: &FullAccount) -> Option<Arc<ClientRecord>>;

    /// Account status, or `None` for an unknown account.
    fn status(&self, account: &FullAccount) -> Option<AccountStatus> {
        self.get(account).map(|r| r.status)
    }

    /// Whether an existing, active account may trade in the specified market.
    fn can_trade(&self, account: &FullAccount, market: Market) -> bool {
        self.get(account).is_some_and(|r| r.can_trade(market))
    }

    /// All accounts.
    fn all(&self) -> Vec<Arc<ClientRecord>>;

    /// Whether loading is complete.
    fn is_ready(&self) -> bool;
}

/// Authentication error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// Invalid account, password, user ID, or signature; all share one external response.
    #[error("login failed")]
    InvalidCredentials,
    /// Account suspended or closed.
    #[error("account disabled")]
    AccountDisabled,
    /// Source address or user is absent from the DMA access list.
    #[error("not on the DMA access list")]
    DmaNotPermitted,
    /// Signature timestamp exceeds the permitted clock skew.
    #[error("timestamp skew of {skew_ms} ms exceeds the {max_ms} ms limit")]
    TimestampSkew {
        /// Actual clock skew.
        skew_ms: u64,
        /// Maximum permitted clock skew.
        max_ms: u64,
    },
    /// Client data is not ready.
    #[error("client data not ready")]
    NotReady,
    /// Backend error.
    #[error("authentication backend error: {0}")]
    Backend(String),
}

impl AuthError {
    /// Corresponding rejection code.
    pub fn reject_code(&self) -> RejectCode {
        match self {
            AuthError::InvalidCredentials => RejectCode::LoginFailed,
            AuthError::AccountDisabled => RejectCode::AccountDisabled,
            AuthError::DmaNotPermitted => RejectCode::DmaNotPermitted,
            AuthError::TimestampSkew { .. } => RejectCode::LoginTimestampSkew,
            AuthError::NotReady => RejectCode::ServiceNotReady,
            AuthError::Backend(_) => RejectCode::Internal,
        }
    }
}

/// Password authentication for Internet clients.
#[async_trait::async_trait]
pub trait Authenticator: Send + Sync {
    /// Authenticate an account and password.
    async fn authenticate(&self, account: &FullAccount, password: &str) -> Result<(), AuthError>;
}

/// DMA login request. `Debug` does not show the signature.
#[derive(Clone, PartialEq, Eq)]
pub struct DmaLogin {
    /// Full account ID.
    pub full_account: FullAccount,
    /// User ID.
    pub user_id: String,
    /// Signature timestamp in Unix milliseconds.
    pub ts_ms: u64,
    /// Signature.
    pub signature: [u8; 32],
}

impl std::fmt::Debug for DmaLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DmaLogin")
            .field("full_account", &self.full_account)
            .field("user_id", &self.user_id)
            .field("ts_ms", &self.ts_ms)
            .field("signature", &"***")
            .finish()
    }
}

/// Authorization granted after a successful DMA login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmaGrant {
    /// Full account ID.
    pub full_account: FullAccount,
    /// User ID.
    pub user_id: String,
    /// Maximum orders per second.
    pub rate_limit_per_sec: Option<u32>,
    /// Tier.
    pub level: Option<u8>,
}

/// DMA access list.
#[async_trait::async_trait]
pub trait DmaAccessList: Send + Sync {
    /// Verify source address, user ID, and API key signature; `now_ms` is server time in Unix milliseconds.
    async fn verify(&self, peer: IpAddr, login: &DmaLogin, now_ms: u64) -> Result<DmaGrant, AuthError>;
}

type HmacSha256 = Hmac<Sha256>;

/// DMA signature: `HMAC-SHA256(api_secret, "{full_account}|{user_id}|{ts_ms}")`.
pub fn dma_signature(api_secret: &[u8], full_account: &FullAccount, user_id: &str, ts_ms: u64) -> [u8; 32] {
    // HMAC accepts keys of any length, so construction should not fail.
    let mut mac = match HmacSha256::new_from_slice(api_secret) {
        Ok(m) => m,
        Err(_) => {
            return [0u8; 32];
        }
    };
    mac.update(format!("{full_account}|{user_id}|{ts_ms}").as_bytes());
    mac.finalize().into_bytes().into()
}

/// Generate an Argon2id PHC hash with default parameters for `clients.toml` generation tools.
pub fn hash_password(password: &str) -> Result<String, String> {
    hash_password_with(password, argon2::Params::default())
}

/// Generate a hash with the specified parameters.
pub fn hash_password_with(password: &str, params: argon2::Params) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// Verify a password against a PHC hash, using parameters encoded in the hash.
pub fn verify_password(phc_hash: &str, password: &str) -> bool {
    match PasswordHash::new(phc_hash) {
        Ok(parsed) => Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

/// Client data file loading error.
#[derive(Debug, thiserror::Error)]
pub enum CustomerError {
    /// File read failure.
    #[error("failed to read client data file {path}: {source}")]
    Io {
        /// File path.
        path: String,
        /// Underlying error.
        source: std::io::Error,
    },
    /// TOML parse error.
    #[error("invalid client data file format: {0}")]
    Parse(String),
    /// Invalid file content.
    #[error("invalid client data file content: {0}")]
    Invalid(String),
    /// A `${...}` reference could not be expanded (for example a missing secret variable)
    #[error(transparent)]
    Env(#[from] crate::config::EnvError),
}

/// `[settings]` in `clients.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClientSettings {
    /// Maximum permitted DMA signature clock skew in milliseconds.
    pub dma_max_clock_skew_ms: u64,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            dma_max_clock_skew_ms: 30_000,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientsFile {
    #[serde(default)]
    settings: ClientSettings,
    #[serde(default)]
    client: Vec<ClientRecord>,
}

/// File-backed client data loaded once at startup and then read-only.
///
/// A password login of an account that does not exist or has no password hash is checked
/// against a dummy hash shaped like the most common hash of the records (same algorithm,
/// version, cost parameters and output length), so it takes as long as a real check.
#[derive(Debug, Default)]
pub struct FileClientRepository {
    records: HashMap<FullAccount, Arc<ClientRecord>>,
    settings: ClientSettings,
    dummy_hash: Option<String>,
}

/// A PHC string with the algorithm, version, parameters and salt of `phc` and an all-zero
/// output of the same length, which no password matches in practice; `None` when `phc` cannot
/// be parsed.
fn dummy_like(phc: &str) -> Option<String> {
    let mut parsed = PasswordHash::new(phc).ok()?;
    let len = parsed
        .hash
        .map_or(32, |h| h.len())
        .min(argon2::password_hash::Output::MAX_LENGTH);
    parsed.hash =
        Some(argon2::password_hash::Output::new(&[0u8; argon2::password_hash::Output::MAX_LENGTH][..len]).ok()?);
    Some(parsed.to_string())
}

/// Dummy hash with the default parameters of [`hash_password`] (zero salt, all-zero output), for
/// records without any hash.
fn default_dummy_hash() -> &'static str {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY.get_or_init(|| {
        let p = argon2::Params::default();
        format!(
            "$argon2id$v=19$m={},t={},p={}$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            p.m_cost(),
            p.t_cost(),
            p.p_cost()
        )
    })
}

impl FileClientRepository {
    /// Build from TOML text; an empty string is valid and contains no accounts.
    pub fn from_toml_str(text: &str) -> Result<Self, CustomerError> {
        let file: ClientsFile = toml::from_str(text).map_err(|e| CustomerError::Parse(e.to_string()))?;
        Self::from_records(file.client, file.settings)
    }

    /// Build from records (for example the entries of a directory publication) with the same
    /// checks as a file: DMA user IDs and keys, PHC password hashes, no account twice.
    pub fn from_records(client: Vec<ClientRecord>, settings: ClientSettings) -> Result<Self, CustomerError> {
        let mut records = HashMap::with_capacity(client.len());
        // Hash shapes (algorithm, version, parameters) with their count and one hash of each.
        let mut shapes: std::collections::BTreeMap<String, (usize, String)> = std::collections::BTreeMap::new();
        for mut rec in client {
            if let Some(dma) = &mut rec.dma {
                // Allow lists built from `${VAR:-127.0.0.1}` defaults may repeat an entry.
                let mut unique: Vec<IpRule> = Vec::with_capacity(dma.allowed_ips.len());
                for r in dma.allowed_ips.drain(..) {
                    if !unique.contains(&r) {
                        unique.push(r);
                    }
                }
                dma.allowed_ips = unique;
                crate::wire::client::validate_user_id(&dma.user_id)
                    .map_err(|e| CustomerError::Invalid(format!("{}: {e}", rec.full_account)))?;
                dma.secret_bytes()
                    .map_err(|e| CustomerError::Invalid(format!("{}: {e}", rec.full_account)))?;
            }
            if let Some(h) = &rec.password_hash {
                let parsed = PasswordHash::new(h).map_err(|e| {
                    CustomerError::Invalid(format!(
                        "{}: password_hash is not a valid PHC string: {e}",
                        rec.full_account
                    ))
                })?;
                let shape = format!("{}${}${}", parsed.algorithm, parsed.version.unwrap_or(0), parsed.params);
                shapes.entry(shape).or_insert_with(|| (0, h.clone())).0 += 1;
            }
            let key = rec.full_account;
            if records.insert(key, Arc::new(rec)).is_some() {
                return Err(CustomerError::Invalid(format!("duplicate account: {key}")));
            }
        }
        let dummy_hash = shapes
            .values()
            .max_by_key(|(count, _)| *count)
            .and_then(|(_, h)| dummy_like(h));
        Ok(Self {
            records,
            settings,
            dummy_hash,
        })
    }

    /// The hash a password is checked against when the account is unknown or has no hash.
    fn dummy_hash(&self) -> String {
        self.dummy_hash
            .clone()
            .unwrap_or_else(|| default_dummy_hash().to_string())
    }

    /// The `[settings]` the records were loaded with.
    pub fn settings(&self) -> &ClientSettings {
        &self.settings
    }

    /// Load from a file, expanding `${...}` references from the environment and `.env`;
    /// a missing file means no accounts.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CustomerError> {
        let path = path.as_ref();
        match crate::config::read_config_file(path) {
            Ok(text) => Self::from_toml_str(&text),
            Err(ConfigError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(ConfigError::Io { source, .. }) => Err(CustomerError::Io {
                path: path.display().to_string(),
                source,
            }),
            Err(ConfigError::Env(e)) => Err(CustomerError::Env(e)),
            Err(other) => Err(CustomerError::Parse(other.to_string())),
        }
    }

    /// Number of accounts.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there are no accounts.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Maximum permitted DMA signature clock skew.
    pub fn max_clock_skew_ms(&self) -> u64 {
        self.settings.dma_max_clock_skew_ms
    }
}

impl ClientRepository for FileClientRepository {
    fn get(&self, account: &FullAccount) -> Option<Arc<ClientRecord>> {
        self.records.get(account).cloned()
    }

    fn all(&self) -> Vec<Arc<ClientRecord>> {
        let mut v: Vec<_> = self.records.values().cloned().collect();
        v.sort_by_key(|a| a.full_account);
        v
    }

    fn is_ready(&self) -> bool {
        true
    }
}

#[async_trait::async_trait]
impl Authenticator for FileClientRepository {
    async fn authenticate(&self, account: &FullAccount, password: &str) -> Result<(), AuthError> {
        let rec = self.records.get(account).cloned();
        let stored = rec.as_ref().and_then(|r| r.password_hash.clone());
        let real = stored.is_some();
        let hash = stored.unwrap_or_else(|| self.dummy_hash());
        let password = password.to_string();
        let matched = tokio::task::spawn_blocking(move || verify_password(&hash, &password))
            .await
            .map_err(|e| AuthError::Backend(e.to_string()))?;
        match rec {
            Some(rec) if matched && real => {
                if rec.status != AccountStatus::Active {
                    return Err(AuthError::AccountDisabled);
                }
                Ok(())
            }
            _ => Err(AuthError::InvalidCredentials),
        }
    }
}

#[async_trait::async_trait]
impl DmaAccessList for FileClientRepository {
    async fn verify(&self, peer: IpAddr, login: &DmaLogin, now_ms: u64) -> Result<DmaGrant, AuthError> {
        let rec = self
            .records
            .get(&login.full_account)
            .cloned()
            .ok_or(AuthError::InvalidCredentials)?;
        let dma = rec.dma.as_ref().ok_or(AuthError::DmaNotPermitted)?;
        if !dma.ip_allowed(peer) {
            return Err(AuthError::DmaNotPermitted);
        }
        if dma.user_id != login.user_id {
            return Err(AuthError::InvalidCredentials);
        }
        let skew_ms = now_ms.abs_diff(login.ts_ms);
        let max_ms = self.settings.dma_max_clock_skew_ms;
        if skew_ms > max_ms {
            return Err(AuthError::TimestampSkew { skew_ms, max_ms });
        }
        let secret = dma.secret_bytes().map_err(AuthError::Backend)?;
        let expected = dma_signature(&secret, &login.full_account, &login.user_id, login.ts_ms);
        if !crate::crypto_utils::ct_eq_bytes(&expected, &login.signature) {
            return Err(AuthError::InvalidCredentials);
        }
        if rec.status != AccountStatus::Active {
            return Err(AuthError::AccountDisabled);
        }
        Ok(DmaGrant {
            full_account: login.full_account,
            user_id: dma.user_id.clone(),
            rate_limit_per_sec: dma.rate_limit_per_sec,
            level: dma.level,
        })
    }
}

/// Client data replaced as a whole while it is in use: the directory consumers of dispatch and
/// account swap in every newly applied publication.
///
/// Readers take the current [`FileClientRepository`] without locking (`ArcSwap`), so one
/// lookup, login or order check always sees one complete publication. Until the first data
/// arrives the repository may be marked not ready: logins then fail with
/// [`AuthError::NotReady`] (`ServiceNotReady`) instead of looking like wrong credentials.
pub struct SwappableClients {
    current: arc_swap::ArcSwap<FileClientRepository>,
    ready: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for SwappableClients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SwappableClients")
            .field("accounts", &self.current.load().len())
            .field("ready", &self.is_ready())
            .finish()
    }
}

impl SwappableClients {
    /// Client data starting with `repo`; `ready = false` refuses logins until the first
    /// [`SwappableClients::replace`].
    pub fn new(repo: FileClientRepository, ready: bool) -> Self {
        Self {
            current: arc_swap::ArcSwap::from_pointee(repo),
            ready: std::sync::atomic::AtomicBool::new(ready),
        }
    }

    /// Replaces every record at once and marks the data ready; returns the previous records.
    pub fn replace(&self, repo: FileClientRepository) -> Arc<FileClientRepository> {
        let old = self.current.swap(Arc::new(repo));
        self.ready.store(true, std::sync::atomic::Ordering::Release);
        old
    }

    /// The records in use.
    pub fn current(&self) -> Arc<FileClientRepository> {
        self.current.load_full()
    }

    /// Number of accounts.
    pub fn len(&self) -> usize {
        self.current.load().len()
    }

    /// Whether there are no accounts.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ClientRepository for SwappableClients {
    fn get(&self, account: &FullAccount) -> Option<Arc<ClientRecord>> {
        self.current.load().get(account)
    }

    fn all(&self) -> Vec<Arc<ClientRecord>> {
        self.current.load().all()
    }

    fn is_ready(&self) -> bool {
        self.ready.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[async_trait::async_trait]
impl Authenticator for SwappableClients {
    async fn authenticate(&self, account: &FullAccount, password: &str) -> Result<(), AuthError> {
        if !self.is_ready() {
            return Err(AuthError::NotReady);
        }
        let repo = self.current();
        repo.authenticate(account, password).await
    }
}

#[async_trait::async_trait]
impl DmaAccessList for SwappableClients {
    async fn verify(&self, peer: IpAddr, login: &DmaLogin, now_ms: u64) -> Result<DmaGrant, AuthError> {
        if !self.is_ready() {
            return Err(AuthError::NotReady);
        }
        let repo = self.current();
        repo.verify(peer, login, now_ms).await
    }
}

/// Authenticator that accepts every login, available only with `dev-stub` for local development.
#[cfg(feature = "dev-stub")]
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowAll;

#[cfg(feature = "dev-stub")]
#[async_trait::async_trait]
impl Authenticator for AllowAll {
    async fn authenticate(&self, _account: &FullAccount, _password: &str) -> Result<(), AuthError> {
        Ok(())
    }
}

#[cfg(feature = "dev-stub")]
#[async_trait::async_trait]
impl DmaAccessList for AllowAll {
    async fn verify(&self, _peer: IpAddr, login: &DmaLogin, _now_ms: u64) -> Result<DmaGrant, AuthError> {
        Ok(DmaGrant {
            full_account: login.full_account,
            user_id: login.user_id.clone(),
            rate_limit_per_sec: None,
            level: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-only HMAC key, hex-encoded at runtime.
    fn secret_hex() -> String {
        hex::encode(b"unit-test-dma-key")
    }

    fn fast_hash(pw: &str) -> String {
        hash_password_with(pw, argon2::Params::new(64, 1, 1, None).unwrap()).unwrap()
    }

    fn sample(hash: &str) -> String {
        format!(
            r#"
[settings]
dma_max_clock_skew_ms = 5000

[[client]]
full_account = "A0010000001"
markets = ["fx", "cna"]
password_hash = "{hash}"
name = "Sample Account"

[client.dma]
user_id = "dma01"
api_secret = "{secret}"
allowed_ips = ["127.0.0.1", "198.51.100.0/24"]
rate_limit_per_sec = 50

[[client]]
full_account = "B0020000002"
status = "suspended"
markets = ["fx"]
"#,
            secret = secret_hex()
        )
    }

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    #[test]
    fn ip_rules() {
        let net = IpRule::parse("198.51.100.0/24").unwrap();
        assert!(net.matches("198.51.100.23".parse().unwrap()));
        assert!(!net.matches("203.0.113.1".parse().unwrap()));
        assert!(IpRule::parse("*").unwrap().matches("::1".parse().unwrap()));
        assert!(IpRule::parse("fd00::/8").unwrap().matches("fd12::1".parse().unwrap()));
        assert!(!IpRule::parse("fd00::/8")
            .unwrap()
            .matches("192.0.2.33".parse().unwrap()));
        assert!(IpRule::parse("0.0.0.0/0")
            .unwrap()
            .matches("203.0.113.8".parse().unwrap()));
        assert!(IpRule::parse("198.51.100.0/33").is_err());
        assert!(IpRule::parse("not-an-ip").is_err());
    }

    #[test]
    fn repository_queries() {
        let repo = FileClientRepository::from_toml_str(&sample(&fast_hash("pw"))).unwrap();
        assert_eq!(repo.len(), 2);
        assert!(repo.is_ready());
        assert_eq!(repo.max_clock_skew_ms(), 5000);
        assert_eq!(repo.status(&fa()), Some(AccountStatus::Active));
        assert!(repo.can_trade(&fa(), Market::CnA));
        let b: FullAccount = "B0020000002".parse().unwrap();
        assert!(!repo.can_trade(&b, Market::Fx));
        assert_eq!(repo.all().len(), 2);
        assert!(FileClientRepository::from_toml_str("").unwrap().is_empty());
        assert!(FileClientRepository::load("./no/such/clients.toml").unwrap().is_empty());
    }

    #[test]
    fn load_expands_env_references_and_dedupes_allow_lists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clients.toml");
        let text = format!(
            "[[client]]
full_account = \"A0010000001\"
[client.dma]
user_id = \"dma01\"
api_secret = \"{}\"
allowed_ips = [\"127.0.0.1\", \"${{KUNLUN_CUSTOMER_TEST_UNSET_IP:-127.0.0.1}}\"]
",
            secret_hex()
        );
        std::fs::write(&path, text).unwrap();
        let repo = FileClientRepository::load(&path).unwrap();
        let rec = repo.get(&fa()).unwrap();
        assert_eq!(
            rec.dma.as_ref().unwrap().allowed_ips,
            vec![IpRule::parse("127.0.0.1").unwrap()]
        );

        let missing = "[[client]]
full_account = \"A0010000001\"
password_hash = \"${KUNLUN_CUSTOMER_TEST_UNSET_HASH}\"
";
        std::fs::write(&path, missing).unwrap();
        let err = FileClientRepository::load(&path).unwrap_err();
        assert!(matches!(err, CustomerError::Env(_)), "{err:?}");
        assert!(
            err.to_string()
                .contains("missing environment variables: KUNLUN_CUSTOMER_TEST_UNSET_HASH"),
            "{err}"
        );
    }

    #[test]
    fn repository_rejects_bad_content() {
        let dup = "[[client]]\nfull_account = \"A0010000001\"\n[[client]]\nfull_account = \"A0010000001\"\n";
        assert!(matches!(
            FileClientRepository::from_toml_str(dup),
            Err(CustomerError::Invalid(_))
        ));
        let bad_secret =
            "[[client]]\nfull_account = \"A0010000001\"\n[client.dma]\nuser_id = \"u\"\napi_secret = \"zz\"\n";
        assert!(FileClientRepository::from_toml_str(bad_secret).is_err());
        let bad_hash = "[[client]]\nfull_account = \"A0010000001\"\npassword_hash = \"plain\"\n";
        assert!(FileClientRepository::from_toml_str(bad_hash).is_err());
        assert!(matches!(
            FileClientRepository::from_toml_str("[[client]]\nfull_account = \"bad\"\n"),
            Err(CustomerError::Parse(_))
        ));
    }

    #[tokio::test]
    async fn password_authentication() {
        let repo = FileClientRepository::from_toml_str(&sample(&fast_hash("s3cret"))).unwrap();
        assert_eq!(repo.authenticate(&fa(), "s3cret").await, Ok(()));
        assert_eq!(
            repo.authenticate(&fa(), "wrong").await,
            Err(AuthError::InvalidCredentials)
        );
        let unknown: FullAccount = "Z9990000009".parse().unwrap();
        assert_eq!(
            repo.authenticate(&unknown, "s3cret").await,
            Err(AuthError::InvalidCredentials)
        );
        // B0020000002 is suspended and has no hash: no password tells it apart from an unknown account.
        let suspended: FullAccount = "B0020000002".parse().unwrap();
        assert_eq!(
            repo.authenticate(&suspended, "x").await,
            Err(AuthError::InvalidCredentials)
        );
        assert_eq!(AuthError::InvalidCredentials.reject_code(), RejectCode::LoginFailed);
    }

    #[tokio::test]
    async fn a_disabled_account_is_reported_only_for_the_right_password() {
        let hash = fast_hash("s3cret");
        let text = format!(
            "{}\n[[client]]\nfull_account = \"C0030000003\"\nstatus = \"closed\"\npassword_hash = \"{hash}\"\n",
            sample(&hash)
        );
        let repo = FileClientRepository::from_toml_str(&text).unwrap();
        let closed: FullAccount = "C0030000003".parse().unwrap();
        let unknown: FullAccount = "Z9990000009".parse().unwrap();
        assert_eq!(
            repo.authenticate(&closed, "wrong").await,
            Err(AuthError::InvalidCredentials)
        );
        assert_eq!(
            repo.authenticate(&unknown, "wrong").await,
            Err(AuthError::InvalidCredentials)
        );
        assert_eq!(
            repo.authenticate(&closed, "wrong").await.unwrap_err().reject_code(),
            repo.authenticate(&unknown, "wrong").await.unwrap_err().reject_code(),
            "the same rejection code for a wrong password of a disabled account and an unknown account"
        );
        assert_eq!(
            repo.authenticate(&closed, "s3cret").await,
            Err(AuthError::AccountDisabled)
        );
        assert_eq!(AuthError::AccountDisabled.reject_code(), RejectCode::AccountDisabled);
    }

    #[test]
    fn the_dummy_hash_has_the_shape_of_the_records_hashes() {
        let hash = hash_password_with("pw", argon2::Params::new(64, 1, 1, None).unwrap()).unwrap();
        let other = hash_password_with("pw", argon2::Params::new(128, 2, 1, None).unwrap()).unwrap();
        let text = format!(
            "[[client]]\nfull_account = \"A0010000001\"\npassword_hash = \"{hash}\"\n\
             [[client]]\nfull_account = \"A0010000002\"\npassword_hash = \"{hash}\"\n\
             [[client]]\nfull_account = \"A0010000003\"\npassword_hash = \"{other}\"\n"
        );
        let repo = FileClientRepository::from_toml_str(&text).unwrap();
        let dummy = repo.dummy_hash();
        let parsed = PasswordHash::new(&dummy).unwrap();
        let real = PasswordHash::new(&hash).unwrap();
        assert_eq!(
            (parsed.algorithm, parsed.version, parsed.params.to_string()),
            (real.algorithm, real.version, real.params.to_string()),
            "the most common shape"
        );
        assert_eq!(parsed.hash.unwrap().len(), real.hash.unwrap().len());
        // The dummy runs a real Argon2 check that fails: a mismatch, not a malformed hash.
        let err = Argon2::default().verify_password(b"pw", &parsed).unwrap_err();
        assert!(matches!(err, argon2::password_hash::Error::Password), "{err:?}");
        // Without any hash the default parameters are used, and the check still runs and fails.
        let empty = FileClientRepository::from_toml_str("[[client]]\nfull_account = \"A0010000001\"\n").unwrap();
        let dummy = empty.dummy_hash();
        let parsed = PasswordHash::new(&dummy).unwrap();
        let default = argon2::Params::default();
        assert_eq!(
            parsed.params.to_string(),
            format!("m={},t={},p={}", default.m_cost(), default.t_cost(), default.p_cost())
        );
        let err = Argon2::default().verify_password(b"pw", &parsed).unwrap_err();
        assert!(matches!(err, argon2::password_hash::Error::Password), "{err:?}");
        assert_eq!(FileClientRepository::default().dummy_hash(), dummy);
    }

    #[test]
    fn debug_hides_secrets_and_hashes() {
        let hash = fast_hash("pw");
        let repo = FileClientRepository::from_toml_str(&sample(&hash)).unwrap();
        let rec = repo.get(&fa()).unwrap();
        let text = format!("{rec:?} {repo:?}");
        assert!(!text.contains(&secret_hex()) && !text.contains(&hash), "{text}");
        assert!(text.contains("dma01") && text.contains("***"), "{text}");
        let login = DmaLogin {
            full_account: fa(),
            user_id: "dma01".into(),
            ts_ms: 1,
            signature: [0xab; 32],
        };
        assert!(!format!("{login:?}").contains("171"), "{login:?}");
    }

    #[tokio::test]
    async fn dma_verification() {
        let repo = FileClientRepository::from_toml_str(&sample(&fast_hash("pw"))).unwrap();
        let secret = hex::decode(secret_hex()).unwrap();
        let now = 1_700_000_000_000u64;
        let login = DmaLogin {
            full_account: fa(),
            user_id: "dma01".into(),
            ts_ms: now,
            signature: dma_signature(&secret, &fa(), "dma01", now),
        };
        let local: IpAddr = "127.0.0.1".parse().unwrap();

        let grant = repo.verify(local, &login, now + 1000).await.unwrap();
        assert_eq!(grant.full_account, fa());
        assert_eq!(grant.rate_limit_per_sec, Some(50));
        assert!(repo.verify("198.51.100.99".parse().unwrap(), &login, now).await.is_ok());

        assert_eq!(
            repo.verify("192.0.2.1".parse().unwrap(), &login, now).await,
            Err(AuthError::DmaNotPermitted)
        );
        assert!(matches!(
            repo.verify(local, &login, now + 6000).await,
            Err(AuthError::TimestampSkew { .. })
        ));
        let mut bad_sig = login.clone();
        bad_sig.signature[0] ^= 1;
        assert_eq!(
            repo.verify(local, &bad_sig, now).await,
            Err(AuthError::InvalidCredentials)
        );
        let mut bad_user = login.clone();
        bad_user.user_id = "other".into();
        assert_eq!(
            repo.verify(local, &bad_user, now).await,
            Err(AuthError::InvalidCredentials)
        );
    }

    #[test]
    fn signature_is_deterministic() {
        let a = dma_signature(b"k", &fa(), "u", 1);
        assert_eq!(a, dma_signature(b"k", &fa(), "u", 1));
        assert_ne!(a, dma_signature(b"k", &fa(), "u", 2));
        assert!(verify_password(&fast_hash("x"), "x"));
        assert!(!verify_password("garbage", "x"));
    }

    #[tokio::test]
    async fn swappable_clients_replace_every_record_at_once() {
        let hash = fast_hash("pw");
        let swap = SwappableClients::new(FileClientRepository::default(), false);
        assert!(!swap.is_ready());
        assert_eq!(
            swap.authenticate(&fa(), "pw").await,
            Err(AuthError::NotReady),
            "no data yet: service not ready"
        );
        let first = FileClientRepository::from_toml_str(&sample(&hash)).unwrap();
        let skew = first.max_clock_skew_ms();
        swap.replace(first);
        assert!(swap.is_ready());
        assert!(swap.authenticate(&fa(), "pw").await.is_ok());
        assert!(swap.can_trade(&fa(), Market::Fx));
        // A publication suspends the account: the next login sees it, settings carry over.
        let mut rec = (*swap.get(&fa()).unwrap()).clone();
        rec.status = AccountStatus::Suspended;
        let settings = swap.current().settings().clone();
        let old = swap.replace(FileClientRepository::from_records(vec![rec], settings).unwrap());
        assert_eq!(
            old.status(&fa()),
            Some(AccountStatus::Active),
            "readers holding the old records keep them"
        );
        assert_eq!(swap.authenticate(&fa(), "pw").await, Err(AuthError::AccountDisabled));
        assert_eq!(swap.current().max_clock_skew_ms(), skew);
        assert_eq!(swap.len(), 1);
        // Records are checked like a file.
        let bad = ClientRecord {
            full_account: fa(),
            status: AccountStatus::Active,
            markets: vec![],
            password_hash: Some("plain".into()),
            dma: None,
            name: None,
        };
        assert!(FileClientRepository::from_records(vec![bad.clone()], ClientSettings::default()).is_err());
        let twice = ClientRecord {
            password_hash: None,
            ..bad
        };
        assert!(FileClientRepository::from_records(vec![twice.clone(), twice], ClientSettings::default()).is_err());
    }

    #[cfg(feature = "dev-stub")]
    #[tokio::test]
    async fn allow_all_accepts_everything() {
        assert!(AllowAll.authenticate(&fa(), "").await.is_ok());
    }
}
