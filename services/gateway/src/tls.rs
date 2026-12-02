//! TLS termination.
//!
//! The certificate source follows [`TlsSection::mode`]:
//! - Fixed files (`[tls] cert_path` and `key_path`, normally `KUNLUN_TLS_CERT` / `KUNLUN_TLS_KEY`):
//!   a server certificate issued by a long-lived CA (`kunlun-secret tls-cert`). Clients trust that
//!   CA, so they keep connecting across gateway restarts and server-certificate re-issues.
//! - Development mode (`dev_self_signed = true` and no files): every start generates a new CA and a
//!   server certificate with [`kunlun_common::tls_cert`]; private keys stay in memory, and the CA
//!   certificate (public) is written to the log directory for `kunlun-cli --ca <file>`. The CA
//!   changes on every restart, so it is only good for this machine.
//!
//! The ring crypto provider is always passed explicitly; nothing depends on a process-wide default.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kunlun_common::tls_cert;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

use crate::config::{LoggingSection, TlsMode, TlsSection};

/// Subject name of the development-mode CA.
pub const DEV_CA_NAME: &str = "kunlun gateway dev CA";

/// Certificate material generated in development mode.
pub struct DevCertificate {
    /// CA certificate PEM (trusted by clients)
    pub ca_pem: String,
    /// Server certificate chain (server certificate, CA)
    pub chain: Vec<CertificateDer<'static>>,
    /// Server private key
    pub key: PrivateKeyDer<'static>,
}

/// Generate a CA and a server certificate for `subject_alt_names`; the CA private key is dropped
/// before returning.
pub fn generate_dev_certificate(subject_alt_names: &[String]) -> anyhow::Result<DevCertificate> {
    let ca = tls_cert::generate_ca(DEV_CA_NAME, tls_cert::DEFAULT_CA_DAYS)?;
    let server = tls_cert::issue_server_cert(&ca, subject_alt_names, tls_cert::DEFAULT_SERVER_DAYS)?;
    let chain = CertificateDer::pem_slice_iter(server.chain_pem.as_bytes()).collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_slice(server.key_pem.as_bytes())?;
    Ok(DevCertificate {
        ca_pem: ca.cert_pem,
        chain,
        key,
    })
}

/// Acceptor from a DER certificate chain and private key.
pub fn acceptor_from_der(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> anyhow::Result<TlsAcceptor> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

/// Acceptor from PEM files: the certificate chain (server certificate first) and its private key.
pub fn acceptor_from_pem_files(cert_path: &Path, key_path: &Path) -> anyhow::Result<TlsAcceptor> {
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| anyhow::anyhow!("failed to read certificate {}: {e}", cert_path.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| anyhow::anyhow!("failed to parse certificate {}: {e}", cert_path.display()))?;
    anyhow::ensure!(
        !chain.is_empty(),
        "certificate file {} holds no certificate",
        cert_path.display()
    );
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| anyhow::anyhow!("failed to read private key {}: {e}", key_path.display()))?;
    acceptor_from_der(chain, key)
}

/// Build the acceptor selected by `tls`; `None` means plaintext (local debugging only).
///
/// In development mode the path of the written CA certificate is returned as well.
pub fn build_acceptor(
    tls: &TlsSection,
    logging: &LoggingSection,
) -> anyhow::Result<(Option<TlsAcceptor>, Option<PathBuf>)> {
    match tls.mode()? {
        TlsMode::Disabled => {
            warn!("gateway.tls: disabled note=\"plaintext is for local debugging only; never expose it\"");
            Ok((None, None))
        }
        TlsMode::Files { cert_path, key_path } => {
            let acceptor = acceptor_from_pem_files(&cert_path, &key_path)?;
            log_fixed_certificate(&cert_path, tls.dev_self_signed);
            Ok((Some(acceptor), None))
        }
        TlsMode::DevSelfSigned => {
            let dev = generate_dev_certificate(&tls.dev_subject_alt_names)?;
            std::fs::create_dir_all(&logging.dir)
                .map_err(|e| anyhow::anyhow!("failed to create log directory {}: {e}", logging.dir.display()))?;
            let path = logging.dir.join(&tls.dev_ca_file);
            std::fs::write(&path, &dev.ca_pem)
                .map_err(|e| anyhow::anyhow!("failed to write {}: {e}", path.display()))?;
            warn!(
                "gateway.tls: dev.self_signed ca=\"{}\" san={:?} note=\"the CA changes on every restart; never hand it out. Set KUNLUN_TLS_CERT and KUNLUN_TLS_KEY (cert_path/key_path) for clients on other machines\"",
                path.display(),
                tls.dev_subject_alt_names
            );
            Ok((Some(acceptor_from_der(dev.chain, dev.key)?), Some(path)))
        }
    }
}

/// One log line naming the loaded server certificate and its expiry.
fn log_fixed_certificate(cert_path: &Path, dev_self_signed: bool) {
    let leaf = std::fs::read_to_string(cert_path)
        .ok()
        .and_then(|pem| tls_cert::inspect(&pem).ok());
    let Some(leaf) = leaf else {
        info!(
            "gateway.tls: loaded cert=\"{}\" dev_self_signed.ignored={dev_self_signed}",
            cert_path.display()
        );
        return;
    };
    if leaf.is_valid_now() {
        info!(
            "gateway.tls: loaded cert=\"{}\" subject=\"{}\" issuer=\"{}\" san={:?} not_after={} dev_self_signed.ignored={dev_self_signed}",
            cert_path.display(),
            leaf.subject,
            leaf.issuer,
            leaf.subject_alt_names,
            leaf.not_after.format("%Y-%m-%dT%H:%M:%SZ")
        );
    } else {
        warn!(
            "gateway.tls: loaded cert=\"{}\" subject=\"{}\" not_before={} not_after={} note=\"the server certificate is outside its validity period; clients will reject it\"",
            cert_path.display(),
            leaf.subject,
            leaf.not_before.format("%Y-%m-%dT%H:%M:%SZ"),
            leaf.not_after.format("%Y-%m-%dT%H:%M:%SZ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_certificate_builds_acceptor_and_pem_round_trips() {
        let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into()]).unwrap();
        assert!(dev.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        assert_eq!(dev.chain.len(), 2);
        let parsed = CertificateDer::from_pem_slice(dev.ca_pem.as_bytes()).unwrap();
        assert_eq!(parsed.as_ref(), dev.chain[1].as_ref());
        assert_eq!(
            tls_cert::inspect(&dev.ca_pem).unwrap().subject,
            format!("CN={DEV_CA_NAME}")
        );
        acceptor_from_der(dev.chain, dev.key).unwrap();
    }

    #[test]
    fn duplicate_subject_alt_names_are_accepted() {
        let dev = generate_dev_certificate(&["localhost".into(), "127.0.0.1".into(), "127.0.0.1".into()]).unwrap();
        acceptor_from_der(dev.chain, dev.key).unwrap();
    }

    #[test]
    fn dev_mode_writes_ca_into_log_dir() {
        let dir = tempfile::tempdir().unwrap();
        let tls = TlsSection {
            dev_self_signed: true,
            ..TlsSection::default()
        };
        let logging = LoggingSection {
            dir: dir.path().join("logs"),
            ..LoggingSection::default()
        };
        let (acceptor, path) = build_acceptor(&tls, &logging).unwrap();
        assert!(acceptor.is_some());
        let path = path.unwrap();
        let pem = std::fs::read_to_string(&path).unwrap();
        assert!(pem.contains("BEGIN CERTIFICATE"));
        assert!(!pem.contains("PRIVATE KEY"));
    }

    #[test]
    fn certificate_files_win_over_dev_mode() {
        let dir = tempfile::tempdir().unwrap();
        let ca = tls_cert::generate_ca("kunlun test CA", 30).unwrap();
        let server = tls_cert::issue_server_cert(&ca, &["localhost".into()], 10).unwrap();
        let cert_path = dir.path().join("server.pem");
        let key_path = dir.path().join("server.key");
        std::fs::write(&cert_path, &server.chain_pem).unwrap();
        std::fs::write(&key_path, &server.key_pem).unwrap();
        let tls = TlsSection {
            dev_self_signed: true,
            cert_path: cert_path.display().to_string(),
            key_path: key_path.display().to_string(),
            ..TlsSection::default()
        };
        let logging = LoggingSection {
            dir: dir.path().join("logs"),
            ..LoggingSection::default()
        };
        let (acceptor, ca_path) = build_acceptor(&tls, &logging).unwrap();
        assert!(acceptor.is_some());
        assert!(ca_path.is_none());
        assert!(!logging.dir.exists(), "no development CA is generated");

        let missing = TlsSection {
            key_path: dir.path().join("missing.key").display().to_string(),
            ..tls
        };
        assert!(build_acceptor(&missing, &logging).is_err());
    }
}
