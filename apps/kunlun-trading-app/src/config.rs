//! Settings from the command line, the connection file and the `.env` file.
//!
//! # Connection
//!
//! Where the App connects to and how it verifies the server comes from the connection file, which
//! belongs to the App: `connection.env` next to the executable ([`CONNECTION_FILE`]), or the file
//! named by `--connection-file <path>` (relative to the working directory). The package and every
//! update bring it, and an update replaces it as a whole; the user does not edit it. It uses the
//! dotenv syntax of `.env` and holds these keys:
//!
//! | Key | Meaning | Default |
//! |---|---|---|
//! | `KUNLUN_GATEWAY_ADDR` | gateway `host:port`; the host is also the name the certificate is verified against | `127.0.0.1:8888` |
//! | `KUNLUN_GATEWAY_BACKUP_PORTS` | backup ports of the gateway, comma-separated, at most 4: on the host of the address, tried in order while that address cannot be connected to; `none` for no backup port; an item that is not a port from 1 to 65535 is skipped with a warning, and a value without any port gives the default ([`kunlun_client::parse_backup_ports`]) | `8889,8890` |
//! | `KUNLUN_TLS_CA` | CA certificate (PEM): `;`-separated candidates, the first that is a file is used; relative to the folder of the connection file | `certs/ca.pem;ca.pem` |
//!
//! Each key is taken from the process environment first (read directly, never from `.env`; a
//! relative CA path there is relative to the working directory), then from the connection file,
//! then from the default; an empty value counts as none. Without `--connection-file` and without a
//! `connection.env` next to the executable every key has its default, and the default CA
//! candidates are looked for next to the executable. The path of the connection file is never put
//! into the process environment, so the processes an update starts read their own.
//!
//! A value that is not usable is never replaced by the default: an address that is not
//! `host:port`, a CA list without any path, a `--connection-file` that cannot be read and a
//! connection file that is not valid dotenv text make the settings unusable
//! ([`ConnectionConfig::problem`]) and logging in is disabled. Unknown keys of the connection file
//! are ignored with a warning, except `KUNLUN_MANAGER_DIRECT_ADDR`, which the manager App reads from
//! the same file. The CA candidates are checked at start and before every login and update check
//! ([`check_ca`]): none of them a file, a file that is not a PEM file of CA certificates, one that
//! expired or is not valid yet; one that ends within [`CA_EXPIRING_DAYS`] days is only pointed out.
//!
//! # `.env`
//!
//! The `.env` file is looked up in this order: `--env-file <path>`, `$KUNLUN_ENV_FILE`,
//! `.env` next to the executable, `.env` in the working directory. The chosen path is put
//! into `KUNLUN_ENV_FILE` before any thread starts, and common's `init_dotenv` loads it;
//! values are then read process environment first, `.env` second. The connection keys and
//! `KUNLUN_ALLOW_INSECURE_DEV` in `.env` are ignored, each with a warning in the log.
//!
//! | Key | Meaning | Default |
//! |---|---|---|
//! | `KUNLUN_ACCOUNT` | account to prefill; "Remember account and password" on the login card saves it here (see below) | none |
//! | `KUNLUN_PASSWORD` | password to prefill, taken verbatim (plain text, so meant for a personal or test setup); "Remember account and password" saves it here and clears it again (see below) | none |
//! | `KUNLUN_GUI_LANG` | initial language: `en` or `zh-CN` (Simplified Chinese); the settings menu in the status bar switches it at run time and saves it here (see below) | `en` |
//! | `KUNLUN_GUI_TZ` | IANA time zone for display | `Asia/Shanghai` |
//! | `KUNLUN_GUI_BARS_RETRY_S` | longest time in seconds between two tries to load the chart's bars while they cannot be loaded (the tries start 1 s apart, each wait 1.3 times the last), and the least time between two reloads for missing bars, 1 to 3600 | `60` |
//! | `KUNLUN_GUI_BAR_CACHE_SYMBOLS` | symbols whose bars of closed days the chart keeps in memory, so that going back to one reads only the days not kept (the current day), 0 to 1000; `0` keeps none ([`crate::model::bar_cache`]) | `100` |
//! | `KUNLUN_GUI_CHART_DAYS` | trading days across the chart at start and after a double click on it, 1 to 250 | `5` |
//! | `KUNLUN_GUI_CHART_PAD_BARS` | bars of room the chart keeps right of the newest bar, 0 to 100 | `12` |
//! | `KUNLUN_GUI_CHART_STICK_RIGHT` | `1` starts the chart with "stick right" ticked (a chart moved back from the newest bar goes back to it after 3 s), `0` unticked | `1` |
//! | `KUNLUN_GUI_VP` | `1` draws the volume profile anchored on swing points, `0` does not | `1` |
//! | `KUNLUN_GUI_VP_PIVOT` | bars on each side of a swing point, 2 to 50 | `20` |
//! | `KUNLUN_GUI_VP_ROWS` | price rows of a segment, 10 to 100 | `25` |
//! | `KUNLUN_GUI_VP_VA` | share of a segment's volume in its value area, percent, 1 to 100 | `68` |
//! | `KUNLUN_GUI_VP_WIDTH` | longest volume row of a segment, percent of the segment's width, 10 to 100 | `30` |
//! | `KUNLUN_GUI_VOL_TONE` | `1` colours the candles by their volume tone, `0` does not | `1` |
//! | `KUNLUN_GUI_VOL_MA` | bars in the volume average of the tone, 2 to 500 | `89` |
//! | `KUNLUN_GUI_VOL_HEAVY` | heavy above this multiple of the average, 1.0 to 10.0 | `1.618` |
//! | `KUNLUN_GUI_VOL_LIGHT` | light below this multiple of the average, 0.1 to 1.0 | `0.618` |
//! | `KUNLUN_GUI_UPDATE_CHECK` | `1` checks once at start, in the background and before the login, whether the server offers a newer version (with the connection settings) and marks the settings button when it does; `0` checks only when "Check for updates" in the About window is pressed | `1` |
//!
//! A value that is not valid is noted as a warning and the default is used.
//!
//! The App writes some keys back ([`EnvStore`]):
//!
//! - a language picked in the settings menu is saved as `KUNLUN_GUI_LANG`;
//! - after a successful login with "Remember account and password" ticked on the login card, the
//!   account and password of that login are saved as `KUNLUN_ACCOUNT` and `KUNLUN_PASSWORD` (the
//!   password in plain text); after one with the box unticked, a saved `KUNLUN_PASSWORD` is cleared
//!   and the account stays. The box starts ticked when the settings gave a password.
//!
//! Only those lines of the `.env` next to the executable change; when no `.env` was loaded at all,
//! the App creates one there holding only the keys it saves. A `.env` named by `--env-file` or
//! `$KUNLUN_ENV_FILE`, or found in the working directory, is never written: the language then
//! changes at run time only, and the login card cannot remember a login. Everything else is read
//! only; the chart's header and its volume profile parameters change the view at run time only.
//!
//! Installing an update merges the `.env` next to the executable, when there is one, with the new
//! version's `.env.example` ([`crate::update::envmerge::merge`]): the keys the new version brings
//! are added at the end with empty values (the defaults) after a marker line, and no other line
//! changes. The file before the merge is kept in `.update/backup-<version>/.env`.
//!
//! The App remembers what `KUNLUN_ENV_FILE` held before it put the chosen path there
//! ([`EnvFileVar`]): the processes an update starts get the variable as the App was started with
//! it, so a version started by an update looks up its `.env` the same way.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use kunlun_client::{parse_backup_ports, Lang};
use kunlun_common::config::env::{dotenv_status, env_var, init_dotenv, parse_dotenv, EnvError, ENV_FILE_VAR};
use kunlun_common::tls_inspect::{inspect_all, InspectError};

use crate::model::bar_cache::{DEFAULT_CACHE_SYMBOLS, MAX_CACHE_SYMBOLS};
use crate::model::chart::{DEFAULT_CHART_DAYS, DEFAULT_PAD_BARS, MAX_CHART_DAYS, MAX_PAD_BARS};
use crate::model::log::LogLevel;
use crate::model::timefmt::{is_known_zone, DEFAULT_TZ};
use crate::model::volume_profile::{VpParams, PIVOT_BARS, PROFILE_ROWS, VA_PERCENT, WIDTH_PERCENT};
use crate::model::volume_tone::ToneParams;
use crate::update::apply::{ARG_APPLY, ARG_FROM, ARG_RECOVER, ARG_TARGET, ARG_TO, ARG_UPDATED_FROM, ARG_UPDATE_FAILED};
use crate::update::envmerge::{set_keys, set_keys_in_file, write_env};

/// Gateway address when none is configured.
pub const DEFAULT_GATEWAY_ADDR: &str = "127.0.0.1:8888";

/// File name of the connection settings next to the executable.
pub const CONNECTION_FILE: &str = "connection.env";

/// The key of the gateway address.
pub const ADDR_KEY: &str = "KUNLUN_GATEWAY_ADDR";

/// The key of the gateway's backup ports.
pub const BACKUP_PORTS_KEY: &str = "KUNLUN_GATEWAY_BACKUP_PORTS";

/// The key of the CA certificate candidates.
pub const CA_KEY: &str = "KUNLUN_TLS_CA";

/// The keys of the connection file.
pub const CONNECTION_KEYS: [&str; 3] = [ADDR_KEY, BACKUP_PORTS_KEY, CA_KEY];

/// CA certificate candidates when none are configured, relative to the folder of the connection
/// file.
pub const DEFAULT_CA_CANDIDATES: &str = "certs/ca.pem;ca.pem";

/// A key the manager App reads from the same connection file; this App ignores it quietly.
const MANAGER_DIRECT_KEY: &str = "KUNLUN_MANAGER_DIRECT_ADDR";

/// A key the App does not support: the server certificate is always verified.
const INSECURE_KEY: &str = "KUNLUN_ALLOW_INSECURE_DEV";

/// A CA certificate that ends within this many days is pointed out on the login card.
pub const CA_EXPIRING_DAYS: i64 = 14;

/// `ports` for the log: comma-separated, `none` when there is none.
pub fn ports_text(ports: &[u16]) -> String {
    if ports.is_empty() {
        return "none".into();
    }
    ports.iter().map(u16::to_string).collect::<Vec<_>>().join(",")
}

/// Seconds between two tries to load the chart's bars, when not configured.
pub const DEFAULT_BARS_RETRY_S: u64 = 60;

/// Largest accepted `KUNLUN_GUI_BARS_RETRY_S`.
pub const MAX_BARS_RETRY_S: u64 = 3_600;

/// Longest volume row of a segment in percent of its width, when not configured.
pub const DEFAULT_VP_WIDTH_PCT: u8 = 30;

/// Command line usage.
pub const USAGE: &str = concat!(
    "Usage: kunlun-trading-app [--env-file <path>] [--connection-file <path>]\n",
    "       kunlun-trading-app --version | --update-keys | --help\n\n",
    "Settings are read from --env-file, else $KUNLUN_ENV_FILE, else .env next to the executable,\n",
    "else .env in the working directory.\n",
    "The server address, backup ports and CA certificate are read from --connection-file, else\n",
    "connection.env next to the executable; the variables KUNLUN_GATEWAY_ADDR,\n",
    "KUNLUN_GATEWAY_BACKUP_PORTS and KUNLUN_TLS_CA of the process environment take precedence.\n",
    "--version prints the version; --update-keys prints the update public keys built into the\n",
    "executable, one per line, and nothing when it has none.\n\n",
    "Given by an update, not meant to be typed:\n",
    "  --apply-update --target <dir> --from <X.Y.Z> --to <X.Y.Z>\n",
    "                            install the version staged in <dir>/.update (no window; the log is\n",
    "                            in <dir>/logs)\n",
    "  --apply-update --recover --target <dir>\n",
    "                            undo an installation that stopped half-way\n",
    "  --updated-from <X.Y.Z>    the version this one replaced\n",
    "  --update-failed <reason>  the update was undone; the window says why\n",
    "Options that are not known are ignored and noted in the log."
);

/// The key a language picked in the settings menu is saved as.
pub const LANG_KEY: &str = "KUNLUN_GUI_LANG";

/// The key of the account to prefill, which the login card saves when it remembers a login.
pub const ACCOUNT_KEY: &str = "KUNLUN_ACCOUNT";

/// The key of the password to prefill, which the login card saves when it remembers a login and
/// clears when it no longer does.
pub const PASSWORD_KEY: &str = "KUNLUN_PASSWORD";

/// Comment lines at the top of a `.env` the App creates to save a setting.
const CREATED_ENV_HEADER: &str =
    "# kunlun-trading-app settings; README.md explains every key and .env.example lists them.\n\
# The App saves here the language picked in the settings menu and, while the login card\n\
# remembers a login, its account and password (in plain text).\n";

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
    /// `--update-keys`
    pub update_keys: bool,
    /// `--apply-update`: run the apply step of an update ([`crate::update::apply`])
    pub apply_update: bool,
    /// `--target <dir>`: the installation directory of the apply step
    pub target: Option<PathBuf>,
    /// `--from <X.Y.Z>`: the version the apply step replaces
    pub from: Option<String>,
    /// `--to <X.Y.Z>`: the version the apply step installs
    pub to: Option<String>,
    /// `--recover`: undo an interrupted apply step
    pub recover: bool,
    /// `--updated-from <X.Y.Z>`: this version was just installed over that one
    pub updated_from: Option<String>,
    /// `--update-failed <reason>`: an update was rolled back
    pub update_failed: Option<String>,
    /// Arguments that were not understood
    pub unknown: Vec<String>,
}

/// Options that take a value, as `--name value` or `--name=value`.
const VALUE_OPTIONS: [&str; 7] = [
    "--env-file",
    "--connection-file",
    ARG_TARGET,
    ARG_FROM,
    ARG_TO,
    ARG_UPDATED_FROM,
    ARG_UPDATE_FAILED,
];

/// Parses the arguments after the program name. An option that is not known, or one that takes no
/// value given one, is kept in [`Args::unknown`] and otherwise ignored: an older version may be
/// started with options a newer one gives.
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Args {
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let text = arg.to_string_lossy().into_owned();
        let (name, inline) = match text.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name.to_string(), Some(OsString::from(value))),
            _ => (text.clone(), None),
        };
        if VALUE_OPTIONS.contains(&name.as_str()) {
            match inline.or_else(|| it.next()) {
                Some(value) => out.set(&name, value),
                None => out.unknown.push(format!("{name} (missing value)")),
            }
            continue;
        }
        if inline.is_some() {
            out.unknown.push(text);
            continue;
        }
        match name.as_str() {
            "-h" | "--help" => {
                out.help = true;
            }
            "-V" | "--version" => {
                out.version = true;
            }
            "--update-keys" => {
                out.update_keys = true;
            }
            ARG_APPLY => {
                out.apply_update = true;
            }
            ARG_RECOVER => {
                out.recover = true;
            }
            _ => out.unknown.push(text),
        }
    }
    out
}

impl Args {
    /// Takes the value of the option `name` (one of [`VALUE_OPTIONS`]).
    fn set(&mut self, name: &str, value: OsString) {
        let text = || value.to_string_lossy().into_owned();
        match name {
            "--env-file" => {
                self.env_file = Some(PathBuf::from(&value));
            }
            "--connection-file" => {
                self.connection_file = Some(PathBuf::from(&value));
            }
            ARG_TARGET => {
                self.target = Some(PathBuf::from(&value));
            }
            ARG_FROM => {
                self.from = Some(text());
            }
            ARG_TO => {
                self.to = Some(text());
            }
            ARG_UPDATED_FROM => {
                self.updated_from = Some(text());
            }
            _ => {
                self.update_failed = Some(text());
            }
        }
    }

    /// The options of the apply step given without `--apply-update`; they are ignored.
    pub fn apply_options_ignored(&self) -> Vec<&'static str> {
        if self.apply_update {
            return Vec::new();
        }
        [
            (ARG_TARGET, self.target.is_some()),
            (ARG_FROM, self.from.is_some()),
            (ARG_TO, self.to.is_some()),
            (ARG_RECOVER, self.recover),
        ]
        .into_iter()
        .filter_map(|(name, given)| given.then_some(name))
        .collect()
    }
}

/// Where the `.env` path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvOrigin {
    /// `--env-file`
    Argument,
    /// `$KUNLUN_ENV_FILE`
    EnvVar,
    /// Next to the executable
    ExeDir,
    /// Working directory
    WorkingDir,
}

impl EnvOrigin {
    /// English label for the log.
    pub const fn label(self) -> &'static str {
        match self {
            EnvOrigin::Argument => "--env-file",
            EnvOrigin::EnvVar => ENV_FILE_VAR,
            EnvOrigin::ExeDir => "exe_dir",
            EnvOrigin::WorkingDir => "working_dir",
        }
    }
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
    if let Some(dir) = exe_dir {
        let candidate = dir.join(".env");
        if exists(&candidate) {
            return EnvChoice {
                path: candidate,
                origin: EnvOrigin::ExeDir,
            };
        }
    }
    EnvChoice {
        path: cwd.join(".env"),
        origin: EnvOrigin::WorkingDir,
    }
}

/// `path` as is when absolute, else joined to `base`; rebuilt from its components so the
/// separators are the platform's (`certs/ca.pem` becomes `certs\ca.pem` on Windows).
fn absolute_from(base: &Path, path: &Path) -> PathBuf {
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

/// Where the keys the App writes back are saved: the language picked in the settings menu, and the
/// account and password the login card remembers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvStore {
    /// The keys are changed in this `.env`, the one next to the executable
    EnvFile(PathBuf),
    /// No `.env` was loaded at start: one holding only the saved keys is created at this path,
    /// next to the executable, and is the [`EnvStore::EnvFile`] from then on
    Create(PathBuf),
    /// Not saved; the values hold at run time only, for this reason (English, for the log)
    RuntimeOnly(&'static str),
}

/// What saving keys did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvSave {
    /// The file gives the keys their values: `how` is `changed`, `unchanged` (it already did) or
    /// `created`
    Saved { path: PathBuf, how: &'static str },
    /// Not saved, for this reason
    Skipped(&'static str),
    /// Saving failed and the file is as it was
    Failed { path: PathBuf, error: String },
}

/// Where keys are saved, from the `.env` lookup at start: `choice` and whether it was `loaded`;
/// `exists` tells whether something is at a path. Only the `.env` next to the executable is ever
/// written, and a new one is created there only when no `.env` was named and none was found (none
/// next to the executable, nothing at the working directory's `.env`).
pub fn env_store(choice: &EnvChoice, loaded: bool, exe_dir: Option<&Path>, exists: impl Fn(&Path) -> bool) -> EnvStore {
    match choice.origin {
        EnvOrigin::Argument => EnvStore::RuntimeOnly("the .env is named by --env-file"),
        EnvOrigin::EnvVar => EnvStore::RuntimeOnly("the .env is named by KUNLUN_ENV_FILE"),
        EnvOrigin::ExeDir if loaded => EnvStore::EnvFile(choice.path.clone()),
        EnvOrigin::ExeDir => EnvStore::RuntimeOnly("the .env next to the executable was not loaded"),
        EnvOrigin::WorkingDir if loaded => {
            EnvStore::RuntimeOnly("the .env is in the working directory, not next to the executable")
        }
        EnvOrigin::WorkingDir if exists(&choice.path) => {
            EnvStore::RuntimeOnly("the .env in the working directory was not loaded")
        }
        EnvOrigin::WorkingDir => match exe_dir {
            Some(dir) => EnvStore::Create(dir.join(".env")),
            None => EnvStore::RuntimeOnly("the directory of the executable is unknown"),
        },
    }
}

impl EnvStore {
    /// Saves `lang` as `KUNLUN_GUI_LANG` ([`EnvStore::save_keys`]).
    pub fn save(&mut self, lang: Lang) -> EnvSave {
        self.save_keys(&[(LANG_KEY, lang.tag())])
    }

    /// Whether keys can be saved at all: `false` when values hold at run time only.
    pub fn can_save(&self) -> bool {
        !matches!(self, EnvStore::RuntimeOnly(_))
    }

    /// Sets every `(key, value)` of `pairs` in one write. A `.env` created here becomes the file
    /// later saves change; one that appeared at that path since the start is changed like the one
    /// loaded.
    pub fn save_keys(&mut self, pairs: &[(&str, &str)]) -> EnvSave {
        let (path, result) = match self {
            EnvStore::RuntimeOnly(reason) => {
                return EnvSave::Skipped(reason);
            }
            EnvStore::EnvFile(path) => (path.clone(), set_keys_in_file(path, pairs).map(changed_or_not)),
            EnvStore::Create(path) if path.exists() => {
                (path.clone(), set_keys_in_file(path, pairs).map(changed_or_not))
            }
            EnvStore::Create(path) => (
                path.clone(),
                write_env(path, &set_keys(CREATED_ENV_HEADER, pairs)).map(|()| "created"),
            ),
        };
        match result {
            Ok(how) => {
                *self = EnvStore::EnvFile(path.clone());
                EnvSave::Saved { path, how }
            }
            Err(e) => EnvSave::Failed {
                path,
                error: e.to_string(),
            },
        }
    }

    /// `key=value` fields for the startup log.
    pub fn log_fields(&self) -> String {
        match self {
            EnvStore::EnvFile(path) => format!("target=env_file path=\"{}\"", path.display()),
            EnvStore::Create(path) => format!("target=create path=\"{}\"", path.display()),
            EnvStore::RuntimeOnly(reason) => format!("target=none reason=\"{reason}\""),
        }
    }
}

/// `changed` or `unchanged`, for whether a file changed.
fn changed_or_not(changed: bool) -> &'static str {
    if changed {
        "changed"
    } else {
        "unchanged"
    }
}

/// Password prefilled from `KUNLUN_PASSWORD`; `Debug` never shows the value.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PresetPassword(String);

impl PresetPassword {
    /// A password to prefill.
    pub fn new(password: impl Into<String>) -> Self {
        Self(password.into())
    }

    /// The password; empty when none is configured.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether a password is configured.
    pub fn is_set(&self) -> bool {
        !self.0.is_empty()
    }
}

impl std::fmt::Debug for PresetPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.is_set() {
            "PresetPassword(<redacted>)"
        } else {
            "PresetPassword(none)"
        })
    }
}

/// `value` of `key` as a number inside `range`; a missing value gives `default`, and so does one
/// that is not a number inside the range, with a warning that calls the value `what`.
fn ranged<T>(
    value: Option<String>,
    key: &str,
    range: std::ops::RangeInclusive<T>,
    default: T,
    what: &str,
    notes: &mut Vec<(LogLevel, String)>,
) -> T
where
    T: std::str::FromStr + PartialOrd + Copy + std::fmt::Display,
{
    let Some(v) = value else {
        return default;
    };
    match v.parse::<T>() {
        Ok(n) if range.contains(&n) => n,
        _ => {
            notes.push((
                LogLevel::Warn,
                format!(
                    "config: {key}={v:?} is not {what} from {} to {}; using {default}",
                    range.start(),
                    range.end()
                ),
            ));
            default
        }
    }
}

/// `value` of `key` as `0` (off) or `1` (on); a missing value gives `default`, and so does any
/// other, with a warning.
fn switch(value: Option<String>, key: &str, default: bool, notes: &mut Vec<(LogLevel, String)>) -> bool {
    match value.as_deref() {
        None => default,
        Some("0") => false,
        Some("1") => true,
        Some(v) => {
            notes.push((
                LogLevel::Warn,
                format!("config: {key}={v:?} is not 0 or 1; using {}", u8::from(default)),
            ));
            default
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

/// Where the connection file came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOrigin {
    /// `connection.env` next to the executable
    ExeDir,
    /// `--connection-file`
    Argument,
    /// None was found next to the executable (or its folder is unknown): every key not in the
    /// process environment has its default
    Defaults,
}

impl FileOrigin {
    /// English label for the log.
    pub const fn label(self) -> &'static str {
        match self {
            FileOrigin::ExeDir => "exe_dir",
            FileOrigin::Argument => "argument",
            FileOrigin::Defaults => "defaults",
        }
    }
}

/// Where the value of one connection key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// The process environment
    Env,
    /// The connection file
    File,
    /// The built-in default
    Default,
}

impl KeyOrigin {
    /// English label for the log.
    pub const fn label(self) -> &'static str {
        match self {
            KeyOrigin::Env => "env",
            KeyOrigin::File => "file",
            KeyOrigin::Default => "default",
        }
    }
}

/// Why the connection settings cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnProblem {
    /// The connection file the bad text is in; `None` for a variable of the process environment
    pub file: Option<PathBuf>,
    /// The key whose value is not usable, or what is wrong with the file (English)
    pub what: String,
}

/// One CA certificate candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaCandidate {
    /// As the settings write it
    pub written: String,
    /// Made absolute
    pub path: PathBuf,
}

/// Why a CA certificate file cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaFault {
    /// The file cannot be read (English reason)
    Unreadable(String),
    /// The file is not a PEM file of certificates, or holds a private key
    Inspect(InspectError),
    /// A certificate of the file is not a CA certificate
    NotCa {
        /// Its subject
        subject: String,
    },
    /// No certificate of the file is valid yet
    NotYetValid {
        /// When the first one becomes valid
        not_before: DateTime<Utc>,
    },
}

impl std::fmt::Display for CaFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaFault::Unreadable(e) => write!(f, "cannot be read: {e}"),
            CaFault::Inspect(e) => write!(f, "{e}"),
            CaFault::NotCa { subject } => write!(f, "{subject} is not a CA certificate"),
            CaFault::NotYetValid { not_before } => write!(f, "not valid before {}", not_before.to_rfc3339()),
        }
    }
}

/// What the check of the CA certificate candidates found ([`check_ca`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaCheck {
    /// The first candidate that is a file holds CA certificates, one of them valid now
    Usable {
        /// The file
        path: PathBuf,
        /// Subject of the certificate valid now that ends last
        subject: String,
        /// When it ends
        not_after: DateTime<Utc>,
        /// Whether it ends within [`CA_EXPIRING_DAYS`] days
        expiring: bool,
    },
    /// No candidate is a file
    Missing,
    /// The first candidate that is a file cannot be used
    Unusable {
        /// The file
        path: PathBuf,
        /// Why
        fault: CaFault,
    },
    /// Every certificate of the first candidate that is a file has ended
    Expired {
        /// The file
        path: PathBuf,
        /// When the last of them ended
        not_after: DateTime<Utc>,
    },
}

impl CaCheck {
    /// The file a login verifies the server with, when the check found it usable.
    pub fn usable_path(&self) -> Option<&Path> {
        match self {
            CaCheck::Usable { path, .. } => Some(path),
            _ => None,
        }
    }

    /// `ca.candidate=…`-style fields for the log, with the candidates `tried`.
    pub fn log_fields(&self, tried: &[CaCandidate]) -> String {
        let tried = tried
            .iter()
            .map(|c| c.path.display().to_string())
            .collect::<Vec<_>>()
            .join(";");
        match self {
            CaCheck::Usable {
                path,
                subject,
                not_after,
                expiring,
            } => format!(
                "ca.candidate=\"{}\" tried=\"{tried}\" subject=\"{subject}\" not_after={} expiring={expiring}",
                path.display(),
                not_after.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            ),
            CaCheck::Missing => format!("ca.missing tried=\"{tried}\""),
            CaCheck::Unusable { path, fault } => format!(
                "ca.unusable path=\"{}\" tried=\"{tried}\" err=\"{fault}\"",
                path.display()
            ),
            CaCheck::Expired { path, not_after } => format!(
                "ca.expired path=\"{}\" tried=\"{tried}\" not_after={}",
                path.display(),
                not_after.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            ),
        }
    }

    /// How the log rates the outcome.
    pub fn log_level(&self) -> LogLevel {
        match self {
            CaCheck::Usable { expiring: false, .. } => LogLevel::Info,
            CaCheck::Usable { expiring: true, .. } => LogLevel::Warn,
            CaCheck::Missing | CaCheck::Unusable { .. } | CaCheck::Expired { .. } => LogLevel::Error,
        }
    }
}

/// Checks the CA certificate `candidates` at `now`: the first one that is a file must hold only CA
/// certificates, at least one of them valid at `now`. Reads that file only.
pub fn check_ca(candidates: &[CaCandidate], now: DateTime<Utc>) -> CaCheck {
    let Some(found) = candidates.iter().find(|c| c.path.is_file()) else {
        return CaCheck::Missing;
    };
    let path = found.path.clone();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return CaCheck::Unusable {
                path,
                fault: CaFault::Unreadable(e.to_string()),
            };
        }
    };
    let certs = match inspect_all(&bytes) {
        Ok(certs) => certs,
        Err(e) => {
            return CaCheck::Unusable {
                path,
                fault: CaFault::Inspect(e),
            };
        }
    };
    if let Some(leaf) = certs.iter().find(|c| !c.is_ca) {
        return CaCheck::Unusable {
            path,
            fault: CaFault::NotCa {
                subject: leaf.subject.clone(),
            },
        };
    }
    if let Some(cert) = certs.iter().filter(|c| c.is_valid_at(now)).max_by_key(|c| c.not_after) {
        let expiring = cert.not_after - now < chrono::Duration::days(CA_EXPIRING_DAYS);
        return CaCheck::Usable {
            path,
            subject: cert.subject.clone(),
            not_after: cert.not_after,
            expiring,
        };
    }
    match certs.iter().map(|c| c.not_after).max() {
        Some(last) if last < now => CaCheck::Expired { path, not_after: last },
        _ => {
            let not_before = certs.iter().map(|c| c.not_before).min().unwrap_or(now);
            CaCheck::Unusable {
                path,
                fault: CaFault::NotYetValid { not_before },
            }
        }
    }
}

/// The connection settings: where the gateway is, its backup ports and the CA certificate it is
/// verified with, each with where it came from; see the module documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionConfig {
    /// The connection file read, or looked for when [`ConnectionConfig::origin`] is
    /// [`FileOrigin::Defaults`]; `None` when the folder of the executable is unknown
    pub file: Option<PathBuf>,
    /// Where the file came from
    pub origin: FileOrigin,
    /// Gateway `host:port`
    pub addr: String,
    /// Where the address came from
    pub addr_from: KeyOrigin,
    /// Backup ports on the host of the address, in the order they are tried; empty for none
    pub backup_ports: Vec<u16>,
    /// Where the backup ports came from
    pub backup_ports_from: KeyOrigin,
    /// CA certificate candidates, in order
    pub ca_candidates: Vec<CaCandidate>,
    /// Where the candidates came from
    pub ca_from: KeyOrigin,
    /// Why the settings cannot be used; logging in is disabled while there is a problem
    pub problem: Option<ConnProblem>,
    /// The last check of the CA candidates
    pub ca: CaCheck,
}

impl ConnectionConfig {
    /// Resolves the connection settings at `now`: `argument` is `--connection-file` (relative to
    /// `cwd`), `exe_dir` the folder of the executable, and `env` reads a variable of the process
    /// environment. Returns them with notes for the log; the CA candidates are checked.
    pub fn resolve(
        argument: Option<&Path>,
        exe_dir: Option<&Path>,
        cwd: &Path,
        env: impl Fn(&str) -> Option<String>,
        now: DateTime<Utc>,
    ) -> (Self, Vec<(LogLevel, String)>) {
        let mut notes = Vec::new();
        let (file, mut origin) = match (argument, exe_dir) {
            (Some(path), _) => (Some(absolute_from(cwd, path)), FileOrigin::Argument),
            (None, Some(dir)) => (Some(dir.join(CONNECTION_FILE)), FileOrigin::ExeDir),
            (None, None) => (None, FileOrigin::Defaults),
        };
        let mut problem = None;
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        if let Some(path) = &file {
            match std::fs::read_to_string(path) {
                Ok(text) => match parse_dotenv(&text, &path.display().to_string()) {
                    Ok(pairs) => {
                        values = pairs.into_iter().collect();
                    }
                    Err(e) => {
                        let what = match &e {
                            EnvError::Syntax { line, message, .. } => format!("line {line}: {message}"),
                            other => other.to_string(),
                        };
                        notes.push((
                            LogLevel::Error,
                            format!(
                                "config: connection.file.invalid path=\"{}\" err=\"{what}\"",
                                path.display()
                            ),
                        ));
                        problem = Some(ConnProblem {
                            file: Some(path.clone()),
                            what,
                        });
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && origin == FileOrigin::ExeDir => {
                    origin = FileOrigin::Defaults;
                }
                Err(e) => {
                    notes.push((
                        LogLevel::Error,
                        format!(
                            "config: connection.file.unreadable path=\"{}\" err=\"{e}\"",
                            path.display()
                        ),
                    ));
                    problem = Some(ConnProblem {
                        file: Some(path.clone()),
                        what: e.to_string(),
                    });
                }
            }
        }
        for key in values.keys() {
            if !CONNECTION_KEYS.contains(&key.as_str()) && key != MANAGER_DIRECT_KEY {
                notes.push((
                    LogLevel::Warn,
                    format!("config: {key} in the connection file is not a connection setting; it is ignored"),
                ));
            }
        }
        let pick = |key: &str| -> (Option<String>, KeyOrigin) {
            let given = |v: Option<String>| v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
            if let Some(v) = given(env(key)) {
                return (Some(v), KeyOrigin::Env);
            }
            if let Some(v) = given(values.get(key).cloned()) {
                return (Some(v), KeyOrigin::File);
            }
            (None, KeyOrigin::Default)
        };
        let source = |from: KeyOrigin| if from == KeyOrigin::Env { None } else { file.clone() };

        let (addr, addr_from) = pick(ADDR_KEY);
        let addr = addr.unwrap_or_else(|| DEFAULT_GATEWAY_ADDR.to_string());
        if !is_host_port(&addr) {
            notes.push((
                LogLevel::Error,
                format!(
                    "config: {ADDR_KEY}={addr:?} from {} is not host:port; logging in is disabled",
                    addr_from.label()
                ),
            ));
            problem.get_or_insert(ConnProblem {
                file: source(addr_from),
                what: ADDR_KEY.to_string(),
            });
        }

        let (ports_text, backup_ports_from) = pick(BACKUP_PORTS_KEY);
        let (backup_ports, port_notes) = parse_backup_ports(ports_text.as_deref());
        for note in port_notes {
            notes.push((
                LogLevel::Warn,
                format!(
                    "config: {BACKUP_PORTS_KEY}={:?}: {note}",
                    ports_text.as_deref().unwrap_or_default()
                ),
            ));
        }

        let (ca_text, ca_from) = pick(CA_KEY);
        let base = match (ca_from, &file, exe_dir) {
            (KeyOrigin::Env, _, _) => cwd.to_path_buf(),
            (_, Some(path), _) => path.parent().map_or_else(|| cwd.to_path_buf(), Path::to_path_buf),
            (_, None, Some(dir)) => dir.to_path_buf(),
            (_, None, None) => cwd.to_path_buf(),
        };
        let ca_candidates: Vec<CaCandidate> = ca_text
            .as_deref()
            .unwrap_or(DEFAULT_CA_CANDIDATES)
            .split(';')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(|c| CaCandidate {
                written: c.to_string(),
                path: absolute_from(&base, Path::new(c)),
            })
            .collect();
        if ca_candidates.is_empty() {
            notes.push((
                LogLevel::Error,
                format!(
                    "config: {CA_KEY}={:?} from {} names no file; logging in is disabled",
                    ca_text.unwrap_or_default(),
                    ca_from.label()
                ),
            ));
            problem.get_or_insert(ConnProblem {
                file: source(ca_from),
                what: CA_KEY.to_string(),
            });
        }
        let ca = check_ca(&ca_candidates, now);
        let connection = ConnectionConfig {
            file,
            origin,
            addr,
            addr_from,
            backup_ports,
            backup_ports_from,
            ca_candidates,
            ca_from,
            problem,
            ca,
        };
        (connection, notes)
    }

    /// Where the value of `key` (one of [`CONNECTION_KEYS`]) came from.
    pub fn origin_of(&self, key: &str) -> KeyOrigin {
        match key {
            ADDR_KEY => self.addr_from,
            BACKUP_PORTS_KEY => self.backup_ports_from,
            _ => self.ca_from,
        }
    }

    /// Checks the CA candidates again at `now` and keeps the outcome.
    pub fn recheck_ca(&mut self, now: DateTime<Utc>) -> &CaCheck {
        self.ca = check_ca(&self.ca_candidates, now);
        &self.ca
    }

    /// The candidates as written, for the texts that list them.
    pub fn ca_written(&self) -> Vec<&str> {
        self.ca_candidates.iter().map(|c| c.written.as_str()).collect()
    }

    /// `key=value` fields of the startup log line: the file and its origin, each value with where
    /// it came from, the CA candidates as written and the end of the CA certificate.
    pub fn log_fields(&self) -> String {
        let not_after = match &self.ca {
            CaCheck::Usable { not_after, .. } | CaCheck::Expired { not_after, .. } => {
                not_after.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            }
            CaCheck::Missing | CaCheck::Unusable { .. } => "none".to_string(),
        };
        let mut fields = format!(
            "file=\"{}\" origin={} addr={} addr.from={} backup_ports={} backup_ports.from={} ca=\"{}\" ca.from={} ca.not_after={not_after}",
            self.file.as_deref().map_or_else(|| "none".to_string(), |p| p.display().to_string()),
            self.origin.label(),
            self.addr,
            self.addr_from.label(),
            ports_text(&self.backup_ports),
            self.backup_ports_from.label(),
            self.ca_written().join(";"),
            self.ca_from.label()
        );
        if let Some(p) = &self.problem {
            fields.push_str(&format!(" problem=\"{}\"", p.what));
        }
        fields
    }
}

/// `KUNLUN_ENV_FILE` of the process environment, as the processes an update starts should get it
/// ([`crate::update::launch::ProcessLauncher`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum EnvFileVar {
    /// The App did not change it: started processes inherit it as it is
    #[default]
    Untouched,
    /// The App put the chosen `.env` path there; `before` is what the environment it was started
    /// with held (`None`: unset), which started processes get instead
    SetByApp {
        /// The value before, if any ([`user_env_file`])
        before: Option<OsString>,
    },
}

/// The user's `KUNLUN_ENV_FILE` value `value` as the processes an update starts get it: a relative
/// path made absolute against the working directory `cwd` the App started in, because those
/// processes start in the installation directory; an absolute path or an empty value as it is.
pub fn user_env_file(value: &std::ffi::OsStr, cwd: &Path) -> OsString {
    let path = Path::new(value);
    if value.is_empty() || path.is_absolute() {
        value.to_os_string()
    } else {
        absolute_from(cwd, path).into_os_string()
    }
}

/// Settings used by the window.
#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    /// `.env` file that was loaded; `None` when it does not exist
    pub env_file: Option<PathBuf>,
    /// What `KUNLUN_ENV_FILE` the processes an update starts get
    pub env_file_var: EnvFileVar,
    /// The server, its backup ports and the CA certificate ([`ConnectionConfig`])
    pub connection: ConnectionConfig,
    /// Account to prefill
    pub account: String,
    /// Password to prefill
    pub password: PresetPassword,
    /// Initial language
    pub lang: Lang,
    /// Display time zone (IANA name)
    pub tz: String,
    /// Longest time in seconds between two tries to load the chart's bars
    /// (`KUNLUN_GUI_BARS_RETRY_S`)
    pub bars_retry_s: u64,
    /// Symbols whose bars of closed days the chart keeps in memory; 0 keeps none
    /// (`KUNLUN_GUI_BAR_CACHE_SYMBOLS`)
    pub bar_cache_symbols: u16,
    /// Trading days across the chart at start and after a double click on it
    /// (`KUNLUN_GUI_CHART_DAYS`)
    pub chart_days: u8,
    /// Bars of room the chart keeps right of the newest bar (`KUNLUN_GUI_CHART_PAD_BARS`)
    pub chart_pad_bars: u8,
    /// Whether the chart starts with "stick right" ticked (`KUNLUN_GUI_CHART_STICK_RIGHT`)
    pub chart_stick_right: bool,
    /// Whether the chart draws the volume profile (`KUNLUN_GUI_VP`)
    pub vp_enabled: bool,
    /// The volume profile: bars on each side of a swing point (`KUNLUN_GUI_VP_PIVOT`), rows
    /// (`KUNLUN_GUI_VP_ROWS`) and the value area's share (`KUNLUN_GUI_VP_VA`)
    pub vp: VpParams,
    /// Longest volume row of a segment in percent of its width (`KUNLUN_GUI_VP_WIDTH`)
    pub vp_width_pct: u8,
    /// Whether the chart colours the candles by their volume tone (`KUNLUN_GUI_VOL_TONE`)
    pub tone_enabled: bool,
    /// The volume tone: bars in the average (`KUNLUN_GUI_VOL_MA`) and the heavy and light
    /// multiples (`KUNLUN_GUI_VOL_HEAVY`, `KUNLUN_GUI_VOL_LIGHT`)
    pub tone: ToneParams,
    /// Whether a newer version is looked for once at start (`KUNLUN_GUI_UPDATE_CHECK`)
    pub update_check: bool,
    /// Where a language picked in the settings menu is saved
    pub env_store: EnvStore,
    /// Startup notes for the log (English)
    pub notes: Vec<(LogLevel, String)>,
}

impl AppConfig {
    /// Builds the settings from `lookup` (process environment, then `.env`) and the resolved
    /// `connection`.
    ///
    /// A connection key `lookup` gives that `connection` did not take from the process
    /// environment comes from `.env`: it is ignored with a warning, and so is
    /// `KUNLUN_ALLOW_INSECURE_DEV`. The language is not saved anywhere: only [`AppConfig::load`]
    /// knows which `.env` may be written.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>, connection: ConnectionConfig) -> Self {
        let get = |key: &str| lookup(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let mut notes = Vec::new();
        for key in CONNECTION_KEYS {
            if get(key).is_some() && connection.origin_of(key) != KeyOrigin::Env {
                notes.push((
                    LogLevel::Warn,
                    format!("config: {key} in .env is ignored; the connection comes from {CONNECTION_FILE}"),
                ));
            }
        }
        if get(INSECURE_KEY).is_some() {
            notes.push((
                LogLevel::Warn,
                format!("config: {INSECURE_KEY} is ignored; the server certificate is always verified"),
            ));
        }
        let lang = match get("KUNLUN_GUI_LANG") {
            None => Lang::En,
            Some(v) => Lang::parse(&v).unwrap_or_else(|| {
                notes.push((
                    LogLevel::Warn,
                    format!("config: KUNLUN_GUI_LANG={v:?} is not en or zh-CN; using en"),
                ));
                Lang::En
            }),
        };
        let tz = match get("KUNLUN_GUI_TZ") {
            None => DEFAULT_TZ.to_string(),
            Some(v) if is_known_zone(&v) => v,
            Some(v) => {
                notes.push((
                    LogLevel::Warn,
                    format!("config: KUNLUN_GUI_TZ={v:?} is not a known time zone; using {DEFAULT_TZ}"),
                ));
                DEFAULT_TZ.to_string()
            }
        };
        let bars_retry_s = match get("KUNLUN_GUI_BARS_RETRY_S") {
            None => DEFAULT_BARS_RETRY_S,
            Some(v) => match v.parse::<u64>() {
                Ok(s) if (1..=MAX_BARS_RETRY_S).contains(&s) => s,
                _ => {
                    notes.push((LogLevel::Warn, format!("config: KUNLUN_GUI_BARS_RETRY_S={v:?} is not a number of seconds from 1 to {MAX_BARS_RETRY_S}; using {DEFAULT_BARS_RETRY_S}")));
                    DEFAULT_BARS_RETRY_S
                }
            },
        };
        let (vp_default, tone_default) = (VpParams::default(), ToneParams::default());
        let bar_cache_symbols = ranged(
            get("KUNLUN_GUI_BAR_CACHE_SYMBOLS"),
            "KUNLUN_GUI_BAR_CACHE_SYMBOLS",
            0..=MAX_CACHE_SYMBOLS,
            DEFAULT_CACHE_SYMBOLS,
            "a number of symbols",
            &mut notes,
        );
        let chart_days = ranged(
            get("KUNLUN_GUI_CHART_DAYS"),
            "KUNLUN_GUI_CHART_DAYS",
            1..=MAX_CHART_DAYS,
            DEFAULT_CHART_DAYS,
            "a number of trading days",
            &mut notes,
        );
        let chart_pad_bars = ranged(
            get("KUNLUN_GUI_CHART_PAD_BARS"),
            "KUNLUN_GUI_CHART_PAD_BARS",
            0..=MAX_PAD_BARS,
            DEFAULT_PAD_BARS,
            "a number of bars",
            &mut notes,
        );
        let chart_stick_right = switch(
            get("KUNLUN_GUI_CHART_STICK_RIGHT"),
            "KUNLUN_GUI_CHART_STICK_RIGHT",
            true,
            &mut notes,
        );
        let vp_enabled = switch(get("KUNLUN_GUI_VP"), "KUNLUN_GUI_VP", true, &mut notes);
        let pivot = ranged(
            get("KUNLUN_GUI_VP_PIVOT"),
            "KUNLUN_GUI_VP_PIVOT",
            PIVOT_BARS,
            vp_default.left,
            "a number of bars",
            &mut notes,
        );
        let rows = ranged(
            get("KUNLUN_GUI_VP_ROWS"),
            "KUNLUN_GUI_VP_ROWS",
            PROFILE_ROWS,
            vp_default.rows,
            "a number of rows",
            &mut notes,
        );
        let va_pct = ranged(
            get("KUNLUN_GUI_VP_VA"),
            "KUNLUN_GUI_VP_VA",
            VA_PERCENT,
            vp_default.va_percent(),
            "a percentage",
            &mut notes,
        );
        let vp_width_pct = ranged(
            get("KUNLUN_GUI_VP_WIDTH"),
            "KUNLUN_GUI_VP_WIDTH",
            WIDTH_PERCENT,
            DEFAULT_VP_WIDTH_PCT,
            "a percentage",
            &mut notes,
        );
        let tone_enabled = switch(get("KUNLUN_GUI_VOL_TONE"), "KUNLUN_GUI_VOL_TONE", true, &mut notes);
        let ma_len = ranged(
            get("KUNLUN_GUI_VOL_MA"),
            "KUNLUN_GUI_VOL_MA",
            2..=500,
            tone_default.ma_len,
            "a number of bars",
            &mut notes,
        );
        let heavy = ranged(
            get("KUNLUN_GUI_VOL_HEAVY"),
            "KUNLUN_GUI_VOL_HEAVY",
            1.0..=10.0,
            tone_default.heavy,
            "a multiple",
            &mut notes,
        );
        let light = ranged(
            get("KUNLUN_GUI_VOL_LIGHT"),
            "KUNLUN_GUI_VOL_LIGHT",
            0.1..=1.0,
            tone_default.light,
            "a multiple",
            &mut notes,
        );
        let update_check = switch(
            get("KUNLUN_GUI_UPDATE_CHECK"),
            "KUNLUN_GUI_UPDATE_CHECK",
            true,
            &mut notes,
        );
        AppConfig {
            env_file: None,
            env_file_var: EnvFileVar::Untouched,
            connection,
            account: get("KUNLUN_ACCOUNT").unwrap_or_default(),
            // Not trimmed: spaces at either end are part of the password.
            password: PresetPassword(lookup("KUNLUN_PASSWORD").unwrap_or_default()),
            lang,
            tz,
            bars_retry_s,
            bar_cache_symbols,
            chart_days,
            chart_pad_bars,
            chart_stick_right,
            vp_enabled,
            vp: VpParams {
                left: pivot,
                right: pivot,
                rows,
                ..VpParams::default()
            }
            .with_va_percent(va_pct),
            vp_width_pct,
            tone_enabled,
            tone: ToneParams { ma_len, heavy, light },
            update_check,
            env_store: EnvStore::RuntimeOnly("the settings were not read through the .env lookup"),
            notes,
        }
    }

    /// Loads `.env` from `choice`, resolves the connection settings from `connection_file`
    /// (`--connection-file`) or the folder of the executable `exe_dir`, and builds the settings;
    /// `exe_dir` is also where a `.env` is created to save the language when none was loaded
    /// ([`env_store`]).
    ///
    /// Must run before any other thread exists: it sets `KUNLUN_ENV_FILE` in the process
    /// environment so that common's loader reads the chosen file, and remembers what the variable
    /// held before ([`EnvFileVar`]).
    pub fn load(choice: &EnvChoice, connection_file: Option<&Path>, cwd: &Path, exe_dir: Option<&Path>) -> Self {
        let before = std::env::var_os(ENV_FILE_VAR).map(|v| user_env_file(&v, cwd));
        std::env::set_var(ENV_FILE_VAR, &choice.path);
        let mut notes = Vec::new();
        if let Err(e) = init_dotenv() {
            notes.push((LogLevel::Error, format!("config: env.file.error {e}")));
        }
        let loaded = dotenv_status().filter(|s| s.loaded).map(|s| s.path.clone());
        let (connection, mut connection_notes) =
            ConnectionConfig::resolve(connection_file, exe_dir, cwd, |k| std::env::var(k).ok(), Utc::now());
        let mut cfg = Self::from_lookup(env_var, connection);
        notes.push((
            LogLevel::Info,
            format!(
                "config: env.file path=\"{}\" origin={} loaded={}",
                choice.path.display(),
                choice.origin.label(),
                loaded.is_some()
            ),
        ));
        cfg.env_store = env_store(choice, loaded.is_some(), exe_dir, Path::exists);
        notes.push((
            LogLevel::Info,
            format!("config: env.store {}", cfg.env_store.log_fields()),
        ));
        let c = &cfg.connection;
        notes.push((LogLevel::Info, format!("config: connection {}", c.log_fields())));
        notes.push((
            c.ca.log_level(),
            format!("config: {}", c.ca.log_fields(&c.ca_candidates)),
        ));
        notes.append(&mut connection_notes);
        notes.append(&mut cfg.notes);
        cfg.notes = notes;
        cfg.env_file = loaded;
        cfg.env_file_var = EnvFileVar::SetByApp { before };
        cfg
    }
}

#[cfg(test)]
impl ConnectionConfig {
    /// The defaults with the CA candidates in `dir` and no backup port, so a test whose address
    /// cannot be connected to never reaches a gateway listening on the default backup ports of this
    /// computer. Reads no connection file.
    pub(crate) fn defaults_in(dir: &Path) -> Self {
        let none = |_: &str| None;
        let (mut c, _) = Self::resolve(None, None, dir, none, Utc::now());
        c.backup_ports = Vec::new();
        c
    }

    /// A connection to `addr` verified with the CA certificate `ca` (which need not exist yet),
    /// trying `backup_ports`, every value as if from the process environment.
    pub(crate) fn for_test(addr: &str, ca: &Path, backup_ports: &[u16]) -> Self {
        let ca_candidates = vec![CaCandidate {
            written: ca.display().to_string(),
            path: ca.to_path_buf(),
        }];
        let ca_check = check_ca(&ca_candidates, Utc::now());
        ConnectionConfig {
            file: None,
            origin: FileOrigin::Defaults,
            addr: addr.to_string(),
            addr_from: KeyOrigin::Env,
            backup_ports: backup_ports.to_vec(),
            backup_ports_from: KeyOrigin::Env,
            ca_candidates,
            ca_from: KeyOrigin::Env,
            problem: None,
            ca: ca_check,
        }
    }
}

#[cfg(test)]
impl AppConfig {
    /// [`AppConfig::from_lookup`] for tests: the connection is [`ConnectionConfig::defaults_in`]
    /// `dir` (no backup port, nothing read from the folder of the test executable), and unless
    /// `lookup` gives it `KUNLUN_GUI_UPDATE_CHECK` is `0`, so the first frame starts no update check
    /// of its own.
    pub(crate) fn for_test(lookup: impl Fn(&str) -> Option<String>, dir: &Path) -> Self {
        Self::from_lookup(
            |k| lookup(k).or_else(|| (k == "KUNLUN_GUI_UPDATE_CHECK").then(|| "0".to_string())),
            ConnectionConfig::defaults_in(dir),
        )
    }

    /// The same settings with `connection`.
    pub(crate) fn with_connection(self, connection: ConnectionConfig) -> Self {
        AppConfig { connection, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn arguments_are_parsed() {
        let a = parse_args([os("--env-file"), os("a.env"), os("--bogus")]);
        assert_eq!(a.env_file, Some(PathBuf::from("a.env")));
        assert_eq!(a.unknown, vec!["--bogus".to_string()]);
        let a = parse_args([os("--env-file=b.env"), os("--help")]);
        assert_eq!(a.env_file, Some(PathBuf::from("b.env")));
        assert!(a.help);
        assert_eq!(parse_args([os("--env-file")]).unknown.len(), 1);
        let a = parse_args([os("--update-keys")]);
        assert!(a.update_keys && !a.version && a.unknown.is_empty());
        assert!(!a.apply_update && a.target.is_none() && a.updated_from.is_none());
        assert!(a.connection_file.is_none());
        let a = parse_args([
            os("--connection-file"),
            os("C:\\dev\\connection.env"),
            os("--env-file=x.env"),
        ]);
        assert_eq!(
            (a.connection_file, a.env_file),
            (
                Some(PathBuf::from("C:\\dev\\connection.env")),
                Some(PathBuf::from("x.env"))
            )
        );
        let a = parse_args([os("--connection-file=rel/c.env")]);
        assert_eq!(a.connection_file, Some(PathBuf::from("rel/c.env")));
        assert_eq!(
            parse_args([os("--connection-file")]).unknown,
            ["--connection-file (missing value)"]
        );
        assert!(
            USAGE.contains("--connection-file <path>") && USAGE.contains("connection.env"),
            "{USAGE}"
        );
    }

    #[test]
    fn the_options_of_an_update_are_parsed_and_unknown_ones_kept_aside() {
        let a = parse_args(
            [
                "--apply-update",
                "--target",
                "C:\\kunlun app",
                "--from=0.0.1",
                "--to",
                "0.0.2",
                "--from-the-future",
                "x",
                "--color=always",
            ]
            .map(os),
        );
        assert!(a.apply_update && !a.recover);
        assert_eq!(a.target, Some(PathBuf::from("C:\\kunlun app")));
        assert_eq!((a.from.as_deref(), a.to.as_deref()), (Some("0.0.1"), Some("0.0.2")));
        assert_eq!(a.unknown, ["--from-the-future", "x", "--color=always"]);
        assert!(a.apply_options_ignored().is_empty());
        let a = parse_args(["--apply-update", "--recover", "--target=/opt/kunlun"].map(os));
        assert!(a.apply_update && a.recover && a.target == Some(PathBuf::from("/opt/kunlun")));
        let a = parse_args(["--updated-from", "0.0.1", "--update-failed=new_version_exited"].map(os));
        assert_eq!(
            (a.updated_from.as_deref(), a.update_failed.as_deref()),
            (Some("0.0.1"), Some("new_version_exited"))
        );
        assert!(!a.apply_update && a.unknown.is_empty());
        // The apply step's options without --apply-update are ignored; so is a flag given a value.
        let a = parse_args(["--to", "0.0.2", "--recover", "--version=1", "--update-failed"].map(os));
        assert_eq!(a.apply_options_ignored(), ["--to", "--recover"]);
        assert_eq!(a.unknown, ["--version=1", "--update-failed (missing value)"]);
        assert!(!a.version);
        assert!(parse_args([os("-V")]).version);
        assert!(!parse_args([os("--version")]).update_keys);
    }

    #[test]
    fn the_language_is_saved_only_in_the_env_next_to_the_executable() {
        let (exe, cwd) = (Path::new("/app"), Path::new("/work"));
        let choice = |origin: EnvOrigin, path: PathBuf| EnvChoice { path, origin };
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        // Loaded from next to the executable: that file is changed.
        let c = choice(EnvOrigin::ExeDir, exe.join(".env"));
        assert_eq!(env_store(&c, true, Some(exe), yes), EnvStore::EnvFile(exe.join(".env")));
        // No .env named and none found: one is created next to the executable.
        let c = choice(EnvOrigin::WorkingDir, cwd.join(".env"));
        assert_eq!(env_store(&c, false, Some(exe), no), EnvStore::Create(exe.join(".env")));
        // Everything else changes the language at run time only.
        let runtime_only = [
            (choice(EnvOrigin::Argument, cwd.join("x.env")), true, true),
            (choice(EnvOrigin::Argument, cwd.join("x.env")), false, false),
            (choice(EnvOrigin::EnvVar, PathBuf::from("/v.env")), true, true),
            (choice(EnvOrigin::EnvVar, PathBuf::from("/v.env")), false, false),
            // A file next to the executable that could not be loaded is left alone.
            (choice(EnvOrigin::ExeDir, exe.join(".env")), false, true),
            // A .env in the working directory, loaded or not, would lose to a new one next to the
            // executable.
            (choice(EnvOrigin::WorkingDir, cwd.join(".env")), true, true),
            (choice(EnvOrigin::WorkingDir, cwd.join(".env")), false, true),
        ];
        for (c, loaded, exists) in runtime_only {
            let store = env_store(&c, loaded, Some(exe), |_: &Path| exists);
            assert!(
                matches!(store, EnvStore::RuntimeOnly(_)),
                "{c:?} loaded={loaded} exists={exists}: {store:?}"
            );
        }
        let c = choice(EnvOrigin::WorkingDir, cwd.join(".env"));
        assert!(matches!(env_store(&c, false, None, no), EnvStore::RuntimeOnly(_)));
        // Settings built without the lookup never write.
        assert!(matches!(
            AppConfig::from_lookup(|_| None, ConnectionConfig::defaults_in(cwd)).env_store,
            EnvStore::RuntimeOnly(_)
        ));
    }

    #[test]
    fn several_keys_are_saved_together_into_a_created_env() {
        use kunlun_common::config::env::parse_dotenv;

        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        let mut store = EnvStore::Create(env.clone());
        assert!(store.can_save());
        assert_eq!(
            store.save_keys(&[(ACCOUNT_KEY, "A0010000002"), (PASSWORD_KEY, "pw #2")]),
            EnvSave::Saved {
                path: env.clone(),
                how: "created"
            }
        );
        let created = std::fs::read_to_string(&env).unwrap();
        assert!(created.starts_with("# kunlun-trading-app settings"), "{created}");
        assert_eq!(
            parse_dotenv(&created, "t").unwrap(),
            vec![
                ("KUNLUN_ACCOUNT".to_string(), "A0010000002".to_string()),
                ("KUNLUN_PASSWORD".to_string(), "pw #2".to_string())
            ]
        );
        assert_eq!(store, EnvStore::EnvFile(env));
        assert!(!EnvStore::RuntimeOnly("the .env is named by --env-file").can_save());
    }

    #[test]
    fn saving_creates_a_minimal_env_then_changes_only_its_line() {
        use kunlun_common::config::env::parse_dotenv;

        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        let c = EnvChoice {
            path: dir.path().join("work").join(".env"),
            origin: EnvOrigin::WorkingDir,
        };
        let mut store = env_store(&c, false, Some(dir.path()), Path::exists);
        assert_eq!(store, EnvStore::Create(env.clone()));

        assert_eq!(
            store.save(Lang::ZhCn),
            EnvSave::Saved {
                path: env.clone(),
                how: "created"
            }
        );
        let created = std::fs::read_to_string(&env).unwrap();
        assert!(created.starts_with("# kunlun-trading-app settings"), "{created}");
        assert!(created.ends_with("\nKUNLUN_GUI_LANG=zh-CN\n"), "{created}");
        assert_eq!(
            parse_dotenv(&created, "t").unwrap(),
            vec![("KUNLUN_GUI_LANG".to_string(), "zh-CN".to_string())]
        );
        assert_eq!(
            store,
            EnvStore::EnvFile(env.clone()),
            "the created file is the one changed from then on"
        );

        // Later picks change only the value; a comment added by hand stays.
        std::fs::write(&env, format!("{created}# mine\r\n")).unwrap();
        assert_eq!(
            store.save(Lang::En),
            EnvSave::Saved {
                path: env.clone(),
                how: "changed"
            }
        );
        assert_eq!(
            std::fs::read_to_string(&env).unwrap(),
            format!("{}# mine\r\n", created.replace("zh-CN", "en"))
        );
        assert_eq!(
            store.save(Lang::En),
            EnvSave::Saved {
                path: env.clone(),
                how: "unchanged"
            }
        );
        let read_back = AppConfig::from_lookup(
            |k| {
                parse_dotenv(&std::fs::read_to_string(&env).unwrap(), "t")
                    .unwrap()
                    .into_iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v)
            },
            ConnectionConfig::defaults_in(dir.path()),
        );
        assert_eq!(read_back.lang, Lang::En);

        // A file that appeared since the start is changed, not replaced.
        let other = tempfile::tempdir().unwrap();
        let late = other.path().join(".env");
        let mut store = EnvStore::Create(late.clone());
        std::fs::write(&late, "KUNLUN_GUI_TZ=UTC\n").unwrap();
        assert_eq!(
            store.save(Lang::ZhCn),
            EnvSave::Saved {
                path: late.clone(),
                how: "changed"
            }
        );
        assert_eq!(
            std::fs::read_to_string(&late).unwrap(),
            "KUNLUN_GUI_TZ=UTC\nKUNLUN_GUI_LANG=zh-CN\n"
        );

        // Run time only writes nothing; a failed write keeps the store and leaves no file.
        let mut store = EnvStore::RuntimeOnly("the .env is named by --env-file");
        assert_eq!(
            store.save(Lang::ZhCn),
            EnvSave::Skipped("the .env is named by --env-file")
        );
        let nowhere = dir.path().join("missing").join(".env");
        let mut store = EnvStore::Create(nowhere.clone());
        assert!(matches!(store.save(Lang::ZhCn), EnvSave::Failed { .. }));
        assert_eq!(store, EnvStore::Create(nowhere.clone()));
        assert!(!nowhere.exists());
    }

    #[test]
    fn env_file_lookup_order() {
        let cwd = Path::new("/work");
        let exe = Path::new("/app");
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        let c = choose_env_file(Some("x.env".into()), Some(os("/v.env")), Some(exe), cwd, yes);
        assert_eq!((c.path, c.origin), (cwd.join("x.env"), EnvOrigin::Argument));
        let c = choose_env_file(None, Some(os("/v.env")), Some(exe), cwd, yes);
        assert_eq!((c.path, c.origin), (PathBuf::from("/v.env"), EnvOrigin::EnvVar));
        let c = choose_env_file(None, Some(os("")), Some(exe), cwd, yes);
        assert_eq!((c.path, c.origin), (exe.join(".env"), EnvOrigin::ExeDir));
        let c = choose_env_file(None, None, Some(exe), cwd, no);
        assert_eq!((c.path, c.origin), (cwd.join(".env"), EnvOrigin::WorkingDir));
        let c = choose_env_file(None, None, None, cwd, yes);
        assert_eq!(c.origin, EnvOrigin::WorkingDir);
    }

    /// The settings of `vars` (as the process environment and `.env` give them) with the default
    /// connection.
    fn cfg_of(vars: &[(&str, &str)]) -> AppConfig {
        AppConfig::from_lookup(
            |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()),
            ConnectionConfig::defaults_in(Path::new("/pkg")),
        )
    }

    #[test]
    fn values_and_defaults() {
        let cfg = cfg_of(&[]);
        assert_eq!(
            (cfg.lang, cfg.tz.as_str(), cfg.bars_retry_s),
            (Lang::En, DEFAULT_TZ, 60)
        );
        assert!(cfg.notes.is_empty());
        assert!(!cfg.password.is_set());
        assert!(cfg.update_check, "a check at start unless turned off");
        assert_eq!(
            cfg.env_file_var,
            EnvFileVar::Untouched,
            "only the load changes KUNLUN_ENV_FILE"
        );
        let empty = cfg_of(&[("KUNLUN_GUI_UPDATE_CHECK", "")]);
        assert!(
            empty.update_check && empty.notes.is_empty(),
            "an empty value is the default"
        );
        let off = cfg_of(&[("KUNLUN_GUI_UPDATE_CHECK", "0")]);
        assert!(!off.update_check && off.notes.is_empty());
        let bad = cfg_of(&[("KUNLUN_GUI_UPDATE_CHECK", "yes")]);
        assert!(bad.update_check);
        assert_eq!(
            bad.notes,
            vec![(
                LogLevel::Warn,
                "config: KUNLUN_GUI_UPDATE_CHECK=\"yes\" is not 0 or 1; using 1".to_string()
            )]
        );

        let vars = [
            ("KUNLUN_ACCOUNT", "A0010000001"),
            ("KUNLUN_PASSWORD", " pw #1 "),
            ("KUNLUN_GUI_LANG", "zh-CN"),
            ("KUNLUN_GUI_TZ", "UTC"),
            ("KUNLUN_GUI_BARS_RETRY_S", "15"),
        ];
        let cfg = cfg_of(&vars);
        assert_eq!(
            (cfg.account.as_str(), cfg.lang, cfg.tz.as_str()),
            ("A0010000001", Lang::ZhCn, "UTC")
        );
        assert_eq!(cfg.password.as_str(), " pw #1 ");
        assert_eq!(cfg.bars_retry_s, 15);
        assert!(cfg.notes.is_empty(), "{:?}", cfg.notes);
        assert!(
            !format!("{cfg:?}").contains("pw #1"),
            "Debug output never carries the password"
        );

        let cfg = cfg_of(&[
            ("KUNLUN_GUI_LANG", "fr"),
            ("KUNLUN_GUI_TZ", "Mars/Base"),
            ("KUNLUN_GUI_BARS_RETRY_S", "0"),
        ]);
        assert_eq!(
            (cfg.lang, cfg.tz.as_str(), cfg.bars_retry_s),
            (Lang::En, DEFAULT_TZ, 60)
        );
        assert_eq!(cfg.notes.len(), 3);
        for v in ["3601", "1m", "-5"] {
            assert_eq!(cfg_of(&[("KUNLUN_GUI_BARS_RETRY_S", v)]).bars_retry_s, 60, "{v}");
        }
    }

    /// Writes `text` to `path`, creating its folder.
    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A CA certificate valid for `days` days from now, as PEM.
    fn ca_pem(name: &str, days: u32) -> String {
        kunlun_common::tls_cert::generate_ca(name, days).unwrap().cert_pem
    }

    /// The connection resolved at `now` from `argument`, the folder of the executable `exe` and
    /// the process environment `env`, with the working directory `cwd`.
    fn resolve_at(
        argument: Option<&Path>,
        exe: Option<&Path>,
        cwd: &Path,
        env: &[(&str, &str)],
        now: DateTime<Utc>,
    ) -> (ConnectionConfig, Vec<(LogLevel, String)>) {
        let env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        ConnectionConfig::resolve(
            argument,
            exe,
            cwd,
            |k| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()),
            now,
        )
    }

    fn resolve(
        argument: Option<&Path>,
        exe: Option<&Path>,
        cwd: &Path,
        env: &[(&str, &str)],
    ) -> (ConnectionConfig, Vec<(LogLevel, String)>) {
        resolve_at(argument, exe, cwd, env, Utc::now())
    }

    fn written(c: &ConnectionConfig) -> Vec<&str> {
        c.ca_written()
    }

    #[test]
    fn without_a_connection_file_every_key_has_its_default_next_to_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, cwd) = (dir.path().join("app"), dir.path().join("work"));
        let (c, notes) = resolve(None, Some(&exe), &cwd, &[]);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            (c.file.as_deref(), c.origin),
            (Some(exe.join(CONNECTION_FILE).as_path()), FileOrigin::Defaults)
        );
        assert_eq!(
            (c.addr.as_str(), c.addr_from),
            (DEFAULT_GATEWAY_ADDR, KeyOrigin::Default)
        );
        assert_eq!(
            (c.backup_ports.as_slice(), c.backup_ports_from),
            (kunlun_client::DEFAULT_BACKUP_PORTS.as_slice(), KeyOrigin::Default)
        );
        assert_eq!(c.backup_ports, [8889, 8890]);
        assert_eq!(
            (written(&c), c.ca_from),
            (vec!["certs/ca.pem", "ca.pem"], KeyOrigin::Default)
        );
        let paths: Vec<PathBuf> = c.ca_candidates.iter().map(|x| x.path.clone()).collect();
        assert_eq!(
            paths,
            [exe.join("certs").join("ca.pem"), exe.join("ca.pem")],
            "relative to the folder of the executable"
        );
        assert_eq!(
            (c.problem.as_ref(), &c.ca),
            (None, &CaCheck::Missing),
            "a missing CA leaves the settings usable"
        );
        let line = c.log_fields();
        assert!(line.contains(" origin=defaults addr=127.0.0.1:8888 addr.from=default backup_ports=8889,8890 backup_ports.from=default"), "{line}");
        assert!(
            line.ends_with("ca=\"certs/ca.pem;ca.pem\" ca.from=default ca.not_after=none"),
            "{line}"
        );
        assert!(
            c.ca.log_fields(&c.ca_candidates).starts_with("ca.missing tried=\""),
            "{}",
            c.ca.log_fields(&c.ca_candidates)
        );
        // An unknown folder of the executable: the candidates are in the working directory.
        let (c, _) = resolve(None, None, &cwd, &[]);
        assert_eq!(
            (c.file.as_ref(), c.origin, c.ca_candidates[0].path.clone()),
            (None, FileOrigin::Defaults, cwd.join("certs").join("ca.pem"))
        );
    }

    #[test]
    fn the_connection_file_next_to_the_executable_gives_the_values() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("kunlun app");
        put(&exe.join(CONNECTION_FILE), "# release\nKUNLUN_GATEWAY_ADDR=gw.example.com:8888\nKUNLUN_GATEWAY_BACKUP_PORTS=9001, 9002\nKUNLUN_TLS_CA=tls/ca.pem; certs/ca.pem ;ca.pem\n");
        let (c, notes) = resolve(None, Some(&exe), dir.path(), &[]);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            (c.file.clone(), c.origin),
            (Some(exe.join(CONNECTION_FILE)), FileOrigin::ExeDir)
        );
        assert_eq!(
            (
                c.addr.as_str(),
                c.addr_from,
                c.backup_ports.as_slice(),
                c.backup_ports_from
            ),
            (
                "gw.example.com:8888",
                KeyOrigin::File,
                [9001, 9002].as_slice(),
                KeyOrigin::File
            )
        );
        assert_eq!(
            (written(&c), c.ca_from),
            (vec!["tls/ca.pem", "certs/ca.pem", "ca.pem"], KeyOrigin::File)
        );
        assert_eq!(
            c.ca_candidates[1].path,
            exe.join("certs").join("ca.pem"),
            "relative to the folder of the file"
        );
        // Empty values are the defaults; `none` turns the backup ports off.
        put(
            &exe.join(CONNECTION_FILE),
            "KUNLUN_GATEWAY_ADDR=\nKUNLUN_GATEWAY_BACKUP_PORTS=none\nKUNLUN_TLS_CA=\n",
        );
        let (c, notes) = resolve(None, Some(&exe), dir.path(), &[]);
        assert!(notes.is_empty() && c.problem.is_none(), "{notes:?}");
        assert_eq!(
            (c.addr.as_str(), c.addr_from, c.backup_ports.len(), c.backup_ports_from),
            (DEFAULT_GATEWAY_ADDR, KeyOrigin::Default, 0, KeyOrigin::File)
        );
        assert_eq!(
            (written(&c), c.ca_from, c.origin),
            (vec!["certs/ca.pem", "ca.pem"], KeyOrigin::Default, FileOrigin::ExeDir)
        );
    }

    #[test]
    fn the_argument_wins_over_the_file_next_to_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, cwd) = (dir.path().join("app"), dir.path().join("work"));
        put(&exe.join(CONNECTION_FILE), "KUNLUN_GATEWAY_ADDR=exe.example.com:8888\n");
        put(
            &cwd.join("profiles").join("dev.env"),
            "KUNLUN_GATEWAY_ADDR=dev.example.com:8888\nKUNLUN_TLS_CA=certs/ca.pem\n",
        );
        // A relative argument is relative to the working directory; the CA to the file's folder.
        let (c, notes) = resolve(Some(Path::new("profiles/dev.env")), Some(&exe), &cwd, &[]);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            (c.file.clone(), c.origin),
            (Some(cwd.join("profiles").join("dev.env")), FileOrigin::Argument)
        );
        assert_eq!(c.addr, "dev.example.com:8888");
        assert_eq!(
            c.ca_candidates[0].path,
            cwd.join("profiles").join("certs").join("ca.pem")
        );
        assert!(c.log_fields().contains(" origin=argument "), "{}", c.log_fields());
        // A named file that cannot be read makes the settings unusable instead of the defaults.
        let missing = cwd.join("nothing.env");
        let (c, notes) = resolve(Some(&missing), Some(&exe), &cwd, &[]);
        assert_eq!(
            (c.origin, c.addr.as_str()),
            (FileOrigin::Argument, DEFAULT_GATEWAY_ADDR)
        );
        assert_eq!(c.problem.as_ref().and_then(|p| p.file.clone()), Some(missing));
        assert!(
            notes
                .iter()
                .any(|(l, n)| *l == LogLevel::Error && n.starts_with("config: connection.file.unreadable path=")),
            "{notes:?}"
        );
    }

    #[test]
    fn the_process_environment_wins_per_key() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, cwd) = (dir.path().join("app"), dir.path().join("work"));
        put(
            &exe.join(CONNECTION_FILE),
            "KUNLUN_GATEWAY_ADDR=file.example.com:8888\nKUNLUN_GATEWAY_BACKUP_PORTS=9001\nKUNLUN_TLS_CA=certs/ca.pem\n",
        );
        let (c, _) = resolve(
            None,
            Some(&exe),
            &cwd,
            &[(ADDR_KEY, " env.example.com:9999 "), (CA_KEY, "mine/ca.pem")],
        );
        assert_eq!((c.addr.as_str(), c.addr_from), ("env.example.com:9999", KeyOrigin::Env));
        assert_eq!(
            (c.backup_ports.as_slice(), c.backup_ports_from),
            ([9001].as_slice(), KeyOrigin::File),
            "the other keys still come from the file"
        );
        assert_eq!(
            (c.ca_candidates[0].path.clone(), c.ca_from),
            (cwd.join("mine").join("ca.pem"), KeyOrigin::Env),
            "relative to the working directory"
        );
        // An empty variable counts as none.
        let (c, _) = resolve(None, Some(&exe), &cwd, &[(ADDR_KEY, "  ")]);
        assert_eq!(
            (c.addr.as_str(), c.addr_from),
            ("file.example.com:8888", KeyOrigin::File)
        );
        assert!(c.log_fields().contains("addr=file.example.com:8888 addr.from=file backup_ports=9001 backup_ports.from=file ca=\"certs/ca.pem\" ca.from=file"), "{}", c.log_fields());
    }

    #[test]
    fn the_first_ca_candidate_that_is_a_file_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path();
        let (c, _) = resolve(None, Some(exe), exe, &[]);
        assert_eq!(c.ca, CaCheck::Missing);
        // Only the root ca.pem of an older package: it is found.
        put(&exe.join("ca.pem"), &ca_pem("kunlun test CA old", 3650));
        let (c, _) = resolve(None, Some(exe), exe, &[]);
        assert_eq!(c.ca.usable_path(), Some(exe.join("ca.pem").as_path()));
        // certs/ca.pem comes first once it is there; a folder of that name is not a file.
        std::fs::create_dir_all(exe.join("certs").join("ca.pem")).unwrap();
        assert_eq!(
            check_ca(&c.ca_candidates, Utc::now()).usable_path(),
            Some(exe.join("ca.pem").as_path())
        );
        std::fs::remove_dir(exe.join("certs").join("ca.pem")).unwrap();
        put(&exe.join("certs").join("ca.pem"), &ca_pem("kunlun test CA new", 3650));
        let mut c = c;
        match c.recheck_ca(Utc::now()).clone() {
            CaCheck::Usable {
                path,
                subject,
                expiring,
                ..
            } => {
                assert_eq!(
                    (path, subject.as_str(), expiring),
                    (exe.join("certs").join("ca.pem"), "CN=kunlun test CA new", false)
                );
            }
            other => panic!("{other:?}"),
        }
        let fields = c.ca.log_fields(&c.ca_candidates);
        assert!(
            fields.starts_with(&format!(
                "ca.candidate=\"{}\" tried=\"{};{}\" subject=\"CN=kunlun test CA new\" not_after=",
                exe.join("certs").join("ca.pem").display(),
                exe.join("certs").join("ca.pem").display(),
                exe.join("ca.pem").display()
            )),
            "{fields}"
        );
        assert_eq!(c.ca.log_level(), LogLevel::Info);
        assert!(!c.log_fields().ends_with("ca.not_after=none"), "{}", c.log_fields());
    }

    #[test]
    fn unusable_values_disable_the_login_and_never_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path();
        let file = exe.join(CONNECTION_FILE);
        for addr in [
            "gw.example.com",
            "gw.example.com:0",
            "gw.example.com:70000",
            ":8888",
            "gw example:8888",
            "[]:8888",
        ] {
            put(&file, &format!("KUNLUN_GATEWAY_ADDR={addr}\n"));
            let (c, notes) = resolve(None, Some(exe), exe, &[]);
            assert_eq!(c.addr, addr, "the value stays as written");
            assert_eq!(
                c.problem,
                Some(ConnProblem {
                    file: Some(file.clone()),
                    what: ADDR_KEY.into()
                }),
                "{addr}"
            );
            assert!(
                notes
                    .iter()
                    .any(|(l, n)| *l == LogLevel::Error && n.contains("is not host:port")),
                "{addr}: {notes:?}"
            );
            assert!(
                c.log_fields().ends_with("problem=\"KUNLUN_GATEWAY_ADDR\""),
                "{}",
                c.log_fields()
            );
        }
        // From the environment the problem names no file.
        let (c, _) = resolve(None, Some(exe), exe, &[(ADDR_KEY, "nope")]);
        assert_eq!(
            c.problem,
            Some(ConnProblem {
                file: None,
                what: ADDR_KEY.into()
            })
        );
        // A CA list without any path.
        put(&file, "KUNLUN_TLS_CA= ; ;\n");
        let (c, _) = resolve(None, Some(exe), exe, &[]);
        assert_eq!(
            (c.problem, c.ca_candidates.len(), c.ca),
            (
                Some(ConnProblem {
                    file: Some(file.clone()),
                    what: CA_KEY.into()
                }),
                0,
                CaCheck::Missing
            )
        );
        // Text that is not dotenv.
        put(
            &file,
            "KUNLUN_GATEWAY_ADDR=gw.example.com:8888\nthis is not a setting\n",
        );
        let (c, notes) = resolve(None, Some(exe), exe, &[]);
        assert_eq!(
            (c.addr.as_str(), c.addr_from),
            (DEFAULT_GATEWAY_ADDR, KeyOrigin::Default)
        );
        assert!(
            c.problem
                .as_ref()
                .is_some_and(|p| p.file.as_deref() == Some(file.as_path()) && p.what.starts_with("line 2: ")),
            "{:?}",
            c.problem
        );
        assert!(
            notes
                .iter()
                .any(|(_, n)| n.starts_with("config: connection.file.invalid")),
            "{notes:?}"
        );
        // Bad backup ports are skipped with a warning; they never make the settings unusable.
        put(&file, "KUNLUN_GATEWAY_BACKUP_PORTS=8889,x,0,8889,70000\n");
        let (c, notes) = resolve(None, Some(exe), exe, &[]);
        assert_eq!(
            (c.backup_ports.as_slice(), c.problem.as_ref()),
            ([8889].as_slice(), None)
        );
        assert_eq!(notes.len(), 4, "{notes:?}");
        for (level, note) in &notes {
            assert_eq!(*level, LogLevel::Warn);
            assert!(
                note.starts_with("config: KUNLUN_GATEWAY_BACKUP_PORTS=\"8889,x,0,8889,70000\": "),
                "{note}"
            );
        }
        assert!(
            notes[0]
                .1
                .ends_with("backup port \"x\" is not a port number (1-65535); it is ignored"),
            "{notes:?}"
        );
        put(&file, "KUNLUN_GATEWAY_BACKUP_PORTS=eighty\n");
        assert_eq!(
            resolve(None, Some(exe), exe, &[]).0.backup_ports,
            [8889, 8890],
            "nothing usable: the defaults"
        );
        put(&file, "KUNLUN_GATEWAY_BACKUP_PORTS=1,2,3,4,5\n");
        assert_eq!(resolve(None, Some(exe), exe, &[]).0.backup_ports, [1, 2, 3, 4]);
        assert_eq!(ports_text(&[8889, 8890]), "8889,8890");
        assert_eq!(ports_text(&[]), "none");
        // Keys that are no connection setting are ignored, the manager App's quietly.
        put(&file, "KUNLUN_MANAGER_DIRECT_ADDR=127.0.0.1:7778\nKUNLUN_ALLOW_INSECURE_DEV=1\nKUNLUN_GATEWAY_ADDR=gw.example.com:8888\n");
        let (c, notes) = resolve(None, Some(exe), exe, &[]);
        assert_eq!((c.addr.as_str(), c.problem.as_ref()), ("gw.example.com:8888", None));
        assert_eq!(
            notes,
            vec![(
                LogLevel::Warn,
                "config: KUNLUN_ALLOW_INSECURE_DEV in the connection file is not a connection setting; it is ignored"
                    .to_string()
            )]
        );
    }

    #[test]
    fn hosts_and_ports() {
        for ok in [
            "127.0.0.1:8888",
            "gw.example.com:1",
            "gateway-host:65535",
            "[::1]:8888",
            "[fe80::1]:9",
            "a_b-c:80",
        ] {
            assert!(is_host_port(ok), "{ok}");
        }
        for bad in [
            "", "8888", "gw:", ":8888", "gw:0", "gw:65536", "gw:x", "[]:8888", "[::1]", "g w:80", "gw:80/x",
        ] {
            assert!(!is_host_port(bad), "{bad}");
        }
    }

    #[test]
    fn connection_keys_in_env_are_ignored_with_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path();
        put(&exe.join(CONNECTION_FILE), "KUNLUN_GATEWAY_ADDR=gw.example.com:8888\n");
        // `.env` (the lookup) holds the keys of an older package; the process environment does not.
        let dotenv = [
            (ADDR_KEY, "100.64.0.7:8888"),
            (CA_KEY, "ca.pem"),
            (BACKUP_PORTS_KEY, ""),
            ("KUNLUN_ALLOW_INSECURE_DEV", "1"),
            ("KUNLUN_ACCOUNT", "A0010000001"),
        ];
        let lookup = |k: &str| dotenv.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        let (c, _) = resolve(None, Some(exe), exe, &[]);
        let cfg = AppConfig::from_lookup(lookup, c);
        assert_eq!(
            (cfg.connection.addr.as_str(), cfg.account.as_str()),
            ("gw.example.com:8888", "A0010000001")
        );
        assert_eq!(
            cfg.notes,
            vec![
                (
                    LogLevel::Warn,
                    "config: KUNLUN_GATEWAY_ADDR in .env is ignored; the connection comes from connection.env"
                        .to_string()
                ),
                (
                    LogLevel::Warn,
                    "config: KUNLUN_TLS_CA in .env is ignored; the connection comes from connection.env".to_string()
                ),
                (
                    LogLevel::Warn,
                    "config: KUNLUN_ALLOW_INSECURE_DEV is ignored; the server certificate is always verified"
                        .to_string()
                ),
            ],
            "an empty value is no setting"
        );
        // A key the process environment gives is the connection's, not ignored.
        let (c, _) = resolve(None, Some(exe), exe, &[(ADDR_KEY, "100.64.0.7:8888")]);
        let cfg = AppConfig::from_lookup(lookup, c);
        assert_eq!(cfg.connection.addr, "100.64.0.7:8888");
        assert!(
            !cfg.notes
                .iter()
                .any(|(_, n)| n.starts_with("config: KUNLUN_GATEWAY_ADDR")),
            "{:?}",
            cfg.notes
        );
    }

    #[test]
    fn the_ca_check_names_what_is_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ca.pem");
        let candidates = vec![CaCandidate {
            written: "ca.pem".into(),
            path: file.clone(),
        }];
        let check = |text: &str, now: DateTime<Utc>| {
            std::fs::write(&file, text).unwrap();
            check_ca(&candidates, now)
        };
        let now = Utc::now();
        let ca = kunlun_common::tls_cert::generate_ca("kunlun test CA", 30).unwrap();
        let info = kunlun_common::tls_inspect::inspect_all(&ca.cert_pem).unwrap().remove(0);
        // Usable, and pointed out from 14 days before its end.
        assert_eq!(
            check(&ca.cert_pem, now),
            CaCheck::Usable {
                path: file.clone(),
                subject: "CN=kunlun test CA".into(),
                not_after: info.not_after,
                expiring: false
            }
        );
        let soon = info.not_after - chrono::Duration::days(CA_EXPIRING_DAYS) + chrono::Duration::seconds(1);
        assert!(matches!(
            check(&ca.cert_pem, soon),
            CaCheck::Usable { expiring: true, .. }
        ));
        assert_eq!(check(&ca.cert_pem, soon).log_level(), LogLevel::Warn);
        // Ended, or not valid yet, by the clock of this computer.
        let later = info.not_after + chrono::Duration::seconds(1);
        assert_eq!(
            check(&ca.cert_pem, later),
            CaCheck::Expired {
                path: file.clone(),
                not_after: info.not_after
            }
        );
        assert!(check(&ca.cert_pem, later)
            .log_fields(&candidates)
            .starts_with("ca.expired path="));
        let before = info.not_before - chrono::Duration::seconds(1);
        assert_eq!(
            check(&ca.cert_pem, before),
            CaCheck::Unusable {
                path: file.clone(),
                fault: CaFault::NotYetValid {
                    not_before: info.not_before
                }
            }
        );
        // Two CAs, one ended: usable through the other, which names the file.
        let old = kunlun_common::tls_cert::generate_ca("kunlun test CA old", 1).unwrap();
        let both = format!("{}{}", old.cert_pem, ca.cert_pem);
        let past_old =
            kunlun_common::tls_inspect::inspect_all(&old.cert_pem).unwrap()[0].not_after + chrono::Duration::seconds(1);
        assert!(matches!(check(&both, past_old), CaCheck::Usable { subject, .. } if subject == "CN=kunlun test CA"));
        // Not a CA, a private key, not PEM, not a certificate.
        let server = kunlun_common::tls_cert::issue_server_cert(&ca, &["localhost".into()], 1).unwrap();
        assert!(
            matches!(check(&server.chain_pem, now), CaCheck::Unusable { fault: CaFault::NotCa { subject }, .. } if subject == "CN=localhost"),
            "{:?}",
            check(&server.chain_pem, now)
        );
        assert_eq!(
            check(&format!("{}{}", ca.cert_pem, ca.key_pem), now),
            CaCheck::Unusable {
                path: file.clone(),
                fault: CaFault::Inspect(InspectError::PrivateKey)
            }
        );
        assert!(matches!(
            check("hello", now),
            CaCheck::Unusable {
                fault: CaFault::Inspect(InspectError::NotPem { .. }),
                ..
            }
        ));
        assert!(matches!(
            check("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n", now),
            CaCheck::Unusable {
                fault: CaFault::Inspect(InspectError::NoCertificate),
                ..
            }
        ));
        let unusable = check("hello", now);
        assert_eq!(unusable.log_level(), LogLevel::Error);
        assert!(
            unusable.log_fields(&candidates).starts_with(&format!(
                "ca.unusable path=\"{}\" tried=\"{}\" err=\"not PEM text",
                file.display(),
                file.display()
            )),
            "{}",
            unusable.log_fields(&candidates)
        );
        assert_eq!(
            CaFault::NotCa { subject: "CN=x".into() }.to_string(),
            "CN=x is not a CA certificate"
        );
    }

    #[test]
    fn test_settings_read_nothing_next_to_the_test_executable() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AppConfig::for_test(|_| None, dir.path());
        assert!(
            cfg.connection.backup_ports.is_empty(),
            "a test that connects reaches no gateway on this computer's backup ports"
        );
        assert_eq!(
            (cfg.connection.file.as_ref(), cfg.connection.origin, cfg.update_check),
            (None, FileOrigin::Defaults, false)
        );
        assert!(
            cfg.connection
                .ca_candidates
                .iter()
                .all(|c| c.path.starts_with(dir.path())),
            "{:?}",
            cfg.connection.ca_candidates
        );
        let ca = dir.path().join("later").join("ca.pem");
        let cfg = cfg.with_connection(ConnectionConfig::for_test("127.0.0.1:9", &ca, &[7001]));
        assert_eq!(
            (
                cfg.connection.addr.as_str(),
                cfg.connection.backup_ports.as_slice(),
                &cfg.connection.ca
            ),
            ("127.0.0.1:9", [7001].as_slice(), &CaCheck::Missing)
        );
    }

    /// The settings of `vars`.
    fn chart_cfg(vars: &[(&str, &str)]) -> AppConfig {
        cfg_of(vars)
    }

    #[test]
    fn chart_settings_default_to_five_days_with_profile_and_tone() {
        let cfg = chart_cfg(&[]);
        assert_eq!(
            (cfg.chart_days, cfg.vp_enabled, cfg.vp_width_pct, cfg.tone_enabled),
            (5, true, 30, true)
        );
        assert!(cfg.chart_stick_right, "stick right is ticked unless configured");
        assert_eq!(cfg.chart_pad_bars, 12);
        assert_eq!(
            cfg.bar_cache_symbols, 100,
            "the bar cache keeps 100 symbols unless configured"
        );
        assert_eq!(
            cfg.vp,
            VpParams {
                left: 20,
                right: 20,
                rows: 25,
                va_pct: 0.68
            }
        );
        assert_eq!(cfg.vp, VpParams::default());
        assert_eq!(
            cfg.tone,
            ToneParams {
                ma_len: 89,
                heavy: 1.618,
                light: 0.618
            }
        );
        assert!(cfg.notes.is_empty());
        // An empty value means the default as well.
        assert_eq!(chart_cfg(&[("KUNLUN_GUI_CHART_DAYS", " "), ("KUNLUN_GUI_VP", "")]), cfg);
    }

    #[test]
    fn chart_settings_take_values_inside_their_ranges() {
        let cfg = chart_cfg(&[
            ("KUNLUN_GUI_CHART_DAYS", "10"),
            ("KUNLUN_GUI_CHART_STICK_RIGHT", "0"),
            ("KUNLUN_GUI_CHART_PAD_BARS", "20"),
            ("KUNLUN_GUI_BAR_CACHE_SYMBOLS", "30"),
            ("KUNLUN_GUI_VP", "0"),
            ("KUNLUN_GUI_VP_PIVOT", "5"),
            ("KUNLUN_GUI_VP_ROWS", "40"),
            ("KUNLUN_GUI_VP_VA", "70"),
            ("KUNLUN_GUI_VP_WIDTH", "50"),
            ("KUNLUN_GUI_VOL_TONE", "0"),
            ("KUNLUN_GUI_VOL_MA", "20"),
            ("KUNLUN_GUI_VOL_HEAVY", "2"),
            ("KUNLUN_GUI_VOL_LIGHT", "0.5"),
        ]);
        assert_eq!(
            (cfg.chart_days, cfg.vp_enabled, cfg.vp_width_pct, cfg.tone_enabled),
            (10, false, 50, false)
        );
        assert!(!cfg.chart_stick_right);
        assert_eq!(cfg.chart_pad_bars, 20);
        assert_eq!(cfg.bar_cache_symbols, 30);
        assert_eq!(
            cfg.vp,
            VpParams {
                left: 5,
                right: 5,
                rows: 40,
                va_pct: 0.7
            }
        );
        assert_eq!(
            cfg.tone,
            ToneParams {
                ma_len: 20,
                heavy: 2.0,
                light: 0.5
            }
        );
        assert!(cfg.notes.is_empty(), "{:?}", cfg.notes);

        // Both ends of every range are accepted.
        let low = chart_cfg(&[
            ("KUNLUN_GUI_CHART_DAYS", "1"),
            ("KUNLUN_GUI_CHART_STICK_RIGHT", "1"),
            ("KUNLUN_GUI_CHART_PAD_BARS", "0"),
            ("KUNLUN_GUI_BAR_CACHE_SYMBOLS", "0"),
            ("KUNLUN_GUI_VP", "1"),
            ("KUNLUN_GUI_VP_PIVOT", "2"),
            ("KUNLUN_GUI_VP_ROWS", "10"),
            ("KUNLUN_GUI_VP_VA", "1"),
            ("KUNLUN_GUI_VP_WIDTH", "10"),
            ("KUNLUN_GUI_VOL_TONE", "1"),
            ("KUNLUN_GUI_VOL_MA", "2"),
            ("KUNLUN_GUI_VOL_HEAVY", "1.0"),
            ("KUNLUN_GUI_VOL_LIGHT", "0.1"),
        ]);
        assert_eq!(
            (low.chart_days, low.vp_enabled, low.vp, low.vp_width_pct),
            (
                1,
                true,
                VpParams {
                    left: 2,
                    right: 2,
                    rows: 10,
                    va_pct: 0.01
                },
                10
            )
        );
        assert_eq!(
            (low.tone_enabled, low.tone),
            (
                true,
                ToneParams {
                    ma_len: 2,
                    heavy: 1.0,
                    light: 0.1
                }
            )
        );
        assert!(low.chart_stick_right);
        assert_eq!(low.chart_pad_bars, 0);
        assert_eq!(low.bar_cache_symbols, 0, "0 keeps no bars");
        let high = chart_cfg(&[
            ("KUNLUN_GUI_CHART_DAYS", "250"),
            ("KUNLUN_GUI_CHART_PAD_BARS", "100"),
            ("KUNLUN_GUI_BAR_CACHE_SYMBOLS", "1000"),
            ("KUNLUN_GUI_VP_PIVOT", "50"),
            ("KUNLUN_GUI_VP_ROWS", "100"),
            ("KUNLUN_GUI_VP_VA", "100"),
            ("KUNLUN_GUI_VP_WIDTH", "100"),
            ("KUNLUN_GUI_VOL_MA", "500"),
            ("KUNLUN_GUI_VOL_HEAVY", "10"),
            ("KUNLUN_GUI_VOL_LIGHT", "1"),
        ]);
        assert_eq!(
            (high.chart_days, high.vp, high.vp_width_pct),
            (
                250,
                VpParams {
                    left: 50,
                    right: 50,
                    rows: 100,
                    va_pct: 1.0
                },
                100
            )
        );
        assert_eq!(
            high.tone,
            ToneParams {
                ma_len: 500,
                heavy: 10.0,
                light: 1.0
            }
        );
        assert_eq!(high.chart_pad_bars, 100);
        assert_eq!(high.bar_cache_symbols, 1_000);
        assert!(low.notes.is_empty() && high.notes.is_empty());
    }

    #[test]
    fn chart_settings_out_of_range_or_not_numbers_warn_and_use_the_default() {
        let defaults = chart_cfg(&[]);
        let keys = [
            ("KUNLUN_GUI_CHART_DAYS", ["0", "251", "five"]),
            ("KUNLUN_GUI_CHART_STICK_RIGHT", ["2", "yes", "off"]),
            ("KUNLUN_GUI_CHART_PAD_BARS", ["101", "-1", "12.5"]),
            ("KUNLUN_GUI_BAR_CACHE_SYMBOLS", ["1001", "-1", "all"]),
            ("KUNLUN_GUI_VP", ["2", "-1", "yes"]),
            ("KUNLUN_GUI_VP_PIVOT", ["1", "51", "20.5"]),
            ("KUNLUN_GUI_VP_ROWS", ["9", "101", "many"]),
            ("KUNLUN_GUI_VP_VA", ["0", "101", "68%"]),
            ("KUNLUN_GUI_VP_WIDTH", ["9", "101", "0.3"]),
            ("KUNLUN_GUI_VOL_TONE", ["10", "on", "true"]),
            ("KUNLUN_GUI_VOL_MA", ["1", "501", "-89"]),
            ("KUNLUN_GUI_VOL_HEAVY", ["0.99", "10.01", "NaN"]),
            ("KUNLUN_GUI_VOL_LIGHT", ["0.09", "1.01", "inf"]),
        ];
        for (key, values) in keys {
            for v in values {
                let cfg = chart_cfg(&[(key, v)]);
                assert_eq!(cfg.notes.len(), 1, "{key}={v}");
                let (level, note) = &cfg.notes[0];
                assert_eq!(*level, LogLevel::Warn);
                assert!(note.starts_with(&format!("config: {key}={v:?} is not ")), "{note}");
                assert_eq!(AppConfig { notes: vec![], ..cfg }, defaults, "{key}={v}");
            }
        }
        let note = |key: &str, v: &str| chart_cfg(&[(key, v)]).notes[0].1.clone();
        assert_eq!(
            note("KUNLUN_GUI_VP_ROWS", "9"),
            "config: KUNLUN_GUI_VP_ROWS=\"9\" is not a number of rows from 10 to 100; using 25"
        );
        assert_eq!(
            note("KUNLUN_GUI_VOL_HEAVY", "x"),
            "config: KUNLUN_GUI_VOL_HEAVY=\"x\" is not a multiple from 1 to 10; using 1.618"
        );
        assert_eq!(
            note("KUNLUN_GUI_VOL_TONE", "x"),
            "config: KUNLUN_GUI_VOL_TONE=\"x\" is not 0 or 1; using 1"
        );
        assert_eq!(
            note("KUNLUN_GUI_CHART_DAYS", "256"),
            "config: KUNLUN_GUI_CHART_DAYS=\"256\" is not a number of trading days from 1 to 250; using 5"
        );
    }
}
