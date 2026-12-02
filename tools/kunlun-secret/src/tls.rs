//! `tls-cert`: the gateway's private CA and server certificates as PEM files, built on
//! [`kunlun_common::tls_cert`].
//!
//! | Function | Reads | Writes |
//! |---|---|---|
//! | [`init_ca`] | — | `ca.pem` (handed to clients), `ca.key` (kept offline) |
//! | [`issue_server`] | `<ca-dir>/ca.pem`, `<ca-dir>/ca.key` | `server.pem` (server certificate, then the CA), `server.key` |
//! | [`show`] | any PEM file | — |
//!
//! - Existing outputs are never replaced unless `force` is set, and both outputs are checked before
//!   anything is written.
//! - Every output is written to a temporary file in the target directory and renamed into place,
//!   so a replaced file is never left half-written. Private keys are created with mode `0600` on
//!   Unix (on Windows they inherit the directory's ACL).
//! - Private keys only go to their files; nothing here returns them for printing.
//! - PEM files are ASCII with LF line endings.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use kunlun_common::tls_cert::{self, CaBundle, CertInfo, NotAfter};

use crate::files::write_replacing;

/// CA certificate file name.
pub const CA_CERT_FILE: &str = "ca.pem";
/// CA private key file name.
pub const CA_KEY_FILE: &str = "ca.key";
/// Server certificate chain file name (`[tls] cert_path`).
pub const SERVER_CERT_FILE: &str = "server.pem";
/// Server private key file name (`[tls] key_path`).
pub const SERVER_KEY_FILE: &str = "server.key";

/// Files written by [`init_ca`] or [`issue_server`] and a summary of the new certificate.
#[derive(Debug, Clone)]
pub struct Issued {
    /// Certificate file (`ca.pem` or `server.pem`)
    pub cert_path: PathBuf,
    /// Private key file (`ca.key` or `server.key`)
    pub key_path: PathBuf,
    /// The new CA or server certificate
    pub info: CertInfo,
}

/// Create a CA named `name`, valid until `not_after` (a bare `u32` is a number of days), as
/// `ca.pem` and `ca.key` in `out_dir` (created when missing).
pub fn init_ca(name: &str, not_after: impl Into<NotAfter>, out_dir: &Path, force: bool) -> Result<Issued> {
    let cert_path = out_dir.join(CA_CERT_FILE);
    let key_path = out_dir.join(CA_KEY_FILE);
    refuse_existing(&[&cert_path, &key_path], force)?;
    let ca = tls_cert::generate_ca(name, not_after)?;
    write_outputs(out_dir, (&cert_path, &ca.cert_pem), (&key_path, &ca.key_pem))?;
    Ok(Issued {
        info: tls_cert::inspect(&ca.cert_pem)?,
        cert_path,
        key_path,
    })
}

/// Issue a server certificate for `subject_alt_names` (DNS names or IP addresses), valid until
/// `not_after` (at most the CA's; a bare `u32` is a number of days), with the CA in `ca_dir`;
/// written as `server.pem` and `server.key` in `out_dir` (created when missing).
pub fn issue_server(
    ca_dir: &Path,
    subject_alt_names: &[String],
    not_after: impl Into<NotAfter>,
    out_dir: &Path,
    force: bool,
) -> Result<Issued> {
    let cert_path = out_dir.join(SERVER_CERT_FILE);
    let key_path = out_dir.join(SERVER_KEY_FILE);
    refuse_existing(&[&cert_path, &key_path], force)?;
    let ca = CaBundle {
        cert_pem: read_text(&ca_dir.join(CA_CERT_FILE))?,
        key_pem: read_text(&ca_dir.join(CA_KEY_FILE))?,
    };
    let server = tls_cert::issue_server_cert(&ca, subject_alt_names, not_after)
        .with_context(|| format!("CA in {}", ca_dir.display()))?;
    write_outputs(out_dir, (&cert_path, &server.chain_pem), (&key_path, &server.key_pem))?;
    Ok(Issued {
        info: tls_cert::inspect(&server.cert_pem)?,
        cert_path,
        key_path,
    })
}

/// Every certificate in the PEM file at `path`, in file order; other blocks such as private keys
/// are skipped.
pub fn show(path: &Path) -> Result<Vec<CertInfo>> {
    let text = read_text(path)?;
    tls_cert::inspect_all(&text).with_context(|| path.display().to_string())
}

const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";

/// Whole days from `now_unix` until `info` expires; negative once it has expired.
pub fn days_remaining(info: &CertInfo, now_unix: i64) -> i64 {
    (info.not_after.timestamp() - now_unix).div_euclid(86_400)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn status(info: &CertInfo, now_unix: i64) -> String {
    if now_unix < info.not_before.timestamp() {
        "not yet valid".to_string()
    } else if now_unix > info.not_after.timestamp() {
        "expired".to_string()
    } else {
        format!("valid, {} days left", days_remaining(info, now_unix))
    }
}

/// Human-readable summary of `infos`, one block per certificate.
pub fn format_text(infos: &[CertInfo]) -> String {
    let now = now_unix();
    let mut out = String::new();
    for (i, info) in infos.iter().enumerate() {
        if infos.len() > 1 {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&format!("certificate {} of {}\n", i + 1, infos.len()));
        }
        let sans = if info.subject_alt_names.is_empty() {
            "-".to_string()
        } else {
            info.subject_alt_names.join(", ")
        };
        out.push_str(&format!("  subject:     {}\n", info.subject));
        out.push_str(&format!("  issuer:      {}\n", info.issuer));
        out.push_str(&format!("  serial:      {}\n", info.serial));
        out.push_str(&format!("  ca:          {}\n", if info.is_ca { "yes" } else { "no" }));
        out.push_str(&format!("  sans:        {sans}\n"));
        out.push_str(&format!("  not before:  {}\n", info.not_before.format(TIME_FORMAT)));
        out.push_str(&format!("  not after:   {}\n", info.not_after.format(TIME_FORMAT)));
        out.push_str(&format!("  status:      {}\n", status(info, now)));
        out.push_str(&format!("  sha256:      {}\n", info.sha256_fingerprint));
    }
    out
}

/// JSON array with one object per certificate, in file order.
pub fn format_json(infos: &[CertInfo]) -> String {
    let now = now_unix();
    let list: Vec<serde_json::Value> = infos
        .iter()
        .map(|info| {
            serde_json::json!({
                "subject": info.subject,
                "issuer": info.issuer,
                "serial": info.serial,
                "is_ca": info.is_ca,
                "subject_alt_names": info.subject_alt_names,
                "not_before": info.not_before.format(TIME_FORMAT).to_string(),
                "not_after": info.not_after.format(TIME_FORMAT).to_string(),
                "valid_now": info.not_before.timestamp() <= now && now <= info.not_after.timestamp(),
                "days_remaining": days_remaining(info, now),
                "sha256_fingerprint": info.sha256_fingerprint,
            })
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".into());
    text.push('\n');
    text
}

fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn refuse_existing(paths: &[&Path], force: bool) -> Result<()> {
    if force {
        return Ok(());
    }
    let existing: Vec<String> = paths
        .iter()
        .filter(|p| p.symlink_metadata().is_ok())
        .map(|p| p.display().to_string())
        .collect();
    if !existing.is_empty() {
        bail!(
            "refusing to replace {}; pass --force to replace",
            existing.join(" and ")
        );
    }
    Ok(())
}

/// Write the private key first, then the certificate.
fn write_outputs(dir: &Path, cert: (&Path, &str), key: (&Path, &str)) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    write_replacing(key.0, key.1, 0o600)?;
    write_replacing(cert.0, cert.1, 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn init_ca_then_issue_server_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let ca_dir = dir.path().join("ca");
        let ca = init_ca("kunlun test CA", 3650, &ca_dir, false).unwrap();
        assert!(ca.info.is_ca);
        assert_eq!(ca.cert_path, ca_dir.join(CA_CERT_FILE));
        let ca_pem = std::fs::read_to_string(&ca.cert_path).unwrap();
        assert!(!ca_pem.contains("PRIVATE KEY"));
        assert!(std::fs::read_to_string(&ca.key_path)
            .unwrap()
            .starts_with("-----BEGIN PRIVATE KEY-----\n"));

        let out = dir.path().join("gw");
        let server = issue_server(&ca_dir, &names(&["gw.example.com", "192.0.2.10"]), 825, &out, false).unwrap();
        assert_eq!(server.info.subject_alt_names, ["gw.example.com", "192.0.2.10"]);
        let chain = show(&server.cert_path).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], server.info);
        assert_eq!(chain[1], ca.info);
        assert!(std::fs::read_to_string(&server.cert_path).unwrap().ends_with(&ca_pem));

        let leftovers: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn outputs_are_not_replaced_without_force() {
        let dir = tempfile::tempdir().unwrap();
        init_ca("first", 30, dir.path(), false).unwrap();
        let before = std::fs::read_to_string(dir.path().join(CA_CERT_FILE)).unwrap();
        let err = init_ca("second", 30, dir.path(), false).unwrap_err().to_string();
        assert!(err.contains("--force"), "{err}");
        assert_eq!(std::fs::read_to_string(dir.path().join(CA_CERT_FILE)).unwrap(), before);

        // A single leftover output is enough to refuse.
        std::fs::remove_file(dir.path().join(CA_CERT_FILE)).unwrap();
        assert!(init_ca("second", 30, dir.path(), false).is_err());
        assert!(!dir.path().join(CA_CERT_FILE).exists());

        let replaced = init_ca("second", 30, dir.path(), true).unwrap();
        assert_eq!(replaced.info.subject, "CN=second");
    }

    #[cfg(unix)]
    #[test]
    fn private_keys_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ca = init_ca("kunlun test CA", 30, dir.path(), false).unwrap();
        assert_eq!(
            std::fs::metadata(&ca.key_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&ca.key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let ca = init_ca("kunlun test CA", 30, dir.path(), true).unwrap();
        assert_eq!(
            std::fs::metadata(&ca.key_path).unwrap().permissions().mode() & 0o777,
            0o600,
            "a replaced key is 0600 again"
        );
        let server = issue_server(dir.path(), &names(&["localhost"]), 10, dir.path(), false).unwrap();
        assert_eq!(
            std::fs::metadata(&server.key_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn text_and_json_summaries() {
        let dir = tempfile::tempdir().unwrap();
        init_ca("kunlun test CA", 30, dir.path(), false).unwrap();
        issue_server(dir.path(), &names(&["localhost", "127.0.0.1"]), 10, dir.path(), false).unwrap();
        let chain = show(&dir.path().join(SERVER_CERT_FILE)).unwrap();

        let text = format_text(&chain);
        assert!(
            text.contains("certificate 1 of 2\n") && text.contains("certificate 2 of 2\n"),
            "{text}"
        );
        assert!(text.contains("  sans:        localhost, 127.0.0.1\n"), "{text}");
        assert!(
            text.contains("  ca:          yes\n") && text.contains("  status:      valid, "),
            "{text}"
        );
        assert!(!format_text(&chain[..1]).contains("certificate 1 of 1"));

        let json: serde_json::Value = serde_json::from_str(&format_json(&chain)).unwrap();
        let list = json.as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["subject"], "CN=localhost");
        assert_eq!(list[0]["is_ca"], false);
        assert_eq!(
            list[0]["subject_alt_names"],
            serde_json::json!(["localhost", "127.0.0.1"])
        );
        assert_eq!(list[0]["valid_now"], true);
        assert!(
            (9..=10).contains(&list[0]["days_remaining"].as_i64().unwrap()),
            "{}",
            list[0]["days_remaining"]
        );
        assert_eq!(list[1]["is_ca"], true);
        assert_eq!(list[1]["sha256_fingerprint"], chain[1].sha256_fingerprint.as_str());
        assert!(list[1]["not_after"].as_str().unwrap().ends_with('Z'));
    }
}
