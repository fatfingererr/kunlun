//! Connection settings: where the App connects and which CA certificate it trusts.
//!
//! They come from the App's own connection file: `connection.env` next to the executable, or the
//! file named by `--connection-file <path>`. The installer and the portable package provide it,
//! and the next installation replaces it as a whole, so it holds nothing personal. The user's
//! `.env` never sets the connection: the same keys there are ignored with a note.
//!
//! | Key | Meaning | Default |
//! |---|---|---|
//! | `KUNLUN_GATEWAY_ADDR` | gateway `host:port`; the host is also the name the gateway certificate is verified against | `127.0.0.1:8888` |
//! | `KUNLUN_GATEWAY_BACKUP_PORTS` | backup ports of the gateway, comma-separated, at most 4: on the host of the gateway address, tried in order while that address cannot be connected to; `none` for no backup port; an item that is not a port from 1 to 65535 is skipped with a note, and a value without any port gives the default ([`kunlun_manager_client::parse_backup_ports`]) | `8889,8890` |
//! | `KUNLUN_TLS_CA` | CA certificate candidates (PEM), separated by `;`; a relative path is relative to the folder of the connection file; the first file that exists is used | `certs/ca.pem;ca.pem` |
//! | `KUNLUN_MANAGER_DIRECT_ADDR` | when set, every sign-in connects over plain TCP to kunlun-system's manager listener at this `host:port`, without the gateway and without a CA; kunlun-system accepts it from a loopback address only, so it serves the proxy host and local development | none |
//!
//! - **Precedence**, key by key: the process environment, then the connection file, then the
//!   default. A relative CA path from the process environment is relative to the working
//!   directory. A key with an empty value counts as not set.
//! - **The file**: `--connection-file` (relative to the working directory), else
//!   `connection.env` next to the executable. When there is none next to the executable every
//!   key comes from the environment or its default; a `--connection-file` that does not exist is
//!   an error. The path of the file is never put into an environment variable, so no process the
//!   App starts inherits it.
//! - **Errors**: a value that cannot be used (an address that is not `host:port`, a CA list
//!   without a path) and a file that cannot be read or parsed are never replaced by a default.
//!   They stop every sign-in, and the window asks the user to contact the administrator.
//! - **The CA certificate** ([`check_ca`]) is checked at start and again at every sign-in through
//!   the gateway, so a file put in place while the App runs is used at the next sign-in. The first
//!   candidate that exists is read; it must hold CA certificates only and no private key, and at
//!   least one of them must be valid by this computer's clock. One that ends within
//!   [`CA_EXPIRY_WARNING_DAYS`] days is reported for a hint.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use kunlun_common::config::env::parse_dotenv;
use kunlun_common::tls_inspect::inspect_all;
use kunlun_manager_client::parse_backup_ports;
use serde::{Serialize, Serializer};

use crate::config::{absolute_from, is_host_port};

/// File name of the connection file next to the executable.
pub const CONNECTION_FILE: &str = "connection.env";
/// Gateway address when none is configured.
pub const DEFAULT_GATEWAY_ADDR: &str = "127.0.0.1:8888";
/// CA certificate candidates when none are configured, relative to the connection file's folder.
pub const DEFAULT_CA_CANDIDATES: &str = "certs/ca.pem;ca.pem";
/// The key of the gateway address.
pub const GATEWAY_ADDR_KEY: &str = "KUNLUN_GATEWAY_ADDR";
/// The key of the gateway's backup ports.
pub const BACKUP_PORTS_KEY: &str = "KUNLUN_GATEWAY_BACKUP_PORTS";
/// The key of the CA certificate candidates.
pub const TLS_CA_KEY: &str = "KUNLUN_TLS_CA";
/// The key of the direct address.
pub const DIRECT_ADDR_KEY: &str = "KUNLUN_MANAGER_DIRECT_ADDR";
/// Every key of the connection file.
pub const CONNECTION_KEYS: [&str; 4] = [GATEWAY_ADDR_KEY, BACKUP_PORTS_KEY, TLS_CA_KEY, DIRECT_ADDR_KEY];
/// A CA certificate that ends within this many days is reported for a hint.
pub const CA_EXPIRY_WARNING_DAYS: i64 = 14;

/// Where the connection settings came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionOrigin {
    /// The file named by `--connection-file`.
    Argument,
    /// `connection.env` next to the executable.
    ExeDir,
    /// No connection file next to the executable: every key from the environment or its default.
    Defaults,
}

impl ConnectionOrigin {
    /// The name used in the log.
    pub const fn as_str(self) -> &'static str {
        match self {
            ConnectionOrigin::Argument => "argument",
            ConnectionOrigin::ExeDir => "exe_dir",
            ConnectionOrigin::Defaults => "defaults",
        }
    }
}

/// Where the value of one key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// The process environment.
    Env,
    /// The connection file.
    File,
    /// The default (for the direct address: not set).
    Default,
}

impl KeySource {
    /// The name used in the log.
    pub const fn as_str(self) -> &'static str {
        match self {
            KeySource::Env => "env",
            KeySource::File => "file",
            KeySource::Default => "default",
        }
    }
}

/// Where each connection value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ConnectionSources {
    /// `KUNLUN_GATEWAY_ADDR`
    pub gateway_addr: KeySource,
    /// `KUNLUN_GATEWAY_BACKUP_PORTS`
    pub gateway_backup_ports: KeySource,
    /// `KUNLUN_TLS_CA`
    pub tls_ca: KeySource,
    /// `KUNLUN_MANAGER_DIRECT_ADDR`
    pub direct_addr: KeySource,
}

/// A connection setting that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectionError {
    /// The connection file that holds the value; `None` when it came from the process environment.
    pub file: Option<String>,
    /// The key; `None` when the connection file itself cannot be read or parsed.
    pub key: Option<String>,
    /// What is wrong, in English.
    pub message: String,
}

/// What reading the connection file gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRead {
    /// Its text.
    Text(String),
    /// It does not exist.
    Missing,
    /// It exists but cannot be read.
    Failed(String),
}

/// The connection file chosen at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionFile {
    /// Its path, absolute.
    pub path: PathBuf,
    /// Whether `--connection-file` named it.
    pub from_argument: bool,
    /// What reading it gave.
    pub read: FileRead,
}

/// The connection file to read: `--connection-file` (relative to `cwd`), else `connection.env` in
/// `exe_dir`; `None` without either. The second value tells whether the argument named it.
pub fn choose_connection_file(arg: Option<&Path>, exe_dir: Option<&Path>, cwd: &Path) -> Option<(PathBuf, bool)> {
    match arg {
        Some(path) => Some((absolute_from(cwd, path), true)),
        None => exe_dir.map(|dir| (dir.join(CONNECTION_FILE), false)),
    }
}

/// Reads the connection file at `path`.
pub fn read_connection_file(path: &Path) -> FileRead {
    match std::fs::read_to_string(path) {
        Ok(text) => FileRead::Text(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileRead::Missing,
        Err(e) => FileRead::Failed(e.to_string()),
    }
}

/// The connection settings in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    /// The connection file looked up; `None` without an executable folder and without
    /// `--connection-file`.
    pub file: Option<PathBuf>,
    /// Where the settings came from.
    pub origin: ConnectionOrigin,
    /// Where each value came from.
    pub sources: ConnectionSources,
    /// Gateway `host:port`.
    pub gateway_addr: String,
    /// Backup ports of the gateway on the host of the gateway address, in the order they are
    /// tried; empty for none.
    pub backup_ports: Vec<u16>,
    /// CA certificate candidates, absolute, in the order they are looked for.
    pub ca_candidates: Vec<PathBuf>,
    /// kunlun-system's manager listener; when set, sign-in connects there directly.
    pub direct_addr: Option<String>,
    /// Values that cannot be used, in the order of the keys; the first one is the connection
    /// error.
    pub errors: Vec<ConnectionError>,
    /// Notes about skipped items and ignored keys (English, for the log and the window).
    pub notes: Vec<String>,
}

impl Connection {
    /// Resolves the settings: `process_env` gives a key's value from the process environment
    /// (never from `.env`), `file` is the connection file looked up, `cwd` the working directory.
    pub fn resolve(
        process_env: impl Fn(&str) -> Option<String>,
        file: Option<&ConnectionFile>,
        cwd: &Path,
    ) -> Connection {
        let mut errors = Vec::new();
        let mut notes = Vec::new();
        let file_name = file.map(|f| f.path.display().to_string());
        let mut values: HashMap<String, String> = HashMap::new();
        let origin = match file {
            None => ConnectionOrigin::Defaults,
            Some(f) => {
                let named = || file_name.clone().unwrap_or_default();
                let unusable = |message: String| ConnectionError {
                    file: Some(named()),
                    key: None,
                    message,
                };
                match &f.read {
                    FileRead::Text(text) => match parse_dotenv(text, &named()) {
                        Ok(pairs) => {
                            for (key, value) in pairs {
                                if CONNECTION_KEYS.contains(&key.as_str()) {
                                    values.insert(key, value);
                                } else {
                                    notes.push(format!("config: {key} in the connection file \"{}\" is not a connection setting; ignored", named()));
                                }
                            }
                        }
                        Err(e) => errors.push(unusable(format!("the connection file cannot be parsed: {e}"))),
                    },
                    FileRead::Missing if f.from_argument => {
                        errors.push(unusable(format!("the connection file \"{}\" does not exist", named())))
                    }
                    FileRead::Missing => {}
                    FileRead::Failed(e) => errors.push(unusable(format!(
                        "the connection file \"{}\" cannot be read: {e}",
                        named()
                    ))),
                }
                match (&f.read, f.from_argument) {
                    (_, true) => ConnectionOrigin::Argument,
                    (FileRead::Missing, false) => ConnectionOrigin::Defaults,
                    (_, false) => ConnectionOrigin::ExeDir,
                }
            }
        };
        let base = file
            .and_then(|f| f.path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cwd.to_path_buf());

        let pick = |key: &str| -> Option<(String, KeySource)> {
            let set = |v: String| Some(v.trim().to_string()).filter(|v| !v.is_empty());
            if let Some(v) = process_env(key).and_then(set) {
                return Some((v, KeySource::Env));
            }
            values.get(key).cloned().and_then(set).map(|v| (v, KeySource::File))
        };
        let invalid = |key: &str, source: KeySource, value: &str, what: &str| {
            let place = match (source, &file_name) {
                (KeySource::File, Some(f)) => format!("in the connection file \"{f}\""),
                _ => "in the process environment".to_string(),
            };
            ConnectionError {
                file: if source == KeySource::File {
                    file_name.clone()
                } else {
                    None
                },
                key: Some(key.to_string()),
                message: format!("{key}={value:?} {place} {what}"),
            }
        };

        let (gateway_addr, addr_source) = match pick(GATEWAY_ADDR_KEY) {
            None => (DEFAULT_GATEWAY_ADDR.to_string(), KeySource::Default),
            Some((v, source)) => {
                if !is_host_port(&v) {
                    errors.push(invalid(GATEWAY_ADDR_KEY, source, &v, "is not host:port"));
                }
                (v, source)
            }
        };

        let (backup_text, backup_source) = match pick(BACKUP_PORTS_KEY) {
            None => (None, KeySource::Default),
            Some((v, source)) => (Some(v), source),
        };
        let (backup_ports, backup_notes) = parse_backup_ports(backup_text.as_deref());
        for note in backup_notes {
            notes.push(format!(
                "config: {BACKUP_PORTS_KEY}={:?}: {note}",
                backup_text.as_deref().unwrap_or_default()
            ));
        }

        let (ca_text, ca_source) =
            pick(TLS_CA_KEY).unwrap_or_else(|| (DEFAULT_CA_CANDIDATES.to_string(), KeySource::Default));
        let ca_base = if ca_source == KeySource::Env {
            cwd
        } else {
            base.as_path()
        };
        let ca_candidates: Vec<PathBuf> = ca_text
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| absolute_from(ca_base, Path::new(p)))
            .collect();
        if ca_candidates.is_empty() {
            errors.push(invalid(TLS_CA_KEY, ca_source, &ca_text, "names no CA certificate file"));
        }

        let (direct_addr, direct_source) = match pick(DIRECT_ADDR_KEY) {
            None => (None, KeySource::Default),
            Some((v, source)) if is_host_port(&v) => (Some(v), source),
            Some((v, source)) => {
                errors.push(invalid(DIRECT_ADDR_KEY, source, &v, "is not host:port"));
                (None, source)
            }
        };

        Connection {
            file: file.map(|f| f.path.clone()),
            origin,
            sources: ConnectionSources {
                gateway_addr: addr_source,
                gateway_backup_ports: backup_source,
                tls_ca: ca_source,
                direct_addr: direct_source,
            },
            gateway_addr,
            backup_ports,
            ca_candidates,
            direct_addr,
            errors,
            notes,
        }
    }

    /// The connection error: the first value that cannot be used.
    pub fn error(&self) -> Option<&ConnectionError> {
        self.errors.first()
    }

    /// The CA candidates for the log, separated by `;`.
    pub fn ca_candidates_text(&self) -> String {
        self.ca_candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(";")
    }
}

/// Ports for the log: comma-separated, `none` when there is none.
pub fn ports_text(ports: &[u16]) -> String {
    if ports.is_empty() {
        return "none".into();
    }
    ports.iter().map(u16::to_string).collect::<Vec<_>>().join(",")
}

/// A time as RFC 3339 in UTC to the second (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn display_path<S: Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&path.display().to_string())
}

/// The CA certificate a sign-in through the gateway uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaInfo {
    /// The file.
    #[serde(serialize_with = "display_path")]
    pub path: PathBuf,
    /// Subject of the certificate in the file that is valid the longest.
    pub subject: String,
    /// End of its validity, RFC 3339 in UTC.
    pub not_after: String,
    /// Whether it ends within [`CA_EXPIRY_WARNING_DAYS`] days.
    pub expiring: bool,
}

/// Why the CA certificate cannot be used; serialized with `kind` naming the case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaProblem {
    /// None of the candidates exists.
    CaMissing {
        /// The candidates looked for.
        tried: Vec<String>,
    },
    /// The file cannot be read, is not PEM, holds a private key or no certificate, holds a
    /// certificate that is not a CA, or is not valid yet.
    CaUnusable {
        /// The file.
        path: String,
        /// Why, in English.
        reason: String,
    },
    /// Every certificate in the file has expired by this computer's clock.
    CaExpired {
        /// The file.
        path: String,
        /// When the last of them ended, RFC 3339 in UTC.
        not_after: String,
    },
}

impl CaProblem {
    /// Short machine name of the case (the `kind` of the serialized form).
    pub const fn kind(&self) -> &'static str {
        match self {
            CaProblem::CaMissing { .. } => "ca_missing",
            CaProblem::CaUnusable { .. } => "ca_unusable",
            CaProblem::CaExpired { .. } => "ca_expired",
        }
    }
}

impl fmt::Display for CaProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaProblem::CaMissing { tried } => {
                write!(f, "no CA certificate file found (looked for {})", tried.join(", "))
            }
            CaProblem::CaUnusable { path, reason } => {
                write!(f, "the CA certificate file \"{path}\" cannot be used: {reason}")
            }
            CaProblem::CaExpired { path, not_after } => {
                write!(f, "the CA certificate in \"{path}\" expired at {not_after}")
            }
        }
    }
}

/// Finds and checks the CA certificate: the first of `candidates` that is a file must hold CA
/// certificates only and no private key, and at least one of them must be valid at `now`.
pub fn check_ca(candidates: &[PathBuf], now: DateTime<Utc>) -> Result<CaInfo, CaProblem> {
    let Some(path) = candidates.iter().find(|p| p.is_file()) else {
        return Err(CaProblem::CaMissing {
            tried: candidates.iter().map(|p| p.display().to_string()).collect(),
        });
    };
    let unusable = |reason: String| CaProblem::CaUnusable {
        path: path.display().to_string(),
        reason,
    };
    let bytes = std::fs::read(path).map_err(|e| unusable(format!("it cannot be read: {e}")))?;
    let certs = inspect_all(&bytes).map_err(|e| unusable(e.to_string()))?;
    if let Some((i, c)) = certs.iter().enumerate().find(|(_, c)| !c.is_ca) {
        return Err(unusable(format!(
            "certificate {} ({}) is not a CA certificate",
            i + 1,
            c.subject
        )));
    }
    let valid = certs.iter().filter(|c| c.is_valid_at(now)).max_by_key(|c| c.not_after);
    if let Some(c) = valid {
        let expiring = c.not_after - now < TimeDelta::days(CA_EXPIRY_WARNING_DAYS);
        return Ok(CaInfo {
            path: path.clone(),
            subject: c.subject.clone(),
            not_after: rfc3339(c.not_after),
            expiring,
        });
    }
    if let Some(c) = certs.iter().filter(|c| c.not_before > now).min_by_key(|c| c.not_before) {
        return Err(unusable(format!(
            "it is not valid before {} (check this computer's clock)",
            rfc3339(c.not_before)
        )));
    }
    let ended = certs.iter().map(|c| c.not_after).max().unwrap_or(now);
    Err(CaProblem::CaExpired {
        path: path.display().to_string(),
        not_after: rfc3339(ended),
    })
}

/// Test certificates and connection settings shared by the tests of the shell.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::{Path, PathBuf};

    use kunlun_common::tls_cert::{generate_ca, issue_server_cert, CaBundle};

    use super::{Connection, ConnectionOrigin, ConnectionSources, KeySource};

    /// A new CA valid for `days` days.
    pub(crate) fn ca(days: u32) -> CaBundle {
        generate_ca("kunlun test CA", days).expect("test CA")
    }

    /// Writes a new CA certificate (valid for 30 days) to `dir/name`; returns the path and the CA.
    pub(crate) fn write_ca(dir: &Path, name: &str) -> (PathBuf, CaBundle) {
        let ca = ca(30);
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("folder");
        }
        std::fs::write(&path, &ca.cert_pem).expect("write CA");
        (path, ca)
    }

    /// A server certificate (not a CA) issued by `ca`, as PEM.
    pub(crate) fn server_pem(ca: &CaBundle) -> String {
        issue_server_cert(ca, &["127.0.0.1".to_string()], 10u32)
            .expect("server certificate")
            .cert_pem
    }

    /// Settings of the gateway at `addr` with these CA candidates and backup ports, no file.
    pub(crate) fn gateway(addr: &str, ca_candidates: Vec<PathBuf>, backup_ports: Vec<u16>) -> Connection {
        Connection {
            file: None,
            origin: ConnectionOrigin::Defaults,
            sources: ConnectionSources {
                gateway_addr: KeySource::Env,
                gateway_backup_ports: KeySource::Env,
                tls_ca: KeySource::Env,
                direct_addr: KeySource::Default,
            },
            gateway_addr: addr.to_string(),
            backup_ports,
            ca_candidates,
            direct_addr: None,
            errors: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Settings of a direct connection to `addr`.
    pub(crate) fn direct(addr: &str) -> Connection {
        let mut c = gateway("127.0.0.1:8888", Vec::new(), Vec::new());
        c.direct_addr = Some(addr.to_string());
        c.sources.direct_addr = KeySource::Env;
        c
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{ca, server_pem, write_ca};
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| map.get(k).cloned()
    }

    fn file(path: &Path, text: &str) -> ConnectionFile {
        ConnectionFile {
            path: path.to_path_buf(),
            from_argument: false,
            read: FileRead::Text(text.to_string()),
        }
    }

    fn resolve(pairs: &[(&str, &str)], f: Option<&ConnectionFile>) -> Connection {
        Connection::resolve(env(pairs), f, Path::new("/work"))
    }

    fn at(dir: &str, rel: &str) -> PathBuf {
        absolute_from(Path::new(dir), Path::new(rel))
    }

    #[test]
    fn the_file_is_the_argument_or_the_one_next_to_the_executable() {
        let cwd = Path::new("/work");
        let exe = Path::new("/opt/app");
        assert_eq!(
            choose_connection_file(Some(Path::new("dev.env")), Some(exe), cwd),
            Some((cwd.join("dev.env"), true))
        );
        assert_eq!(
            choose_connection_file(None, Some(exe), cwd),
            Some((exe.join(CONNECTION_FILE), false))
        );
        assert_eq!(choose_connection_file(None, None, cwd), None);
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(read_connection_file(&tmp.path().join("none.env")), FileRead::Missing);
        assert!(
            matches!(read_connection_file(tmp.path()), FileRead::Failed(_)),
            "a folder cannot be read as the file"
        );
        std::fs::write(tmp.path().join(CONNECTION_FILE), "KUNLUN_GATEWAY_ADDR=gw:1\n").unwrap();
        assert_eq!(
            read_connection_file(&tmp.path().join(CONNECTION_FILE)),
            FileRead::Text("KUNLUN_GATEWAY_ADDR=gw:1\n".into())
        );
    }

    #[test]
    fn without_a_file_next_to_the_executable_the_defaults_apply() {
        let missing = ConnectionFile {
            path: PathBuf::from("/opt/app/connection.env"),
            from_argument: false,
            read: FileRead::Missing,
        };
        for c in [resolve(&[], Some(&missing)), resolve(&[], None)] {
            assert_eq!(c.gateway_addr, DEFAULT_GATEWAY_ADDR);
            assert_eq!(c.backup_ports, [8889, 8890]);
            assert_eq!(c.direct_addr, None);
            assert_eq!(c.origin, ConnectionOrigin::Defaults);
            assert_eq!(
                c.sources,
                ConnectionSources {
                    gateway_addr: KeySource::Default,
                    gateway_backup_ports: KeySource::Default,
                    tls_ca: KeySource::Default,
                    direct_addr: KeySource::Default
                }
            );
            assert!(c.errors.is_empty() && c.notes.is_empty(), "{c:?}");
        }
        // The default candidates are relative to the folder of the connection file looked up,
        // else to the working directory.
        assert_eq!(
            resolve(&[], Some(&missing)).ca_candidates,
            [at("/opt/app", "certs/ca.pem"), at("/opt/app", "ca.pem")]
        );
        assert_eq!(
            resolve(&[], None).ca_candidates,
            [at("/work", "certs/ca.pem"), at("/work", "ca.pem")]
        );
        assert_eq!(
            resolve(&[], Some(&missing)).file,
            Some(PathBuf::from("/opt/app/connection.env"))
        );
    }

    #[test]
    fn values_come_from_the_environment_then_the_file_then_the_defaults() {
        let f = file(
            Path::new("/opt/app/connection.env"),
            "# release\nKUNLUN_GATEWAY_ADDR=gw.example.com:8888\nKUNLUN_GATEWAY_BACKUP_PORTS=\nKUNLUN_TLS_CA=certs/ca.pem;ca.pem\n"
        );
        let c = resolve(&[], Some(&f));
        assert_eq!(
            (c.gateway_addr.as_str(), c.origin),
            ("gw.example.com:8888", ConnectionOrigin::ExeDir)
        );
        assert_eq!(c.backup_ports, [8889, 8890], "an empty value counts as not set");
        assert_eq!(
            c.ca_candidates,
            [at("/opt/app", "certs/ca.pem"), at("/opt/app", "ca.pem")]
        );
        assert_eq!(
            c.sources,
            ConnectionSources {
                gateway_addr: KeySource::File,
                gateway_backup_ports: KeySource::Default,
                tls_ca: KeySource::File,
                direct_addr: KeySource::Default
            }
        );
        assert!(c.errors.is_empty() && c.notes.is_empty(), "{c:?}");

        // The process environment wins key by key; its CA paths are relative to the working
        // directory.
        let c = resolve(
            &[
                (GATEWAY_ADDR_KEY, " 127.0.0.1:9888 "),
                (TLS_CA_KEY, "logs/dev-ca.pem"),
                (BACKUP_PORTS_KEY, "none"),
                (DIRECT_ADDR_KEY, "  "),
            ],
            Some(&f),
        );
        assert_eq!(c.gateway_addr, "127.0.0.1:9888");
        assert_eq!(c.ca_candidates, [at("/work", "logs/dev-ca.pem")]);
        assert!(c.backup_ports.is_empty());
        assert_eq!(
            c.sources,
            ConnectionSources {
                gateway_addr: KeySource::Env,
                gateway_backup_ports: KeySource::Env,
                tls_ca: KeySource::Env,
                direct_addr: KeySource::Default
            }
        );

        // An absolute candidate stays as it is; the argument names the file and its folder.
        let dir = std::env::temp_dir();
        let abs = dir.join("kunlun-ca.pem");
        let arg = ConnectionFile {
            path: PathBuf::from("/srv/conn/dev.env"),
            from_argument: true,
            read: FileRead::Text(format!(
                "KUNLUN_TLS_CA={};ca.pem\nKUNLUN_MANAGER_DIRECT_ADDR=127.0.0.1:7778\n",
                abs.display()
            )),
        };
        let c = resolve(&[], Some(&arg));
        assert_eq!(c.ca_candidates, [abs, at("/srv/conn", "ca.pem")]);
        assert_eq!(
            (c.origin, c.direct_addr.as_deref(), c.sources.direct_addr),
            (ConnectionOrigin::Argument, Some("127.0.0.1:7778"), KeySource::File)
        );
    }

    #[test]
    fn values_that_cannot_be_used_are_errors_and_never_defaults() {
        let f = file(
            Path::new("/opt/app/connection.env"),
            "KUNLUN_GATEWAY_ADDR=no-port\nKUNLUN_TLS_CA= ; ;\nKUNLUN_MANAGER_DIRECT_ADDR=x:0\n",
        );
        let c = resolve(&[], Some(&f));
        assert_eq!(
            c.gateway_addr, "no-port",
            "kept as written, not replaced by the default"
        );
        assert!(c.ca_candidates.is_empty());
        assert_eq!(c.direct_addr, None);
        let keys: Vec<Option<&str>> = c.errors.iter().map(|e| e.key.as_deref()).collect();
        assert_eq!(keys, [Some(GATEWAY_ADDR_KEY), Some(TLS_CA_KEY), Some(DIRECT_ADDR_KEY)]);
        let first = c.error().unwrap();
        assert_eq!(
            first.file.as_deref(),
            Some(Path::new("/opt/app/connection.env").display().to_string().as_str())
        );
        assert!(first.message.contains("is not host:port"), "{first:?}");

        // From the process environment the error names the key without a file.
        let c = resolve(&[(GATEWAY_ADDR_KEY, "host:65536")], None);
        let e = c.error().unwrap();
        assert_eq!((e.file.as_deref(), e.key.as_deref()), (None, Some(GATEWAY_ADDR_KEY)));
        assert!(e.message.contains("process environment"), "{e:?}");

        // A file that cannot be read or parsed, and a --connection-file that does not exist.
        let broken = file(Path::new("/opt/app/connection.env"), "KUNLUN_GATEWAY_ADDR\n");
        let failed = ConnectionFile {
            path: PathBuf::from("/opt/app/connection.env"),
            from_argument: false,
            read: FileRead::Failed("denied".into()),
        };
        let absent = ConnectionFile {
            path: PathBuf::from("/srv/none.env"),
            from_argument: true,
            read: FileRead::Missing,
        };
        for (f, origin) in [
            (broken, ConnectionOrigin::ExeDir),
            (failed, ConnectionOrigin::ExeDir),
            (absent, ConnectionOrigin::Argument),
        ] {
            let c = resolve(&[], Some(&f));
            let e = c.error().unwrap_or_else(|| panic!("{f:?}"));
            assert_eq!(
                (e.key.as_deref(), e.file.is_some(), c.origin),
                (None, true, origin),
                "{e:?}"
            );
        }
    }

    #[test]
    fn other_keys_in_the_file_are_noted_and_ignored() {
        let f = file(
            Path::new("/opt/app/connection.env"),
            "KUNLUN_GATEWAY_ADDR=gw:8888\nKUNLUN_ALLOW_INSECURE_DEV=1\nKUNLUN_MANAGER_USER=mgr01\n",
        );
        let c = resolve(&[], Some(&f));
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert_eq!(c.notes.len(), 2, "{:?}", c.notes);
        assert!(
            c.notes[0].contains("KUNLUN_ALLOW_INSECURE_DEV") && c.notes[0].contains("ignored"),
            "{:?}",
            c.notes
        );
    }

    #[test]
    fn backup_ports_take_a_list_or_none_and_skip_bad_items() {
        let ports = |v: &str| resolve(&[(BACKUP_PORTS_KEY, v)], None);
        for (value, want) in [
            ("9001", vec![9001]),
            (" 9001 , 9002 ", vec![9001, 9002]),
            ("8890,8889", vec![8890, 8889]),
        ] {
            let c = ports(value);
            assert_eq!(c.backup_ports, want, "{value:?}");
            assert!(c.notes.is_empty(), "{value:?}: {:?}", c.notes);
        }
        for none in ["none", "NONE", " None "] {
            let c = ports(none);
            assert!(c.backup_ports.is_empty(), "{none:?}");
            assert_eq!(ports_text(&c.backup_ports), "none");
        }
        assert_eq!(
            resolve(&[], None).backup_ports,
            kunlun_manager_client::DEFAULT_BACKUP_PORTS
        );
        assert_eq!(ports_text(&[8889, 8890]), "8889,8890");
        let c = ports("8889,x,0,8889");
        assert_eq!(c.backup_ports, [8889]);
        assert_eq!(c.notes.len(), 3, "{:?}", c.notes);
        assert!(
            c.notes
                .iter()
                .all(|n| n.starts_with("config: KUNLUN_GATEWAY_BACKUP_PORTS=\"8889,x,0,8889\": ")),
            "{:?}",
            c.notes
        );
        let c = ports("eighty");
        assert_eq!(c.backup_ports, [8889, 8890], "nothing usable gives the default");
        assert_eq!(c.notes.len(), 2, "{:?}", c.notes);
        let c = ports("1,2,3,4,5");
        assert_eq!(c.backup_ports, [1, 2, 3, 4]);
        assert_eq!(c.notes.len(), 1, "{:?}", c.notes);
        assert!(c.errors.is_empty());
    }

    #[test]
    fn the_first_existing_candidate_is_the_ca() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("certs").join("ca.pem");
        let second = tmp.path().join("ca.pem");
        let candidates = vec![first.clone(), second.clone()];
        let e = check_ca(&candidates, Utc::now()).unwrap_err();
        assert_eq!(
            e,
            CaProblem::CaMissing {
                tried: vec![first.display().to_string(), second.display().to_string()]
            }
        );
        assert_eq!(serde_json::to_value(&e).unwrap()["kind"], "ca_missing");

        // A file put in place later is found; a folder of the same name is not a candidate.
        std::fs::create_dir_all(&first).unwrap();
        write_ca(tmp.path(), "ca.pem");
        let found = check_ca(&candidates, Utc::now()).unwrap();
        assert_eq!(
            (found.path.clone(), found.subject.as_str(), found.expiring),
            (second.clone(), "CN=kunlun test CA", false)
        );
        std::fs::remove_dir(&first).unwrap();
        write_ca(tmp.path(), "certs/ca.pem");
        assert_eq!(check_ca(&candidates, Utc::now()).unwrap().path, first);
        let v = serde_json::to_value(check_ca(&candidates, Utc::now()).unwrap()).unwrap();
        assert_eq!(v["path"], first.display().to_string());
        assert!(v["not_after"].as_str().unwrap().ends_with('Z'), "{v}");
    }

    #[test]
    fn a_ca_file_must_hold_ca_certificates_only() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ca.pem");
        let candidates = vec![path.clone()];
        let root = ca(30);
        let cases: [(String, &str); 4] = [
            ("-----BEGIN CERTIFICATE-----\n".to_string(), "not PEM"),
            (format!("{}{}", root.cert_pem, root.key_pem), "private key"),
            (server_pem(&root), "not a CA certificate"),
            (
                "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n".to_string(),
                "no CERTIFICATE",
            ),
        ];
        for (text, reason) in cases {
            std::fs::write(&path, text).unwrap();
            match check_ca(&candidates, Utc::now()) {
                Err(CaProblem::CaUnusable { path: p, reason: r }) => {
                    assert_eq!(p, path.display().to_string());
                    assert!(r.contains(reason), "{r:?} should mention {reason:?}");
                    assert!(!r.contains("PRIVATE KEY"), "{r:?}");
                }
                other => panic!("{reason}: {other:?}"),
            }
        }
        // Two CAs in one file are fine.
        std::fs::write(&path, format!("{}{}", root.cert_pem, ca(60).cert_pem)).unwrap();
        assert!(check_ca(&candidates, Utc::now()).is_ok());
    }

    #[test]
    fn the_validity_follows_the_clock() {
        let tmp = tempfile::tempdir().unwrap();
        let (path, _) = write_ca(tmp.path(), "ca.pem");
        let candidates = vec![path.clone()];
        let now = Utc::now();
        let info = check_ca(&candidates, now).unwrap();
        let end = DateTime::parse_from_rfc3339(&info.not_after)
            .unwrap()
            .with_timezone(&Utc);
        assert!(!info.expiring);
        // Within 14 days of its end a hint is due; afterwards it is expired.
        let soon = check_ca(&candidates, end - TimeDelta::days(13)).unwrap();
        assert!(soon.expiring);
        assert!(!check_ca(&candidates, end - TimeDelta::days(15)).unwrap().expiring);
        assert_eq!(
            check_ca(&candidates, end + TimeDelta::seconds(1)),
            Err(CaProblem::CaExpired {
                path: path.display().to_string(),
                not_after: info.not_after.clone()
            })
        );
        // A clock before its start: unusable, with a word about the clock.
        match check_ca(&candidates, now - TimeDelta::days(2)) {
            Err(CaProblem::CaUnusable { reason, .. }) => assert!(reason.contains("clock"), "{reason}"),
            other => panic!("{other:?}"),
        }
        // Of two CAs, the one valid the longest counts; an expired one next to a valid one is fine.
        let long = ca(90);
        std::fs::write(&path, format!("{}{}", ca(30).cert_pem, long.cert_pem)).unwrap();
        let info = check_ca(&candidates, now + TimeDelta::days(45)).unwrap();
        assert!(!info.expiring, "{info:?}");
    }

    #[test]
    fn problems_read_as_sentences() {
        let missing = CaProblem::CaMissing {
            tried: vec!["a".into(), "b".into()],
        };
        assert_eq!(missing.to_string(), "no CA certificate file found (looked for a, b)");
        assert_eq!(missing.kind(), "ca_missing");
        let expired = CaProblem::CaExpired {
            path: "p".into(),
            not_after: "2027-01-31T15:59:59Z".into(),
        };
        assert_eq!(
            serde_json::to_value(&expired).unwrap(),
            serde_json::json!({"kind": "ca_expired", "path": "p", "not_after": "2027-01-31T15:59:59Z"})
        );
        assert_eq!(
            rfc3339(
                DateTime::parse_from_rfc3339("2027-01-31T23:59:59+08:00")
                    .unwrap()
                    .with_timezone(&Utc)
            ),
            "2027-01-31T15:59:59Z"
        );
    }
}
