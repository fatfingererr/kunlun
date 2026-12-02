//! TLS client connector and the dialer that opens a gateway connection.
//!
//! - The crypto provider (ring) is chosen when the configuration is built, so nothing depends
//!   on a process-wide default provider.
//! - Trust comes only from [`TrustAnchor`]: CA certificates from a file or from bytes, or no
//!   verification for local development. The operating system trust store is never read and
//!   no client certificate is presented.
//! - The TLS name (SNI and certificate verification) is the host part of the gateway address;
//!   the certificate must list that DNS name or IP address among its subject alternative names.
//! - Failures inside the TLS layer become [`ClientError::Tls`]; plain network failures stay
//!   [`ClientError::Io`], which keeps the retry decision accurate.
//!
//! # Targets and rounds
//!
//! A [`TlsDialer`] has one or more targets: the primary address (target 0), then the host of
//! that address with each backup port (targets 1, 2, …). Every target shares the host, so the
//! TLS name and the certificate are the same for all of them. One dial is one round over the
//! targets:
//!
//! - The host is resolved once per round. A resolution failure ends the round
//!   ([`ClientError::Io`]) without trying another port.
//! - The targets are tried one after another, starting from the target whose login was last
//!   accepted ([`TlsDialer::mark_good`]; the primary until then, kept in memory only) and
//!   wrapping around. Nothing probes the other targets meanwhile, and a working target is never
//!   left for the primary.
//! - A failure while connecting (TCP refused, unreachable or timed out; the TLS handshake
//!   closed, reset or timed out) moves on to the next target. A failure raised by TLS itself (an
//!   unverifiable certificate) ends the round with [`ClientError::Tls`]: every target presents
//!   the same certificate, and each try would count against the client's address at the
//!   gateway.
//! - With more than one target the TCP connect of each is bounded by the TCP connect timeout
//!   ([`crate::DEFAULT_TCP_CONNECT_TIMEOUT`]); TCP connect plus TLS handshake of a target stay
//!   within the connect timeout. With one target only the connect timeout applies.
//! - A round that ends early reports the failure that ended it; when every target failed, the
//!   first retryable error in the order tried, else the first error. Each target's failure is
//!   logged as `client.dial: target.failed idx= addr= phase=dns|tcp|tls err=`.
//! - The round is over once a target's TLS handshake succeeded: whatever happens on that
//!   connection afterwards (the login, its answer, a close) never switches to another target in
//!   the same round.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::net::TcpStream;
use tokio::sync::OnceCell;
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tracing::warn;

use crate::config::{
    check_backup_ports, host_of, ConnectOptions, TrustAnchor, DEFAULT_CONNECT_TIMEOUT, DEFAULT_TCP_CONNECT_TIMEOUT,
};
use crate::error::ClientError;
use crate::supervisor::Dial;

/// Verifier that accepts any server certificate but still checks handshake signatures.
#[derive(Debug)]
struct AcceptAnyServerCert(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAnyServerCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn parse_ca_pem(pem: &[u8], origin: &str) -> Result<Vec<CertificateDer<'static>>, ClientError> {
    let certs = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ClientError::Tls(format!("failed to parse CA certificates from {origin}: {e}")))?;
    if certs.is_empty() {
        return Err(ClientError::Tls(format!("{origin} contains no certificates")));
    }
    Ok(certs)
}

/// Builds the TLS connector for `trust`.
pub(crate) fn connector(trust: &TrustAnchor) -> Result<TlsConnector, ClientError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| ClientError::Tls(format!("TLS configuration failed: {e}")))?;
    let roots = |certs: Vec<CertificateDer<'static>>| -> Result<rustls::RootCertStore, ClientError> {
        let mut roots = rustls::RootCertStore::empty();
        for c in certs {
            roots
                .add(c)
                .map_err(|e| ClientError::Tls(format!("unusable CA certificate: {e}")))?;
        }
        Ok(roots)
    };
    let cfg = match trust {
        TrustAnchor::CaPemFile(path) => {
            let pem = std::fs::read(path)
                .map_err(|e| ClientError::Tls(format!("failed to read CA file {}: {e}", path.display())))?;
            let certs = parse_ca_pem(&pem, &format!("CA file {}", path.display()))?;
            builder.with_root_certificates(roots(certs)?).with_no_client_auth()
        }
        TrustAnchor::CaPem(pem) => {
            let certs = parse_ca_pem(pem, "the CA bytes")?;
            builder.with_root_certificates(roots(certs)?).with_no_client_auth()
        }
        TrustAnchor::InsecureDev => {
            warn!("client.tls: insecure_dev note=\"server certificate verification is disabled; use for local development only\"");
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert(provider)))
                .with_no_client_auth()
        }
    };
    Ok(TlsConnector::from(Arc::new(cfg)))
}

/// Maps a handshake failure: errors raised by rustls are TLS errors, the rest are I/O.
fn handshake_error(e: std::io::Error) -> ClientError {
    match e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(tls) => ClientError::Tls(format!("TLS handshake failed: {tls}")),
        None => ClientError::from(e),
    }
}

/// TLS name of the gateway at `addr`: the host part, as a DNS name or an IP address.
pub(crate) fn tls_name(addr: &str) -> Result<ServerName<'static>, ClientError> {
    let host = host_of(addr);
    if host.is_empty() {
        return Err(ClientError::Config(format!("gateway address {addr:?} has no host")));
    }
    ServerName::try_from(host.to_string()).map_err(|e| {
        ClientError::Config(format!(
            "gateway address {addr:?}: host {host:?} is neither a DNS name nor an IP address: {e}"
        ))
    })
}

/// Host (an IPv6 host without its brackets) and port of `host:port`.
fn split_host_port(addr: &str) -> Option<(&str, u16)> {
    let addr = addr.trim();
    let (host, port) = match addr.strip_prefix('[') {
        Some(rest) => {
            let (host, tail) = rest.split_once(']')?;
            (host, tail.strip_prefix(':')?)
        }
        None => {
            let (host, port) = addr.rsplit_once(':')?;
            if host.contains(':') {
                return None;
            }
            (host, port)
        }
    };
    Some((host, port.parse().ok()?))
}

/// `host:port`, with an IPv6 host in brackets.
fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// One address a [`TlsDialer`] connects to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TargetInfo {
    /// 0 for the primary address, 1 for the first backup port, and so on.
    pub index: usize,
    /// `host:port` (an IPv6 host in brackets): the primary address as given, or its host with a
    /// backup port.
    pub addr: String,
}

/// A connection a dialer opened, and the target it is connected to.
#[derive(Debug)]
pub struct Dialed<S> {
    /// The connected stream.
    pub stream: S,
    /// Where the stream goes.
    pub target: TargetInfo,
}

/// Time limits of a [`TlsDialer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialTimeouts {
    /// Resolving the host, TCP connect and TLS handshake of one target together.
    pub connect: Duration,
    /// TCP connect of one target when the dialer has more than one target; unused otherwise.
    pub tcp_connect: Duration,
}

impl DialTimeouts {
    /// `connect` for one target, and [`DEFAULT_TCP_CONNECT_TIMEOUT`] for the TCP connect of each
    /// of several targets.
    pub fn new(connect: Duration) -> Self {
        Self {
            connect,
            tcp_connect: DEFAULT_TCP_CONNECT_TIMEOUT,
        }
    }
}

impl Default for DialTimeouts {
    fn default() -> Self {
        Self::new(DEFAULT_CONNECT_TIMEOUT)
    }
}

/// The step of a connection attempt that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Resolving the host
    Dns,
    /// TCP connect
    Tcp,
    /// TLS handshake
    Tls,
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Phase::Dns => "dns",
            Phase::Tcp => "tcp",
            Phase::Tls => "tls",
        })
    }
}

/// How the attempt on one target failed.
#[derive(Debug, Clone)]
pub(crate) struct Failure {
    pub(crate) phase: Phase,
    pub(crate) error: ClientError,
}

impl Failure {
    pub(crate) fn new(phase: Phase, error: ClientError) -> Self {
        Self { phase, error }
    }

    /// Whether no other target can do better: the host could not be resolved, or TLS itself
    /// refused (the certificate, which every target shares).
    fn ends_round(&self) -> bool {
        self.phase == Phase::Dns || matches!(self.error, ClientError::Tls(_))
    }
}

/// One round over `count` targets: `attempt(i)` for each target in turn, from `start` and
/// wrapping around, until one succeeds or a failure ends the round. Returns the target that
/// succeeded with what its attempt gave, or every failure in the order tried.
pub(crate) async fn run_round<T, F, Fut>(
    count: usize,
    start: usize,
    mut attempt: F,
) -> Result<(usize, T), Vec<(usize, Failure)>>
where
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Result<T, Failure>>,
{
    let mut failures = Vec::new();
    for k in 0..count {
        let i = (start + k) % count;
        match attempt(i).await {
            Ok(t) => {
                return Ok((i, t));
            }
            Err(f) => {
                let ends = f.ends_round();
                failures.push((i, f));
                if ends {
                    break;
                }
            }
        }
    }
    Err(failures)
}

/// The error of a failed round: the failure that ended it early, else the first retryable
/// failure in the order tried, else the first failure.
pub(crate) fn round_error(mut failures: Vec<(usize, Failure)>) -> ClientError {
    let pick = if failures.last().is_some_and(|(_, f)| f.ends_round()) {
        failures.len() - 1
    } else {
        failures.iter().position(|(_, f)| f.error.is_retryable()).unwrap_or(0)
    };
    if pick < failures.len() {
        failures.swap_remove(pick).1.error
    } else {
        ClientError::Config("the dialer has no target".into())
    }
}

/// Resolves `host` to its addresses.
async fn resolve(host: &str) -> Result<Vec<IpAddr>, ClientError> {
    let ips: Vec<IpAddr> = tokio::net::lookup_host((host, 0)).await?.map(|a| a.ip()).collect();
    if ips.is_empty() {
        return Err(ClientError::io(
            std::io::ErrorKind::NotFound,
            format!("{host} resolves to no address"),
        ));
    }
    Ok(ips)
}

/// Opens TCP plus TLS connections to the gateway: the primary address and its backup ports
/// (see the module documentation for how one round tries them).
///
/// The dialer of [`crate::Client`]; other clients of the gateway (the manager SDK, the update
/// client) use it through [`TlsDialer::to`] or [`TlsDialer::to_targets`] so every kunlun client
/// verifies and reaches the gateway the same way.
pub struct TlsDialer {
    /// The host of every target, without the brackets of an IPv6 host
    host: String,
    tls_name: ServerName<'static>,
    targets: Vec<TargetInfo>,
    /// Port of each target, in the order of `targets`
    ports: Vec<u16>,
    connector: TlsConnector,
    timeouts: DialTimeouts,
    /// Target the next round starts at
    start: AtomicUsize,
}

impl std::fmt::Debug for TlsDialer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsDialer")
            .field("targets", &self.targets)
            .field("timeouts", &self.timeouts)
            .field("start", &self.start.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl TlsDialer {
    /// Builds the connector and derives the TLS name and the targets from the options once, so
    /// every later dial reuses them.
    pub(crate) fn new(opts: &ConnectOptions) -> Result<Self, ClientError> {
        let timeouts = DialTimeouts {
            connect: opts.connect_timeout,
            tcp_connect: opts.tcp_connect_timeout,
        };
        Self::to_targets(&opts.addr, &opts.backup_ports, &opts.trust, timeouts)
    }

    /// Dialer of the gateway at `addr` alone (`host:port`; the host is the TLS name and must be
    /// in the gateway certificate) verified with `trust`; `timeout` bounds TCP connect plus TLS
    /// handshake. Fails like [`TlsDialer::to_targets`].
    pub fn to(addr: &str, trust: &TrustAnchor, timeout: Duration) -> Result<Self, ClientError> {
        Self::to_targets(addr, &[], trust, DialTimeouts::new(timeout))
    }

    /// Dialer of the gateway at `primary` (`host:port`; the host is the TLS name and must be in
    /// the gateway certificate) and at the same host with each of `backup_ports`, in that order,
    /// verified with `trust`. A backup port equal to the primary's port or to an earlier backup
    /// port is left out. Fails with [`ClientError::Config`] for an address without a usable host
    /// or port and for backup ports [`crate::check_backup_ports`] refuses, and with
    /// [`ClientError::Tls`] for an unusable trust anchor.
    pub fn to_targets(
        primary: &str,
        backup_ports: &[u16],
        trust: &TrustAnchor,
        timeouts: DialTimeouts,
    ) -> Result<Self, ClientError> {
        let tls_name = tls_name(primary)?;
        check_backup_ports(backup_ports)?;
        let (host, port) = split_host_port(primary)
            .ok_or_else(|| ClientError::Config(format!("gateway address {primary:?} has no port")))?;
        let mut targets = vec![TargetInfo {
            index: 0,
            addr: primary.trim().to_string(),
        }];
        let mut ports = vec![port];
        for &p in backup_ports {
            if !ports.contains(&p) {
                targets.push(TargetInfo {
                    index: targets.len(),
                    addr: join_host_port(host, p),
                });
                ports.push(p);
            }
        }
        Ok(Self {
            host: host.to_string(),
            tls_name,
            targets,
            ports,
            connector: connector(trust)?,
            timeouts,
            start: AtomicUsize::new(0),
        })
    }

    /// The targets in the order of their index: the primary address, then each backup port.
    pub fn targets(&self) -> &[TargetInfo] {
        &self.targets
    }

    /// Makes the next round start at target `index`; the caller marks the target whose login
    /// was accepted. An index without a target is ignored.
    pub fn mark_good(&self, index: usize) {
        if index < self.targets.len() {
            self.start.store(index, Ordering::Relaxed);
        }
    }

    /// Limit of the TCP connect of one target: only with more than one target.
    fn tcp_timeout(&self) -> Option<Duration> {
        (self.targets.len() > 1).then_some(self.timeouts.tcp_connect)
    }

    /// One round over the targets: the first connection whose TLS handshake succeeded, with its
    /// target. Fails with the round's error: [`ClientError::Tls`] for a failure inside TLS (an
    /// unverifiable certificate), [`ClientError::Io`] for a network failure,
    /// [`ClientError::Timeout`] when a target took longer than its time limits.
    pub async fn connect(&self) -> Result<Dialed<TlsStream<TcpStream>>, ClientError> {
        let resolved = OnceCell::new();
        let this = self;
        let resolved_ref = &resolved;
        let start = self.start.load(Ordering::Relaxed) % self.targets.len();
        let round = run_round(self.targets.len(), start, move |i| async move {
            let r = this.open(i, resolved_ref).await;
            if let Err(f) = &r {
                warn!(
                    "client.dial: target.failed idx={i} addr=\"{}\" phase={} err=\"{}\"",
                    this.targets[i].addr, f.phase, f.error
                );
            }
            r
        })
        .await;
        match round {
            Ok((i, stream)) => Ok(Dialed {
                stream,
                target: self.targets[i].clone(),
            }),
            Err(failures) => Err(round_error(failures)),
        }
    }

    /// Connects to target `index`; the host is resolved by the first target of the round.
    async fn open(&self, index: usize, resolved: &OnceCell<Vec<IpAddr>>) -> Result<TlsStream<TcpStream>, Failure> {
        let deadline = Instant::now() + self.timeouts.connect;
        let overall = || ClientError::Timeout("TCP connect and TLS handshake");
        let ips = match tokio::time::timeout_at(deadline, resolved.get_or_try_init(|| resolve(&self.host))).await {
            Err(_) => {
                return Err(Failure::new(Phase::Dns, overall()));
            }
            Ok(Err(e)) => {
                return Err(Failure::new(Phase::Dns, e));
            }
            Ok(Ok(ips)) => ips,
        };
        let port = self.ports[index];
        let addrs: Vec<SocketAddr> = ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
        let tcp_deadline = match self.tcp_timeout() {
            Some(limit) => deadline.min(Instant::now() + limit),
            None => deadline,
        };
        let tcp = match tokio::time::timeout_at(tcp_deadline, TcpStream::connect(&addrs[..])).await {
            Err(_) if tcp_deadline < deadline => {
                return Err(Failure::new(Phase::Tcp, ClientError::Timeout("TCP connect")));
            }
            Err(_) => {
                return Err(Failure::new(Phase::Tcp, overall()));
            }
            Ok(Err(e)) => {
                return Err(Failure::new(Phase::Tcp, e.into()));
            }
            Ok(Ok(s)) => s,
        };
        let _ = tcp.set_nodelay(true);
        match tokio::time::timeout_at(deadline, self.connector.connect(self.tls_name.clone(), tcp)).await {
            Err(_) => Err(Failure::new(Phase::Tls, overall())),
            Ok(Err(e)) => Err(Failure::new(Phase::Tls, handshake_error(e))),
            Ok(Ok(s)) => Ok(s),
        }
    }
}

impl Dial for TlsDialer {
    type Stream = TlsStream<TcpStream>;

    async fn dial(&self) -> Result<Dialed<Self::Stream>, ClientError> {
        self.connect().await
    }

    fn mark_good(&self, index: usize) {
        TlsDialer::mark_good(self, index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_anchor_errors_are_tls_errors() {
        assert!(matches!(
            connector(&TrustAnchor::CaPem(b"not a pem".to_vec())),
            Err(ClientError::Tls(_))
        ));
        let missing = std::env::temp_dir().join("kunlun-client-missing-ca.pem");
        assert!(matches!(
            connector(&TrustAnchor::CaPemFile(missing)),
            Err(ClientError::Tls(_))
        ));
        assert!(connector(&TrustAnchor::InsecureDev).is_ok());
    }

    #[test]
    fn the_tls_name_is_the_host_of_the_address() {
        let ip = |s: &str| ServerName::IpAddress(s.parse::<std::net::IpAddr>().unwrap().into());
        assert_eq!(
            tls_name("gw.example.com:8888").unwrap(),
            ServerName::try_from("gw.example.com").unwrap()
        );
        assert_eq!(tls_name("127.0.0.1:8888").unwrap(), ip("127.0.0.1"));
        assert_eq!(tls_name("[::1]:8888").unwrap(), ip("::1"));
        let dialer = TlsDialer::new(&ConnectOptions::new(
            "[::1]:8888",
            TrustAnchor::InsecureDev,
            "A0010000001".parse().unwrap(),
            "pw",
        ))
        .unwrap();
        assert_eq!(dialer.tls_name, ip("::1"));
        assert_eq!(
            dialer.targets(),
            [TargetInfo {
                index: 0,
                addr: "[::1]:8888".into()
            }]
        );
    }

    #[test]
    fn an_invalid_or_empty_host_is_a_config_error() {
        for addr in ["bad host:1", ":1", "[]:1", "localhost", "h:port", "[::1]", "::1"] {
            let opts = ConnectOptions::new(addr, TrustAnchor::InsecureDev, "A0010000001".parse().unwrap(), "pw");
            assert!(matches!(TlsDialer::new(&opts), Err(ClientError::Config(_))), "{addr:?}");
        }
    }

    #[test]
    fn rustls_errors_inside_io_errors_are_tls_errors() {
        let io = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert!(matches!(handshake_error(io), ClientError::Tls(_)));
        let io = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset");
        assert!(matches!(handshake_error(io), ClientError::Io(_)));
    }

    fn addrs(d: &TlsDialer) -> Vec<&str> {
        d.targets().iter().map(|t| t.addr.as_str()).collect()
    }

    #[test]
    fn backup_ports_follow_the_host_of_the_primary_address() {
        let to = |primary: &str, ports: &[u16]| {
            TlsDialer::to_targets(primary, ports, &TrustAnchor::InsecureDev, DialTimeouts::default()).unwrap()
        };
        let d = to("203.0.113.10:8888", &[8889, 8890]);
        assert_eq!(
            addrs(&d),
            ["203.0.113.10:8888", "203.0.113.10:8889", "203.0.113.10:8890"]
        );
        assert_eq!(d.targets().iter().map(|t| t.index).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(addrs(&to("[::1]:8888", &[8889])), ["[::1]:8888", "[::1]:8889"]);
        assert_eq!(
            addrs(&to(" gw.example.com:8888 ", &[8889])),
            ["gw.example.com:8888", "gw.example.com:8889"]
        );
        // The primary's own port and repeats are tried once.
        assert_eq!(addrs(&to("h:8889", &[8889, 8890, 8890])), ["h:8889", "h:8890"]);
        assert_eq!(addrs(&to("h:8888", &[])), ["h:8888"]);
        // Every target has the TLS name of the primary address.
        assert_eq!(
            to("gw.example.com:8888", &[8889]).tls_name,
            ServerName::try_from("gw.example.com").unwrap()
        );
        for bad in [&[0][..], &[1, 2, 3, 4, 5]] {
            let r = TlsDialer::to_targets("h:8888", bad, &TrustAnchor::InsecureDev, DialTimeouts::default());
            assert!(matches!(r, Err(ClientError::Config(_))), "{bad:?}");
        }
    }

    #[test]
    fn only_several_targets_limit_the_tcp_connect() {
        let timeouts = DialTimeouts {
            connect: Duration::from_secs(10),
            tcp_connect: Duration::from_secs(4),
        };
        let one = TlsDialer::to_targets("h:8888", &[], &TrustAnchor::InsecureDev, timeouts).unwrap();
        assert_eq!(
            one.tcp_timeout(),
            None,
            "one target keeps TCP connect plus TLS within the connect timeout alone"
        );
        let same = TlsDialer::to_targets("h:8888", &[8888], &TrustAnchor::InsecureDev, timeouts).unwrap();
        assert_eq!(
            same.tcp_timeout(),
            None,
            "a backup port equal to the primary's is no second target"
        );
        let three = TlsDialer::to_targets("h:8888", &[8889, 8890], &TrustAnchor::InsecureDev, timeouts).unwrap();
        assert_eq!(three.tcp_timeout(), Some(Duration::from_secs(4)));
        assert_eq!(
            TlsDialer::to("h:8888", &TrustAnchor::InsecureDev, Duration::from_secs(3))
                .unwrap()
                .timeouts
                .connect,
            Duration::from_secs(3)
        );
        assert_eq!(
            DialTimeouts::default(),
            DialTimeouts {
                connect: Duration::from_secs(10),
                tcp_connect: Duration::from_secs(4)
            }
        );
    }

    #[test]
    fn mark_good_moves_the_start_of_the_next_round() {
        let d = TlsDialer::to_targets(
            "h:8888",
            &[8889, 8890],
            &TrustAnchor::InsecureDev,
            DialTimeouts::default(),
        )
        .unwrap();
        assert_eq!(
            d.start.load(Ordering::Relaxed),
            0,
            "the first round starts at the primary"
        );
        d.mark_good(2);
        assert_eq!(d.start.load(Ordering::Relaxed), 2);
        d.mark_good(7);
        assert_eq!(
            d.start.load(Ordering::Relaxed),
            2,
            "an index without a target is ignored"
        );
    }

    // ---------------------------------------------------------------- rounds, with scripted attempts

    fn refused() -> Failure {
        Failure::new(
            Phase::Tcp,
            ClientError::io(std::io::ErrorKind::ConnectionRefused, "refused"),
        )
    }

    /// Runs a round over `outcomes.len()` targets from `start`; `outcomes[i]` is what target `i`
    /// gives (`None`: it connects). Returns the result and the targets tried, in order.
    async fn round(outcomes: Vec<Option<Failure>>, start: usize) -> (Result<usize, ClientError>, Vec<usize>) {
        let mut tried = Vec::new();
        let n = outcomes.len();
        let r = run_round(n, start, |i| {
            tried.push(i);
            let outcome = outcomes[i].clone();
            async move {
                match outcome {
                    None => Ok(i),
                    Some(f) => Err(f),
                }
            }
        })
        .await;
        (r.map(|(i, _)| i).map_err(round_error), tried)
    }

    #[tokio::test]
    async fn a_round_tries_the_targets_in_order_from_its_start_and_wraps_around() {
        let (r, tried) = round(vec![None, None, None], 0).await;
        assert_eq!(
            (r.unwrap(), tried),
            (0, vec![0]),
            "the first target that connects ends the round"
        );
        let (r, tried) = round(vec![Some(refused()), None, None], 0).await;
        assert_eq!((r.unwrap(), tried), (1, vec![0, 1]));
        let (r, tried) = round(vec![None, Some(refused()), Some(refused())], 1).await;
        assert_eq!(
            (r.unwrap(), tried),
            (0, vec![1, 2, 0]),
            "from the sticky start, wrapping around"
        );
        let (r, tried) = round(vec![Some(refused()), None, None], 2).await;
        assert_eq!((r.unwrap(), tried), (2, vec![2]));
        let (r, tried) = round(vec![None], 0).await;
        assert_eq!((r.unwrap(), tried), (0, vec![0]), "one target");
    }

    #[tokio::test]
    async fn every_connect_failure_moves_on() {
        let failures = [
            Failure::new(Phase::Tcp, ClientError::Timeout("TCP connect")),
            Failure::new(
                Phase::Tcp,
                ClientError::io(std::io::ErrorKind::HostUnreachable, "unreachable"),
            ),
            Failure::new(
                Phase::Tls,
                ClientError::io(std::io::ErrorKind::ConnectionReset, "reset"),
            ),
            Failure::new(
                Phase::Tls,
                ClientError::io(std::io::ErrorKind::UnexpectedEof, "closed during the handshake"),
            ),
            Failure::new(Phase::Tls, ClientError::Timeout("TCP connect and TLS handshake")),
        ];
        for f in failures {
            let (r, tried) = round(vec![Some(f.clone()), None], 0).await;
            assert_eq!((r.unwrap(), tried), (1, vec![0, 1]), "{f:?}");
        }
    }

    #[tokio::test]
    async fn dns_and_certificate_failures_end_the_round() {
        let dns = Failure::new(
            Phase::Dns,
            ClientError::io(std::io::ErrorKind::NotFound, "no such host"),
        );
        let (r, tried) = round(vec![Some(dns), None, None], 0).await;
        assert_eq!(tried, [0], "no other port is tried after a resolution failure");
        let e = r.unwrap_err();
        assert!(matches!(&e, ClientError::Io(_)) && e.is_retryable(), "{e:?}");

        let cert = Failure::new(
            Phase::Tls,
            ClientError::Tls("TLS handshake failed: invalid peer certificate: UnknownIssuer".into()),
        );
        let (r, tried) = round(vec![Some(cert.clone()), None, None], 0).await;
        assert_eq!(tried, [0], "no other port is tried after a certificate failure");
        let e = r.unwrap_err();
        assert!(matches!(&e, ClientError::Tls(_)) && !e.is_retryable(), "{e:?}");
        // After a port that refused: the round ends with the certificate failure all the same.
        let (r, tried) = round(vec![Some(refused()), Some(cert), None], 0).await;
        assert_eq!(tried, [0, 1]);
        assert!(matches!(r.unwrap_err(), ClientError::Tls(_)));
    }

    #[tokio::test]
    async fn a_failed_round_reports_its_first_retryable_error() {
        let late = Failure::new(Phase::Tcp, ClientError::Timeout("TCP connect"));
        let (r, tried) = round(vec![Some(refused()), Some(late.clone()), Some(late.clone())], 0).await;
        assert_eq!(tried, [0, 1, 2]);
        assert!(
            matches!(r.unwrap_err(), ClientError::Io(_)),
            "the first error in the order tried"
        );
        let (r, _) = round(vec![Some(refused()), Some(late.clone()), Some(late)], 1).await;
        assert!(
            matches!(r.unwrap_err(), ClientError::Timeout("TCP connect")),
            "the order tried, from the start"
        );
        let odd = Failure::new(Phase::Tcp, ClientError::Config("odd".into()));
        let (r, _) = round(vec![Some(odd.clone()), Some(refused())], 0).await;
        assert!(
            matches!(r.unwrap_err(), ClientError::Io(_)),
            "a retryable error before an earlier one that is not"
        );
        let (r, _) = round(vec![Some(odd.clone()), Some(odd)], 0).await;
        assert!(matches!(r.unwrap_err(), ClientError::Config(_)), "else the first");
    }

    // ---------------------------------------------------------------- real sockets

    /// A TLS server on a free loopback port with a fresh development certificate for
    /// `127.0.0.1`: its address, CA certificate, and the number of TCP connections it accepted.
    async fn tls_server() -> (SocketAddr, String, Arc<AtomicUsize>) {
        let dev = kunlun_gateway::tls::generate_dev_certificate(&["127.0.0.1".into()]).unwrap();
        let acceptor = kunlun_gateway::tls::acceptor_from_der(dev.chain, dev.key).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut tls) = acceptor.accept(tcp).await {
                        let mut buf = [0u8; 16];
                        let _ = tokio::io::AsyncReadExt::read(&mut tls, &mut buf).await;
                    }
                });
            }
        });
        (addr, dev.ca_pem, accepted)
    }

    /// A loopback port nobody listens on.
    fn closed_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_primary_moves_on_to_the_backup_port() {
        let (server, ca, accepted) = tls_server().await;
        let primary = format!("127.0.0.1:{}", closed_port());
        let d = TlsDialer::to_targets(
            &primary,
            &[server.port()],
            &TrustAnchor::CaPem(ca.into_bytes()),
            DialTimeouts::default(),
        )
        .unwrap();
        let dialed = d.connect().await.unwrap();
        assert_eq!(
            dialed.target,
            TargetInfo {
                index: 1,
                addr: server.to_string()
            }
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_next_round_starts_at_the_marked_target() {
        let (primary, ca, primary_accepted) = tls_server().await;
        let (backup, backup_ca, backup_accepted) = tls_server().await;
        let mut both = ca.into_bytes();
        both.extend_from_slice(backup_ca.as_bytes());
        let d = TlsDialer::to_targets(
            &primary.to_string(),
            &[backup.port()],
            &TrustAnchor::CaPem(both),
            DialTimeouts::default(),
        )
        .unwrap();
        assert_eq!(d.connect().await.unwrap().target.index, 0);
        d.mark_good(1);
        assert_eq!(
            d.connect().await.unwrap().target.index,
            1,
            "the marked target first, although the primary works"
        );
        assert_eq!(
            (
                primary_accepted.load(Ordering::SeqCst),
                backup_accepted.load(Ordering::SeqCst)
            ),
            (1, 1)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_untrusted_certificate_ends_the_round_before_the_backup_port() {
        let (untrusted, _, untrusted_accepted) = tls_server().await;
        let (trusted, ca, trusted_accepted) = tls_server().await;
        let d = TlsDialer::to_targets(
            &untrusted.to_string(),
            &[trusted.port()],
            &TrustAnchor::CaPem(ca.into_bytes()),
            DialTimeouts::default(),
        )
        .unwrap();
        let e = d.connect().await.unwrap_err();
        assert!(matches!(&e, ClientError::Tls(_)), "{e:?}");
        assert_eq!(untrusted_accepted.load(Ordering::SeqCst), 1);
        assert_eq!(
            trusted_accepted.load(Ordering::SeqCst),
            0,
            "the backup port was never connected"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_target_refused_is_a_retryable_io_error() {
        let d = TlsDialer::to_targets(
            &format!("127.0.0.1:{}", closed_port()),
            &[closed_port()],
            &TrustAnchor::InsecureDev,
            DialTimeouts::default(),
        )
        .unwrap();
        let e = d.connect().await.unwrap_err();
        assert!(matches!(&e, ClientError::Io(_)) && e.is_retryable(), "{e:?}");
    }

    #[tokio::test]
    async fn a_resolution_failure_is_a_dns_failure_that_ends_the_round() {
        let d = TlsDialer::to_targets(
            "no-such-host.invalid:8888",
            &[8889, 8890],
            &TrustAnchor::InsecureDev,
            DialTimeouts::default(),
        )
        .unwrap();
        let resolved = OnceCell::new();
        match d.open(0, &resolved).await {
            Err(f) => {
                assert_eq!(f.phase, Phase::Dns, "{f:?}");
                assert!(f.ends_round());
                assert!(matches!(f.error, ClientError::Io(_) | ClientError::Timeout(_)), "{f:?}");
            }
            // A resolver that answers for every name (the .invalid TLD included) leaves nothing to check.
            Ok(_) => eprintln!("the resolver answered for no-such-host.invalid"),
        }
    }
}
