//! Connection settings of one database: [`DatabaseConfig`].
//!
//! [`DatabaseConfig`] is the `[database]` section of kunlun-data as it is; another owner keeps
//! the same fields (and its own extras) in its own section and builds a [`DatabaseConfig`] from
//! them. The defaults are those of the shared `kunlun` database: MySQL on loopback with TLS, or
//! the SQLite file `./data/data/kunlun.sqlite3`.
//!
//! Validation names the owner's password variable ([`DbNames::env`]), so the message tells an
//! operator which `.env` entry is missing.

use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::target::{DbNames, KUNLUN_DB};

/// Database backend, selected at run time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DbBackend {
    /// MySQL 8.4 over TCP
    MySql,
    /// Bundled SQLite on a local file
    Sqlite,
}

impl DbBackend {
    /// Name used in configuration, logs, and `/ready`.
    pub const fn as_str(self) -> &'static str {
        match self {
            DbBackend::MySql => "mysql",
            DbBackend::Sqlite => "sqlite",
        }
    }
}

impl fmt::Display for DbBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// MySQL connection encryption (`ssl-mode` of the connection URL).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SslMode {
    /// Never encrypt
    Disabled,
    /// Encrypt when the server supports it
    Preferred,
    /// Always encrypt without verifying the server certificate
    Required,
    /// Always encrypt and verify the certificate chain
    VerifyCa,
    /// Always encrypt and verify the certificate chain and host name
    VerifyIdentity,
}

impl SslMode {
    /// Value of the `ssl-mode` URL parameter.
    pub const fn as_str(self) -> &'static str {
        match self {
            SslMode::Disabled => "disabled",
            SslMode::Preferred => "preferred",
            SslMode::Required => "required",
            SslMode::VerifyCa => "verify_ca",
            SslMode::VerifyIdentity => "verify_identity",
        }
    }
}

/// Database password. `Debug` never prints the value.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    /// Characters a password may contain. `.env` values are inserted into TOML verbatim, so
    /// quotes and backslashes would break the file; this set also needs no URL escaping.
    pub const ALLOWED: &'static str = "A-Z a-z 0-9 . _ ~ -";

    /// Wrap a value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself, for building the connection URL only.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the password is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether every character is in [`Self::ALLOWED`].
    pub fn has_allowed_chars(&self) -> bool {
        self.0
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-'))
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("\"***\"")
        }
    }
}

/// `[database]`
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseConfig {
    /// `mysql` or `sqlite`
    pub backend: DbBackend,
    /// MySQL host name or IP address
    pub host: String,
    /// MySQL port
    pub port: u16,
    /// MySQL database name
    pub name: String,
    /// MySQL user
    pub user: String,
    /// MySQL password; required for the MySQL backend
    pub password: Password,
    /// MySQL connection encryption; caching_sha2_password logins need TLS
    pub ssl_mode: SslMode,
    /// SQLite database file, relative to the working directory; the parent directory and the
    /// file are created when missing
    pub sqlite_path: PathBuf,
    /// MySQL pool size; SQLite always uses one connection (a single writer)
    pub max_connections: u32,
    /// Upper bound (milliseconds) for opening a connection or acquiring one from the pool
    pub acquire_timeout_ms: u64,
    /// First reconnect delay (milliseconds); doubles after each failure
    pub connect_retry_initial_ms: u64,
    /// Reconnect delay cap (milliseconds)
    pub connect_retry_max_ms: u64,
    /// `true` applies pending migrations at startup; `false` only verifies that every migration
    /// is applied (for a service account without DDL rights) and exits with code 6 otherwise
    pub run_migrations: bool,
    /// Interval (milliseconds) between connection health checks while connected
    pub health_check_interval_ms: u64,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            backend: DbBackend::MySql,
            host: "127.0.0.1".to_string(),
            port: 3306,
            name: "kunlun".to_string(),
            user: "kunlun".to_string(),
            password: Password::default(),
            ssl_mode: SslMode::Required,
            sqlite_path: PathBuf::from("./data/data/kunlun.sqlite3"),
            max_connections: 8,
            acquire_timeout_ms: 3_000,
            connect_retry_initial_ms: 500,
            connect_retry_max_ms: 10_000,
            run_migrations: true,
            health_check_interval_ms: 5_000,
        }
    }
}

impl DatabaseConfig {
    /// Connection and acquire timeout.
    pub fn acquire_timeout(&self) -> Duration {
        Duration::from_millis(self.acquire_timeout_ms.max(1))
    }

    /// First reconnect delay.
    pub fn connect_retry_initial(&self) -> Duration {
        Duration::from_millis(self.connect_retry_initial_ms.max(1))
    }

    /// Reconnect delay cap.
    pub fn connect_retry_max(&self) -> Duration {
        Duration::from_millis(self.connect_retry_max_ms.max(self.connect_retry_initial_ms).max(1))
    }

    /// Health check interval.
    pub fn health_check_interval(&self) -> Duration {
        Duration::from_millis(self.health_check_interval_ms.max(1))
    }

    /// Check the values of the shared `kunlun` database's `[database]` section (the password
    /// variable is `KUNLUN_DB_PASSWORD`); returns the first error.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_for(&KUNLUN_DB, "[database]")
    }

    /// Check the values for the owner `names`, reporting errors under the section name
    /// `section`; returns the first error.
    pub fn validate_for(&self, names: &DbNames, section: &str) -> Result<(), String> {
        match self.backend {
            DbBackend::MySql => {
                let host = self.host.trim();
                if host.is_empty() {
                    return Err(format!("{section} host must not be empty for backend mysql"));
                }
                if host.parse::<IpAddr>().is_err()
                    && !host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                {
                    return Err(format!(
                        "{section} host must be an IP address or a host name; got \"{host}\""
                    ));
                }
                if self.port == 0 {
                    return Err(format!("{section} port must be between 1 and 65535"));
                }
                if self.name.trim().is_empty() {
                    return Err(format!("{section} name must not be empty for backend mysql"));
                }
                if self.user.trim().is_empty() {
                    return Err(format!("{section} user must not be empty for backend mysql"));
                }
                if self.password.is_empty() {
                    return Err(format!(
                        "{section} password must not be empty for backend mysql (set {}_PASSWORD in .env)",
                        names.env
                    ));
                }
                if !self.password.has_allowed_chars() {
                    return Err(format!("{section} password may only contain {}", Password::ALLOWED));
                }
            }
            DbBackend::Sqlite => {
                if self.sqlite_path.as_os_str().is_empty() {
                    return Err(format!("{section} sqlite_path must not be empty for backend sqlite"));
                }
            }
        }
        if self.max_connections == 0 {
            return Err(format!("{section} max_connections must be at least 1"));
        }
        if self.acquire_timeout_ms == 0 {
            return Err(format!("{section} acquire_timeout_ms must be greater than zero"));
        }
        if self.connect_retry_initial_ms == 0 {
            return Err(format!("{section} connect_retry_initial_ms must be greater than zero"));
        }
        if self.connect_retry_max_ms < self.connect_retry_initial_ms {
            return Err(format!(
                "{section} connect_retry_max_ms must not be less than connect_retry_initial_ms"
            ));
        }
        if self.health_check_interval_ms == 0 {
            return Err(format!("{section} health_check_interval_ms must be greater than zero"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mysql() -> DatabaseConfig {
        DatabaseConfig {
            password: Password::new("0123456789abcdef"),
            ..DatabaseConfig::default()
        }
    }

    #[test]
    fn defaults_are_those_of_the_kunlun_database() {
        let cfg = DatabaseConfig::default();
        assert_eq!(
            (
                cfg.backend,
                cfg.host.as_str(),
                cfg.port,
                cfg.name.as_str(),
                cfg.user.as_str()
            ),
            (DbBackend::MySql, "127.0.0.1", 3306, "kunlun", "kunlun")
        );
        assert_eq!(cfg.ssl_mode, SslMode::Required);
        assert_eq!(cfg.sqlite_path, PathBuf::from("./data/data/kunlun.sqlite3"));
        assert!(cfg.run_migrations);
        assert_eq!(cfg.acquire_timeout(), Duration::from_secs(3));
        assert_eq!(cfg.connect_retry_max(), Duration::from_secs(10));
        assert!(cfg.validate().unwrap_err().contains("KUNLUN_DB_PASSWORD"));
        mysql().validate().unwrap();
    }

    #[test]
    fn validation_names_the_owner_and_the_section() {
        let quote = DbNames {
            log: "quote.db",
            env: "KUNLUN_QUOTE_DB",
            program: "kunlun-quote",
        };
        let err = DatabaseConfig::default()
            .validate_for(&quote, "[database]")
            .unwrap_err();
        assert_eq!(
            err,
            "[database] password must not be empty for backend mysql (set KUNLUN_QUOTE_DB_PASSWORD in .env)"
        );
        let mut cfg = mysql();
        cfg.port = 0;
        assert_eq!(
            cfg.validate_for(&quote, "[database.buffer]").unwrap_err(),
            "[database.buffer] port must be between 1 and 65535"
        );
        // SQLite ignores the MySQL fields but needs a file path.
        let mut cfg = DatabaseConfig {
            backend: DbBackend::Sqlite,
            host: String::new(),
            ..DatabaseConfig::default()
        };
        cfg.validate().unwrap();
        cfg.sqlite_path = PathBuf::new();
        assert!(cfg.validate().unwrap_err().contains("sqlite_path"));
    }

    #[test]
    fn bad_values_are_named() {
        type Mutate = fn(&mut DatabaseConfig);
        let cases: Vec<(Mutate, &str)> = vec![
            (|c| c.host = " ".into(), "host"),
            (|c| c.host = "db/x".into(), "host"),
            (|c| c.name = String::new(), "name"),
            (|c| c.user = String::new(), "user"),
            (|c| c.password = Password::new("p@ss"), "password may only contain"),
            (|c| c.max_connections = 0, "max_connections"),
            (|c| c.acquire_timeout_ms = 0, "acquire_timeout_ms"),
            (|c| c.connect_retry_initial_ms = 0, "connect_retry_initial_ms"),
            (|c| c.connect_retry_max_ms = 1, "connect_retry_max_ms"),
            (|c| c.health_check_interval_ms = 0, "health_check_interval_ms"),
        ];
        for (mutate, needle) in cases {
            let mut cfg = mysql();
            mutate(&mut cfg);
            let err = cfg.validate().unwrap_err();
            assert!(err.contains(needle), "expected \"{needle}\" in \"{err}\"");
        }
        for host in ["db.internal", "203.0.113.12", "::1", "kunlun-mysql"] {
            let mut cfg = mysql();
            cfg.host = host.into();
            cfg.validate().unwrap();
        }
    }

    #[test]
    fn password_is_never_printed() {
        let cfg = DatabaseConfig {
            password: Password::new("s3cr3t-value"),
            ..DatabaseConfig::default()
        };
        let text = format!("{cfg:?}");
        assert!(!text.contains("s3cr3t-value"), "{text}");
        assert!(text.contains("\"***\""), "{text}");
        assert_eq!(format!("{:?}", Password::default()), "\"\"");
    }
}
