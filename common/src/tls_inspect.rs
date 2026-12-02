//! Certificate inspection: what the certificates in a PEM file say.
//!
//! Needs only x509-parser and pem, so a client can check the CA file it trusts without linking
//! the certificate generator. Enable it with
//! `kunlun-common = { workspace = true, features = ["tls-inspect"] }`; the `tls-cert` feature
//! includes it, and `tls_cert` builds its own inspection on the same code.
//!
//! [`inspect_all`] reads text meant for clients, such as a CA file (`ca.pem`) or a gateway
//! certificate chain (`server.pem`):
//!
//! | Input | Result |
//! |---|---|
//! | One or more `CERTIFICATE` blocks that parse as X.509 | `Ok`: one [`CertInfo`] per block, in file order |
//! | A `-----BEGIN … PRIVATE KEY-----` or `-----END … PRIVATE KEY-----` line anywhere, complete block or not | [`InspectError::PrivateKey`] |
//! | No complete PEM block (empty file, plain text, DER bytes), or a block that does not decode | [`InspectError::NotPem`] |
//! | PEM blocks, none of them `CERTIFICATE` (for example only `PUBLIC KEY`) | [`InspectError::NoCertificate`] |
//! | A `CERTIFICATE` block whose content is not an X.509 certificate | [`InspectError::NotACertificate`] |
//!
//! - The checks run in the order of the table, so a file that holds a private key is always
//!   reported as such, whatever else it holds.
//! - Blocks of other types next to certificates (such as `X509 CRL`) are skipped, like rustls
//!   does when it loads trust anchors.
//! - The functions are pure: they never read files, and no error text repeats key material.
//! - Nothing here judges the certificates: whether each one is a CA ([`CertInfo::is_ca`]) and
//!   whether it is still valid ([`CertInfo::is_valid_at`]) is the caller's decision.

use std::net::{Ipv4Addr, Ipv6Addr};

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use x509_parser::certificate::X509Certificate;
use x509_parser::extensions::GeneralName;

pub(crate) const PEM_CERTIFICATE: &str = "CERTIFICATE";
pub(crate) const PEM_PRIVATE_KEY: &str = "PRIVATE KEY";
const PEM_BEGIN: &[u8] = b"-----BEGIN ";
const PEM_END: &[u8] = b"-----END ";

/// Summary of one certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// Subject distinguished name, e.g. `CN=kunlun gateway CA`
    pub subject: String,
    /// Issuer distinguished name
    pub issuer: String,
    /// Serial number as colon-separated lowercase hex
    pub serial: String,
    /// Subject alternative names (DNS names and IP addresses as text), in certificate order
    pub subject_alt_names: Vec<String>,
    /// Start of validity
    pub not_before: DateTime<Utc>,
    /// End of validity
    pub not_after: DateTime<Utc>,
    /// SHA-256 of the DER encoding as colon-separated uppercase hex (the `openssl x509 -fingerprint -sha256` form)
    pub sha256_fingerprint: String,
    /// Whether basic constraints mark the certificate as a CA
    pub is_ca: bool,
}

impl CertInfo {
    /// Whether `now` lies within the validity period (both ends included).
    pub fn is_valid_at(&self, now: DateTime<Utc>) -> bool {
        self.not_before <= now && now <= self.not_after
    }

    /// Whether the current system time lies within the validity period.
    pub fn is_valid_now(&self) -> bool {
        self.is_valid_at(Utc::now())
    }
}

/// Why PEM text yields no certificate summaries.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InspectError {
    /// The text holds a private key: a `-----BEGIN … PRIVATE KEY-----` or `-----END … PRIVATE
    /// KEY-----` line (PKCS#8, EC, RSA, encrypted or OpenSSH), even of an incomplete block. Files
    /// handed to clients must never carry one.
    #[error("the file contains a private key")]
    PrivateKey,
    /// The text is not PEM: it has no complete `-----BEGIN …-----` / `-----END …-----` block (an
    /// empty file, plain text, a DER-encoded certificate), or a block that does not decode (broken
    /// base64, mismatched BEGIN and END labels).
    #[error("not PEM text: {reason}")]
    NotPem {
        /// What is wrong, in English
        reason: String,
    },
    /// The text holds PEM blocks, but none labelled `CERTIFICATE`.
    #[error("no CERTIFICATE block found")]
    NoCertificate,
    /// A `CERTIFICATE` block decodes, but its content is not an X.509 certificate.
    #[error("certificate {position} is not a valid X.509 certificate: {reason}")]
    NotACertificate {
        /// 1-based position of the block among the `CERTIFICATE` blocks of the text
        position: usize,
        /// Parser message, in English
        reason: String,
    },
}

/// Summaries of every certificate in `pem`, in file order; refuses text that holds a private key.
///
/// `pem` is the content of a file such as `ca.pem` or `server.pem`, as text or as raw bytes (a
/// file that is not UTF-8 is reported as [`InspectError::NotPem`]). The result has at least one
/// element. See the module documentation for every outcome.
///
/// ```no_run
/// # fn usable(path: &std::path::Path) -> Result<bool, Box<dyn std::error::Error>> {
/// let infos = kunlun_common::tls_inspect::inspect_all(std::fs::read(path)?)?;
/// Ok(infos.iter().all(|c| c.is_ca && c.is_valid_now()))
/// # }
/// ```
pub fn inspect_all(pem: impl AsRef<[u8]>) -> Result<Vec<CertInfo>, InspectError> {
    let bytes = pem.as_ref();
    if has_private_key_line(bytes) {
        return Err(InspectError::PrivateKey);
    }
    certificates(bytes)
}

/// Summaries of every `CERTIFICATE` block in `bytes`, in order; blocks of other types, private
/// keys included, are skipped.
pub(crate) fn certificates(bytes: &[u8]) -> Result<Vec<CertInfo>, InspectError> {
    let blocks = pem::parse_many(bytes).map_err(|e| InspectError::NotPem { reason: e.to_string() })?;
    if blocks.is_empty() {
        return Err(InspectError::NotPem {
            reason: "no complete -----BEGIN-----/-----END----- block".into(),
        });
    }
    let certs: Vec<&pem::Pem> = blocks.iter().filter(|b| b.tag() == PEM_CERTIFICATE).collect();
    if certs.is_empty() {
        return Err(InspectError::NoCertificate);
    }
    certs
        .iter()
        .enumerate()
        .map(|(i, block)| {
            describe(block.contents()).map_err(|reason| InspectError::NotACertificate {
                position: i + 1,
                reason,
            })
        })
        .collect()
}

/// Whether a `-----BEGIN ` or `-----END ` marker in `bytes` is followed, on the same line, by
/// `PRIVATE KEY`.
fn has_private_key_line(bytes: &[u8]) -> bool {
    [PEM_BEGIN, PEM_END].iter().any(|marker| {
        let mut rest = bytes;
        while let Some(at) = find(rest, marker) {
            rest = &rest[at + marker.len()..];
            let line_end = rest
                .iter()
                .position(|&b| b == b'\n' || b == b'\r')
                .unwrap_or(rest.len());
            if find(&rest[..line_end], PEM_PRIVATE_KEY.as_bytes()).is_some() {
                return true;
            }
        }
        false
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Summary of one DER-encoded certificate; the error is the parser's message.
fn describe(der: &[u8]) -> Result<CertInfo, String> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).map_err(|e| e.to_string())?;
    let subject_alt_names = match cert.subject_alternative_name().map_err(|e| e.to_string())? {
        Some(ext) => ext.value.general_names.iter().map(general_name_text).collect(),
        None => Vec::new(),
    };
    Ok(CertInfo {
        subject: cert.subject().to_string(),
        issuer: cert.issuer().to_string(),
        serial: cert.raw_serial_as_string(),
        subject_alt_names,
        not_before: utc(&cert, cert.validity().not_before.timestamp())?,
        not_after: utc(&cert, cert.validity().not_after.timestamp())?,
        sha256_fingerprint: Sha256::digest(der)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":"),
        is_ca: cert.is_ca(),
    })
}

fn utc(cert: &X509Certificate<'_>, unix_secs: i64) -> Result<DateTime<Utc>, String> {
    DateTime::from_timestamp(unix_secs, 0).ok_or_else(|| format!("validity of {} is out of range", cert.subject()))
}

fn general_name_text(name: &GeneralName<'_>) -> String {
    match name {
        GeneralName::DNSName(dns) => dns.to_string(),
        GeneralName::IPAddress(bytes) => ip_text(bytes),
        other => other.to_string(),
    }
}

fn ip_text(bytes: &[u8]) -> String {
    if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        return Ipv4Addr::from(v4).to_string();
    }
    if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
        return Ipv6Addr::from(v6).to_string();
    }
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gateway certificate chain (server certificate, then its CA) from `kunlun-secret tls-cert`;
    /// both end at 2099-12-31T15:59:59Z. Only the public certificates are kept.
    const CHAIN: &str = "\
-----BEGIN CERTIFICATE-----
MIIB7zCCAZWgAwIBAgIUJN8Qqy4bYLWaKHw4AWd1AX/D90gwCgYIKoZIzj0EAwIw
JDEiMCAGA1UEAwwZa3VubHVuIGluc3BlY3QgZml4dHVyZSBDQTAgFw0yNjExMTcw
NzAyMzVaGA8yMDk5MTIzMTE1NTk1OVowGTEXMBUGA1UEAwwOZ3cuZXhhbXBsZS5j
b20wWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQNrk324hNcypeqQfis8pZx5yZP
WHRgZTMR7YMXAyEApLVmpCB+75rXmYERhHW/5sheot70fN2AtwevkHU5s4bJo4Gt
MIGqMB8GA1UdIwQYMBaAFOEQFln75LC1IAY9t93AmcBkjcgJMDEGA1UdEQQqMCiC
Dmd3LmV4YW1wbGUuY29thwTAAAIKhxAAAAAAAAAAAAAAAAAAAAABMA8GA1UdDwEB
/wQFAwMHgAAwEwYDVR0lBAwwCgYIKwYBBQUHAwEwHQYDVR0OBBYEFDJHN3pXDYEr
riQmmXRiCHg2fQo0MA8GA1UdEwEB/wQFMAMBAQAwCgYIKoZIzj0EAwIDSAAwRQIg
bY7teplsNzajFYncfClHE98UT4/4smWBN1hXNGPoBfoCIQDZoI0pVFdavTMNjZQ4
2JmGAi0F4tRaExILguB57cNY8A==
-----END CERTIFICATE-----
-----BEGIN CERTIFICATE-----
MIIBkzCCATigAwIBAgIUHT6fjF0O5dFgZYln9a8HIeSXqLMwCgYIKoZIzj0EAwIw
JDEiMCAGA1UEAwwZa3VubHVuIGluc3BlY3QgZml4dHVyZSBDQTAgFw0yNjExMTcw
NzAyMzVaGA8yMDk5MTIzMTE1NTk1OVowJDEiMCAGA1UEAwwZa3VubHVuIGluc3Bl
Y3QgZml4dHVyZSBDQTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABMsf5bLFHBI5
u4FLH/+mFmc9hY8lPOqGpkmMtGYmJFPys545Uhi2ihntHulWfR+UzcG63PIXg7XL
Jla/FqoaGomjRjBEMA8GA1UdDwEB/wQFAwMHhgAwHQYDVR0OBBYEFOEQFln75LC1
IAY9t93AmcBkjcgJMBIGA1UdEwEB/wQIMAYBAf8CAQAwCgYIKoZIzj0EAwIDSQAw
RgIhAM2HFRDHn7Fq5J24NOtRgtdb23Ki45i5MEzKNuuC5pZyAiEAzoxtlgzK3F11
pNZjzvltUkROV8dTfhyq8G9LU0qjYxQ=
-----END CERTIFICATE-----
";

    const END_LINE: &str = "-----END CERTIFICATE-----\n";

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    /// The CA certificate of [`CHAIN`] on its own.
    fn ca_pem() -> String {
        let at = CHAIN.find(END_LINE).unwrap() + END_LINE.len();
        CHAIN[at..].to_string()
    }

    /// One PEM block labelled `label` around `content`, with LF line endings.
    fn block(label: &str, content: &[u8]) -> String {
        pem::encode_config(
            &pem::Pem::new(label, content.to_vec()),
            pem::EncodeConfig::new().set_line_ending(pem::LineEnding::LF),
        )
    }

    #[test]
    fn chain_is_read_in_file_order() {
        let infos = inspect_all(CHAIN).unwrap();
        assert_eq!(infos.len(), 2);
        let (leaf, ca) = (&infos[0], &infos[1]);

        assert_eq!(leaf.subject, "CN=gw.example.com");
        assert_eq!(leaf.issuer, "CN=kunlun inspect fixture CA");
        assert_eq!(leaf.subject_alt_names, ["gw.example.com", "192.0.2.10", "::1"]);
        assert!(!leaf.is_ca);
        assert_eq!(
            leaf.serial,
            "24:df:10:ab:2e:1b:60:b5:9a:28:7c:38:01:67:75:01:7f:c3:f7:48"
        );
        assert_eq!(
            leaf.sha256_fingerprint,
            "A2:07:BE:23:0F:2C:E1:0A:32:71:DB:ED:66:6E:0E:99:05:5E:2E:FF:53:0D:BB:93:D2:A1:3D:B5:E9:5A:B5:D2"
        );

        assert_eq!(ca.subject, "CN=kunlun inspect fixture CA");
        assert_eq!(ca.issuer, ca.subject);
        assert!(ca.is_ca);
        assert!(ca.subject_alt_names.is_empty());
        assert_eq!(
            ca.sha256_fingerprint,
            "B9:1A:90:4C:DA:A4:0A:27:A0:5F:2E:A1:D4:B4:62:CA:57:9B:D5:DE:2C:F4:E5:F9:91:0F:AB:A0:F8:B2:93:38"
        );

        for info in &infos {
            assert_eq!(info.not_before, utc("2026-11-17T07:02:35Z"));
            assert_eq!(info.not_after, utc("2099-12-31T15:59:59Z"));
            assert!(info.is_valid_at(info.not_after) && info.is_valid_at(info.not_before));
            assert!(!info.is_valid_at(utc("2100-01-01T00:00:00Z")));
            assert!(!info.is_valid_at(utc("2026-11-17T07:02:34Z")));
        }

        assert_eq!(inspect_all(ca_pem()).unwrap(), std::slice::from_ref(ca));
    }

    #[test]
    fn line_endings_bytes_and_other_blocks_do_not_matter() {
        let infos = inspect_all(CHAIN).unwrap();
        assert_eq!(inspect_all(CHAIN.replace('\n', "\r\n")).unwrap(), infos);
        assert_eq!(inspect_all(CHAIN.as_bytes()).unwrap(), infos);
        assert_eq!(inspect_all(format!("\u{feff}{CHAIN}")).unwrap(), infos);
        let decorated = format!("subject=CN=gw.example.com\n{}{}\n", block("X509 CRL", b"crl"), CHAIN);
        assert_eq!(inspect_all(decorated).unwrap(), infos);
    }

    #[test]
    fn private_keys_are_refused_before_anything_else() {
        for label in [
            "PRIVATE KEY",
            "EC PRIVATE KEY",
            "RSA PRIVATE KEY",
            "ENCRYPTED PRIVATE KEY",
            "OPENSSH PRIVATE KEY",
        ] {
            let key = block(label, b"key material");
            assert_eq!(inspect_all(&key), Err(InspectError::PrivateKey), "{label}");
            assert_eq!(
                inspect_all(format!("{CHAIN}{key}")),
                Err(InspectError::PrivateKey),
                "{label} after certificates"
            );
            assert_eq!(
                inspect_all(format!("{key}{CHAIN}")),
                Err(InspectError::PrivateKey),
                "{label} before certificates"
            );
        }
        // Incomplete and broken key blocks, which would otherwise be skipped or "not PEM".
        let key = block("PRIVATE KEY", b"key material");
        let end_at = key.find("-----END").unwrap();
        assert_eq!(
            inspect_all(format!("{CHAIN}{}", &key[..end_at])),
            Err(InspectError::PrivateKey)
        );
        assert_eq!(
            inspect_all(format!("{CHAIN}{}", &key[end_at..])),
            Err(InspectError::PrivateKey)
        );
        assert_eq!(
            inspect_all(key.replacen("-----\n", "-----\n!!!", 1)),
            Err(InspectError::PrivateKey)
        );
        let message = InspectError::PrivateKey.to_string();
        assert!(!message.contains("PRIVATE KEY"), "{message}");
    }

    #[test]
    fn text_without_pem_blocks_is_not_pem() {
        let der = pem::parse(ca_pem()).unwrap().into_contents();
        for input in [Vec::new(), b"   \r\n".to_vec(), b"just some text\n".to_vec(), der] {
            assert!(
                matches!(inspect_all(&input), Err(InspectError::NotPem { .. })),
                "{input:?}"
            );
        }
        // A block that never ends, broken base64, labels that disagree.
        let unterminated = &CHAIN[..CHAIN.find("-----END").unwrap()];
        assert!(matches!(inspect_all(unterminated), Err(InspectError::NotPem { .. })));
        let broken = ca_pem().replacen("MIIB", "MI!B", 1);
        assert!(matches!(inspect_all(broken), Err(InspectError::NotPem { .. })));
        let mismatched = ca_pem().replace("-----END CERTIFICATE-----", "-----END PUBLIC KEY-----");
        assert!(matches!(inspect_all(mismatched), Err(InspectError::NotPem { .. })));
    }

    #[test]
    fn pem_without_certificates_has_no_certificate() {
        assert_eq!(
            inspect_all(block("PUBLIC KEY", b"public")),
            Err(InspectError::NoCertificate)
        );
        let others = format!(
            "{}{}",
            block("CERTIFICATE REQUEST", b"csr"),
            block("TRUSTED CERTIFICATE", b"openssl")
        );
        assert_eq!(inspect_all(others), Err(InspectError::NoCertificate));
    }

    #[test]
    fn certificate_blocks_must_hold_x509() {
        let bogus = block(PEM_CERTIFICATE, b"not der");
        match inspect_all(&bogus) {
            Err(InspectError::NotACertificate { position: 1, reason }) => assert!(!reason.is_empty()),
            other => panic!("{other:?}"),
        }
        let err = inspect_all(format!("{}{bogus}", ca_pem())).unwrap_err();
        assert!(
            matches!(err, InspectError::NotACertificate { position: 2, .. }),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .starts_with("certificate 2 is not a valid X.509 certificate: "),
            "{err}"
        );
    }

    #[test]
    fn crate_internal_reader_skips_keys() {
        let key = block("PRIVATE KEY", b"key material");
        assert_eq!(
            certificates(format!("{key}{CHAIN}").as_bytes()).unwrap(),
            inspect_all(CHAIN).unwrap()
        );
        assert_eq!(certificates(key.as_bytes()), Err(InspectError::NoCertificate));
    }
}
