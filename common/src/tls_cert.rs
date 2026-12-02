//! Private CA and gateway server certificates.
//!
//! Pure functions over PEM text; nothing here reads or writes files. The gateway development
//! mode keeps the results in memory, and `kunlun-secret tls-cert` owns the file I/O.
//!
//! | Function | Result |
//! |---|---|
//! | [`generate_ca`] | Self-signed CA certificate and its private key |
//! | [`issue_server_cert`] | Server certificate signed by a CA, its private key, and the certificate chain |
//! | [`inspect`] / [`inspect_all`] | Subject, issuer, SANs, validity, SHA-256 fingerprint, CA flag ([`CertInfo`], shared with [`crate::tls_inspect`]) |
//!
//! Properties:
//! - Keys are ECDSA P-256, encoded as PKCS#8 PEM (`-----BEGIN PRIVATE KEY-----`).
//! - PEM output uses LF line endings on every platform.
//! - A server certificate names the given CA certificate as its issuer (same subject name, and an
//!   authority key identifier equal to the CA's subject key identifier) and is signed by the CA key.
//!   A client that trusts the CA certificate therefore accepts every server certificate the CA
//!   issues, so restarting the gateway or re-issuing its certificate never requires new client
//!   trust material; only replacing the CA does.
//! - Validity starts one hour before the time of issue (in whole seconds) to tolerate clock skew
//!   between the issuing machine and clients.
//! - Validity ends as [`NotAfter`] says: a number of days after the time of issue, a fixed instant,
//!   or, for a server certificate, the end of validity of its CA. A server certificate never ends
//!   after its CA; ending in the same second is allowed.
//! - Clients that verify with rustls (webpki) check the validity of the server certificate only:
//!   the trusted CA certificate is a trust anchor, whose own validity period is never checked. The
//!   server certificate's end of validity is therefore the moment clients stop connecting.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use time::{Duration, OffsetDateTime};

pub use crate::tls_inspect::CertInfo;
use crate::tls_inspect::{self, InspectError, PEM_CERTIFICATE, PEM_PRIVATE_KEY};

/// Default CA validity in days (about ten years).
pub const DEFAULT_CA_DAYS: u32 = 3650;
/// Default server certificate validity in days.
pub const DEFAULT_SERVER_DAYS: u32 = 825;

/// How far `not_before` lies before the time of issue.
const CLOCK_SKEW: Duration = Duration::hours(1);
/// UTC offset of the local day a bare `YYYY-MM-DD` [`NotAfter`] ends in (UTC+08:00).
const DATE_UTC_OFFSET_HOURS: i64 = 8;

/// Errors from certificate generation and inspection.
#[derive(Debug, thiserror::Error)]
pub enum TlsCertError {
    /// An argument is empty, malformed or out of range.
    #[error("{0}")]
    InvalidInput(String),
    /// PEM text cannot be decoded or holds unexpected blocks.
    #[error("invalid PEM: {0}")]
    Pem(String),
    /// A certificate cannot be parsed or cannot be used for the requested operation.
    #[error("invalid certificate: {0}")]
    Certificate(String),
    /// The CA private key cannot be parsed or does not belong to the CA certificate.
    #[error("invalid CA private key: {0}")]
    CaKey(String),
    /// Building or signing a certificate failed.
    #[error("certificate generation failed: {0}")]
    Generate(#[from] rcgen::Error),
}

/// Result of this module.
pub type Result<T> = std::result::Result<T, TlsCertError>;

/// End of a certificate's validity.
///
/// [`str::parse`] reads the forms below (the `--not-after` values of `kunlun-secret tls-cert`);
/// surrounding whitespace is ignored:
///
/// | Text | Value |
/// |---|---|
/// | `ca` (any letter case) | [`NotAfter::Ca`] |
/// | `YYYY-MM-DD`, e.g. `2027-01-31` | [`NotAfter::At`] 23:59:59 of that day at UTC+08:00, i.e. `2027-01-31T15:59:59Z` |
/// | RFC 3339 with an offset, e.g. `2027-01-31T23:59:59+08:00` or `2027-01-31T15:59:59Z` | [`NotAfter::At`] that instant |
///
/// A bare `u32` converts to [`NotAfter::Days`], so `generate_ca(name, 3650)` means 3650 days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAfter {
    /// Whole days after the time of issue; at least one.
    Days(u32),
    /// A fixed instant after the time of issue. X.509 times have whole seconds, so a fraction of a
    /// second is dropped.
    At(DateTime<Utc>),
    /// The same second as the end of validity of the issuing CA certificate; server certificates
    /// only.
    Ca,
}

impl From<u32> for NotAfter {
    fn from(days: u32) -> Self {
        NotAfter::Days(days)
    }
}

impl fmt::Display for NotAfter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotAfter::Days(days) => write!(f, "{days} days"),
            NotAfter::At(at) => write!(f, "{}", at.format("%Y-%m-%dT%H:%M:%SZ")),
            NotAfter::Ca => f.write_str("the CA's end of validity"),
        }
    }
}

impl FromStr for NotAfter {
    type Err = TlsCertError;

    fn from_str(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("ca") {
            return Ok(NotAfter::Ca);
        }
        let invalid = || {
            TlsCertError::InvalidInput(
                format!(
                    "invalid end of validity {text:?}: expected ca, a date YYYY-MM-DD (23:59:59 UTC+08:00 that day) or an RFC 3339 time such as 2027-01-31T23:59:59+08:00"
                )
            )
        };
        if is_bare_date(text) {
            let at = NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|day| day.and_hms_opt(23, 59, 59))
                .and_then(|local| local.checked_sub_signed(TimeDelta::hours(DATE_UTC_OFFSET_HOURS)))
                .ok_or_else(invalid)?;
            return Ok(NotAfter::At(at.and_utc()));
        }
        let at = DateTime::parse_from_rfc3339(text).map_err(|_| invalid())?;
        Ok(NotAfter::At(whole_seconds(at.with_timezone(&Utc))))
    }
}

/// `YYYY-MM-DD` with exactly four, two and two digits.
fn is_bare_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn whole_seconds(t: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(t.timestamp(), 0).unwrap_or(t)
}

/// A CA certificate and its private key.
#[derive(Clone)]
pub struct CaBundle {
    /// CA certificate PEM: the trust anchor handed to clients
    pub cert_pem: String,
    /// CA private key PEM (PKCS#8); only needed to issue certificates, kept offline
    pub key_pem: String,
}

/// A server certificate issued by a CA.
#[derive(Clone)]
pub struct CertBundle {
    /// Server certificate PEM
    pub cert_pem: String,
    /// Server private key PEM (PKCS#8)
    pub key_pem: String,
    /// Server certificate followed by the issuing CA certificate: what the gateway loads as `cert_path`
    pub chain_pem: String,
}

// Private keys never appear in debug output.
impl fmt::Debug for CaBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaBundle")
            .field("cert_pem", &self.cert_pem)
            .field("key_pem", &"<redacted>")
            .finish()
    }
}

impl fmt::Debug for CertBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertBundle")
            .field("cert_pem", &self.cert_pem)
            .field("key_pem", &"<redacted>")
            .field("chain_pem", &self.chain_pem)
            .finish()
    }
}

/// Generate a self-signed CA certificate named `common_name`, valid until `not_after`
/// ([`NotAfter::Days`] or [`NotAfter::At`]; a bare `u32` is a number of days).
///
/// The CA may sign end-entity certificates only (path length 0).
pub fn generate_ca(common_name: &str, not_after: impl Into<NotAfter>) -> Result<CaBundle> {
    let common_name = common_name.trim();
    if common_name.is_empty() || common_name.chars().any(char::is_control) {
        return Err(TlsCertError::InvalidInput(
            "the CA name must be non-empty text without control characters".into(),
        ));
    }
    let (not_before, not_after) = validity(now(), not_after.into(), None)?;
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, common_name);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params.not_before = not_before;
    params.not_after = not_after;
    let cert = params.self_signed(&key)?;
    Ok(CaBundle {
        cert_pem: encode_pem(PEM_CERTIFICATE, cert.der()),
        key_pem: encode_pem(PEM_PRIVATE_KEY, &key.serialize_der()),
    })
}

/// Issue a server certificate for `subject_alt_names`, signed by `ca` and valid until `not_after`
/// (any [`NotAfter`]; a bare `u32` is a number of days).
///
/// - Each name is an IP address or a DNS name (a leading `*.` wildcard label is allowed).
///   Surrounding whitespace is ignored, DNS names are lowercased, and duplicates are encoded once.
///   The first name also becomes the subject common name.
/// - `ca.cert_pem` must hold exactly one CA certificate and no private key; `ca.key_pem` must be
///   the PKCS#8 private key of that certificate.
/// - Fails when the CA has expired or would expire before the server certificate; ending in the
///   same second as the CA ([`NotAfter::Ca`]) is allowed.
/// - `chain_pem` ends with the CA certificate given in `ca.cert_pem` (same DER bytes).
pub fn issue_server_cert(
    ca: &CaBundle,
    subject_alt_names: &[String],
    not_after: impl Into<NotAfter>,
) -> Result<CertBundle> {
    let spec = not_after.into();
    let names = server_names(subject_alt_names)?;
    let ca_der = ca_certificate_der(&ca.cert_pem)?;
    let (_, ca_cert) = x509_parser::parse_x509_certificate(&ca_der)
        .map_err(|e| TlsCertError::Certificate(format!("CA certificate: {e}")))?;
    if !ca_cert.is_ca() {
        return Err(TlsCertError::Certificate(
            "the CA certificate is not marked as a CA".into(),
        ));
    }
    let ca_key = KeyPair::from_pem(&ca.key_pem).map_err(|e| TlsCertError::CaKey(e.to_string()))?;
    if ca_key.public_key_raw() != ca_cert.public_key().subject_public_key.data.as_ref() {
        return Err(TlsCertError::CaKey("it does not belong to the CA certificate".into()));
    }

    let now = now();
    let ca_not_after = ca_cert.validity().not_after.to_datetime();
    if ca_not_after <= now {
        return Err(TlsCertError::Certificate(format!(
            "the CA certificate expired at {}",
            display_time(ca_not_after)
        )));
    }
    let (not_before, not_after) = validity(now, spec, Some(ca_not_after))?;
    if not_after > ca_not_after {
        let message = match spec {
            NotAfter::Days(days) => {
                let max_days = (ca_not_after - now).whole_days();
                format!(
                    "a {days}-day certificate would outlive the CA (valid until {}); use at most {max_days} days or create a new CA",
                    display_time(ca_not_after)
                )
            }
            _ =>
                format!(
                    "a certificate valid until {} would outlive the CA (valid until {}); end it at or before the CA's end of validity, or create a new CA",
                    display_time(not_after),
                    display_time(ca_not_after)
                ),
        };
        return Err(TlsCertError::InvalidInput(message));
    }

    // Signing parameters taken from the CA certificate itself: subject name and subject key
    // identifier, so the issuer name and authority key identifier of the result match it.
    let issuer = CertificateParams::from_ca_cert_der(&ca_der.as_slice().into())?.self_signed(&ca_key)?;

    let mut params = CertificateParams::new(names.clone())?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, names[0].as_str());
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.use_authority_key_identifier_extension = true;
    params.not_before = not_before;
    params.not_after = not_after;
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, &issuer, &ca_key)?;

    let cert_pem = encode_pem(PEM_CERTIFICATE, cert.der());
    let chain_pem = format!("{cert_pem}{}", encode_pem(PEM_CERTIFICATE, &ca_der));
    Ok(CertBundle {
        cert_pem,
        key_pem: encode_pem(PEM_PRIVATE_KEY, &key.serialize_der()),
        chain_pem,
    })
}

/// Summary of the first certificate in `pem`.
pub fn inspect(pem: &str) -> Result<CertInfo> {
    let mut all = inspect_all(pem)?;
    Ok(all.swap_remove(0))
}

/// Summaries of every certificate in `pem`, in order; other PEM blocks (such as private keys)
/// are skipped. Fails when `pem` holds no certificate.
///
/// [`tls_inspect::inspect_all`] is the variant for files handed to clients: it refuses text that
/// holds a private key.
pub fn inspect_all(pem: &str) -> Result<Vec<CertInfo>> {
    tls_inspect::certificates(pem.as_bytes()).map_err(|e| match e {
        InspectError::NotACertificate { reason, .. } => TlsCertError::Certificate(reason),
        InspectError::NotPem { reason } => TlsCertError::Pem(reason),
        InspectError::NoCertificate | InspectError::PrivateKey => TlsCertError::Pem("no certificate found".into()),
    })
}

/// `2036-10-27 08:00:00 UTC`
fn display_time(t: OffsetDateTime) -> String {
    match DateTime::<Utc>::from_timestamp(t.unix_timestamp(), 0) {
        Some(dt) => dt.to_string(),
        None => t.to_string(),
    }
}

/// The current time in whole seconds, the resolution of X.509 times.
fn now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now)
}

/// `not_before` and `not_after` for a certificate issued at `now` that ends as `spec` says;
/// `ca_not_after` is the end of validity of the issuing CA (server certificates only).
fn validity(
    now: OffsetDateTime,
    spec: NotAfter,
    ca_not_after: Option<OffsetDateTime>,
) -> Result<(OffsetDateTime, OffsetDateTime)> {
    let not_after = match spec {
        NotAfter::Days(0) => {
            return Err(TlsCertError::InvalidInput(
                "the validity must be at least one day".into(),
            ));
        }
        NotAfter::Days(days) => now
            .checked_add(Duration::days(i64::from(days)))
            .ok_or_else(|| TlsCertError::InvalidInput(format!("a validity of {days} days is too long")))?,
        NotAfter::At(at) => {
            let at = OffsetDateTime::from_unix_timestamp(at.timestamp())
                .map_err(|_| TlsCertError::InvalidInput(format!("the end of validity {spec} is out of range")))?;
            if at <= now {
                return Err(TlsCertError::InvalidInput(format!(
                    "the end of validity {} is not in the future (now {})",
                    display_time(at),
                    display_time(now)
                )));
            }
            at
        }
        NotAfter::Ca => ca_not_after.ok_or_else(|| {
            TlsCertError::InvalidInput(
                "a CA certificate cannot end with its own validity; give a number of days or a time".into(),
            )
        })?,
    };
    Ok((now - CLOCK_SKEW, not_after))
}

/// Normalized, de-duplicated server names; at least one is required.
fn server_names(input: &[String]) -> Result<Vec<String>> {
    let mut names: Vec<String> = Vec::with_capacity(input.len());
    for raw in input {
        let trimmed = raw.trim();
        let name = match trimmed.parse::<IpAddr>() {
            Ok(ip) => ip.to_string(),
            Err(_) if is_dns_name(trimmed) => trimmed.to_ascii_lowercase(),
            Err(_) => {
                return Err(TlsCertError::InvalidInput(format!(
                    "{raw:?} is neither an IP address nor a DNS name"
                )));
            }
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return Err(TlsCertError::InvalidInput(
            "at least one subject alternative name is required".into(),
        ));
    }
    Ok(names)
}

/// Dot-separated labels of ASCII letters, digits, `-` and `_` (no label starts or ends with `-`),
/// optionally behind a `*.` wildcard label.
fn is_dns_name(name: &str) -> bool {
    let host = name.strip_prefix("*.").unwrap_or(name);
    !host.is_empty()
        && name.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// DER of the single certificate in a CA certificate PEM. A private key block is rejected, so
/// the file that is handed to clients can never carry one.
fn ca_certificate_der(pem: &str) -> Result<Vec<u8>> {
    let blocks = pem::parse_many(pem).map_err(|e| TlsCertError::Pem(format!("CA certificate: {e}")))?;
    if blocks.iter().any(|b| b.tag().contains(PEM_PRIVATE_KEY)) {
        return Err(TlsCertError::Pem(
            "the CA certificate PEM contains a private key".into(),
        ));
    }
    let mut certs = blocks.into_iter().filter(|b| b.tag() == PEM_CERTIFICATE);
    match (certs.next(), certs.next()) {
        (Some(cert), None) => Ok(cert.into_contents()),
        (None, _) => Err(TlsCertError::Pem(
            "no certificate found in the CA certificate PEM".into(),
        )),
        (Some(_), Some(_)) => Err(TlsCertError::Pem(
            "the CA certificate PEM must contain exactly one certificate".into(),
        )),
    }
}

fn encode_pem(tag: &str, der: &[u8]) -> String {
    pem::encode_config(
        &pem::Pem::new(tag, der),
        pem::EncodeConfig::new().set_line_ending(pem::LineEnding::LF),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use rustls::{CertificateError, Connection};
    use x509_parser::extensions::ParsedExtension;

    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn test_ca() -> CaBundle {
        generate_ca("kunlun test CA", 30).unwrap()
    }

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    /// The current time in whole seconds plus `days`.
    fn whole_seconds_from_now(days: i64) -> DateTime<Utc> {
        whole_seconds(Utc::now() + TimeDelta::days(days))
    }

    /// Move every pending TLS record from `from` to `to` and let `to` process it.
    fn pump(from: &mut Connection, to: &mut Connection) -> std::result::Result<(), rustls::Error> {
        let mut buf = Vec::new();
        while from.wants_write() {
            from.write_tls(&mut buf).unwrap();
        }
        let mut rd = buf.as_slice();
        while !rd.is_empty() {
            to.read_tls(&mut rd).unwrap();
            to.process_new_packets()?;
        }
        Ok(())
    }

    /// Full in-memory TLS handshake: a rustls client that trusts only `ca_pem` connects as
    /// `server_name` to a rustls server that presents `server.chain_pem`.
    fn handshake(ca_pem: &str, server: &CertBundle, server_name: &str) -> std::result::Result<(), rustls::Error> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            roots.add(cert.unwrap()).unwrap();
        }
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let chain = CertificateDer::pem_slice_iter(server.chain_pem.as_bytes())
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_slice(server.key_pem.as_bytes()).unwrap();
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        let name = ServerName::try_from(server_name.to_string()).unwrap();
        let mut client = Connection::Client(rustls::ClientConnection::new(Arc::new(client_cfg), name).unwrap());
        let mut server = Connection::Server(rustls::ServerConnection::new(Arc::new(server_cfg)).unwrap());
        for _ in 0..8 {
            if !client.is_handshaking() && !server.is_handshaking() {
                return Ok(());
            }
            pump(&mut client, &mut server)?;
            pump(&mut server, &mut client)?;
        }
        panic!("the handshake did not finish");
    }

    fn key_ids(pem: &str) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        let der = pem::parse(pem).unwrap().into_contents();
        let (_, cert) = x509_parser::parse_x509_certificate(&der).unwrap();
        let (mut ski, mut aki) = (None, None);
        for ext in cert.extensions() {
            match ext.parsed_extension() {
                ParsedExtension::SubjectKeyIdentifier(id) => {
                    ski = Some(id.0.to_vec());
                }
                ParsedExtension::AuthorityKeyIdentifier(id) => {
                    aki = id.key_identifier.as_ref().map(|k| k.0.to_vec());
                }
                _ => {}
            }
        }
        (ski, aki)
    }

    #[test]
    fn ca_is_a_self_signed_p256_ca() {
        let ca = generate_ca("  kunlun test CA  ", 3650).unwrap();
        assert!(ca.cert_pem.starts_with("-----BEGIN CERTIFICATE-----\n"));
        assert!(!ca.cert_pem.contains('\r') && !ca.key_pem.contains('\r'));
        assert!(!ca.cert_pem.contains("PRIVATE KEY"));
        assert!(ca.key_pem.starts_with("-----BEGIN PRIVATE KEY-----\n"));
        assert_eq!(
            KeyPair::from_pem(&ca.key_pem).unwrap().algorithm(),
            &rcgen::PKCS_ECDSA_P256_SHA256
        );
        assert!(!format!("{ca:?}").contains("PRIVATE KEY"), "debug output hides the key");

        let info = inspect(&ca.cert_pem).unwrap();
        assert!(info.is_ca);
        assert_eq!(info.subject, "CN=kunlun test CA");
        assert_eq!(info.issuer, info.subject);
        assert!(info.subject_alt_names.is_empty());
        assert!(info.is_valid_at(Utc::now()));
        let span = info.not_after - info.not_before;
        assert_eq!(span.num_seconds(), 3650 * 86_400 + 3600);
        assert_eq!(info.sha256_fingerprint.len(), 32 * 3 - 1);
        assert_eq!(info.sha256_fingerprint, info.sha256_fingerprint.to_uppercase());
    }

    #[test]
    fn server_cert_names_chain_and_key_identifiers() {
        let ca = test_ca();
        let server = issue_server_cert(
            &ca,
            &names(&["localhost", " 127.0.0.1 ", "LocalHost", "::1", "127.0.0.1"]),
            10,
        )
        .unwrap();
        assert!(server.chain_pem.starts_with(&server.cert_pem));
        assert!(
            server.chain_pem.ends_with(&ca.cert_pem),
            "the chain carries the original CA certificate"
        );
        assert!(server.key_pem.starts_with("-----BEGIN PRIVATE KEY-----\n"));
        assert!(!server.cert_pem.contains("PRIVATE KEY") && !server.chain_pem.contains("PRIVATE KEY"));
        assert!(!format!("{server:?}").contains("PRIVATE KEY"));

        let leaf = inspect(&server.chain_pem).unwrap();
        assert!(!leaf.is_ca);
        assert_eq!(leaf.subject, "CN=localhost");
        assert_eq!(leaf.issuer, "CN=kunlun test CA");
        assert_eq!(leaf.subject_alt_names, ["localhost", "127.0.0.1", "::1"]);
        assert_eq!((leaf.not_after - leaf.not_before).num_seconds(), 10 * 86_400 + 3600);

        let chain = inspect_all(&server.chain_pem).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], leaf);
        assert_eq!(chain[1], inspect(&ca.cert_pem).unwrap());

        let (ca_ski, _) = key_ids(&ca.cert_pem);
        let (leaf_ski, leaf_aki) = key_ids(&server.cert_pem);
        assert!(ca_ski.is_some() && leaf_ski.is_some());
        assert_eq!(
            leaf_aki, ca_ski,
            "authority key identifier is the CA's subject key identifier"
        );
    }

    #[test]
    fn client_trusting_the_ca_accepts_reissued_certs_and_rejects_other_cas() {
        let ca = test_ca();
        let first = issue_server_cert(&ca, &names(&["localhost", "127.0.0.1"]), 10).unwrap();
        handshake(&ca.cert_pem, &first, "localhost").unwrap();
        handshake(&ca.cert_pem, &first, "127.0.0.1").unwrap();

        // Re-issued from the CA as read back from its PEM files.
        let reloaded = CaBundle {
            cert_pem: ca.cert_pem.clone(),
            key_pem: ca.key_pem.clone(),
        };
        let second = issue_server_cert(&reloaded, &names(&["localhost"]), 10).unwrap();
        assert_ne!(
            inspect(&second.cert_pem).unwrap().sha256_fingerprint,
            inspect(&first.cert_pem).unwrap().sha256_fingerprint
        );
        handshake(&ca.cert_pem, &second, "localhost").unwrap();

        // A CA file edited on Windows (CRLF) still issues certificates the original CA accepts.
        let crlf = CaBundle {
            cert_pem: ca.cert_pem.replace('\n', "\r\n"),
            key_pem: ca.key_pem.replace('\n', "\r\n"),
        };
        let third = issue_server_cert(&crlf, &names(&["localhost"]), 10).unwrap();
        assert!(third.chain_pem.ends_with(&ca.cert_pem));
        handshake(&ca.cert_pem, &third, "localhost").unwrap();

        let other_ca = generate_ca("another CA", 30).unwrap();
        let other = issue_server_cert(&other_ca, &names(&["localhost"]), 10).unwrap();
        let err = handshake(&ca.cert_pem, &other, "localhost").unwrap_err();
        assert!(
            matches!(err, rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)),
            "{err:?}"
        );

        // A different CA that reuses the trusted CA's name fails on the signature.
        let same_name = issue_server_cert(&test_ca(), &names(&["localhost"]), 10).unwrap();
        let err = handshake(&ca.cert_pem, &same_name, "localhost").unwrap_err();
        assert!(
            matches!(err, rustls::Error::InvalidCertificate(CertificateError::BadSignature)),
            "{err:?}"
        );

        let err = handshake(&ca.cert_pem, &first, "example.com").unwrap_err();
        assert!(matches!(err, rustls::Error::InvalidCertificate(_)), "{err:?}");
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert!(matches!(generate_ca(" ", 10), Err(TlsCertError::InvalidInput(_))));
        assert!(matches!(generate_ca("a\nb", 10), Err(TlsCertError::InvalidInput(_))));
        assert!(matches!(generate_ca("ca", 0), Err(TlsCertError::InvalidInput(_))));

        let ca = test_ca();
        let ok = names(&["localhost"]);
        assert!(matches!(
            issue_server_cert(&ca, &[], 10),
            Err(TlsCertError::InvalidInput(_))
        ));
        for bad in ["", "bad name", "-x.example", "a..b", "*", "x.example."] {
            assert!(
                matches!(
                    issue_server_cert(&ca, &names(&[bad]), 10),
                    Err(TlsCertError::InvalidInput(_))
                ),
                "{bad:?}"
            );
        }
        issue_server_cert(&ca, &names(&["*.example.com", "gw_1.internal"]), 10).unwrap();
        assert!(matches!(
            issue_server_cert(&ca, &ok, 0),
            Err(TlsCertError::InvalidInput(_))
        ));
        assert!(
            matches!(issue_server_cert(&ca, &ok, 31), Err(TlsCertError::InvalidInput(_))),
            "outlives the CA"
        );

        let foreign_key = CaBundle {
            cert_pem: ca.cert_pem.clone(),
            key_pem: test_ca().key_pem,
        };
        assert!(matches!(
            issue_server_cert(&foreign_key, &ok, 10),
            Err(TlsCertError::CaKey(_))
        ));
        let garbage_key = CaBundle {
            cert_pem: ca.cert_pem.clone(),
            key_pem: "not a key".into(),
        };
        assert!(matches!(
            issue_server_cert(&garbage_key, &ok, 10),
            Err(TlsCertError::CaKey(_))
        ));

        let leaf = issue_server_cert(&ca, &ok, 10).unwrap();
        let not_a_ca = CaBundle {
            cert_pem: leaf.cert_pem.clone(),
            key_pem: leaf.key_pem.clone(),
        };
        assert!(matches!(
            issue_server_cert(&not_a_ca, &ok, 10),
            Err(TlsCertError::Certificate(_))
        ));
        let with_key = CaBundle {
            cert_pem: format!("{}{}", ca.cert_pem, ca.key_pem),
            key_pem: ca.key_pem.clone(),
        };
        assert!(matches!(
            issue_server_cert(&with_key, &ok, 10),
            Err(TlsCertError::Pem(_))
        ));
        let two_certs = CaBundle {
            cert_pem: leaf.chain_pem.clone(),
            key_pem: ca.key_pem.clone(),
        };
        assert!(matches!(
            issue_server_cert(&two_certs, &ok, 10),
            Err(TlsCertError::Pem(_))
        ));
    }

    #[test]
    fn inspect_needs_a_certificate() {
        let ca = test_ca();
        assert!(matches!(inspect(&ca.key_pem), Err(TlsCertError::Pem(_))));
        assert!(matches!(inspect(""), Err(TlsCertError::Pem(_))));
        let bogus = encode_pem(PEM_CERTIFICATE, b"not der");
        assert!(matches!(inspect(&bogus), Err(TlsCertError::Certificate(_))));
        // Keys next to certificates are skipped, never reported.
        let mixed = format!("{}{}", ca.key_pem, ca.cert_pem);
        assert_eq!(inspect_all(&mixed).unwrap(), [inspect(&ca.cert_pem).unwrap()]);
    }

    #[test]
    fn client_inspection_refuses_keys_and_agrees_with_inspect_all() {
        let ca = test_ca();
        let server = issue_server_cert(&ca, &names(&["localhost"]), 10).unwrap();
        assert_eq!(
            tls_inspect::inspect_all(&server.chain_pem).unwrap(),
            inspect_all(&server.chain_pem).unwrap()
        );
        assert_eq!(
            tls_inspect::inspect_all(ca.cert_pem.replace('\n', "\r\n")).unwrap(),
            [inspect(&ca.cert_pem).unwrap()]
        );
        for with_key in [
            format!("{}{}", ca.cert_pem, ca.key_pem),
            format!("{}{}", server.key_pem, server.chain_pem),
            ca.key_pem.clone(),
        ] {
            assert_eq!(tls_inspect::inspect_all(&with_key), Err(InspectError::PrivateKey));
        }
    }

    #[test]
    fn not_after_parses_dates_times_and_ca() {
        let end = utc("2027-01-31T15:59:59Z");
        for text in [
            "2027-01-31",
            " 2027-01-31 ",
            "2027-01-31T23:59:59+08:00",
            "2027-01-31T15:59:59Z",
            "2027-01-31t15:59:59z",
            "2027-01-31T15:59:59.999Z",
            "2027-01-31T10:59:59-05:00",
        ] {
            assert_eq!(text.parse::<NotAfter>().unwrap(), NotAfter::At(end), "{text:?}");
        }
        // A date is the last second of that day at UTC+08:00, also across month and year ends.
        assert_eq!(
            "2026-12-31".parse::<NotAfter>().unwrap(),
            NotAfter::At(utc("2026-12-31T15:59:59Z"))
        );
        assert_eq!(
            "2028-02-29".parse::<NotAfter>().unwrap(),
            NotAfter::At(utc("2028-02-29T15:59:59Z"))
        );
        assert_eq!(
            "2027-03-01".parse::<NotAfter>().unwrap(),
            NotAfter::At(utc("2027-03-01T15:59:59Z"))
        );
        for text in ["ca", "CA", " Ca "] {
            assert_eq!(text.parse::<NotAfter>().unwrap(), NotAfter::Ca, "{text:?}");
        }
        for bad in [
            "",
            "2027-1-31",
            "2027-02-30",
            "2027/01/31",
            "20270131",
            "2027-01-31T15:59:59",
            "2027-01-31T25:00:00Z",
            "tomorrow",
            "3650",
            "cas",
        ] {
            let err = bad.parse::<NotAfter>().unwrap_err();
            assert!(matches!(err, TlsCertError::InvalidInput(_)), "{bad:?}");
            assert!(err.to_string().contains("YYYY-MM-DD"), "{err}");
        }
        assert_eq!(NotAfter::At(end).to_string(), "2027-01-31T15:59:59Z");
        assert_eq!(NotAfter::from(825), NotAfter::Days(825));
    }

    #[test]
    fn not_after_at_is_exact_to_the_second() {
        let end = whole_seconds_from_now(40);
        let ca = generate_ca("kunlun test CA", NotAfter::At(end + TimeDelta::milliseconds(750))).unwrap();
        let info = inspect(&ca.cert_pem).unwrap();
        assert_eq!(info.not_after, end, "the fraction of a second is dropped");
        let started = Utc::now() - TimeDelta::hours(1);
        assert!(
            (info.not_before - started).num_seconds().abs() <= 5,
            "{} vs {started}",
            info.not_before
        );

        let server = issue_server_cert(&ca, &names(&["localhost"]), NotAfter::At(end - TimeDelta::days(1))).unwrap();
        assert_eq!(inspect(&server.cert_pem).unwrap().not_after, end - TimeDelta::days(1));
        handshake(&ca.cert_pem, &server, "localhost").unwrap();
    }

    #[test]
    fn not_after_in_the_past_is_refused() {
        let past = whole_seconds_from_now(0) - TimeDelta::seconds(1);
        assert!(matches!(
            generate_ca("kunlun test CA", NotAfter::At(past)),
            Err(TlsCertError::InvalidInput(_))
        ));
        assert!(matches!(
            generate_ca("kunlun test CA", NotAfter::At(past - TimeDelta::days(400))),
            Err(TlsCertError::InvalidInput(_))
        ));
        let ca = test_ca();
        let err = issue_server_cert(&ca, &names(&["localhost"]), NotAfter::At(past)).unwrap_err();
        assert!(matches!(err, TlsCertError::InvalidInput(_)), "{err:?}");
        assert!(err.to_string().contains("not in the future"), "{err}");
    }

    #[test]
    fn server_cert_may_end_with_its_ca_but_not_later() {
        let end = whole_seconds_from_now(60);
        let ca = generate_ca("kunlun test CA", NotAfter::At(end)).unwrap();
        assert_eq!(inspect(&ca.cert_pem).unwrap().not_after, end);
        let sans = names(&["localhost", "127.0.0.1"]);

        let same = issue_server_cert(&ca, &sans, NotAfter::At(end)).unwrap();
        assert_eq!(inspect(&same.cert_pem).unwrap().not_after, end);
        let follows = issue_server_cert(&ca, &sans, NotAfter::Ca).unwrap();
        let info = inspect(&follows.cert_pem).unwrap();
        assert_eq!(info.not_after, end);
        assert_eq!(info.issuer, "CN=kunlun test CA");
        handshake(&ca.cert_pem, &follows, "127.0.0.1").unwrap();

        let err = issue_server_cert(&ca, &sans, NotAfter::At(end + TimeDelta::seconds(1))).unwrap_err();
        assert!(matches!(err, TlsCertError::InvalidInput(_)), "{err:?}");
        assert!(err.to_string().contains("outlive the CA"), "{err}");
        assert!(matches!(
            issue_server_cert(&ca, &sans, 61),
            Err(TlsCertError::InvalidInput(_))
        ));
        issue_server_cert(&ca, &sans, 59).unwrap();
    }

    #[test]
    fn a_ca_cannot_end_with_itself() {
        let err = generate_ca("kunlun test CA", NotAfter::Ca).unwrap_err();
        assert!(matches!(err, TlsCertError::InvalidInput(_)), "{err:?}");
    }
}
