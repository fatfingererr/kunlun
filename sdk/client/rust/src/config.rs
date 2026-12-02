//! Connection options and the builder that produces them.
//!
//! [`ConnectOptions`] holds everything needed to dial the gateway and log in. Fields are
//! public so callers can fill them from their own configuration; [`ClientBuilder`] offers the
//! same settings as chained methods and validates them before connecting.
//!
//! Trust is configured with [`TrustAnchor`] only: a CA certificate file, CA certificate bytes,
//! or (for local development) no verification at all. The SDK never reads the operating
//! system's trust store and presents no client certificate; the client is identified by its
//! account and password.
//!
//! # Backup ports
//!
//! A gateway can listen on backup ports beside its primary address, each serving the same.
//! [`ConnectOptions::backup_ports`] names them (ports only: the host is always the one of
//! [`ConnectOptions::addr`]); the library default is none. A configuration layer that reads a
//! setting such as `KUNLUN_GATEWAY_BACKUP_PORTS` turns its text into ports with
//! [`parse_backup_ports`], which gives [`DEFAULT_BACKUP_PORTS`] when the setting is unset or
//! blank and nothing for `none`. How the ports are tried is described in [`crate::TlsDialer`].

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;

use crate::client::{Client, Events};
use crate::error::ClientError;

/// Default upper bound for the TCP connect plus TLS handshake.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default upper bound for the TCP connect to one address when there are backup ports to try
/// next; the TCP connect plus TLS handshake of that address stays within the connect timeout.
pub const DEFAULT_TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
/// Most backup ports a client tries.
pub const MAX_BACKUP_PORTS: usize = 4;
/// The backup ports a configuration layer uses when its setting is unset or blank (see
/// [`parse_backup_ports`]); the library itself defaults to none.
pub const DEFAULT_BACKUP_PORTS: [u16; 2] = [8889, 8890];
/// Default wait for the login response (matches the gateway's default handshake timeout).
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Default idle heartbeat interval.
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
/// Default wait for a query response or a heartbeat answer.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Default number of trading days kept by the report dedup set.
pub const DEFAULT_DEDUP_KEEP_DAYS: usize = 3;

/// Where the gateway's server certificate is verified from.
#[derive(Clone, PartialEq, Eq)]
pub enum TrustAnchor {
    /// PEM file with one or more CA certificates (for example the `ca.pem` shipped in a
    /// connection package).
    CaPemFile(PathBuf),
    /// PEM bytes with one or more CA certificates.
    CaPem(Vec<u8>),
    /// Skip server certificate verification; handshake signatures are still checked.
    /// For local development only: anyone on the path can impersonate the gateway.
    InsecureDev,
}

impl fmt::Debug for TrustAnchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrustAnchor::CaPemFile(p) => f.debug_tuple("CaPemFile").field(p).finish(),
            TrustAnchor::CaPem(b) => write!(f, "CaPem({} bytes)", b.len()),
            TrustAnchor::InsecureDev => f.write_str("InsecureDev"),
        }
    }
}

/// What to do with an execution report that was already seen.
///
/// A report is identified by its FIX `(49, 56, 34)` dedup key plus its trading day; the
/// same report can arrive more than once (a `43=Y` resend, an inter-service resend, a
/// backfill that overlaps live delivery).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DedupMode {
    /// Do not deliver duplicates.
    #[default]
    Drop,
    /// Deliver duplicates with [`crate::ExecEvent::duplicate`] set.
    Flag,
}

/// Automatic reconnect schedule.
///
/// The delay before attempt `n` (1-based) is `initial_delay * multiplier^(n-1)`, capped at
/// `max_delay`, then spread by `±jitter` (a fraction of the delay) and capped again. When the
/// previous attempt was closed by the server after the login was sent but before any
/// response (which is what an IP ban looks like), the delay is at least
/// `closed_before_login_delay`.
///
/// The defaults keep the connection rate far below the gateway's limits (10 new connections
/// per second per IP; 5 failures within 60 seconds lead to a 300-second ban).
#[derive(Debug, Clone, PartialEq)]
pub struct ReconnectPolicy {
    /// Delay before the first attempt (default 0.5 s)
    pub initial_delay: Duration,
    /// Upper bound of the exponential part (default 30 s)
    pub max_delay: Duration,
    /// Growth factor per attempt (default 2.0; values below 1.0 are treated as 1.0)
    pub multiplier: f64,
    /// Relative random spread, `0.0 ..= 1.0` (default 0.2, i.e. ±20 %)
    pub jitter: f64,
    /// Minimum delay after the server closed the connection before answering the login
    /// (default 15 s)
    pub closed_before_login_delay: Duration,
    /// Give up after this many failed attempts; `None` retries until a non-retryable error
    /// or [`Client::close`]
    pub max_attempts: Option<u32>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
            multiplier: 2.0,
            jitter: 0.2,
            closed_before_login_delay: Duration::from_secs(15),
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    /// Delay before attempt `attempt` (1-based); `spread` in `-1.0 ..= 1.0` selects the point
    /// inside the jitter band.
    pub fn delay_with_spread(&self, attempt: u32, closed_before_login: bool, spread: f64) -> Duration {
        let exp = attempt.saturating_sub(1).min(64) as i32;
        let max = self.max_delay.as_secs_f64();
        let base = (self.initial_delay.as_secs_f64() * self.multiplier.max(1.0).powi(exp)).min(max);
        let jitter = if self.jitter.is_finite() {
            self.jitter.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let spread = if spread.is_finite() {
            spread.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let secs = (base * (1.0 + jitter * spread)).clamp(0.0, max);
        let delay = Duration::try_from_secs_f64(secs).unwrap_or(self.max_delay);
        if closed_before_login {
            delay.max(self.closed_before_login_delay)
        } else {
            delay
        }
    }

    /// Delay before attempt `attempt` (1-based) with a random point in the jitter band.
    pub fn delay(&self, attempt: u32, closed_before_login: bool) -> Duration {
        let spread = rand::random::<f64>() * 2.0 - 1.0;
        self.delay_with_spread(attempt, closed_before_login, spread)
    }
}

/// Everything needed to connect and log in.
#[derive(Clone)]
pub struct ConnectOptions {
    /// Gateway address, `host:port` (an IPv6 address in brackets, `[::1]:8888`). The host is
    /// also the TLS name sent in SNI and checked against the server certificate, so it must
    /// appear in the certificate's subject alternative names.
    pub addr: String,
    /// Backup ports of the gateway on the host of `addr`, tried in this order after `addr` when
    /// it cannot be reached (none by default; at most [`MAX_BACKUP_PORTS`], none of them 0). A
    /// port equal to the one of `addr`, or listed twice, is tried once.
    pub backup_ports: Vec<u16>,
    /// How the server certificate is verified
    pub trust: TrustAnchor,
    /// Account to log in with
    pub account: FullAccount,
    /// Password (sent inside TLS; never logged or printed by `Debug`)
    pub password: String,
    /// Upper bound for TCP connect plus TLS handshake of one address
    pub connect_timeout: Duration,
    /// Upper bound for the TCP connect to one address when there is more than one address to
    /// try (with backup ports); unused with `addr` alone
    pub tcp_connect_timeout: Duration,
    /// Wait for the login response
    pub login_timeout: Duration,
    /// Heartbeat interval; a heartbeat is sent when the line has been quiet this long, and
    /// no downstream traffic for twice this long counts as a disconnect
    pub heartbeat_interval: Duration,
    /// Wait for a query response or a heartbeat answer
    pub request_timeout: Duration,
    /// Automatic reconnect; `None` disables it
    pub reconnect: Option<ReconnectPolicy>,
    /// Handling of duplicate execution reports
    pub dedup: DedupMode,
    /// Number of trading days the dedup set remembers
    pub dedup_keep_days: usize,
    /// After a reconnect, query the reports missed while disconnected
    pub backfill: bool,
}

impl fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("addr", &self.addr)
            .field("backup_ports", &self.backup_ports)
            .field("trust", &self.trust)
            .field("account", &self.account)
            .field("password", &"<redacted>")
            .field("connect_timeout", &self.connect_timeout)
            .field("tcp_connect_timeout", &self.tcp_connect_timeout)
            .field("login_timeout", &self.login_timeout)
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("request_timeout", &self.request_timeout)
            .field("reconnect", &self.reconnect)
            .field("dedup", &self.dedup)
            .field("dedup_keep_days", &self.dedup_keep_days)
            .field("backfill", &self.backfill)
            .finish()
    }
}

impl ConnectOptions {
    /// Options with the defaults: no backup ports, automatic reconnect with
    /// [`ReconnectPolicy::default`], [`DedupMode::Drop`], and backfill on.
    pub fn new(addr: impl Into<String>, trust: TrustAnchor, account: FullAccount, password: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            backup_ports: Vec::new(),
            trust,
            account,
            password: password.into(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            tcp_connect_timeout: DEFAULT_TCP_CONNECT_TIMEOUT,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            reconnect: Some(ReconnectPolicy::default()),
            dedup: DedupMode::Drop,
            dedup_keep_days: DEFAULT_DEDUP_KEEP_DAYS,
            backfill: true,
        }
    }

    /// Checks the values that would otherwise fail later in a less obvious way.
    pub fn validate(&self) -> Result<(), ClientError> {
        if self.addr.trim().is_empty() {
            return Err(ClientError::Config("gateway address is empty".into()));
        }
        crate::tls::tls_name(&self.addr)?;
        check_backup_ports(&self.backup_ports)?;
        if self.password.len() > kunlun_common::wire::client::MAX_PASSWORD_LEN {
            return Err(ClientError::Config(format!(
                "password exceeds {} bytes",
                kunlun_common::wire::client::MAX_PASSWORD_LEN
            )));
        }
        if self.heartbeat_interval.is_zero() {
            return Err(ClientError::Config("heartbeat interval must be greater than 0".into()));
        }
        if self.login_timeout.is_zero()
            || self.connect_timeout.is_zero()
            || self.tcp_connect_timeout.is_zero()
            || self.request_timeout.is_zero()
        {
            return Err(ClientError::Config("timeouts must be greater than 0".into()));
        }
        Ok(())
    }
}

/// Checks a list of backup ports: at most [`MAX_BACKUP_PORTS`], none of them 0
/// ([`ClientError::Config`] otherwise).
pub fn check_backup_ports(ports: &[u16]) -> Result<(), ClientError> {
    if ports.len() > MAX_BACKUP_PORTS {
        return Err(ClientError::Config(format!(
            "{} backup ports; at most {MAX_BACKUP_PORTS} are allowed",
            ports.len()
        )));
    }
    if ports.contains(&0) {
        return Err(ClientError::Config("backup port 0 is not a port".into()));
    }
    Ok(())
}

/// Reads a setting of backup ports such as `KUNLUN_GATEWAY_BACKUP_PORTS`; returns the ports and
/// notes on what was not used (for the caller to log as warnings).
///
/// - Unset (`None`), empty or blank: [`DEFAULT_BACKUP_PORTS`].
/// - `none` (any case): no backup ports.
/// - Otherwise a comma-separated list of ports `1..=65535`; blanks around the items and empty
///   items are ignored. An item that is not such a port, or repeats an earlier one, is skipped with
///   a note and the others are kept. When no item is usable the result is
///   [`DEFAULT_BACKUP_PORTS`], with a note.
/// - At most [`MAX_BACKUP_PORTS`] are kept; the rest are skipped with a note.
///
/// A port equal to the primary address's port is left in; the dialer tries it once.
pub fn parse_backup_ports(text: Option<&str>) -> (Vec<u16>, Vec<String>) {
    let defaults = DEFAULT_BACKUP_PORTS.to_vec();
    let text = match text.map(str::trim) {
        None | Some("") => {
            return (defaults, Vec::new());
        }
        Some(t) => t,
    };
    if text.eq_ignore_ascii_case("none") {
        return (Vec::new(), Vec::new());
    }
    let mut ports: Vec<u16> = Vec::new();
    let mut notes = Vec::new();
    for item in text.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        match item.parse::<u16>() {
            Ok(port) if port != 0 && ports.contains(&port) => {
                notes.push(format!("backup port {port} is listed twice; the repeat is ignored"))
            }
            Ok(port) if port != 0 => ports.push(port),
            _ => notes.push(format!(
                "backup port {item:?} is not a port number (1-65535); it is ignored"
            )),
        }
    }
    if ports.is_empty() {
        notes.push(format!(
            "no usable backup port in {text:?}; the defaults {} are used",
            join_ports(&defaults)
        ));
        return (defaults, notes);
    }
    if ports.len() > MAX_BACKUP_PORTS {
        let rest = ports.split_off(MAX_BACKUP_PORTS);
        notes.push(format!(
            "at most {MAX_BACKUP_PORTS} backup ports are used; {} are ignored",
            join_ports(&rest)
        ));
    }
    (ports, notes)
}

fn join_ports(ports: &[u16]) -> String {
    ports.iter().map(u16::to_string).collect::<Vec<_>>().join(",")
}

/// Host part of `host:port` (brackets around IPv6 literals removed).
pub(crate) fn host_of(addr: &str) -> &str {
    let addr = addr.trim();
    if let Some(rest) = addr.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match addr.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => addr,
    }
}

/// Chained construction of [`ConnectOptions`]; obtained from [`Client::builder`].
///
/// `trust`, `account`, and `password` are required; everything else has a default.
#[derive(Debug, Clone)]
pub struct ClientBuilder {
    addr: String,
    backup_ports: Vec<u16>,
    trust: Option<TrustAnchor>,
    account: Option<FullAccount>,
    password: Option<String>,
    connect_timeout: Duration,
    tcp_connect_timeout: Duration,
    login_timeout: Duration,
    heartbeat_interval: Duration,
    request_timeout: Duration,
    reconnect: Option<ReconnectPolicy>,
    dedup: DedupMode,
    dedup_keep_days: usize,
    backfill: bool,
}

impl ClientBuilder {
    pub(crate) fn new(addr: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            backup_ports: Vec::new(),
            trust: None,
            account: None,
            password: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            tcp_connect_timeout: DEFAULT_TCP_CONNECT_TIMEOUT,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
            heartbeat_interval: DEFAULT_HEARTBEAT_INTERVAL,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            reconnect: Some(ReconnectPolicy::default()),
            dedup: DedupMode::Drop,
            dedup_keep_days: DEFAULT_DEDUP_KEEP_DAYS,
            backfill: true,
        }
    }

    /// How the server certificate is verified (required).
    pub fn trust(mut self, trust: TrustAnchor) -> Self {
        self.trust = Some(trust);
        self
    }

    /// Account to log in with (required).
    pub fn account(mut self, account: FullAccount) -> Self {
        self.account = Some(account);
        self
    }

    /// Password (required).
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// Backup ports on the host of the address, tried in this order when the address cannot be
    /// reached (none by default; see [`ConnectOptions::backup_ports`]).
    pub fn backup_ports(mut self, ports: impl IntoIterator<Item = u16>) -> Self {
        self.backup_ports = ports.into_iter().collect();
        self
    }

    /// Upper bound for TCP connect plus TLS handshake of one address.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Upper bound for the TCP connect to one address when there are backup ports (default 4 s).
    pub fn tcp_connect_timeout(mut self, timeout: Duration) -> Self {
        self.tcp_connect_timeout = timeout;
        self
    }

    /// Wait for the login response.
    pub fn login_timeout(mut self, timeout: Duration) -> Self {
        self.login_timeout = timeout;
        self
    }

    /// Heartbeat interval.
    pub fn heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = interval;
        self
    }

    /// Wait for a query response or a heartbeat answer.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Reconnect automatically with `policy` (on by default with [`ReconnectPolicy::default`]).
    pub fn reconnect(mut self, policy: ReconnectPolicy) -> Self {
        self.reconnect = Some(policy);
        self
    }

    /// Do not reconnect; the event stream ends after the first disconnect.
    pub fn no_reconnect(mut self) -> Self {
        self.reconnect = None;
        self
    }

    /// Handling of duplicate execution reports (default [`DedupMode::Drop`]).
    pub fn dedup(mut self, mode: DedupMode) -> Self {
        self.dedup = mode;
        self
    }

    /// Number of trading days the dedup set remembers (default 3).
    pub fn dedup_keep_days(mut self, days: usize) -> Self {
        self.dedup_keep_days = days;
        self
    }

    /// Whether to query missed reports after a reconnect (default on).
    pub fn backfill(mut self, enabled: bool) -> Self {
        self.backfill = enabled;
        self
    }

    /// Validates and returns the options without connecting.
    pub fn build(self) -> Result<ConnectOptions, ClientError> {
        let trust = self.trust.ok_or_else(|| {
            ClientError::Config("a trust anchor is required (CA file, CA bytes, or InsecureDev)".into())
        })?;
        let account = self
            .account
            .ok_or_else(|| ClientError::Config("an account is required".into()))?;
        let password = self
            .password
            .ok_or_else(|| ClientError::Config("a password is required".into()))?;
        let mut opts = ConnectOptions::new(self.addr, trust, account, password);
        opts.backup_ports = self.backup_ports;
        opts.connect_timeout = self.connect_timeout;
        opts.tcp_connect_timeout = self.tcp_connect_timeout;
        opts.login_timeout = self.login_timeout;
        opts.heartbeat_interval = self.heartbeat_interval;
        opts.request_timeout = self.request_timeout;
        opts.reconnect = self.reconnect;
        opts.dedup = self.dedup;
        opts.dedup_keep_days = self.dedup_keep_days;
        opts.backfill = self.backfill;
        opts.validate()?;
        Ok(opts)
    }

    /// Connects, logs in, and returns the client handle with its event stream.
    ///
    /// A failure of this first login is returned as an error; automatic reconnect only
    /// applies to connections lost after it succeeded.
    pub async fn connect(self) -> Result<(Client, Events), ClientError> {
        Client::connect(self.build()?).await
    }

    /// Like [`ClientBuilder::connect`], returning the synchronous facade.
    #[cfg(feature = "blocking")]
    pub fn connect_blocking(
        self,
    ) -> Result<(crate::blocking::BlockingClient, std::sync::mpsc::Receiver<crate::Event>), ClientError> {
        crate::blocking::BlockingClient::connect(self.build()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    #[test]
    fn default_backoff_starts_at_half_a_second_and_caps_at_thirty() {
        let p = ReconnectPolicy::default();
        assert_eq!(p.delay_with_spread(1, false, 0.0), Duration::from_millis(500));
        assert_eq!(p.delay_with_spread(2, false, 0.0), Duration::from_secs(1));
        assert_eq!(p.delay_with_spread(3, false, 0.0), Duration::from_secs(2));
        assert_eq!(p.delay_with_spread(20, false, 0.0), Duration::from_secs(30));
        assert_eq!(p.delay_with_spread(u32::MAX, false, 1.0), Duration::from_secs(30));
    }

    #[test]
    fn jitter_stays_inside_the_band() {
        let p = ReconnectPolicy::default();
        assert_eq!(p.delay_with_spread(1, false, -1.0), Duration::from_millis(400));
        assert_eq!(p.delay_with_spread(1, false, 1.0), Duration::from_millis(600));
        for _ in 0..200 {
            let d = p.delay(1, false);
            assert!(
                d >= Duration::from_millis(400) && d <= Duration::from_millis(600),
                "{d:?}"
            );
        }
    }

    #[test]
    fn closed_before_login_waits_longer() {
        let p = ReconnectPolicy::default();
        assert_eq!(p.delay_with_spread(1, true, 0.0), Duration::from_secs(15));
        assert_eq!(p.delay_with_spread(10, true, 0.0), Duration::from_secs(30));
    }

    #[test]
    fn host_of_strips_the_port_and_the_ipv6_brackets() {
        assert_eq!(host_of("gw.example.com:8888"), "gw.example.com");
        assert_eq!(host_of("127.0.0.1:8888"), "127.0.0.1");
        assert_eq!(host_of("[::1]:8888"), "::1");
        assert_eq!(host_of(" [2001:db8::1]:8888 "), "2001:db8::1");
        assert_eq!(host_of("localhost"), "localhost");
        assert_eq!(host_of(":8888"), "");
        let o = ConnectOptions::new("localhost:8888", TrustAnchor::InsecureDev, fa(), "pw");
        assert!(o.validate().is_ok());
        assert!(o.reconnect.is_some());
        assert_eq!(o.dedup, DedupMode::Drop);
    }

    #[test]
    fn an_address_without_a_usable_host_is_a_config_error() {
        for addr in ["", ":8888", "[]:8888", "bad host:8888"] {
            let o = ConnectOptions::new(addr, TrustAnchor::InsecureDev, fa(), "pw");
            assert!(matches!(o.validate(), Err(ClientError::Config(_))), "{addr:?}");
        }
        let built = Client::builder("bad host:8888")
            .trust(TrustAnchor::InsecureDev)
            .account(fa())
            .password("pw")
            .build();
        assert!(matches!(built, Err(ClientError::Config(_))));
    }

    #[test]
    fn builder_requires_trust_account_and_password() {
        assert!(matches!(Client::builder("h:1").build(), Err(ClientError::Config(_))));
        assert!(matches!(
            Client::builder("h:1")
                .trust(TrustAnchor::InsecureDev)
                .account(fa())
                .build(),
            Err(ClientError::Config(_))
        ));
        let o = Client::builder("h:1")
            .trust(TrustAnchor::InsecureDev)
            .account(fa())
            .password("pw")
            .no_reconnect()
            .dedup(DedupMode::Flag)
            .build()
            .unwrap();
        assert_eq!(o.addr, "h:1");
        assert!(o.reconnect.is_none());
        assert_eq!(o.dedup, DedupMode::Flag);
    }

    #[test]
    fn debug_hides_the_password() {
        let o = ConnectOptions::new("h:1", TrustAnchor::CaPem(vec![1, 2, 3]), fa(), "secret-pw");
        let s = format!("{o:?}");
        assert!(!s.contains("secret-pw"), "{s}");
        assert!(s.contains("CaPem(3 bytes)"), "{s}");
        assert!(s.contains("backup_ports: []"), "{s}");
    }

    #[test]
    fn the_library_has_no_backup_ports_unless_given() {
        let o = ConnectOptions::new("h:1", TrustAnchor::InsecureDev, fa(), "pw");
        assert!(o.backup_ports.is_empty());
        assert_eq!(o.tcp_connect_timeout, Duration::from_secs(4));
        let built = Client::builder("h:8888")
            .trust(TrustAnchor::InsecureDev)
            .account(fa())
            .password("pw")
            .build()
            .unwrap();
        assert!(built.backup_ports.is_empty());

        let built = Client::builder("h:8888")
            .trust(TrustAnchor::InsecureDev)
            .account(fa())
            .password("pw")
            .backup_ports([8889, 8890])
            .tcp_connect_timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        assert_eq!(
            (built.backup_ports.as_slice(), built.tcp_connect_timeout),
            (&[8889, 8890][..], Duration::from_secs(2))
        );
        assert!(format!("{built:?}").contains("backup_ports: [8889, 8890]"));
    }

    #[test]
    fn backup_ports_are_checked() {
        let with = |ports: &[u16]| {
            let mut o = ConnectOptions::new("h:8888", TrustAnchor::InsecureDev, fa(), "pw");
            o.backup_ports = ports.to_vec();
            o.validate()
        };
        assert!(with(&[8889, 8890, 8891, 8892]).is_ok());
        assert!(
            with(&[8888, 8889, 8889]).is_ok(),
            "the primary's port and repeats are dropped when dialing"
        );
        assert!(
            matches!(with(&[1, 2, 3, 4, 5]), Err(ClientError::Config(_))),
            "more than four"
        );
        assert!(matches!(with(&[8889, 0]), Err(ClientError::Config(_))), "port 0");
        let mut o = ConnectOptions::new("h:8888", TrustAnchor::InsecureDev, fa(), "pw");
        o.tcp_connect_timeout = Duration::ZERO;
        assert!(matches!(o.validate(), Err(ClientError::Config(_))));
        assert!(matches!(check_backup_ports(&[0]), Err(ClientError::Config(_))));
        assert!(check_backup_ports(&[]).is_ok());
    }

    #[test]
    fn parsing_backup_ports_unset_blank_and_none() {
        assert_eq!(DEFAULT_BACKUP_PORTS, [8889, 8890]);
        for unset in [None, Some(""), Some("   "), Some("\t\n")] {
            assert_eq!(
                parse_backup_ports(unset),
                (vec![8889, 8890], Vec::<String>::new()),
                "{unset:?}"
            );
        }
        for none in ["none", "NONE", " None "] {
            assert_eq!(
                parse_backup_ports(Some(none)),
                (Vec::new(), Vec::<String>::new()),
                "{none:?}"
            );
        }
    }

    #[test]
    fn parsing_backup_ports_lists() {
        assert_eq!(parse_backup_ports(Some("8889,8890")), (vec![8889, 8890], vec![]));
        assert_eq!(
            parse_backup_ports(Some(" 9001 , 9002,,9003, ")),
            (vec![9001, 9002, 9003], vec![]),
            "blanks and empty items"
        );
        assert_eq!(parse_backup_ports(Some("443")), (vec![443], vec![]));
        assert_eq!(parse_backup_ports(Some("65535")), (vec![65535], vec![]));

        // Bad items are skipped with a note each; the rest is kept.
        let (ports, notes) = parse_backup_ports(Some("8889,abc,0,65536,-1,8890"));
        assert_eq!(ports, [8889, 8890]);
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(
            notes[0].contains("\"abc\"") && notes[1].contains("\"0\"") && notes[2].contains("\"65536\""),
            "{notes:?}"
        );

        let (ports, notes) = parse_backup_ports(Some("8889,8890,8889"));
        assert_eq!(ports, [8889, 8890]);
        assert!(
            notes.len() == 1 && notes[0].contains("8889 is listed twice"),
            "{notes:?}"
        );

        // Nothing usable: the defaults, with a note.
        for bad in ["abc", "0", "x,y", ",", "70000"] {
            let (ports, notes) = parse_backup_ports(Some(bad));
            assert_eq!(ports, DEFAULT_BACKUP_PORTS, "{bad:?}");
            assert!(
                notes.last().is_some_and(|n| n.contains("8889,8890")),
                "{bad:?}: {notes:?}"
            );
        }

        // At most four.
        let (ports, notes) = parse_backup_ports(Some("1,2,3,4,5,6"));
        assert_eq!(ports, [1, 2, 3, 4]);
        assert!(notes.len() == 1 && notes[0].contains("5,6"), "{notes:?}");
        assert!(check_backup_ports(&ports).is_ok(), "parsed ports always pass the check");
    }
}
