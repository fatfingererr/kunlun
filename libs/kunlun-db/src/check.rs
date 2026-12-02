//! `db-check`: connect once and print what the owning service would see.
//!
//! The check uses the same connection settings as the service (including the SQLite
//! per-connection settings) but never creates a database file. It prints one `name: value` line
//! per item and exits with code 0 when the service could run against the database, or 6 when it
//! could not connect or the schema is unusable (see [`crate::migrate`]).
//!
//! | Backend | Items |
//! |---|---|
//! | MySQL | server version, `character_set_server`, `collation_server`, global and session `time_zone`, `require_secure_transport`, TLS version and cipher of this connection, migration status |
//! | SQLite | library version, `journal_mode`, `synchronous`, `auto_vacuum`, `busy_timeout`, `encoding`, page size and count, file size, migration status |

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use sqlx::{AnyPool, Row};

use crate::config::{DatabaseConfig, DbBackend};
use crate::migrate::{self, MigrationStatus, Schema};
use crate::pool::DbPool;
use crate::target::{DbTarget, SqliteLocation};

/// Result of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbCheckReport {
    /// `(name, value)` lines in output order.
    pub items: Vec<(String, String)>,
    /// Whether the service could run against this database.
    pub ok: bool,
}

impl DbCheckReport {
    /// Add a line.
    pub fn push(&mut self, name: &str, value: impl Into<String>) {
        self.items.push((name.to_string(), value.into()));
    }

    /// Value of an item.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.items.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Text with aligned values.
    pub fn render(&self) -> String {
        let width = self.items.iter().map(|(n, _)| n.len()).max().unwrap_or(0) + 1;
        let mut out = String::new();
        for (name, value) in &self.items {
            let _ = writeln!(out, "{:<width$} {value}", format!("{name}:"), width = width);
        }
        out
    }

    /// Process exit code: 0 when the service could run, 6 otherwise.
    pub fn exit_code(&self) -> i32 {
        if self.ok {
            0
        } else {
            6
        }
    }
}

/// Connect to `cfg` once and collect the report against the migrations of `schema`.
pub async fn run(cfg: &DatabaseConfig, schema: &Schema) -> DbCheckReport {
    match DbTarget::from_config(cfg) {
        Ok(target) => run_with(&target.with_names(schema.names()), cfg, schema).await,
        Err(e) => {
            let mut report = DbCheckReport {
                items: Vec::new(),
                ok: false,
            };
            report.push("backend", cfg.backend.as_str());
            report.push(
                "connect",
                format!("failed: {}", e.describe_for(cfg.backend, schema.names())),
            );
            report
        }
    }
}

/// Connect to `target` once and collect the report; `cfg` supplies timeouts and
/// `run_migrations`, `schema` the migrations the service expects.
pub async fn run_with(target: &DbTarget, cfg: &DatabaseConfig, schema: &Schema) -> DbCheckReport {
    let mut report = DbCheckReport {
        items: Vec::new(),
        ok: false,
    };
    report.push("backend", target.backend().as_str());
    report.push("target", target.redacted());

    let started = Instant::now();
    let db = match DbPool::open_existing(target, cfg).await {
        Ok(db) => db,
        Err(e) => {
            report.push("connect", format!("failed: {}", target.describe(&e)));
            return report;
        }
    };
    report.push("connect", format!("ok ({} ms)", started.elapsed().as_millis()));

    let facts = match target.backend() {
        DbBackend::MySql => mysql_facts(db.pool()).await,
        DbBackend::Sqlite => sqlite_facts(db.pool(), target).await,
    };
    match facts {
        Ok(items) => {
            for (name, value) in items {
                report.push(name, value);
            }
        }
        Err(e) => report.push("server", format!("query failed: {e}")),
    }

    match migrate::status(db.pool(), target.backend(), schema).await {
        Ok(status) => {
            report.ok = migrations_usable(&status, cfg.run_migrations);
            let note = if status.is_current() {
                ""
            } else if report.ok {
                " (applied at the next start)"
            } else if status.is_broken() {
                " (the service will refuse to start)"
            } else {
                " (run_migrations = false: the service will refuse to start)"
            };
            report.push("migrations", format!("{}{note}", status.summary()));
        }
        Err(e) => report.push("migrations", format!("check failed: {e}")),
    }
    db.close().await;
    report
}

/// Whether the service would start with this migration state.
pub fn migrations_usable(status: &MigrationStatus, run_migrations: bool) -> bool {
    status.is_current() || (run_migrations && !status.is_broken())
}

async fn mysql_facts(pool: &AnyPool) -> Result<Vec<(&'static str, String)>, sqlx::Error> {
    let mut items = Vec::new();
    let row = sqlx::raw_sql(
        "SELECT CAST(VERSION() AS CHAR), CAST(@@global.character_set_server AS CHAR), CAST(@@global.collation_server AS CHAR), \
         CAST(@@global.time_zone AS CHAR), CAST(@@session.time_zone AS CHAR), CAST(@@global.require_secure_transport AS CHAR)"
    ).fetch_one(pool).await?;
    let text = |i: usize| {
        row.try_get::<Option<String>, _>(i)
            .ok()
            .flatten()
            .unwrap_or_else(|| "-".into())
    };
    items.push(("server_version", text(0)));
    items.push(("character_set_server", text(1)));
    items.push(("collation_server", text(2)));
    items.push(("time_zone", format!("{} (session {})", text(3), text(4))));
    items.push(("require_secure_transport", text(5)));

    let rows = sqlx::raw_sql("SHOW SESSION STATUS WHERE Variable_name IN ('Ssl_version', 'Ssl_cipher')")
        .fetch_all(pool)
        .await?;
    let mut version = String::new();
    let mut cipher = String::new();
    for r in &rows {
        let name: String = r.try_get(0)?;
        let value: String = r.try_get::<Option<String>, _>(1)?.unwrap_or_default();
        match name.as_str() {
            "Ssl_version" => version = value,
            "Ssl_cipher" => cipher = value,
            _ => {}
        }
    }
    items.push((
        "tls",
        if cipher.is_empty() {
            "none (connection is not encrypted)".to_string()
        } else {
            format!("{version} {cipher}")
        },
    ));
    Ok(items)
}

async fn sqlite_facts(pool: &AnyPool, target: &DbTarget) -> Result<Vec<(&'static str, String)>, sqlx::Error> {
    let mut items = Vec::new();
    let version: String = sqlx::query_scalar("SELECT sqlite_version()").fetch_one(pool).await?;
    items.push(("sqlite_version", version));
    let pragmas: [(&'static str, &'static str); 7] = [
        ("journal_mode", "PRAGMA journal_mode"),
        ("synchronous", "PRAGMA synchronous"),
        ("auto_vacuum", "PRAGMA auto_vacuum"),
        ("busy_timeout_ms", "PRAGMA busy_timeout"),
        ("encoding", "PRAGMA encoding"),
        ("page_size", "PRAGMA page_size"),
        ("page_count", "PRAGMA page_count"),
    ];
    for (name, sql) in pragmas {
        let row = sqlx::raw_sql(sql).fetch_one(pool).await?;
        let value = match row.try_get::<String, _>(0) {
            Ok(s) => s,
            Err(_) => row.try_get::<i64, _>(0)?.to_string(),
        };
        items.push((name, describe_pragma(name, &value)));
    }
    if let Some(SqliteLocation::File(path)) = target.sqlite_location() {
        let size = std::fs::metadata(path)
            .map(|m| m.len().to_string())
            .unwrap_or_else(|_| "-".into());
        items.push(("file", format!("{} ({size} bytes)", path.display())));
    }
    Ok(items)
}

fn describe_pragma(name: &str, value: &str) -> String {
    let label = match (name, value) {
        ("synchronous", "0") => "OFF",
        ("synchronous", "1") => "NORMAL",
        ("synchronous", "2") => "FULL",
        ("synchronous", "3") => "EXTRA",
        ("auto_vacuum", "0") => "none",
        ("auto_vacuum", "1") => "full",
        ("auto_vacuum", "2") => "incremental",
        _ => {
            return value.to_string();
        }
    };
    format!("{label} ({value})")
}

/// Upper bound for the whole check, on top of the connect timeout.
pub fn overall_timeout(cfg: &DatabaseConfig) -> Duration {
    cfg.acquire_timeout() * 4 + Duration::from_secs(5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Password;
    use crate::migrate::tests::test_schema;

    #[test]
    fn report_renders_aligned_lines() {
        let mut r = DbCheckReport {
            items: Vec::new(),
            ok: true,
        };
        r.push("backend", "sqlite");
        r.push("journal_mode", "wal");
        assert_eq!(r.render(), "backend:      sqlite\njournal_mode: wal\n");
        assert_eq!(r.get("journal_mode"), Some("wal"));
        assert_eq!(r.exit_code(), 0);
        r.ok = false;
        assert_eq!(r.exit_code(), 6);
    }

    #[test]
    fn pragma_values_are_labelled() {
        assert_eq!(describe_pragma("synchronous", "1"), "NORMAL (1)");
        assert_eq!(describe_pragma("auto_vacuum", "2"), "incremental (2)");
        assert_eq!(describe_pragma("journal_mode", "wal"), "wal");
    }

    #[test]
    fn migration_states_decide_the_exit_code() {
        let current = MigrationStatus {
            table_present: true,
            expected: vec![1],
            applied: vec![1],
            ..MigrationStatus::default()
        };
        let fresh = MigrationStatus {
            table_present: false,
            expected: vec![1],
            pending: vec![1],
            ..MigrationStatus::default()
        };
        let edited = MigrationStatus {
            modified: vec![1],
            ..current.clone()
        };
        assert!(migrations_usable(&current, false));
        assert!(migrations_usable(&fresh, true));
        assert!(!migrations_usable(&fresh, false));
        assert!(!migrations_usable(&edited, true));
    }

    #[tokio::test]
    async fn sqlite_check_reports_settings_and_the_owners_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: dir.path().join("c.sqlite3"),
            ..DatabaseConfig::default()
        };
        let schema = test_schema("_c_migrations");
        let missing = run(&cfg, &schema).await;
        assert!(!missing.ok);
        assert!(
            missing.get("connect").unwrap().contains("start kunlun-test once"),
            "{}",
            missing.render()
        );
        assert!(!cfg.sqlite_path.exists());

        let target = DbTarget::from_config(&cfg).unwrap();
        let db = DbPool::open(&target, &cfg).await.unwrap();
        let fresh = run(&cfg, &schema).await;
        assert!(fresh.ok, "{}", fresh.render());
        assert!(
            fresh.get("migrations").unwrap().starts_with("uninitialized"),
            "{}",
            fresh.render()
        );
        migrate::prepare(db.pool(), DbBackend::Sqlite, &schema, true)
            .await
            .unwrap();
        db.close().await;

        let report = run(&cfg, &schema).await;
        assert!(report.ok, "{}", report.render());
        assert_eq!(report.get("journal_mode"), Some("wal"));
        assert_eq!(
            report.get("migrations"),
            Some("current version=2 expected=2 applied=2/2")
        );
    }

    #[tokio::test]
    async fn unreachable_mysql_fails_the_check() {
        let cfg = DatabaseConfig {
            password: Password::new("secret-value"),
            port: 1,
            acquire_timeout_ms: 1_000,
            ..DatabaseConfig::default()
        };
        let report = run(&cfg, &test_schema("_m")).await;
        assert!(!report.ok);
        assert_eq!(report.exit_code(), 6);
        assert!(
            report.get("connect").unwrap().starts_with("failed: "),
            "{}",
            report.render()
        );
        assert!(
            report.get("connect").unwrap().contains("KUNLUN_TEST_DB_HOST"),
            "{}",
            report.render()
        );
        assert!(!report.render().contains("secret-value"));
        assert!(report.get("target").unwrap().contains(":***@"));
    }
}
