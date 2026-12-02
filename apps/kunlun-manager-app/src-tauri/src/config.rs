//! Settings from the command line and the user's `.env` file.
//!
//! The `.env` file is looked up in this order: `--env-file <path>`, `$KUNLUN_ENV_FILE`, `.env`
//! next to the executable, `.env` in the app's settings folder (`%APPDATA%\kunlun-manager-app`
//! on Windows, `$XDG_CONFIG_HOME/kunlun-manager-app` or `~/.config/kunlun-manager-app`
//! elsewhere), `.env` in the working directory. The chosen path is put into `KUNLUN_ENV_FILE`
//! before any thread starts, and common's `init_dotenv` loads it; values are then read from the
//! process environment first and the `.env` file second. Nothing is ever written back.
//!
//! | Key | Meaning | Default |
//! |---|---|---|
//! | `KUNLUN_MANAGER_USER` | username filled into the sign-in form (a password is never read from `.env`) | none |
//! | `KUNLUN_GUI_LANG` | initial language, `en` or `zh-CN`; the language chosen in the App is kept per user profile | `en` |
//! | `KUNLUN_GUI_TZ` | IANA time zone of displayed times | `Asia/Shanghai` |
//! | `KUNLUN_MANAGER_RETRY_MAX_MS` | time limit of a write that is retried automatically | `600000` |
//! | `KUNLUN_MANAGER_RETRY_CAP_MS` | longest wait between two retries | `15000` |
//! | `KUNLUN_MANAGER_RETRY_QUEUE` | most writes waiting for a retry at once | `20` |
//!
//! A value that is not valid is noted (log file and the connection page) and the default is used.
//!
//! Where the App connects comes from the App's connection file instead ([`crate::connection`]).
//! The connection keys (`KUNLUN_GATEWAY_ADDR`, `KUNLUN_GATEWAY_BACKUP_PORTS`, `KUNLUN_TLS_CA`,
//! `KUNLUN_MANAGER_DIRECT_ADDR`) in `.env` are ignored with a note, so an old `.env` cannot hide
//! the connection a new installation brings; set in the process environment they take precedence
//! over the connection file. `KUNLUN_ALLOW_INSECURE_DEV` is not supported: the gateway
//! certificate is always verified, and the key is ignored with a note.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use kunlun_common::manager::check::check_username;
use kunlun_manager_client::RetryPolicy;
use serde::Serialize;

use crate::connection::{
    check_ca, CaProblem, Connection, ConnectionError, ConnectionOrigin, ConnectionSources, CONNECTION_FILE,
    CONNECTION_KEYS,
};

/// The key that once offered an unverified gateway connection; ignored with a note.
pub const INSECURE_DEV_KEY: &str = "KUNLUN_ALLOW_INSECURE_DEV";
/// Display time zone when none is configured.
pub const DEFAULT_TZ: &str = "Asia/Shanghai";
/// Folder name of the app's settings and log folders.
pub const APP_DIR_NAME: &str = "kunlun-manager-app";

/// Command line usage.
pub const USAGE: &str = "Usage: kunlun-manager-app [--env-file <path>] [--connection-file <path>]\n\n\
Personal settings are read from --env-file, else $KUNLUN_ENV_FILE, else .env next to the\n\
executable, else .env in %APPDATA%\\kunlun-manager-app (~/.config/kunlun-manager-app), else .env\n\
in the working directory.\n\
The connection (gateway address, backup ports, CA certificate, direct address) is read from\n\
--connection-file, else connection.env next to the executable.";

/// Parsed command line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// `--env-file <path>`
    pub env_file: Option<PathBuf>,
    /// `--connection-file <path>`
    pub connection_file: Option<PathBuf>,
    /// `--help`
    pub help: bool,
    /// `--version`
    pub version: bool,
    /// Arguments that were not understood
    pub unknown: Vec<String>,
}

/// Parses the arguments after the program name.
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Args {
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let text = arg.to_string_lossy();
        if let Some(path) = text.strip_prefix("--env-file=") {
            out.env_file = Some(PathBuf::from(path));
        } else if text == "--env-file" {
            match it.next() {
                Some(path) => {
                    out.env_file = Some(PathBuf::from(path));
                }
                None => out.unknown.push("--env-file (missing path)".into()),
            }
        } else if let Some(path) = text.strip_prefix("--connection-file=") {
            out.connection_file = Some(PathBuf::from(path));
        } else if text == "--connection-file" {
            match it.next() {
                Some(path) => {
                    out.connection_file = Some(PathBuf::from(path));
                }
                None => out.unknown.push("--connection-file (missing path)".into()),
            }
        } else if text == "-h" || text == "--help" {
            out.help = true;
        } else if text == "-V" || text == "--version" {
            out.version = true;
        } else {
            out.unknown.push(text.into_owned());
        }
    }
    out
}

/// Where the `.env` path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvOrigin {
    /// `--env-file`
    Argument,
    /// `$KUNLUN_ENV_FILE`
    EnvVar,
    /// Next to the executable
    ExeDir,
    /// The app's settings folder
    AppData,
    /// Working directory
    WorkingDir,
}

/// The `.env` path to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvChoice {
    /// Path (may not exist)
    pub path: PathBuf,
    /// Lookup step that produced it
    pub origin: EnvOrigin,
}

/// Applies the lookup order; `exists` tells whether a candidate file exists.
pub fn choose_env_file(
    arg: Option<PathBuf>,
    env_var_value: Option<OsString>,
    exe_dir: Option<&Path>,
    app_data: Option<&Path>,
    cwd: &Path,
    exists: impl Fn(&Path) -> bool,
) -> EnvChoice {
    if let Some(path) = arg {
        return EnvChoice {
            path: absolute_from(cwd, &path),
            origin: EnvOrigin::Argument,
        };
    }
    if let Some(v) = env_var_value.filter(|v| !v.is_empty()) {
        return EnvChoice {
            path: absolute_from(cwd, Path::new(&v)),
            origin: EnvOrigin::EnvVar,
        };
    }
    for (dir, origin) in [(exe_dir, EnvOrigin::ExeDir), (app_data, EnvOrigin::AppData)] {
        if let Some(dir) = dir {
            let candidate = dir.join(".env");
            if exists(&candidate) {
                return EnvChoice {
                    path: candidate,
                    origin,
                };
            }
        }
    }
    EnvChoice {
        path: cwd.join(".env"),
        origin: EnvOrigin::WorkingDir,
    }
}

/// `path` as is when absolute, else joined to `base`; rebuilt from its components so the
/// separators are the platform's (`certs/ca.pem` becomes `certs\ca.pem` on Windows).
pub fn absolute_from(base: &Path, path: &Path) -> PathBuf {
    let native: PathBuf = path.components().collect();
    if native.is_absolute() {
        native
    } else {
        base.join(native)
    }
}

/// Directory of the running executable.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

/// The app's settings folder: `%APPDATA%\kunlun-manager-app` on Windows,
/// `$XDG_CONFIG_HOME/kunlun-manager-app` or `~/.config/kunlun-manager-app` elsewhere.
pub fn app_data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))
    };
    base.map(|b| b.join(APP_DIR_NAME))
}

/// The app's data folder for log files when the executable's folder is not writable:
/// `%LOCALAPPDATA%\kunlun-manager-app` on Windows, `$XDG_DATA_HOME/kunlun-manager-app` or
/// `~/.local/share/kunlun-manager-app` elsewhere.
pub fn local_data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local").join("share")))
    };
    base.map(|b| b.join(APP_DIR_NAME))
}

/// Interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Lang {
    /// English
    #[serde(rename = "en")]
    En,
    /// Simplified Chinese
    #[serde(rename = "zh-CN")]
    ZhCn,
}

impl Lang {
    /// `en` or `zh-CN` (case-insensitive; `zh` and `zh_CN` are accepted for Chinese).
    pub fn parse(s: &str) -> Option<Lang> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "en" | "en-us" | "en-gb" => Some(Lang::En),
            "zh" | "zh-cn" | "zh-hans" => Some(Lang::ZhCn),
            _ => None,
        }
    }

    /// The tag written in `.env` and used by the window.
    pub const fn tag(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::ZhCn => "zh-CN",
        }
    }

    /// The app name in this language (`app.name` of the window's texts), the window title until
    /// the window sets it from the language the user chose.
    pub const fn app_name(self) -> &'static str {
        match self {
            Lang::En => "Kunlun Manager",
            Lang::ZhCn => "昆仑经理人",
        }
    }
}

/// Whether `s` is `host:port` with a port of 1–65535 (a DNS name, an IPv4 address or a
/// bracketed IPv6 address).
pub fn is_host_port(s: &str) -> bool {
    let Some((host, port)) = s.rsplit_once(':') else {
        return false;
    };
    let host_ok = if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        !inner.is_empty() && inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
    } else {
        !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    };
    host_ok && matches!(port.parse::<u16>(), Ok(p) if p > 0)
}

/// Whether `tz` names an IANA time zone.
pub fn is_known_zone(tz: &str) -> bool {
    chrono_tz::Tz::from_str(tz).is_ok()
}

/// Settings of the window and the connection, as the window receives them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppConfig {
    /// App version.
    pub version: String,
    /// The `.env` path looked up (it may not exist).
    pub env_file: String,
    /// Lookup step that chose it.
    pub env_origin: EnvOrigin,
    /// Whether the `.env` file was found and read.
    pub env_loaded: bool,
    /// The connection file looked up (it may not exist); `None` without an executable folder.
    pub connection_file: Option<String>,
    /// Where the connection settings came from.
    pub connection_origin: ConnectionOrigin,
    /// Where each connection value came from.
    pub connection_sources: ConnectionSources,
    /// Gateway `host:port`.
    pub gateway_addr: String,
    /// Backup ports of the gateway on the host of the gateway address, in the order they are
    /// tried; empty for none.
    pub gateway_backup_ports: Vec<u16>,
    /// kunlun-system's manager listener; when set, every sign-in connects there directly.
    pub direct_addr: Option<String>,
    /// CA certificate candidates, absolute, in the order they are looked for.
    pub ca_candidates: Vec<String>,
    /// The CA certificate file found at start; `None` for a direct connection or a CA problem.
    pub ca_path_used: Option<String>,
    /// Subject of its certificate that is valid the longest.
    pub ca_subject: Option<String>,
    /// End of that certificate's validity, RFC 3339 in UTC.
    pub ca_not_after: Option<String>,
    /// Whether it ends within 14 days.
    pub ca_expiring: bool,
    /// Why the CA certificate cannot be used, as found at start; sign-in checks it again.
    pub ca_problem: Option<CaProblem>,
    /// The first connection setting that cannot be used; sign-in is impossible with it.
    pub connection_error: Option<ConnectionError>,
    /// Username to prefill.
    pub default_user: String,
    /// Initial language.
    pub lang: Lang,
    /// Display time zone (IANA name).
    pub tz: String,
    /// Retry schedule of writes.
    pub retry: RetryPolicy,
    /// This run's log file.
    pub log_file: Option<String>,
    /// Startup notes about invalid values and ignored keys (English).
    pub notes: Vec<String>,
}

impl AppConfig {
    /// Builds the settings: `lookup` gives a key from the process environment, then `.env`;
    /// `process_env` from the process environment only (it tells which keys `.env` set);
    /// `connection` is the resolved connection, whose CA certificate is checked at `now`.
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
        process_env: impl Fn(&str) -> Option<String>,
        choice: &EnvChoice,
        env_loaded: bool,
        connection: &Connection,
        now: DateTime<Utc>,
    ) -> Self {
        let get = |key: &str| lookup(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let mut notes = connection.notes.clone();
        for e in &connection.errors {
            notes.push(format!("config: {}", e.message));
        }
        for key in CONNECTION_KEYS {
            if get(key).is_some() && process_env(key).is_none() {
                notes.push(format!(
                    "config: {key} in .env is ignored; the connection comes from {CONNECTION_FILE}"
                ));
            }
        }
        if get(INSECURE_DEV_KEY).is_some_and(|v| v != "0") {
            notes.push(format!("config: {INSECURE_DEV_KEY} is not supported and is ignored; the gateway certificate is always verified"));
        }
        let default_user = match get("KUNLUN_MANAGER_USER") {
            None => String::new(),
            Some(v) => match check_username(&v) {
                Ok(()) => v,
                Err(e) => {
                    notes.push(format!(
                        "config: KUNLUN_MANAGER_USER={v:?} is not a username ({e}); not prefilled"
                    ));
                    String::new()
                }
            },
        };
        let lang = match get("KUNLUN_GUI_LANG") {
            None => Lang::En,
            Some(v) => Lang::parse(&v).unwrap_or_else(|| {
                notes.push(format!("config: KUNLUN_GUI_LANG={v:?} is not en or zh-CN; using en"));
                Lang::En
            }),
        };
        let tz = match get("KUNLUN_GUI_TZ") {
            None => DEFAULT_TZ.to_string(),
            Some(v) if is_known_zone(&v) => v,
            Some(v) => {
                notes.push(format!(
                    "config: KUNLUN_GUI_TZ={v:?} is not a known time zone; using {DEFAULT_TZ}"
                ));
                DEFAULT_TZ.to_string()
            }
        };
        let retry = RetryPolicy::from_vars(&lookup).unwrap_or_else(|e| {
            notes.push(format!("config: {e}; using the default retry schedule"));
            RetryPolicy::default()
        });
        // The CA matters for the gateway only, and only when the settings themselves are usable.
        let ca = if connection.direct_addr.is_some() || connection.error().is_some() {
            None
        } else {
            Some(check_ca(&connection.ca_candidates, now))
        };
        let found = ca.as_ref().and_then(|r| r.as_ref().ok());
        AppConfig {
            version: env!("CARGO_PKG_VERSION").to_string(),
            env_file: choice.path.display().to_string(),
            env_origin: choice.origin,
            env_loaded,
            connection_file: connection.file.as_ref().map(|p| p.display().to_string()),
            connection_origin: connection.origin,
            connection_sources: connection.sources,
            gateway_addr: connection.gateway_addr.clone(),
            gateway_backup_ports: connection.backup_ports.clone(),
            direct_addr: connection.direct_addr.clone(),
            ca_candidates: connection
                .ca_candidates
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
            ca_path_used: found.map(|c| c.path.display().to_string()),
            ca_subject: found.map(|c| c.subject.clone()),
            ca_not_after: found.map(|c| c.not_after.clone()),
            ca_expiring: found.is_some_and(|c| c.expiring),
            ca_problem: ca.and_then(Result::err),
            connection_error: connection.error().cloned(),
            default_user,
            lang,
            tz,
            retry,
            log_file: None,
            notes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::testing::{direct, gateway, write_ca};
    use crate::connection::{KeySource, DEFAULT_GATEWAY_ADDR};
    use kunlun_manager_client::{ENV_RETRY_CAP_MS, ENV_RETRY_MAX_MS, ENV_RETRY_QUEUE};
    use std::collections::HashMap;

    fn choice() -> EnvChoice {
        EnvChoice {
            path: PathBuf::from("/opt/app/.env"),
            origin: EnvOrigin::ExeDir,
        }
    }

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    /// The settings with the values `pairs` (process environment and `.env`), of which `process`
    /// came from the process environment, and the connection `connection`.
    fn config_with(pairs: &[(&str, &str)], process: &[(&str, &str)], connection: &Connection) -> AppConfig {
        let (all, process) = (map(pairs), map(process));
        AppConfig::from_lookup(
            |k| process.get(k).or(all.get(k)).cloned(),
            |k| process.get(k).cloned(),
            &choice(),
            true,
            connection,
            Utc::now(),
        )
    }

    fn config(pairs: &[(&str, &str)]) -> AppConfig {
        config_with(pairs, &[], &Connection::resolve(|_| None, None, Path::new("/opt/app")))
    }

    #[test]
    fn arguments_are_parsed() {
        let a = parse_args(["--env-file", "x.env", "--bogus"].map(OsString::from));
        assert_eq!(a.env_file, Some(PathBuf::from("x.env")));
        assert_eq!(a.unknown, vec!["--bogus".to_string()]);
        let a = parse_args(["--env-file=y.env", "-V", "--help"].map(OsString::from));
        assert_eq!(
            (a.env_file, a.version, a.help),
            (Some(PathBuf::from("y.env")), true, true)
        );
        assert_eq!(parse_args(["--env-file"].map(OsString::from)).unknown.len(), 1);
        let a = parse_args(["--connection-file", "dev.env", "--env-file=u.env"].map(OsString::from));
        assert_eq!(
            (a.connection_file, a.env_file),
            (Some(PathBuf::from("dev.env")), Some(PathBuf::from("u.env")))
        );
        let a = parse_args(["--connection-file=C:\\conn\\release.env"].map(OsString::from));
        assert_eq!(a.connection_file, Some(PathBuf::from("C:\\conn\\release.env")));
        assert_eq!(
            parse_args(["--connection-file"].map(OsString::from)).unknown,
            ["--connection-file (missing path)"]
        );
        assert!(USAGE.contains("--connection-file <path>"));
    }

    #[test]
    fn the_env_file_lookup_follows_its_order() {
        let cwd = Path::new("/work");
        let exe = Path::new("/opt/app");
        let appdata = Path::new("/home/u/.config/kunlun-manager-app");
        let none = |_: &Path| false;
        let c = choose_env_file(
            Some("rel.env".into()),
            Some("other".into()),
            Some(exe),
            Some(appdata),
            cwd,
            none,
        );
        assert_eq!((c.path, c.origin), (cwd.join("rel.env"), EnvOrigin::Argument));
        let c = choose_env_file(None, Some("/etc/k.env".into()), Some(exe), Some(appdata), cwd, none);
        assert_eq!(c.origin, EnvOrigin::EnvVar);
        let c = choose_env_file(None, Some("".into()), Some(exe), Some(appdata), cwd, |p: &Path| {
            p == exe.join(".env")
        });
        assert_eq!((c.path, c.origin), (exe.join(".env"), EnvOrigin::ExeDir));
        let c = choose_env_file(None, None, Some(exe), Some(appdata), cwd, |p: &Path| {
            p == appdata.join(".env")
        });
        assert_eq!((c.path, c.origin), (appdata.join(".env"), EnvOrigin::AppData));
        let c = choose_env_file(None, None, Some(exe), Some(appdata), cwd, none);
        assert_eq!((c.path, c.origin), (cwd.join(".env"), EnvOrigin::WorkingDir));
    }

    #[test]
    fn defaults_without_any_setting() {
        let c = config(&[]);
        assert_eq!(c.gateway_addr, DEFAULT_GATEWAY_ADDR);
        assert_eq!(c.gateway_backup_ports, [8889, 8890]);
        assert_eq!((c.lang, c.tz.as_str()), (Lang::En, DEFAULT_TZ));
        assert_eq!((c.direct_addr.as_deref(), c.default_user.as_str()), (None, ""));
        assert_eq!(
            (
                c.connection_origin,
                c.connection_file.as_deref(),
                c.connection_error.as_ref()
            ),
            (ConnectionOrigin::Defaults, None, None)
        );
        assert_eq!(c.ca_candidates.len(), 2);
        assert!(
            matches!(&c.ca_problem, Some(CaProblem::CaMissing { tried }) if tried == &c.ca_candidates),
            "{:?}",
            c.ca_problem
        );
        assert_eq!((c.ca_path_used.as_deref(), c.ca_expiring), (None, false));
        assert_eq!(c.retry, RetryPolicy::default());
        assert!(c.notes.is_empty(), "{:?}", c.notes);
    }

    #[test]
    fn values_are_read_and_checked() {
        let c = config(&[
            ("KUNLUN_MANAGER_USER", "mgr01"),
            ("KUNLUN_GUI_LANG", "zh_cn"),
            ("KUNLUN_GUI_TZ", "UTC"),
            (ENV_RETRY_MAX_MS, "60000"),
            (ENV_RETRY_QUEUE, "5"),
        ]);
        assert_eq!(c.default_user, "mgr01");
        assert_eq!((c.lang, c.tz.as_str()), (Lang::ZhCn, "UTC"));
        assert_eq!((c.retry.max_ms, c.retry.queue, c.retry.cap_ms), (60_000, 5, 15_000));
        assert!(c.notes.is_empty(), "{:?}", c.notes);
    }

    #[test]
    fn invalid_values_fall_back_with_a_note() {
        let c = config(&[
            ("KUNLUN_MANAGER_USER", "a b"),
            ("KUNLUN_GUI_LANG", "fr"),
            ("KUNLUN_GUI_TZ", "Mars/Base"),
            (ENV_RETRY_CAP_MS, "ten"),
        ]);
        assert_eq!(c.default_user, "");
        assert_eq!((c.lang, c.tz.as_str()), (Lang::En, DEFAULT_TZ));
        assert_eq!(c.retry, RetryPolicy::default());
        assert_eq!(c.notes.len(), 4, "{:?}", c.notes);
        assert!(c.notes.iter().any(|n| n.contains(ENV_RETRY_CAP_MS)));
    }

    #[test]
    fn connection_keys_and_the_insecure_key_in_env_are_ignored_with_a_note() {
        let tmp = tempfile::tempdir().unwrap();
        let (ca, _) = write_ca(tmp.path(), "certs/ca.pem");
        let conn = gateway("gw.example.com:8888", vec![ca.clone()], vec![8889, 8890]);
        let env = [
            ("KUNLUN_GATEWAY_ADDR", "127.0.0.1:8888"),
            ("KUNLUN_GATEWAY_BACKUP_PORTS", "none"),
            ("KUNLUN_TLS_CA", "ca.pem"),
            ("KUNLUN_MANAGER_DIRECT_ADDR", "127.0.0.1:7778"),
            ("KUNLUN_ALLOW_INSECURE_DEV", "1"),
        ];
        let c = config_with(&env, &[], &conn);
        assert_eq!(
            (
                c.gateway_addr.as_str(),
                c.gateway_backup_ports.as_slice(),
                c.direct_addr.as_deref()
            ),
            ("gw.example.com:8888", &[8889, 8890][..], None)
        );
        assert_eq!(c.ca_path_used, Some(ca.display().to_string()));
        assert_eq!(c.notes.len(), 5, "{:?}", c.notes);
        assert!(
            c.notes[..4]
                .iter()
                .all(|n| n.ends_with("in .env is ignored; the connection comes from connection.env")),
            "{:?}",
            c.notes
        );
        assert!(
            c.notes[4].contains("KUNLUN_ALLOW_INSECURE_DEV is not supported"),
            "{:?}",
            c.notes
        );
        // Set in the process environment, a connection key belongs to the connection (no note);
        // empty values (the old template) and KUNLUN_ALLOW_INSECURE_DEV=0 are not noted.
        let c = config_with(&env[..1], &env[..1], &conn);
        assert!(c.notes.is_empty(), "{:?}", c.notes);
        let c = config_with(&[("KUNLUN_TLS_CA", ""), ("KUNLUN_ALLOW_INSECURE_DEV", "0")], &[], &conn);
        assert!(c.notes.is_empty(), "{:?}", c.notes);
    }

    #[test]
    fn the_window_receives_the_connection_and_the_ca_found_at_start() {
        let tmp = tempfile::tempdir().unwrap();
        let (ca, _) = write_ca(tmp.path(), "ca.pem");
        let mut conn = gateway(
            "gw.example.com:8888",
            vec![tmp.path().join("certs").join("ca.pem"), ca.clone()],
            vec![8889],
        );
        conn.file = Some(tmp.path().join("connection.env"));
        conn.origin = ConnectionOrigin::ExeDir;
        conn.sources.gateway_addr = KeySource::File;
        let c = config_with(&[], &[], &conn);
        assert_eq!(c.ca_path_used, Some(ca.display().to_string()));
        assert_eq!(c.ca_subject.as_deref(), Some("CN=kunlun test CA"));
        assert!(c.ca_not_after.as_deref().is_some_and(|t| t.ends_with('Z')));
        assert_eq!(
            (c.ca_problem.as_ref(), c.ca_expiring, c.connection_error.as_ref()),
            (None, false, None)
        );
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["connection_origin"], "exe_dir");
        assert_eq!(
            v["connection_file"],
            tmp.path().join("connection.env").display().to_string()
        );
        assert_eq!(v["connection_sources"]["gateway_addr"], "file");
        assert_eq!(v["gateway_backup_ports"], serde_json::json!([8889]));
        assert_eq!(v["ca_candidates"].as_array().map(Vec::len), Some(2));
        for gone in ["allow_insecure_dev", "tls_ca_exists", "tls_ca"] {
            assert!(v.get(gone).is_none(), "{gone}");
        }

        // A CA problem at start is reported with its kind; a direct connection needs no CA.
        let missing = config_with(
            &[],
            &[],
            &gateway("gw:8888", vec![tmp.path().join("none.pem")], Vec::new()),
        );
        assert_eq!(
            serde_json::to_value(&missing).unwrap()["ca_problem"]["kind"],
            "ca_missing"
        );
        let d = config_with(&[], &[], &direct("127.0.0.1:7778"));
        assert_eq!(
            (d.direct_addr.as_deref(), d.ca_problem.as_ref(), d.ca_path_used.as_ref()),
            (Some("127.0.0.1:7778"), None, None)
        );
    }

    #[test]
    fn a_connection_error_reaches_the_window_and_the_notes() {
        let mut conn = gateway("no-port", Vec::new(), Vec::new());
        conn.errors.push(ConnectionError {
            file: Some("/opt/app/connection.env".into()),
            key: Some("KUNLUN_GATEWAY_ADDR".into()),
            message: "KUNLUN_GATEWAY_ADDR=\"no-port\" is not host:port".into(),
        });
        let c = config_with(&[], &[], &conn);
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["connection_error"]["key"], "KUNLUN_GATEWAY_ADDR");
        assert_eq!(v["connection_error"]["file"], "/opt/app/connection.env");
        assert!(
            v["ca_problem"].is_null(),
            "the CA is not checked against unusable settings"
        );
        assert_eq!(c.notes, ["config: KUNLUN_GATEWAY_ADDR=\"no-port\" is not host:port"]);
    }

    #[test]
    fn host_port_shapes() {
        for ok in ["127.0.0.1:8888", "gw.example.com:1", "[::1]:7778", "host_name:65535"] {
            assert!(is_host_port(ok), "{ok}");
        }
        for bad in [
            "",
            "host",
            ":80",
            "host:0",
            "host:65536",
            "ho st:80",
            "[]:80",
            "host:-1",
        ] {
            assert!(!is_host_port(bad), "{bad}");
        }
    }

    #[test]
    fn languages_parse() {
        assert_eq!(Lang::parse("zh-CN").map(Lang::tag), Some("zh-CN"));
        assert_eq!(Lang::parse("EN").map(Lang::tag), Some("en"));
        assert_eq!(Lang::parse("de"), None);
        assert_eq!(serde_json::to_value(Lang::ZhCn).unwrap(), "zh-CN");
    }
}
