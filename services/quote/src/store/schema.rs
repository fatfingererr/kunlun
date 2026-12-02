//! The quote store's embedded migrations.
//!
//! | Version | Tables |
//! |---|---|
//! | 1 `quote_core` | `quote_subscription`, `quote_subscriber`, `quote_fetch_log`, `quote_subscription_tombstone` |
//! | 2 `quote_cna` | `quote_cna_bar` |
//! | 3 `quote_calendar` | `quote_calendar_fetch`, `quote_calendar_revision`, `quote_calendar_override` |
//! | 4 `quote_instrument` | `quote_instrument_day`, `quote_cna_instrument` (the daily instrument master; written to the primary only, see [`super::instruments`]) |
//!
//! They are recorded in `[database] migrations_table` (`_quote_migrations`), never in the
//! `_sqlx_migrations` table of kunlun-data, so the two services stay apart even in one database.
//! The local buffer file runs the same SQLite migrations.

use sqlx::migrate::Migrator;

use kunlun_db::migrate::Schema;
use kunlun_db::DbBackend;

use crate::config::QUOTE_DB;

static MYSQL: Migrator = sqlx::migrate!("./migrations/mysql");
static SQLITE: Migrator = sqlx::migrate!("./migrations/sqlite");

/// Embedded migrator of `backend`.
pub fn migrator(backend: DbBackend) -> &'static Migrator {
    match backend {
        DbBackend::MySql => &MYSQL,
        DbBackend::Sqlite => &SQLITE,
    }
}

/// The quote migrations recorded in `table`.
pub fn schema(table: &str) -> Schema {
    Schema::new(&QUOTE_DB, table, &MYSQL, &SQLITE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(m: &Migrator) -> Vec<(i64, String)> {
        m.iter()
            .filter(|m| m.migration_type.is_up_migration())
            .map(|m| (m.version, m.description.to_string()))
            .collect()
    }

    #[test]
    fn both_backends_embed_the_same_versions() {
        let mysql = versions(migrator(DbBackend::MySql));
        assert_eq!(
            mysql,
            versions(migrator(DbBackend::Sqlite)),
            "migrations/mysql and migrations/sqlite must pair up"
        );
        assert_eq!(
            mysql,
            [
                (1, "quote core".to_string()),
                (2, "quote cna".to_string()),
                (3, "quote calendar".to_string()),
                (4, "quote instrument".to_string())
            ]
        );
        let s = schema("_quote_migrations");
        assert_eq!((s.table(), s.names().program), ("_quote_migrations", "kunlun-quote"));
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
}
