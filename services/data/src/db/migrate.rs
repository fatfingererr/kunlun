//! Schema migrations: one embedded migrator per backend.
//!
//! `migrations/mysql/NNNN_<name>.sql` and `migrations/sqlite/NNNN_<name>.sql` exist in pairs with
//! the same version numbers; the binary embeds both directories and runs the one that matches the
//! backend. sqlx records each applied version with a checksum in `_sqlx_migrations`, so an applied
//! file must never be edited: a schema change is always a new version.
//!
//! [`prepare`] runs at startup and after every reconnect:
//!
//! | `run_migrations` | Database state | Result |
//! |---|---|---|
//! | `true` | versions missing | applied, then [`MigrationStatus::is_current`] |
//! | `false` | every version applied with matching checksums | current |
//! | `false` | versions missing or no `_sqlx_migrations` | [`MigrationError::Failed`] |
//! | either | a checksum differs, an applied version is unknown to this binary, or a version is marked failed (dirty) | [`MigrationError::Failed`] |
//! | either | the connection drops midway | [`MigrationError::Unavailable`]; retried after reconnecting |
//!
//! [`MigrationError::Failed`] stops the service with exit code 6. The comparison itself is
//! `kunlun_db::migrate`; this module holds kunlun-data's migrations ([`schema`]).

use std::sync::{Arc, LazyLock};

use sqlx::migrate::Migrator;
use sqlx::AnyPool;

pub use kunlun_db::migrate::{MigrationError, MigrationStatus, Schema};

use crate::config::DbBackend;
use crate::db::KUNLUN_DB;

/// Table in which sqlx records applied migrations.
pub const MIGRATIONS_TABLE: &str = "_sqlx_migrations";

static MYSQL: Migrator = sqlx::migrate!("./migrations/mysql");
static SQLITE: Migrator = sqlx::migrate!("./migrations/sqlite");

static SCHEMA: LazyLock<Arc<Schema>> =
    LazyLock::new(|| Arc::new(Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &MYSQL, &SQLITE)));

/// Embedded migrator of `backend`.
pub fn migrator(backend: DbBackend) -> &'static Migrator {
    match backend {
        DbBackend::MySql => &MYSQL,
        DbBackend::Sqlite => &SQLITE,
    }
}

/// kunlun-data's migrations, recorded in [`MIGRATIONS_TABLE`].
pub fn schema() -> Arc<Schema> {
    SCHEMA.clone()
}

/// Bring the schema to the embedded version (or, with `run = false`, only verify it).
pub async fn prepare(pool: &AnyPool, backend: DbBackend, run: bool) -> Result<MigrationStatus, MigrationError> {
    kunlun_db::migrate::prepare(pool, backend, &SCHEMA, run).await
}

/// Compare the applied migrations with the embedded ones without changing anything.
pub async fn status(pool: &AnyPool, backend: DbBackend) -> Result<MigrationStatus, MigrationError> {
    kunlun_db::migrate::status(pool, backend, &SCHEMA).await
}

#[cfg(test)]
mod tests {
    use sqlx::migrate::{Migration, MigrationType};
    use sqlx::{AssertSqlSafe, SqlSafeStr};

    use super::*;
    use crate::db::dialect::dialect_for;
    use crate::db::pool::DbPool;
    use crate::db::{DbTarget, SqliteLocation};

    async fn memory_pool(name: &str) -> AnyPool {
        let target = DbTarget::sqlite(SqliteLocation::Memory(format!("migrate-{name}"))).unwrap();
        DbPool::open(&target, &crate::config::DatabaseConfig::default())
            .await
            .unwrap()
            .pool()
            .clone()
    }

    fn versions(m: &Migrator) -> Vec<(i64, String)> {
        m.iter()
            .filter(|m| m.migration_type.is_up_migration())
            .map(|m| (m.version, m.description.to_string()))
            .collect()
    }

    #[test]
    fn both_backends_embed_the_same_versions() {
        let mysql = versions(migrator(DbBackend::MySql));
        let sqlite = versions(migrator(DbBackend::Sqlite));
        assert!(!mysql.is_empty());
        assert_eq!(
            mysql, sqlite,
            "migrations/mysql and migrations/sqlite must pair up by version and name"
        );
        assert_eq!(mysql[0], (1, "log audit".to_string()));
        assert_eq!(mysql[1], (2, "position".to_string()));
        assert_eq!(mysql[2], (3, "position target".to_string()));
        assert_eq!(mysql[3], (4, "position intraday".to_string()));
        assert_eq!(mysql[4], (5, "position round".to_string()));
        assert_eq!(mysql[5], (6, "position drawdown".to_string()));
        assert_eq!(mysql[6], (7, "position day summary".to_string()));
        assert_eq!(mysql.len(), 7);
        // The schema records them in the table kunlun-data has always used.
        assert_eq!(schema().table(), "_sqlx_migrations");
        assert_eq!(versions(schema().migrator(DbBackend::MySql)), mysql);
    }

    #[test]
    fn migration_directories_hold_matching_files() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let names = |dir: &str| {
            let mut v: Vec<String> = std::fs::read_dir(root.join(dir))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        assert_eq!(names("mysql"), names("sqlite"));
    }

    #[tokio::test]
    async fn migrations_apply_on_sqlite_and_are_idempotent() {
        let pool = memory_pool("apply").await;
        let before = status(&pool, DbBackend::Sqlite).await.unwrap();
        assert!(!before.table_present);
        assert_eq!(before.pending, before.expected);
        assert_eq!(
            before.summary(),
            "uninitialized version=- expected=7 applied=0/7 pending=1,2,3,4,5,6,7"
        );

        let status = prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        assert!(status.is_current(), "{}", status.summary());
        assert_eq!(status.applied_version(), status.expected_version());
        assert_eq!(status.summary(), "current version=7 expected=7 applied=7/7");
        // Running again changes nothing.
        assert_eq!(prepare(&pool, DbBackend::Sqlite, true).await.unwrap(), status);
        assert_eq!(prepare(&pool, DbBackend::Sqlite, false).await.unwrap(), status);

        for table in ["log_event", "audit_event", MIGRATIONS_TABLE]
            .into_iter()
            .chain(crate::store::position::TABLES)
        {
            let n: i64 = sqlx::query_scalar(dialect_for(DbBackend::Sqlite).table_exists_sql())
                .bind(table)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(n, 1, "{table}");
        }
    }

    #[tokio::test]
    async fn a_database_at_version_2_takes_the_target_table() {
        let pool = memory_pool("upgrade").await;
        // The schema as the release before the target events left it.
        let older = Migrator::with_migrations(
            migrator(DbBackend::Sqlite)
                .iter()
                .filter(|m| m.version <= 2)
                .cloned()
                .collect(),
        );
        let older = Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &older, &older);
        assert!(kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &older, true)
            .await
            .unwrap()
            .is_current());
        let table_exists = || async {
            let n: i64 = sqlx::query_scalar(dialect_for(DbBackend::Sqlite).table_exists_sql())
                .bind(crate::store::position::TARGET_EVENT_TABLE)
                .fetch_one(&pool)
                .await
                .unwrap();
            n == 1
        };
        assert!(!table_exists().await);

        let before = status(&pool, DbBackend::Sqlite).await.unwrap();
        assert_eq!(before.pending, vec![3, 4, 5, 6, 7]);
        match prepare(&pool, DbBackend::Sqlite, false).await {
            Err(MigrationError::Failed(reason)) => assert!(reason.contains("pending=3"), "{reason}"),
            other => panic!("verify-only must refuse a missing version: {other:?}"),
        }
        let after = prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        assert_eq!(after.summary(), "current version=7 expected=7 applied=7/7");
        assert!(table_exists().await);
        // Applied again, nothing changes.
        assert_eq!(prepare(&pool, DbBackend::Sqlite, true).await.unwrap(), after);
    }

    #[tokio::test]
    async fn a_database_at_version_4_takes_the_round_columns_null_on_its_rows() {
        let pool = memory_pool("round").await;
        // The schema as the release before the rounds left it, with one symbol row and one sample.
        let older = Migrator::with_migrations(
            migrator(DbBackend::Sqlite)
                .iter()
                .filter(|m| m.version <= 4)
                .cloned()
                .collect(),
        );
        let older = Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &older, &older);
        assert!(kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &older, true)
            .await
            .unwrap()
            .is_current());
        let figures = "mark_kind, carry, trading, day_pnl, fee, tax, day_net, realized, unrealized, cum_realized, cum_fee, cum_tax, version";
        let values = "1, '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', 7";
        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO position_pnl (trading_day, market, level, node_key, ccy, qty, avg_cost, {figures}, updated_us) \
             VALUES (20261030, 2, 3, 'S|A0010000001|600519|0', 'CNY', 100, '1701.7', {values}, 1);\n\
             INSERT INTO position_pnl_history (trading_day, market, level, node_key, ccy, as_of_us, {figures}) \
             VALUES (20261030, 2, 3, 'S|A0010000001|600519|0', 'CNY', 60, {values});"
        )))
            .execute(&pool).await
            .unwrap();
        assert_eq!(status(&pool, DbBackend::Sqlite).await.unwrap().pending, vec![5, 6, 7]);

        let after = prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        assert_eq!(after.summary(), "current version=7 expected=7 applied=7/7");
        let round = "round_since_day, lc, lc_qty, lc_amt, lc_fee, lc_tax, ended_lc, ended_qty";
        for table in ["position_pnl", "position_pnl_history"] {
            let nulls: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE COALESCE({round}) IS NULL AND CAST(day_net AS CHAR) = '0'"
            )))
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(nulls, 1, "{table}: the stored row keeps its figures and has no round");
        }
    }

    /// The embedded migrations up to `version`, as a binary of that schema carries them.
    fn up_to(version: i64) -> Migrator {
        Migrator::with_migrations(
            migrator(DbBackend::Sqlite)
                .iter()
                .filter(|m| m.version <= version)
                .cloned()
                .collect(),
        )
    }

    #[tokio::test]
    async fn a_database_at_version_5_takes_the_drawdown_columns_null_on_its_rows() {
        let pool = memory_pool("drawdown").await;
        // The schema as the release before the drawdowns left it, with one symbol row (and its
        // round) and one sample.
        let older = up_to(5);
        let older = Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &older, &older);
        assert!(kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &older, true)
            .await
            .unwrap()
            .is_current());
        let figures = "mark_kind, carry, trading, day_pnl, fee, tax, day_net, realized, unrealized, cum_realized, cum_fee, cum_tax, version, round_since_day, lc_qty";
        let values = "1, '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', 7, 20261030, 0";
        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO position_pnl (trading_day, market, level, node_key, ccy, qty, avg_cost, {figures}, updated_us) \
             VALUES (20261030, 2, 3, 'S|A0010000001|600519|0', 'CNY', 100, '1701.7', {values}, 1);\n\
             INSERT INTO position_pnl_history (trading_day, market, level, node_key, ccy, as_of_us, {figures}) \
             VALUES (20261030, 2, 3, 'S|A0010000001|600519|0', 'CNY', 60, {values});"
        )))
            .execute(&pool).await
            .unwrap();
        assert_eq!(status(&pool, DbBackend::Sqlite).await.unwrap().pending, vec![6, 7]);

        let after = prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        assert_eq!(after.summary(), "current version=7 expected=7 applied=7/7");
        let drawdown = "dd_since_day, dd_base, dd_peak, mdd, mdd_capital, ended_mdd, ended_round_pnl";
        for table in ["position_pnl", "position_pnl_history"] {
            let nulls: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE COALESCE({drawdown}) IS NULL AND round_since_day = 20261030 AND CAST(day_net AS CHAR) = '0'"
            )))
                .fetch_one(&pool).await
                .unwrap();
            assert_eq!(
                nulls, 1,
                "{table}: the stored row keeps its figures and its round and has no drawdown"
            );
        }

        // A kunlun-data of the schema before the drawdowns refuses the database (exit code 6).
        let status = kunlun_db::migrate::status(&pool, DbBackend::Sqlite, &older)
            .await
            .unwrap();
        assert_eq!(status.unknown, vec![6, 7]);
        for (run, says) in [(true, "newer than kunlun-data"), (false, "unknown=6")] {
            match kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &older, run).await {
                Err(MigrationError::Failed(reason)) => assert!(reason.contains(says), "{reason}"),
                other => panic!("an older kunlun-data must refuse version 6: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_database_at_version_6_takes_the_day_summary_columns_null_on_its_rows() {
        let pool = memory_pool("day-summary").await;
        // The schema as the release before the day summaries left it, with one fund row (and its
        // drawdown) and one sample.
        let older = up_to(6);
        let older = Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &older, &older);
        assert!(kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &older, true)
            .await
            .unwrap()
            .is_current());
        let figures = "mark_kind, carry, trading, day_pnl, fee, tax, day_net, realized, unrealized, cum_realized, cum_fee, cum_tax, accounts, version, dd_since_day, mdd";
        let values = "0, '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', 2, 7, 20261105, '920263.61'";
        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO position_pnl (trading_day, market, level, node_key, ccy, fund, {figures}, is_final, updated_us) \
             VALUES (20261124, 2, 1, 'F|A001', 'CNY', 'A001', {values}, 1, 1);\n\
             INSERT INTO position_pnl_history (trading_day, market, level, node_key, ccy, fund, as_of_us, {figures}) \
             VALUES (20261124, 2, 1, 'F|A001', 'CNY', 'A001', 60, {values});"
        )))
            .execute(&pool).await
            .unwrap();
        assert_eq!(status(&pool, DbBackend::Sqlite).await.unwrap().pending, vec![7]);

        let after = prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        assert_eq!(after.summary(), "current version=7 expected=7 applied=7/7");
        let summary = "market_value, cash_transfers, cash_flows, cash, intraday_realized, intraday_unrealized, intraday_partial, session_open";
        for table in ["position_pnl", "position_pnl_history"] {
            let nulls: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE COALESCE({summary}) IS NULL AND dd_since_day = 20261105 AND CAST(mdd AS CHAR) = '920263.61'"
            )))
                .fetch_one(&pool).await
                .unwrap();
            assert_eq!(
                nulls, 1,
                "{table}: the stored row keeps its figures and its drawdown and has no day summary"
            );
        }

        // A kunlun-data of the schema before the day summaries refuses the database (exit code 6).
        let status = kunlun_db::migrate::status(&pool, DbBackend::Sqlite, &older)
            .await
            .unwrap();
        assert_eq!(status.unknown, vec![7]);
        for (run, says) in [(true, "newer than kunlun-data"), (false, "unknown=7")] {
            match kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &older, run).await {
                Err(MigrationError::Failed(reason)) => assert!(reason.contains(says), "{reason}"),
                other => panic!("an older kunlun-data must refuse version 7: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn schema_supports_the_dialect_statements() {
        let pool = memory_pool("dialect").await;
        prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        let d = dialect_for(DbBackend::Sqlite);
        let insert = format!(
            "{} INTO log_event (boot_id, seq, ts_us, received_us, service, source, level, text) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            d.insert_ignore()
        );
        for (seq, ts) in [(1_i64, 100_i64), (2, 200), (1, 300)] {
            sqlx::query(AssertSqlSafe(insert.clone()))
                .bind(7_i64)
                .bind(seq)
                .bind(ts)
                .bind(ts)
                .bind("account")
                .bind("account_order")
                .bind(2_i16)
                .bind("text")
                .execute(&pool)
                .await
                .unwrap();
        }
        // The duplicate (boot_id, seq) was skipped.
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
        let purged = sqlx::query(AssertSqlSafe(d.purge_sql("log_event")))
            .bind(150_i64)
            .bind(10_i64)
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected();
        assert_eq!(purged, 1);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn verify_only_requires_applied_migrations() {
        let pool = memory_pool("verify").await;
        match prepare(&pool, DbBackend::Sqlite, false).await {
            Err(MigrationError::Failed(reason)) => {
                assert!(reason.starts_with("_sqlx_migrations does not exist"), "{reason}")
            }
            other => panic!("unexpected {other:?}"),
        }
        prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        assert!(prepare(&pool, DbBackend::Sqlite, false).await.unwrap().is_current());
    }

    /// The embedded migrations with version 1 edited.
    fn changed_migrator() -> Migrator {
        let sql = "CREATE TABLE IF NOT EXISTS log_event (id INTEGER PRIMARY KEY);";
        let mut migrations = vec![Migration::new(
            1,
            "log audit".into(),
            MigrationType::Simple,
            AssertSqlSafe(sql).into_sql_str(),
            false,
        )];
        migrations.extend(migrator(DbBackend::Sqlite).iter().filter(|m| m.version > 1).cloned());
        Migrator::with_migrations(migrations)
    }

    #[tokio::test]
    async fn edited_migration_is_detected() {
        let pool = memory_pool("edited").await;
        prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        let edited = changed_migrator();
        let edited = Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &edited, &edited);
        let status = kunlun_db::migrate::status(&pool, DbBackend::Sqlite, &edited)
            .await
            .unwrap();
        assert_eq!(status.modified, vec![1]);
        assert!(status.is_broken());
        assert!(!status.is_current());
        for run in [true, false] {
            match kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &edited, run).await {
                Err(MigrationError::Failed(reason)) => assert!(reason.contains("1"), "{reason}"),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn newer_schema_is_detected() {
        let pool = memory_pool("newer").await;
        prepare(&pool, DbBackend::Sqlite, true).await.unwrap();
        let empty = Migrator::with_migrations(Vec::new());
        let empty = Schema::new(&KUNLUN_DB, MIGRATIONS_TABLE, &empty, &empty);
        let status = kunlun_db::migrate::status(&pool, DbBackend::Sqlite, &empty)
            .await
            .unwrap();
        assert_eq!(status.unknown, vec![1, 2, 3, 4, 5, 6, 7]);
        match kunlun_db::migrate::prepare(&pool, DbBackend::Sqlite, &empty, true).await {
            Err(MigrationError::Failed(reason)) => assert!(reason.contains("newer than kunlun-data"), "{reason}"),
            other => panic!("unexpected {other:?}"),
        }
    }
}
