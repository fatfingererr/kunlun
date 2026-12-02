//! Connection options and the builder that produces them.
//!
//! A manager client reaches kunlun-system's manager listener (K24) in one of two ways:
//!
//! - [`Endpoint::Gateway`]: TLS to the gateway (`:8888`), which relays a connection whose first
//!   frame is a manager login. The gateway certificate is verified with a
//!   [`kunlun_client::TrustAnchor`] exactly as the trading SDK does (CA file, CA bytes, or no
//!   verification for local development); the host of the address is the TLS name. The gateway's
//!   backup ports on the same host are reached exactly as the trading SDK reaches them
//!   ([`kunlun_client::TlsDialer`]): a dial tries the address, then each backup port, while they
//!   cannot be connected to; a reconnect starts from the address of the last accepted login.
//! - [`Endpoint::Direct`]: plain TCP to the manager listener. kunlun-system accepts it only
//!   from a loopback address (tools on the proxy host, tests).
//!
//! The password is used for the first login (and [`crate::ManagerClient::relogin`]) only; the
//! client keeps it nowhere. After a disconnect it logs in again with the session's resume token.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use kunlun_client::{check_backup_ports, ReconnectPolicy, TrustAnchor};
use kunlun_common::manager::{check, Secret};

use crate::error::Error;
use crate::retry::{Clock, Jitter, RandomJitter, RetryPolicy, SystemClock};

/// Default upper bound of TCP connect plus TLS handshake.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default wait for the login answer.
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Default heartbeat interval: kunlun-system closes a connection without any frame for 60 s.
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
/// Longest heartbeat interval accepted (well under kunlun-system's 60 s idle limit).
pub const MAX_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
/// Default wait for the answer to one request.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Where the client connects.
#[derive(Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// TLS to the gateway, which relays to kunlun-system.
    Gateway {
        /// `host:port`; the host is the TLS name and must be in the gateway certificate.
        addr: String,
        /// How the gateway certificate is verified.
        trust: TrustAnchor,
        /// Backup ports of the gateway on the host of `addr`, tried in this order when `addr`
        /// cannot be connected to (at most [`kunlun_client::MAX_BACKUP_PORTS`], none of them 0;
        /// empty for none).
        backup_ports: Vec<u16>,
    },
    /// Plain TCP to kunlun-system's manager listener (loopback only).
    Direct {
        /// `host:port`.
        addr: String,
    },
}

impl Endpoint {
    /// The address dialed first: for the gateway its primary address, whichever port a session
    /// ends up on.
    pub fn addr(&self) -> &str {
        match self {
            Endpoint::Gateway { addr, .. } | Endpoint::Direct { addr } => addr,
        }
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Endpoint::Gateway {
                addr,
                trust,
                backup_ports,
            } => f
                .debug_struct("Gateway")
                .field("addr", addr)
                .field("trust", trust)
                .field("backup_ports", backup_ports)
                .finish(),
            Endpoint::Direct { addr } => f.debug_struct("Direct").field("addr", addr).finish(),
        }
    }
}

/// Everything needed to connect and log in.
#[derive(Clone)]
pub struct ManagerOptions {
    /// Where to connect.
    pub endpoint: Endpoint,
    /// Username.
    pub username: String,
    /// Password of the first login (never kept after it).
    pub password: Secret,
    /// Version of the calling application, sent with the login.
    pub client_version: Option<String>,
    /// Upper bound of TCP connect plus TLS handshake.
    pub connect_timeout: Duration,
    /// Wait for the login answer.
    pub login_timeout: Duration,
    /// A heartbeat goes out when the line has been quiet this long; nothing received for twice
    /// this long ends the connection.
    pub heartbeat_interval: Duration,
    /// Wait for the answer to one request; a write whose answer does not come in time is in
    /// doubt and retried with the same `request_id`.
    pub request_timeout: Duration,
    /// Reconnect after a lost connection (`None` disables it).
    pub reconnect: Option<ReconnectPolicy>,
    /// The retry schedule of writes.
    pub retry: RetryPolicy,
    /// Time source of the retry queue.
    pub clock: Arc<dyn Clock>,
    /// Jitter source of the retry queue.
    pub jitter: Arc<dyn Jitter>,
}

impl fmt::Debug for ManagerOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagerOptions")
            .field("endpoint", &self.endpoint)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("client_version", &self.client_version)
            .field("connect_timeout", &self.connect_timeout)
            .field("login_timeout", &self.login_timeout)
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("request_timeout", &self.request_timeout)
            .field("reconnect", &self.reconnect)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl ManagerOptions {
    /// Options with the defaults: reconnect with [`ReconnectPolicy::default`] (0.5 s to 30 s),
    /// the retry schedule with the process environment's overrides ([`RetryPolicy::from_env`];
    /// invalid overrides are logged and the defaults kept), the system clock.
    pub fn new(endpoint: Endpoint, username: impl Into<String>, password: impl Into<String>) -> Self {
        let retry = RetryPolicy::from_env().unwrap_or_else(|e| {
            tracing::warn!("manager.client: retry.env.invalid err=\"{e}\"");
            RetryPolicy::default()
        });
        Self {
            endpoint,
            username: username.into(),
            password: Secret::new(password),
            client_version: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            reconnect: Some(ReconnectPolicy::default()),
            retry,
            clock: Arc::new(SystemClock),
            jitter: Arc::new(RandomJitter),
        }
    }

    /// Checks the values that would otherwise fail later in a less obvious way.
    pub fn validate(&self) -> Result<(), Error> {
        if self.endpoint.addr().trim().is_empty() {
            return Err(Error::Config("the address is empty".into()));
        }
        if let Endpoint::Gateway { backup_ports, .. } = &self.endpoint {
            check_backup_ports(backup_ports)?;
        }
        check::check_username(&self.username).map_err(|e| Error::Config(format!("username: {e}")))?;
        check::check_password_field("password", self.password.expose())
            .map_err(|e| Error::Config(format!("password: {e}")))?;
        if let Some(v) = &self.client_version {
            check::check_text("client_version", v, 64, true).map_err(Error::Config)?;
        }
        if self.heartbeat_interval.is_zero() || self.heartbeat_interval > MAX_HEARTBEAT_INTERVAL {
            return Err(Error::Config(format!(
                "the heartbeat interval must be in (0, {} s]",
                MAX_HEARTBEAT_INTERVAL.as_secs()
            )));
        }
        if self.connect_timeout.is_zero() || self.login_timeout.is_zero() || self.request_timeout.is_zero() {
            return Err(Error::Config("timeouts must be greater than 0".into()));
        }
        self.retry.validate().map_err(Error::Config)
    }
}

/// Chained construction of [`ManagerOptions`]; obtained from [`crate::ManagerClient::builder`].
#[derive(Debug, Clone)]
pub struct ManagerClientBuilder {
    opts: ManagerOptions,
}

impl ManagerClientBuilder {
    pub(crate) fn new(endpoint: Endpoint, username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            opts: ManagerOptions::new(endpoint, username, password),
        }
    }

    /// Version of the calling application.
    pub fn client_version(mut self, v: impl Into<String>) -> Self {
        self.opts.client_version = Some(v.into());
        self
    }

    /// Upper bound of TCP connect plus TLS handshake.
    pub fn connect_timeout(mut self, t: Duration) -> Self {
        self.opts.connect_timeout = t;
        self
    }

    /// Wait for the login answer.
    pub fn login_timeout(mut self, t: Duration) -> Self {
        self.opts.login_timeout = t;
        self
    }

    /// Heartbeat interval.
    pub fn heartbeat_interval(mut self, t: Duration) -> Self {
        self.opts.heartbeat_interval = t;
        self
    }

    /// Wait for the answer to one request.
    pub fn request_timeout(mut self, t: Duration) -> Self {
        self.opts.request_timeout = t;
        self
    }

    /// Reconnect with `policy`.
    pub fn reconnect(mut self, policy: ReconnectPolicy) -> Self {
        self.opts.reconnect = Some(policy);
        self
    }

    /// Do not reconnect: the client stops after the first disconnect.
    pub fn no_reconnect(mut self) -> Self {
        self.opts.reconnect = None;
        self
    }

    /// The retry schedule of writes.
    pub fn retry(mut self, policy: RetryPolicy) -> Self {
        self.opts.retry = policy;
        self
    }

    /// Time source of the retry queue.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.opts.clock = clock;
        self
    }

    /// Jitter source of the retry queue.
    pub fn jitter(mut self, jitter: Arc<dyn Jitter>) -> Self {
        self.opts.jitter = jitter;
        self
    }

    /// Validates and returns the options without connecting.
    pub fn build(self) -> Result<ManagerOptions, Error> {
        self.opts.validate()?;
        Ok(self.opts)
    }

    /// Connects and logs in; see [`crate::ManagerClient::connect`].
    pub async fn connect(self) -> Result<(crate::ManagerClient, crate::Events), Error> {
        crate::ManagerClient::connect(self.build()?).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct() -> Endpoint {
        Endpoint::Direct {
            addr: "127.0.0.1:7778".into(),
        }
    }

    #[test]
    fn defaults_and_checks() {
        let o = ManagerOptions::new(direct(), "admin", "admin-password");
        assert!(o.validate().is_ok());
        assert_eq!(
            (o.heartbeat_interval, o.request_timeout),
            (Duration::from_secs(15), Duration::from_secs(30))
        );
        assert_eq!(o.reconnect, Some(ReconnectPolicy::default()));
        let bad = |f: fn(&mut ManagerOptions)| {
            let mut o = ManagerOptions::new(direct(), "admin", "admin-password");
            f(&mut o);
            matches!(o.validate(), Err(Error::Config(_)))
        };
        assert!(bad(|o| o.username = "a b".into()));
        assert!(bad(|o| o.password = Secret::new("")));
        assert!(
            bad(|o| o.heartbeat_interval = Duration::from_secs(60)),
            "kunlun-system closes idle connections at 60 s"
        );
        assert!(bad(|o| o.heartbeat_interval = Duration::ZERO));
        assert!(bad(|o| o.request_timeout = Duration::ZERO));
        assert!(bad(|o| o.retry.queue = 0));
        assert!(bad(|o| o.endpoint = Endpoint::Direct { addr: " ".into() }));
        let gateway = |ports: &[u16]| Endpoint::Gateway {
            addr: "gw:8888".into(),
            trust: TrustAnchor::InsecureDev,
            backup_ports: ports.to_vec(),
        };
        assert!(ManagerOptions::new(gateway(&[8889, 8890]), "admin", "admin-password")
            .validate()
            .is_ok());
        assert!(matches!(
            ManagerOptions::new(gateway(&[0]), "admin", "admin-password").validate(),
            Err(Error::Config(_))
        ));
        assert!(matches!(
            ManagerOptions::new(gateway(&[1, 2, 3, 4, 5]), "admin", "admin-password").validate(),
            Err(Error::Config(_))
        ));
        assert_eq!(gateway(&[8889]).addr(), "gw:8888", "the primary address");
    }

    #[test]
    fn debug_hides_the_password() {
        let endpoint = Endpoint::Gateway {
            addr: "gw:8888".into(),
            trust: TrustAnchor::CaPem(vec![1, 2]),
            backup_ports: vec![8889, 8890],
        };
        let o = ManagerOptions::new(endpoint, "admin", "secret-pw-1");
        let s = format!("{o:?}");
        assert!(
            !s.contains("secret-pw-1") && s.contains("CaPem(2 bytes)") && s.contains("backup_ports: [8889, 8890]"),
            "{s}"
        );
    }
}
