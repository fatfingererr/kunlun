//! `kunlun-data db-check`: connect once and print what the service would see.
//!
//! The check uses the same connection settings as the service (including the SQLite
//! per-connection settings) but never creates a database file. It prints one `name: value` line
//! per item and exits with code 0 when the service could run against the database, or 6 when it
//! could not connect or the schema is unusable (see [`crate::db::migrate`]).
//!
//! | Backend | Items |
//! |---|---|
//! | MySQL | server version, `character_set_server`, `collation_server`, global and session `time_zone`, `require_secure_transport`, TLS version and cipher of this connection, migration status |
//! | SQLite | library version, `journal_mode`, `synchronous`, `auto_vacuum`, `busy_timeout`, `encoding`, page size and count, file size, migration status |
//!
//! The report is `kunlun_db::check` against kunlun-data's migrations.

pub use kunlun_db::check::{migrations_usable, overall_timeout, DbCheckReport};

use crate::config::DatabaseConfig;
use crate::db::migrate;
use crate::db::DbTarget;

/// Connect to `[database]` once and collect the report.
pub async fn run(cfg: &DatabaseConfig) -> DbCheckReport {
    kunlun_db::check::run(cfg, &migrate::schema()).await
}

/// Connect to `target` once and collect the report; `cfg` supplies timeouts and
/// `run_migrations`.
pub async fn run_with(target: &DbTarget, cfg: &DatabaseConfig) -> DbCheckReport {
    kunlun_db::check::run_with(target, cfg, &migrate::schema()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DbBackend, Password};
    use crate::db::pool::DbPool;

    #[tokio::test]
    async fn sqlite_check_reports_settings_and_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: dir.path().join("c.sqlite3"),
            ..DatabaseConfig::default()
        };

        // Before the first start there is nothing to check, and nothing is created.
        let missing = run(&cfg).await;
        assert!(!missing.ok);
        assert!(
            missing
                .get("connect")
                .unwrap()
                .starts_with("failed: SQLite database file"),
            "{}",
            missing.render()
        );
        assert!(
            missing.get("connect").unwrap().contains("start kunlun-data once"),
            "{}",
            missing.render()
        );
        assert!(!cfg.sqlite_path.exists());

        let target = DbTarget::from_config(&cfg).unwrap();
        let db = DbPool::open(&target, &cfg).await.unwrap();
        let fresh = run(&cfg).await;
        assert!(fresh.ok, "{}", fresh.render());
        assert!(
            fresh.get("migrations").unwrap().starts_with("uninitialized"),
            "{}",
            fresh.render()
        );
        migrate::prepare(db.pool(), DbBackend::Sqlite, true).await.unwrap();
        db.close().await;

        let report = run(&cfg).await;
        assert!(report.ok, "{}", report.render());
        assert_eq!(report.exit_code(), 0);
        assert_eq!(report.get("backend"), Some("sqlite"));
        assert_eq!(report.get("journal_mode"), Some("wal"));
        assert_eq!(report.get("synchronous"), Some("NORMAL (1)"));
        assert_eq!(report.get("auto_vacuum"), Some("incremental (2)"));
        assert_eq!(report.get("busy_timeout_ms"), Some("5000"));
        assert_eq!(report.get("encoding"), Some("UTF-8"));
        assert!(report.get("sqlite_version").unwrap().starts_with('3'));
        assert_eq!(
            report.get("migrations"),
            Some("current version=7 expected=7 applied=7/7")
        );
        assert!(report.get("file").unwrap().contains("c.sqlite3"));
        assert_eq!(
            run_with(&target, &cfg).await.get("migrations"),
            report.get("migrations")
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
        let report = run(&cfg).await;
        assert!(!report.ok);
        assert_eq!(report.exit_code(), 6);
        assert_eq!(report.get("backend"), Some("mysql"));
        assert!(
            report.get("connect").unwrap().starts_with("failed: "),
            "{}",
            report.render()
        );
        assert!(
            report.get("connect").unwrap().contains("KUNLUN_DB_HOST"),
            "{}",
            report.render()
        );
        assert!(!report.render().contains("secret-value"));
        assert!(report.get("target").unwrap().contains(":***@"));
    }
}
