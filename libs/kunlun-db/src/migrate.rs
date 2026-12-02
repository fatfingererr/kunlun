//! Schema migrations: one embedded migrator per backend, recorded in the owner's bookkeeping
//! table.
//!
//! An owner keeps `migrations/mysql/NNNN_<name>.sql` and `migrations/sqlite/NNNN_<name>.sql` in
//! pairs with the same version numbers, embeds both directories with `sqlx::migrate!`, and
//! describes them with a [`Schema`]: the two migrators, the table in which sqlx records each
//! applied version with its checksum, and the owner's names for messages. An applied file must
//! never be edited: a schema change is always a new version.
//!
//! The bookkeeping table is per owner (`_sqlx_migrations` for kunlun-data, `_quote_migrations`
//! for kunlun-quote), so owners that share a database never see each other's versions as
//! unknown.
//!
//! [`prepare`] runs at startup and after every reconnect:
//!
//! | `run_migrations` | Database state | Result |
//! |---|---|---|
//! | `true` | versions missing | applied, then [`MigrationStatus::is_current`] |
//! | `false` | every version applied with matching checksums | current |
//! | `false` | versions missing or no bookkeeping table | [`MigrationError::Failed`] |
//! | either | a checksum differs, an applied version is unknown to this binary, or a version is marked failed (dirty) | [`MigrationError::Failed`] |
//! | either | the connection drops midway | [`MigrationError::Unavailable`]; retried after reconnecting |
//!
//! [`MigrationError::Failed`] stops the owning service with exit code 6.

use std::collections::BTreeMap;

use serde::Serialize;
use sqlx::migrate::{Migrate, MigrateError, Migrator};
use sqlx::AnyPool;

use crate::config::DbBackend;
use crate::dialect::dialect_for;
use crate::errors::is_connection_error;
use crate::target::DbNames;

/// The embedded migrations of one owner and the table that records them.
#[derive(Debug)]
pub struct Schema {
    names: &'static DbNames,
    table: String,
    mysql: Migrator,
    sqlite: Migrator,
}

impl Schema {
    /// The migrations `mysql` and `sqlite` of `names`, recorded in `table`.
    pub fn new(names: &'static DbNames, table: impl Into<String>, mysql: &Migrator, sqlite: &Migrator) -> Self {
        let table = table.into();
        let copy = |m: &Migrator| {
            let mut out = Migrator::with_migrations(m.iter().cloned().collect());
            out.dangerous_set_table_name(table.clone());
            out
        };
        Self {
            names,
            mysql: copy(mysql),
            sqlite: copy(sqlite),
            table,
        }
    }

    /// Migrator of `backend`.
    pub fn migrator(&self, backend: DbBackend) -> &Migrator {
        match backend {
            DbBackend::MySql => &self.mysql,
            DbBackend::Sqlite => &self.sqlite,
        }
    }

    /// Bookkeeping table.
    pub fn table(&self) -> &str {
        &self.table
    }

    /// Owner.
    pub fn names(&self) -> &'static DbNames {
        self.names
    }
}

/// Applied migrations compared with the embedded ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MigrationStatus {
    /// Whether the bookkeeping table exists.
    pub table_present: bool,
    /// Embedded versions, ascending.
    pub expected: Vec<i64>,
    /// Versions recorded as applied, ascending.
    pub applied: Vec<i64>,
    /// Embedded versions not applied yet.
    pub pending: Vec<i64>,
    /// Applied versions whose file changed since (checksum mismatch).
    pub modified: Vec<i64>,
    /// Applied versions this binary does not embed (the schema is newer than the binary).
    pub unknown: Vec<i64>,
    /// Version that failed midway, when there is one.
    pub dirty: Option<i64>,
}

impl MigrationStatus {
    /// Latest embedded version.
    pub fn expected_version(&self) -> Option<i64> {
        self.expected.last().copied()
    }

    /// Latest applied version.
    pub fn applied_version(&self) -> Option<i64> {
        self.applied.last().copied()
    }

    /// Every embedded migration applied unchanged, and nothing else.
    pub fn is_current(&self) -> bool {
        self.table_present
            && self.pending.is_empty()
            && self.modified.is_empty()
            && self.unknown.is_empty()
            && self.dirty.is_none()
    }

    /// Whether the schema is in a state that applying migrations cannot fix.
    pub fn is_broken(&self) -> bool {
        !self.modified.is_empty() || !self.unknown.is_empty() || self.dirty.is_some()
    }

    /// One-line summary, e.g. `current version=1 applied=1/1`.
    pub fn summary(&self) -> String {
        let version = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
        let state = if self.is_current() {
            "current"
        } else if self.is_broken() {
            "mismatch"
        } else if !self.table_present {
            "uninitialized"
        } else {
            "pending"
        };
        let mut out = format!(
            "{state} version={} expected={} applied={}/{}",
            version(self.applied_version()),
            version(self.expected_version()),
            self.applied.len(),
            self.expected.len()
        );
        for (label, list) in [
            ("pending", &self.pending),
            ("modified", &self.modified),
            ("unknown", &self.unknown),
        ] {
            if !list.is_empty() {
                out.push_str(&format!(" {label}={}", join(list)));
            }
        }
        if let Some(v) = self.dirty {
            out.push_str(&format!(" dirty={v}"));
        }
        out
    }
}

fn join(list: &[i64]) -> String {
    list.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

/// Migration outcome other than success.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MigrationError {
    /// The connection failed midway; retry after reconnecting.
    #[error("database unavailable during migration check: {0}")]
    Unavailable(String),
    /// The schema cannot be brought to the embedded version; the service must not run.
    #[error("{0}")]
    Failed(String),
}

impl MigrationError {
    fn from_sqlx(e: sqlx::Error, doing: &str) -> Self {
        if is_connection_error(&e) {
            MigrationError::Unavailable(format!("{doing}: {e}"))
        } else {
            MigrationError::Failed(format!("{doing}: {e}"))
        }
    }

    fn from_migrate(e: MigrateError, schema: &Schema) -> Self {
        match e {
            MigrateError::Execute(inner) if is_connection_error(&inner) => MigrationError::Unavailable(inner.to_string()),
            MigrateError::ExecuteMigration(inner, v) if is_connection_error(&inner) => {
                MigrationError::Unavailable(format!("migration {v}: {inner}"))
            }
            MigrateError::VersionMismatch(v) => {
                MigrationError::Failed(
                    format!("migration {v} was applied from a different file (checksum mismatch); applied migrations must never be edited")
                )
            }
            MigrateError::VersionMissing(v) => {
                MigrationError::Failed(
                    format!("migration {v} is applied in the database but unknown to this binary; the schema is newer than {}", schema.names.program)
                )
            }
            MigrateError::Dirty(v) => {
                MigrationError::Failed(format!("migration {v} failed midway; repair the schema, then delete its row from {}", schema.table))
            }
            other => MigrationError::Failed(other.to_string()),
        }
    }
}

/// Bring the schema of `pool` to the embedded version of `schema` (or, with `run = false`, only
/// verify it).
pub async fn prepare(
    pool: &AnyPool,
    backend: DbBackend,
    schema: &Schema,
    run: bool,
) -> Result<MigrationStatus, MigrationError> {
    if run {
        schema
            .migrator(backend)
            .run(pool)
            .await
            .map_err(|e| MigrationError::from_migrate(e, schema))?;
    }
    let status = status(pool, backend, schema).await?;
    if status.is_current() {
        return Ok(status);
    }
    let table = schema.table();
    let reason = if !status.table_present {
        format!("{table} does not exist; run the migrations once with run_migrations = true (a user with DDL rights)")
    } else if status.is_broken() {
        status.summary()
    } else {
        format!(
            "schema is behind: {}; run the migrations with run_migrations = true (a user with DDL rights)",
            status.summary()
        )
    };
    Err(MigrationError::Failed(reason))
}

/// Compare the migrations of `schema` applied in `pool` with the embedded ones without changing
/// anything.
pub async fn status(pool: &AnyPool, backend: DbBackend, schema: &Schema) -> Result<MigrationStatus, MigrationError> {
    let migrator = schema.migrator(backend);
    let table = schema.table();
    let expected: BTreeMap<i64, &[u8]> = migrator
        .iter()
        .filter(|m| m.migration_type.is_up_migration())
        .map(|m| (m.version, m.checksum.as_ref()))
        .collect();
    let mut status = MigrationStatus {
        expected: expected.keys().copied().collect(),
        ..MigrationStatus::default()
    };

    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| MigrationError::from_sqlx(e, "acquire connection"))?;
    let tables: i64 = sqlx::query_scalar(dialect_for(backend).table_exists_sql())
        .bind(table)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| MigrationError::from_sqlx(e, "look up the migrations table"))?;
    status.table_present = tables > 0;
    if !status.table_present {
        status.pending = status.expected.clone();
        return Ok(status);
    }

    status.dirty = conn
        .dirty_version(table)
        .await
        .map_err(|e| MigrationError::from_migrate(e, schema))?;
    let applied = conn
        .list_applied_migrations(table)
        .await
        .map_err(|e| MigrationError::from_migrate(e, schema))?;
    for m in &applied {
        match expected.get(&m.version) {
            Some(checksum) if *checksum == m.checksum.as_ref() => {}
            Some(_) => status.modified.push(m.version),
            None => status.unknown.push(m.version),
        }
    }
    status.applied = applied.iter().map(|m| m.version).collect();
    status.applied.sort_unstable();
    status.pending = status
        .expected
        .iter()
        .copied()
        .filter(|v| status.applied.binary_search(v).is_err())
        .collect();
    Ok(status)
}

#[cfg(test)]
pub(crate) mod tests {
    use sqlx::migrate::{Migration, MigrationType};
    use sqlx::{AssertSqlSafe, SqlSafeStr};

    use super::*;
    use crate::pool::DbPool;
    use crate::target::{DbTarget, SqliteLocation, KUNLUN_DB};
    use crate::DatabaseConfig;

    pub(crate) const OWNER: DbNames = DbNames {
        log: "test.db",
        env: "KUNLUN_TEST_DB",
        program: "kunlun-test",
    };

    fn migration(version: i64, name: &str, sql: &'static str) -> Migration {
        Migration::new(
            version,
            name.to_string().into(),
            MigrationType::Simple,
            AssertSqlSafe(sql).into_sql_str(),
            false,
        )
    }

    /// A schema of two versions (`alpha`, `beta`) recorded in `table`.
    pub(crate) fn test_schema(table: &str) -> Schema {
        let m = Migrator::with_migrations(vec![
            migration(
                1,
                "alpha",
                "CREATE TABLE IF NOT EXISTS alpha (id INTEGER PRIMARY KEY, ts_us BIGINT NOT NULL);",
            ),
            migration(2, "beta", "CREATE TABLE IF NOT EXISTS beta (k INTEGER PRIMARY KEY);"),
        ]);
        Schema::new(&OWNER, table, &m, &m)
    }

    pub(crate) async fn memory_pool(name: &str) -> AnyPool {
        let target = DbTarget::sqlite(SqliteLocation::Memory(format!("migrate-{name}"))).unwrap();
        DbPool::open(&target, &DatabaseConfig::default())
            .await
            .unwrap()
            .pool()
            .clone()
    }

    #[tokio::test]
    async fn migrations_apply_and_are_idempotent() {
        let pool = memory_pool("apply").await;
        let schema = test_schema("_test_migrations");
        let before = status(&pool, DbBackend::Sqlite, &schema).await.unwrap();
        assert!(!before.table_present);
        assert_eq!(
            before.summary(),
            "uninitialized version=- expected=2 applied=0/2 pending=1,2"
        );
        let now = prepare(&pool, DbBackend::Sqlite, &schema, true).await.unwrap();
        assert_eq!(now.summary(), "current version=2 expected=2 applied=2/2");
        assert_eq!(prepare(&pool, DbBackend::Sqlite, &schema, true).await.unwrap(), now);
        assert_eq!(prepare(&pool, DbBackend::Sqlite, &schema, false).await.unwrap(), now);
        assert_eq!(schema.table(), "_test_migrations");
        assert_eq!(schema.names().program, "kunlun-test");
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _test_migrations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[tokio::test]
    async fn owners_keep_apart_by_bookkeeping_table() {
        let pool = memory_pool("owners").await;
        let first = test_schema("_first_migrations");
        prepare(&pool, DbBackend::Sqlite, &first, true).await.unwrap();
        // A second owner with other versions in the same database.
        let other = Migrator::with_migrations(vec![migration(
            1,
            "gamma",
            "CREATE TABLE IF NOT EXISTS gamma (k INTEGER PRIMARY KEY);",
        )]);
        let second = Schema::new(&KUNLUN_DB, "_second_migrations", &other, &other);
        let s = prepare(&pool, DbBackend::Sqlite, &second, true).await.unwrap();
        assert_eq!(s.summary(), "current version=1 expected=1 applied=1/1");
        // Neither sees the other's versions.
        assert!(status(&pool, DbBackend::Sqlite, &first).await.unwrap().is_current());
        assert!(status(&pool, DbBackend::Sqlite, &second).await.unwrap().is_current());
    }

    #[tokio::test]
    async fn verify_only_requires_applied_migrations() {
        let pool = memory_pool("verify").await;
        let schema = test_schema("_verify_migrations");
        match prepare(&pool, DbBackend::Sqlite, &schema, false).await {
            Err(MigrationError::Failed(reason)) => {
                assert!(reason.starts_with("_verify_migrations does not exist"), "{reason}")
            }
            other => panic!("unexpected {other:?}"),
        }
        prepare(&pool, DbBackend::Sqlite, &schema, true).await.unwrap();
        assert!(prepare(&pool, DbBackend::Sqlite, &schema, false)
            .await
            .unwrap()
            .is_current());
    }

    #[tokio::test]
    async fn edited_and_newer_schemas_are_detected() {
        let pool = memory_pool("edited").await;
        prepare(&pool, DbBackend::Sqlite, &test_schema("_m"), true)
            .await
            .unwrap();
        let edited = Migrator::with_migrations(vec![
            migration(1, "alpha", "CREATE TABLE IF NOT EXISTS alpha (id INTEGER PRIMARY KEY);"),
            migration(2, "beta", "CREATE TABLE IF NOT EXISTS beta (k INTEGER PRIMARY KEY);"),
        ]);
        let edited = Schema::new(&OWNER, "_m", &edited, &edited);
        let s = status(&pool, DbBackend::Sqlite, &edited).await.unwrap();
        assert_eq!(s.modified, vec![1]);
        assert!(s.is_broken() && !s.is_current());
        for run in [true, false] {
            assert!(matches!(
                prepare(&pool, DbBackend::Sqlite, &edited, run).await,
                Err(MigrationError::Failed(_))
            ));
        }
        let empty = Migrator::with_migrations(Vec::new());
        let empty = Schema::new(&OWNER, "_m", &empty, &empty);
        let s = status(&pool, DbBackend::Sqlite, &empty).await.unwrap();
        assert_eq!(s.unknown, vec![1, 2]);
        assert!(matches!(
            prepare(&pool, DbBackend::Sqlite, &empty, true).await,
            Err(MigrationError::Failed(_))
        ));
    }

    #[test]
    fn migrate_errors_are_classified() {
        let schema = test_schema("_m");
        let f = |e| MigrationError::from_migrate(e, &schema);
        assert!(matches!(f(MigrateError::VersionMismatch(3)), MigrationError::Failed(m) if m.contains("checksum")));
        assert!(
            matches!(f(MigrateError::Dirty(2)), MigrationError::Failed(m) if m.ends_with("delete its row from _m"))
        );
        assert!(
            matches!(f(MigrateError::VersionMissing(9)), MigrationError::Failed(m) if m.ends_with("newer than kunlun-test"))
        );
        assert!(matches!(
            f(MigrateError::Execute(sqlx::Error::PoolTimedOut)),
            MigrationError::Unavailable(_)
        ));
        assert!(matches!(
            f(MigrateError::ExecuteMigration(
                sqlx::Error::Io(std::io::ErrorKind::BrokenPipe.into()),
                1
            )),
            MigrationError::Unavailable(_)
        ));
        assert!(matches!(
            f(MigrateError::Execute(sqlx::Error::RowNotFound)),
            MigrationError::Failed(_)
        ));
    }
}
