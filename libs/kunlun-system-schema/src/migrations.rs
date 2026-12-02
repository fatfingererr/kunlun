//! The migrations of `kunlun_system` (feature `db`): `migrations/mysql/NNNN_<name>.sql` and
//! `migrations/sqlite/NNNN_<name>.sql` in pairs with the same version numbers, embedded into the
//! binary and recorded in [`MIGRATIONS_TABLE`](crate::MIGRATIONS_TABLE).
//!
//! The same migrations create the NAS database, the data service's SQLite buffer and the local
//! SQLite primary of a data service without MySQL, so a buffered row has exactly the columns of
//! the NAS row it is replayed into. An applied file is never edited: a schema change gets the next
//! version number, and [`SCHEMA_VERSION`](crate::SCHEMA_VERSION) follows the newest one.

use std::sync::{Arc, LazyLock};

use kunlun_db::config::DbBackend;
use kunlun_db::migrate::Schema;
use kunlun_db::SYSTEM_DB;
use sqlx::migrate::Migrator;

use crate::MIGRATIONS_TABLE;

static MYSQL: Migrator = sqlx::migrate!("./migrations/mysql");
static SQLITE: Migrator = sqlx::migrate!("./migrations/sqlite");

static SCHEMA: LazyLock<Arc<Schema>> =
    LazyLock::new(|| Arc::new(Schema::new(&SYSTEM_DB, MIGRATIONS_TABLE, &MYSQL, &SQLITE)));

/// The migrations of `kunlun_system`, recorded in [`MIGRATIONS_TABLE`](crate::MIGRATIONS_TABLE).
pub fn schema() -> Arc<Schema> {
    SCHEMA.clone()
}

/// Embedded migrator of `backend`.
pub fn migrator(backend: DbBackend) -> &'static Migrator {
    match backend {
        DbBackend::MySql => &MYSQL,
        DbBackend::Sqlite => &SQLITE,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kunlun_db::config::DatabaseConfig;
    use kunlun_db::migrate;
    use kunlun_db::pool::DbPool;
    use kunlun_db::{DbTarget, SqliteLocation};
    use sqlx::Row;

    use super::*;
    use crate::catalog::{ColumnType, STORE_TABLES, TABLES};
    use crate::SCHEMA_VERSION;

    fn versions(m: &Migrator) -> Vec<(i64, String)> {
        m.iter()
            .filter(|m| m.migration_type.is_up_migration())
            .map(|m| (m.version, m.description.to_string()))
            .collect()
    }

    #[test]
    fn both_backends_have_the_same_versions_and_the_schema_version_is_the_newest() {
        assert_eq!(versions(&MYSQL), versions(&SQLITE));
        assert_eq!(MYSQL.iter().map(|m| m.version).max(), Some(i64::from(SCHEMA_VERSION)));
        let s = schema();
        assert_eq!(s.table(), "_system_migrations");
        assert_eq!(s.names().env, "KUNLUN_SYSTEM_DB");
        assert_eq!(migrator(DbBackend::Sqlite).iter().count(), SQLITE.iter().count());
    }

    /// A column definition of the MySQL migration text: name, nullable.
    fn mysql_column(line: &str) -> (String, bool) {
        let name = line.split_whitespace().next().unwrap().trim_matches('`').to_string();
        let code = line.split("--").next().unwrap();
        (name, !code.contains("NOT NULL"))
    }

    /// Columns of `table` in the MySQL migration text: name, nullable. Those of its `CREATE TABLE`
    /// and those its `ALTER TABLE … ADD COLUMN` statements add.
    fn mysql_columns(sql: &str, table: &str) -> BTreeMap<String, bool> {
        let start = sql
            .find(&format!("CREATE TABLE IF NOT EXISTS {table} ("))
            .unwrap_or_else(|| panic!("{table} missing in the MySQL migration"));
        let body = &sql[start..];
        let body = &body[..body.find(") ENGINE=").unwrap()];
        let mut cols: BTreeMap<String, bool> = body
            .lines()
            .skip(1)
            .map(str::trim)
            .filter(|l| {
                !l.is_empty()
                    && !l.starts_with("--")
                    && !l.starts_with("PRIMARY KEY")
                    && !l.starts_with("UNIQUE KEY")
                    && !l.starts_with("KEY ")
            })
            .map(mysql_column)
            .collect();
        let alter = format!("ALTER TABLE {table}");
        let mut rest = sql;
        while let Some(i) = rest.find(&alter) {
            let stmt = &rest[i + alter.len()..];
            let end = stmt.find(';').unwrap_or(stmt.len());
            if stmt.starts_with(char::is_whitespace) {
                for l in stmt[..end].lines().map(str::trim) {
                    if let Some(def) = l.strip_prefix("ADD COLUMN ") {
                        let (name, nullable) = mysql_column(def.trim_end_matches(','));
                        assert!(
                            cols.insert(name.clone(), nullable).is_none(),
                            "{table}.{name} added twice"
                        );
                    }
                }
            }
            rest = &stmt[end..];
        }
        cols
    }

    #[tokio::test]
    async fn the_migrations_create_the_catalog() {
        let target = DbTarget::sqlite(SqliteLocation::Memory("system-schema".into())).unwrap();
        let pool = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
        let status = migrate::prepare(pool.pool(), DbBackend::Sqlite, &schema(), true)
            .await
            .unwrap();
        assert!(status.is_current(), "{}", status.summary());
        let mysql: String = MYSQL.iter().map(|m| m.sql.as_ref().to_string()).collect();
        for t in TABLES {
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA table_info({})", t.name)))
                .fetch_all(pool.pool())
                .await
                .unwrap();
            let sqlite: BTreeMap<String, (String, bool, bool)> = rows
                .iter()
                .map(|r| {
                    let name: String = r.try_get(1).unwrap();
                    let ty: String = r.try_get(2).unwrap();
                    let notnull: i64 = r.try_get(3).unwrap();
                    let pk: i64 = r.try_get(5).unwrap();
                    (name, (ty, notnull == 0, pk > 0))
                })
                .collect();
            let my = mysql_columns(&mysql, t.name);
            assert_eq!(sqlite.len(), t.columns.len(), "{}: {:?}", t.name, sqlite.keys());
            assert_eq!(my.len(), t.columns.len(), "{}: {:?}", t.name, my.keys());
            for c in t.columns {
                let (ty, nullable, pk) = sqlite
                    .get(c.name)
                    .unwrap_or_else(|| panic!("{}.{} missing in SQLite", t.name, c.name));
                assert_eq!(*nullable, c.nullable, "{}.{} nullability in SQLite", t.name, c.name);
                assert_eq!(*pk, t.is_key(c.name), "{}.{} key in SQLite", t.name, c.name);
                let want = match c.ty {
                    ColumnType::Int | ColumnType::Bool => "INTEGER",
                    _ => "TEXT",
                };
                assert_eq!(ty, want, "{}.{} type in SQLite", t.name, c.name);
                assert_eq!(my.get(c.name), Some(&c.nullable), "{}.{} in MySQL", t.name, c.name);
            }
        }
        for t in STORE_TABLES {
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(t)
                .fetch_one(pool.pool())
                .await
                .unwrap();
            assert_eq!(n, 1, "{t}");
            assert!(!mysql_columns(&mysql, t).is_empty(), "{t} in MySQL");
        }
        let cost_basis: String = MYSQL
            .iter()
            .find(|m| m.version == 4)
            .map(|m| m.sql.as_ref().to_string())
            .unwrap();
        for col in ["basis_px", "transfer_pnl"] {
            let line = cost_basis
                .lines()
                .find(|l| l.trim_start().starts_with(&format!("ADD COLUMN {col} ")))
                .unwrap_or_else(|| panic!("{col} in MySQL"));
            assert!(
                line.contains("DECIMAL(38,10)") && line.contains("NULL") && !line.contains("NOT NULL"),
                "{line}"
            );
        }
        pool.close().await;
    }

    #[tokio::test]
    async fn a_store_at_version_3_takes_the_cost_basis_columns_null_on_its_rows() {
        let target = DbTarget::sqlite(SqliteLocation::Memory("system-schema-v3".into())).unwrap();
        let pool = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
        // A store at schema version 3 with one transaction and one event.
        let older = Migrator::with_migrations(SQLITE.iter().filter(|m| m.version <= 3).cloned().collect());
        let older = Schema::new(&SYSTEM_DB, MIGRATIONS_TABLE, &older, &older);
        assert!(migrate::prepare(pool.pool(), DbBackend::Sqlite, &older, true)
            .await
            .unwrap()
            .is_current());
        sqlx::raw_sql(
            "INSERT INTO ledger_txn (txn_uid, txn_seq, kind, zeroing, fund_code, from_holder, to_holder, asset_kind, market, symbol, req_qty, \
             actor_user_id, actor_username, actor_role, request_id, reason, write_set_uid, created_us) \
             VALUES ('01JD00000000000000000000T5', 5, 'allocate', 0, 'B001', 'B:B001', 'A:B0010000001', 'stock', 'cna', '600519', 1000, \
             2, 'mgr01', 'manager', 'r-5', '', '01JD00000000000000000000W3', 1);\n\
             INSERT INTO ledger_event (event_uid, event_seq, txn_uid, state_from, state_to, event_kind, source, write_set_uid, ts_us) \
             VALUES ('01JD00000000000000000000E9', 9, '01JD00000000000000000000T5', 'pending', 'effective', 'applied', 'position', \
             '01JD00000000000000000000W4', 2);\n\
             INSERT INTO ledger_txn_state (txn_uid, state, applied_qty, last_event_seq, updated_us) \
             VALUES ('01JD00000000000000000000T5', 'effective', 1000, 9, 2);"
        )
            .execute(pool.pool()).await
            .unwrap();
        assert_eq!(
            migrate::status(pool.pool(), DbBackend::Sqlite, &schema())
                .await
                .unwrap()
                .pending,
            vec![4]
        );

        let after = migrate::prepare(pool.pool(), DbBackend::Sqlite, &schema(), true)
            .await
            .unwrap();
        assert!(after.is_current(), "{}", after.summary());
        let basis: Option<String> = sqlx::query_scalar("SELECT basis_px FROM ledger_txn WHERE txn_seq = 5")
            .fetch_one(pool.pool())
            .await
            .unwrap();
        let pnl: Option<String> = sqlx::query_scalar("SELECT transfer_pnl FROM ledger_event WHERE event_seq = 9")
            .fetch_one(pool.pool())
            .await
            .unwrap();
        let state_pnl: Option<String> = sqlx::query_scalar(
            "SELECT transfer_pnl FROM ledger_txn_state WHERE txn_uid = '01JD00000000000000000000T5'",
        )
        .fetch_one(pool.pool())
        .await
        .unwrap();
        assert_eq!(
            (basis, pnl, state_pnl),
            (None, None, None),
            "the stored rows have none of them"
        );
        pool.close().await;
    }
}
