//! [`DbTarget`]: where and how to connect, built once from [`DatabaseConfig`]; [`DbNames`]: who
//! owns the database; [`DbError`]: why opening or using it failed, with an operator hint.
//!
//! Hints name the owner's environment variables (`KUNLUN_DB_HOST` for kunlun-data,
//! `KUNLUN_QUOTE_DB_HOST` for kunlun-quote) and the program that creates the database, so a log
//! line or `/ready` reason points at the setting to fix. A target starts with the names of the
//! shared `kunlun` database ([`KUNLUN_DB`]); another owner sets its own with
//! [`DbTarget::with_names`].

use std::fmt;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use sqlx::any::AnyConnectOptions;

use crate::config::{DatabaseConfig, DbBackend};

/// Busy timeout (milliseconds) set on every SQLite connection.
pub const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// The owner of a database as operators see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbNames {
    /// Log module of the owner's database lines, e.g. `data.db`.
    pub log: &'static str,
    /// Prefix of the owner's environment variables, e.g. `KUNLUN_DB` (`KUNLUN_DB_HOST`, ...).
    pub env: &'static str,
    /// Program that creates the database and applies its migrations, e.g. `kunlun-data`.
    pub program: &'static str,
}

/// The shared `kunlun` database of kunlun-data.
pub const KUNLUN_DB: DbNames = DbNames {
    log: "data.db",
    env: "KUNLUN_DB",
    program: "kunlun-data",
};

/// The system domain's database `kunlun_system` (users, funds, accounts, the fund bank
/// ledger, directory publications, audit), kept by kunlun-data's system store on behalf of
/// kunlun-system, which never connects to it.
pub const SYSTEM_DB: DbNames = DbNames {
    log: "data.system",
    env: "KUNLUN_SYSTEM_DB",
    program: "kunlun-data",
};

/// How a SQLite database is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteLocation {
    /// A database file; it is created (with its directory) when a pool is opened for writing.
    File(PathBuf),
    /// A named in-memory database shared by every connection of this process, for tests and tools.
    Memory(String),
}

/// Where and how to connect; built once from `[database]`.
#[derive(Clone)]
pub struct DbTarget {
    backend: DbBackend,
    options: AnyConnectOptions,
    redacted: String,
    sqlite: Option<SqliteLocation>,
    names: &'static DbNames,
}

impl fmt::Debug for DbTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DbTarget")
            .field("backend", &self.backend)
            .field("url", &self.redacted)
            .finish()
    }
}

impl DbTarget {
    /// Build the target for `[database]`.
    pub fn from_config(cfg: &DatabaseConfig) -> Result<Self, DbError> {
        match cfg.backend {
            DbBackend::MySql => {
                let url = mysql_url(cfg, false);
                Ok(Self {
                    backend: DbBackend::MySql,
                    options: parse_options(&url)?,
                    redacted: mysql_url(cfg, true),
                    sqlite: None,
                    names: &KUNLUN_DB,
                })
            }
            DbBackend::Sqlite => Self::sqlite(SqliteLocation::File(cfg.sqlite_path.clone())),
        }
    }

    /// Build a SQLite target.
    pub fn sqlite(location: SqliteLocation) -> Result<Self, DbError> {
        let url = sqlite_url(&location, false);
        Ok(Self {
            backend: DbBackend::Sqlite,
            options: parse_options(&url)?,
            redacted: url,
            sqlite: Some(location),
            names: &KUNLUN_DB,
        })
    }

    /// Build a target from a complete connection URL (`mysql://…` or `sqlite:…`), as used by the
    /// MySQL integration tests.
    pub fn from_url(url: &str) -> Result<Self, DbError> {
        let scheme = url.split_once(':').map(|(s, _)| s).unwrap_or("");
        let options = parse_options(url)?;
        match scheme {
            "mysql" => Ok(Self {
                backend: DbBackend::MySql,
                redacted: redact_url(url),
                options,
                sqlite: None,
                names: &KUNLUN_DB,
            }),
            "sqlite" => {
                let rest = url.trim_start_matches("sqlite://").trim_start_matches("sqlite:");
                let path = rest.split_once('?').map(|(p, _)| p).unwrap_or(rest);
                Ok(Self {
                    backend: DbBackend::Sqlite,
                    redacted: url.to_string(),
                    options,
                    sqlite: Some(SqliteLocation::File(PathBuf::from(path))),
                    names: &KUNLUN_DB,
                })
            }
            other => Err(DbError::Config(format!(
                "unsupported database URL scheme \"{other}\"; expected mysql or sqlite"
            ))),
        }
    }

    /// The same target owned by `names` (log module, hint variables, program).
    pub fn with_names(mut self, names: &'static DbNames) -> Self {
        self.names = names;
        self
    }

    /// Owner of the database.
    pub fn names(&self) -> &'static DbNames {
        self.names
    }

    /// Backend.
    pub fn backend(&self) -> DbBackend {
        self.backend
    }

    /// Connection URL with the password replaced by `***`; safe for logs and `/ready`.
    pub fn redacted(&self) -> &str {
        &self.redacted
    }

    /// sqlx connect options (contain the password; never log them).
    pub fn options(&self) -> &AnyConnectOptions {
        &self.options
    }

    /// SQLite location, `None` for MySQL.
    pub fn sqlite_location(&self) -> Option<&SqliteLocation> {
        self.sqlite.as_ref()
    }

    /// One-line description of `e` with the hint for this target's backend and owner.
    pub fn describe(&self, e: &DbError) -> String {
        e.describe_for(self.backend, self.names)
    }

    /// Connect options that also create a missing SQLite file; `None` for MySQL and in-memory
    /// databases.
    pub(crate) fn sqlite_create_options(&self) -> Result<Option<AnyConnectOptions>, DbError> {
        match &self.sqlite {
            Some(location @ SqliteLocation::File(_)) => Ok(Some(parse_options(&sqlite_url(location, true))?)),
            _ => Ok(None),
        }
    }
}

fn parse_options(url: &str) -> Result<AnyConnectOptions, DbError> {
    // The parse error never includes the URL itself, so it cannot leak the password.
    AnyConnectOptions::from_str(url).map_err(|e| DbError::Config(format!("invalid database URL: {e}")))
}

/// MySQL connection URL for `[database]`; with `redact`, the password is replaced by `***`.
///
/// User, password, and database name are percent-encoded; an IPv6 host is bracketed.
pub fn mysql_url(cfg: &DatabaseConfig, redact: bool) -> String {
    let host = cfg.host.trim();
    let host = if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let password = if redact {
        "***".to_string()
    } else {
        percent_encode(cfg.password.expose())
    };
    format!(
        "mysql://{}:{}@{}:{}/{}?ssl-mode={}",
        percent_encode(&cfg.user),
        password,
        host,
        cfg.port,
        percent_encode(&cfg.name),
        cfg.ssl_mode.as_str()
    )
}

/// SQLite connection URL; with `create`, a missing file is created (`mode=rwc`).
///
/// The `sqlite:` form keeps the path verbatim (a `sqlite://` URL would read a Windows drive
/// letter as a host name); `%`, `?`, `#`, and `\` are percent-encoded and decoded again by the
/// driver.
pub fn sqlite_url(location: &SqliteLocation, create: bool) -> String {
    match location {
        SqliteLocation::File(path) => {
            format!(
                "sqlite:{}?mode={}",
                encode_sqlite_path(path),
                if create { "rwc" } else { "rw" }
            )
        }
        SqliteLocation::Memory(name) => format!("sqlite:file:{}?mode=memory&cache=shared", percent_encode(name)),
    }
}

/// URL of an existing SQLite file opened read-only (`mode=ro`): the file is never created and
/// never written through this URL.
pub fn sqlite_read_only_url(path: &Path) -> String {
    format!("sqlite:{}?mode=ro", encode_sqlite_path(path))
}

fn encode_sqlite_path(path: &Path) -> String {
    let mut out = String::new();
    for c in path.to_string_lossy().chars() {
        match c {
            '%' => out.push_str("%25"),
            '?' => out.push_str("%3F"),
            '#' => out.push_str("%23"),
            '\\' => out.push_str("%5C"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encode everything except RFC 3986 unreserved characters.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Replace the password of a `scheme://user:password@host/…` URL with `***`.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    match userinfo.split_once(':') {
        Some((user, _)) => format!("{scheme}://{user}:***@{host}{tail}"),
        None => url.to_string(),
    }
}

/// Error opening or using a database connection.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// Invalid connection settings.
    #[error("{0}")]
    Config(String),
    /// Local file system error (SQLite directory or file).
    #[error("{path}: {source}")]
    Io {
        /// Path involved
        path: PathBuf,
        /// Reason
        source: std::io::Error,
    },
    /// The SQLite database file does not exist and was not to be created.
    #[error("SQLite database file {0} does not exist")]
    Missing(PathBuf),
    /// No answer within the connect timeout.
    #[error("no answer within {} ms", .0.as_millis())]
    Timeout(Duration),
    /// Error reported by sqlx or the database server.
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

impl DbError {
    /// One-line description for logs and `/ready` with the hint for the shared `kunlun`
    /// database ([`KUNLUN_DB`]).
    pub fn describe(&self, backend: DbBackend) -> String {
        self.describe_for(backend, &KUNLUN_DB)
    }

    /// One-line description for logs and `/ready`, with an operator hint naming `names`'
    /// settings when the cause is known.
    pub fn describe_for(&self, backend: DbBackend, names: &DbNames) -> String {
        match self.hint_for(backend, names) {
            Some(hint) => format!("{self} (hint: {hint})"),
            None => self.to_string(),
        }
    }

    /// Likely fix for the error when it is recognisable, for the shared `kunlun` database.
    pub fn hint(&self, backend: DbBackend) -> Option<String> {
        self.hint_for(backend, &KUNLUN_DB)
    }

    /// Likely fix for the error when it is recognisable, naming `names`' settings.
    pub fn hint_for(&self, backend: DbBackend, names: &DbNames) -> Option<String> {
        let env = names.env;
        match self {
            DbError::Config(_) => Some(format!("check the [database] section and the {env}_* variables")),
            DbError::Io { .. } => Some(format!("check that the directory of {env}_SQLITE_PATH is writable")),
            DbError::Missing(_) => Some(format!(
                "start {} once to create it, or check {env}_SQLITE_PATH",
                names.program
            )),
            DbError::Timeout(_) => match backend {
                DbBackend::MySql => Some(format!(
                    "check {env}_HOST and {env}_PORT, and that the network path to the server is open"
                )),
                DbBackend::Sqlite => Some("another process may hold a lock on the database file".to_string()),
            },
            DbError::Sqlx(e) => sqlx_hint(e, backend, names),
        }
    }
}

fn sqlx_hint(e: &sqlx::Error, backend: DbBackend, names: &DbNames) -> Option<String> {
    let env = names.env;
    match e {
        sqlx::Error::Io(io) => match io.kind() {
            std::io::ErrorKind::ConnectionRefused => Some(format!(
                "nothing is listening at {env}_HOST:{env}_PORT; is MySQL running?"
            )),
            std::io::ErrorKind::TimedOut => Some(format!(
                "check {env}_HOST and {env}_PORT, and that the network path to the server is open"
            )),
            _ if backend == DbBackend::MySql => Some(format!("check {env}_HOST and {env}_PORT")),
            _ => None,
        },
        sqlx::Error::Tls(_) => {
            Some("TLS handshake failed; the server must accept TLS for ssl_mode required or stricter".to_string())
        }
        sqlx::Error::Database(db) => db
            .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
            .and_then(|m| mysql_hint_for(m.number(), names)),
        sqlx::Error::Protocol(msg) if msg.contains("RSA") => {
            Some(format!("caching_sha2_password needs TLS; set {env}_SSL_MODE=required"))
        }
        sqlx::Error::Configuration(_) => Some(format!("check the [database] section and the {env}_* variables")),
        _ => None,
    }
}

/// Operator hint for a MySQL server error number, for the shared `kunlun` database.
pub fn mysql_hint(number: u16) -> Option<String> {
    mysql_hint_for(number, &KUNLUN_DB)
}

/// Operator hint for a MySQL server error number, naming `names`' settings.
pub fn mysql_hint_for(number: u16, names: &DbNames) -> Option<String> {
    let env = names.env;
    match number {
        1045 => Some(format!("access denied; check {env}_USER and {env}_PASSWORD")),
        1044 | 1142 => Some(format!("the user lacks privileges on {env}_NAME")),
        1049 => Some(format!("unknown database; check {env}_NAME")),
        1040 => Some(
            "the server has too many connections; lower max_connections or raise max_connections on the server"
                .to_string(),
        ),
        3159 => Some(format!("the server requires TLS; set {env}_SSL_MODE=required")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Password, SslMode};

    const QUOTE: DbNames = DbNames {
        log: "quote.db",
        env: "KUNLUN_QUOTE_DB",
        program: "kunlun-quote",
    };

    fn mysql_cfg() -> DatabaseConfig {
        DatabaseConfig {
            host: "203.0.113.12".into(),
            user: "kunlun".into(),
            password: Password::new("0123abcd-._~"),
            name: "kunlun_test".into(),
            ..DatabaseConfig::default()
        }
    }

    #[test]
    fn mysql_url_carries_every_setting_and_redacts_the_password() {
        let cfg = mysql_cfg();
        assert_eq!(
            mysql_url(&cfg, false),
            "mysql://kunlun:0123abcd-._~@203.0.113.12:3306/kunlun_test?ssl-mode=required"
        );
        assert_eq!(
            mysql_url(&cfg, true),
            "mysql://kunlun:***@203.0.113.12:3306/kunlun_test?ssl-mode=required"
        );

        let target = DbTarget::from_config(&cfg).unwrap();
        assert_eq!(target.backend(), DbBackend::MySql);
        assert_eq!(
            target.redacted(),
            "mysql://kunlun:***@203.0.113.12:3306/kunlun_test?ssl-mode=required"
        );
        let debug = format!("{target:?}");
        assert!(!debug.contains("0123abcd"), "{debug}");
        assert!(debug.contains("***"), "{debug}");
        assert_eq!(target.options().database_url.password(), Some("0123abcd-._~"));
        assert_eq!(target.options().database_url.port(), Some(3306));
        assert!(target.sqlite_location().is_none());
        assert_eq!(target.names(), &KUNLUN_DB);
        assert_eq!(target.with_names(&QUOTE).names().env, "KUNLUN_QUOTE_DB");
    }

    #[test]
    fn mysql_url_encodes_names_and_brackets_ipv6() {
        let mut cfg = mysql_cfg();
        cfg.host = "::1".into();
        cfg.user = "a b".into();
        cfg.name = "x/y".into();
        cfg.ssl_mode = SslMode::VerifyCa;
        cfg.port = 3307;
        assert_eq!(
            mysql_url(&cfg, true),
            "mysql://a%20b:***@[::1]:3307/x%2Fy?ssl-mode=verify_ca"
        );
        let target = DbTarget::from_config(&cfg).unwrap();
        assert_eq!(target.options().database_url.host_str(), Some("[::1]"));
        for mode in [
            SslMode::Disabled,
            SslMode::Preferred,
            SslMode::Required,
            SslMode::VerifyCa,
            SslMode::VerifyIdentity,
        ] {
            cfg.ssl_mode = mode;
            let opts = sqlx::mysql::MySqlConnectOptions::from_str(&mysql_url(&cfg, false));
            assert!(opts.is_ok(), "{}", mode.as_str());
        }
    }

    #[test]
    fn redact_url_hides_only_the_password() {
        assert_eq!(
            redact_url("mysql://u:secret@h:3306/db?ssl-mode=required"),
            "mysql://u:***@h:3306/db?ssl-mode=required"
        );
        assert_eq!(redact_url("mysql://u@h/db"), "mysql://u@h/db");
        assert_eq!(redact_url("mysql://h/db"), "mysql://h/db");
        assert_eq!(redact_url("mysql://u:p@ss@h/db"), "mysql://u:***@h/db");
        assert_eq!(redact_url("sqlite:./x.db"), "sqlite:./x.db");
        let target = DbTarget::from_url("mysql://u:hunter2@127.0.0.1:1/db").unwrap();
        assert_eq!(target.redacted(), "mysql://u:***@127.0.0.1:1/db");
        assert!(!format!("{target:?}").contains("hunter2"));
        assert!(DbTarget::from_url("postgres://h/db").is_err());
    }

    #[test]
    fn sqlite_url_keeps_the_path_through_the_driver() {
        let paths = [
            "./data/data/kunlun.sqlite3",
            "C:\\Users\\x y\\AppData\\Local\\Temp\\k#1\\a?b%c.sqlite3",
            "C:/kunlun/data/kunlun.sqlite3",
            "/var/lib/kunlun/kunlun.sqlite3",
        ];
        for p in paths {
            let location = SqliteLocation::File(PathBuf::from(p));
            for create in [false, true] {
                let url = sqlite_url(&location, create);
                let opts = sqlx::sqlite::SqliteConnectOptions::from_str(&url).unwrap();
                assert_eq!(opts.get_filename(), Path::new(p), "{url}");
                // The Any options keep the URL intact for the SQLite driver.
                let any = AnyConnectOptions::from_str(&url).unwrap();
                let back = sqlx::sqlite::SqliteConnectOptions::from_str(any.database_url.as_str()).unwrap();
                assert_eq!(back.get_filename(), Path::new(p), "{}", any.database_url);
            }
        }
        let target = DbTarget::sqlite(SqliteLocation::File(PathBuf::from("./d/k.sqlite3"))).unwrap();
        assert_eq!(target.redacted(), "sqlite:./d/k.sqlite3?mode=rw");
        assert_eq!(
            sqlite_url(&SqliteLocation::Memory("t1".into()), false),
            "sqlite:file:t1?mode=memory&cache=shared"
        );
    }

    #[test]
    fn config_selects_the_backend() {
        let mut cfg = DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: PathBuf::from("x/k.sqlite3"),
            ..DatabaseConfig::default()
        };
        let target = DbTarget::from_config(&cfg).unwrap();
        assert_eq!(target.backend(), DbBackend::Sqlite);
        assert_eq!(
            target.sqlite_location(),
            Some(&SqliteLocation::File(PathBuf::from("x/k.sqlite3")))
        );
        assert!(target.sqlite_create_options().unwrap().is_some());
        cfg.backend = DbBackend::MySql;
        cfg.password = Password::new("p");
        let target = DbTarget::from_config(&cfg).unwrap();
        assert!(target.sqlite_create_options().unwrap().is_none());
    }

    #[test]
    fn errors_carry_operator_hints() {
        let refused = DbError::Sqlx(sqlx::Error::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        )));
        assert!(refused.describe(DbBackend::MySql).contains("is MySQL running"));
        let timeout = DbError::Timeout(Duration::from_millis(3000));
        let text = timeout.describe(DbBackend::MySql);
        assert!(text.starts_with("no answer within 3000 ms"), "{text}");
        assert!(text.contains("KUNLUN_DB_HOST"), "{text}");
        let rsa = DbError::Sqlx(sqlx::Error::Protocol("RSA auth backend disabled".into()));
        assert!(rsa.describe(DbBackend::MySql).contains("KUNLUN_DB_SSL_MODE=required"));
        assert!(DbError::Missing(PathBuf::from("k.sqlite3"))
            .describe(DbBackend::Sqlite)
            .contains("KUNLUN_DB_SQLITE_PATH"));
        assert!(DbError::Missing(PathBuf::from("k.sqlite3"))
            .describe(DbBackend::Sqlite)
            .contains("start kunlun-data once"));
        assert_eq!(
            mysql_hint(1045).as_deref(),
            Some("access denied; check KUNLUN_DB_USER and KUNLUN_DB_PASSWORD")
        );
        assert!(mysql_hint(1049).unwrap().contains("KUNLUN_DB_NAME"));
        assert!(mysql_hint(3159).unwrap().contains("TLS"));
        assert_eq!(mysql_hint(1064), None);
    }

    #[test]
    fn hints_name_the_owner() {
        let target = DbTarget::sqlite(SqliteLocation::Memory("names".into()))
            .unwrap()
            .with_names(&QUOTE);
        let missing = DbError::Missing(PathBuf::from("q.sqlite3"));
        assert_eq!(target.describe(&missing), "SQLite database file q.sqlite3 does not exist (hint: start kunlun-quote once to create it, or check KUNLUN_QUOTE_DB_SQLITE_PATH)");
        let refused = DbError::Sqlx(sqlx::Error::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        )));
        assert!(refused
            .describe_for(DbBackend::MySql, &QUOTE)
            .contains("KUNLUN_QUOTE_DB_HOST:KUNLUN_QUOTE_DB_PORT"));
        assert_eq!(
            mysql_hint_for(1045, &QUOTE).as_deref(),
            Some("access denied; check KUNLUN_QUOTE_DB_USER and KUNLUN_QUOTE_DB_PASSWORD")
        );
        assert_eq!(
            DbError::Config("x".into())
                .hint_for(DbBackend::MySql, &QUOTE)
                .as_deref(),
            Some("check the [database] section and the KUNLUN_QUOTE_DB_* variables")
        );
        // The system domain's database names its own variables.
        assert_eq!(
            mysql_hint_for(1045, &SYSTEM_DB).as_deref(),
            Some("access denied; check KUNLUN_SYSTEM_DB_USER and KUNLUN_SYSTEM_DB_PASSWORD")
        );
        assert_eq!((SYSTEM_DB.log, SYSTEM_DB.program), ("data.system", "kunlun-data"));
    }
}
