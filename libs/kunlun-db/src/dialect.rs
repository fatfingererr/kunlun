//! SQL that differs between MySQL and SQLite.
//!
//! Stores build their statements from these fragments and never test the backend themselves, so
//! a second backend costs one implementation of [`Dialect`] instead of a branch in every store.
//! Everything else (placeholders `?`, `INSERT … VALUES (…), (…)`, transactions, `COUNT(*)`) is
//! shared syntax.
//!
//! | Need | MySQL | SQLite |
//! |---|---|---|
//! | Skip rows that hit a unique key | `INSERT IGNORE` | `INSERT OR IGNORE` |
//! | Upsert | `… AS new ON DUPLICATE KEY UPDATE c = new.c` | `… ON CONFLICT (k) DO UPDATE SET c = excluded.c` |
//! | Upsert only when the offered version is newer | `… AS new ON DUPLICATE KEY UPDATE c = IF(new.v > t.v, new.c, t.c), …, v = GREATEST(t.v, new.v)` (MySQL assigns left to right, so `v` comes last) | `… ON CONFLICT (k) DO UPDATE SET c = excluded.c, …, v = excluded.v WHERE excluded.v > t.v` |
//! | Delete at most N old rows | `DELETE … ORDER BY id LIMIT ?` | `DELETE … WHERE id IN (SELECT id … ORDER BY id LIMIT ?)` (bundled SQLite has no `DELETE … LIMIT`) |
//! | Delete at most N old rows of a table without `id` | `DELETE … LIMIT ?` | `DELETE … WHERE rowid IN (SELECT rowid … LIMIT ?)` |
//! | Placeholders per statement | 65,535 | 32,766 |
//! | Give freed space back to the file system | not needed (InnoDB reuses it) | `PRAGMA freelist_count`, then `PRAGMA incremental_vacuum(N)` (files are created with `auto_vacuum = INCREMENTAL`) |
//!
//! `INSERT IGNORE` also turns some data errors into warnings on MySQL, so it is only for
//! deduplication on a unique key.
//!
//! With the `AS new` row alias, MySQL rejects an unqualified column on the right-hand side of an
//! `ON DUPLICATE KEY UPDATE` assignment as ambiguous (error 1052): the alias carries the same
//! column names as the table. Stored values are therefore always read as `table.column` and
//! offered values as `new.column`.

use crate::config::DbBackend;

/// Upper bound on placeholders per statement used for batch sizing on every backend, below both
/// backend limits and leaving room for statement overhead.
pub const BATCH_BIND_LIMIT: usize = 30_000;

/// Backend-specific SQL fragments.
pub trait Dialect: Send + Sync {
    /// Backend this dialect belongs to.
    fn backend(&self) -> DbBackend;

    /// Insert keyword that skips rows colliding with a unique key.
    fn insert_ignore(&self) -> &'static str;

    /// Suffix after `INSERT INTO t (…) VALUES (…)` that updates `update` columns when a row with
    /// the same `key` already exists. With no `update` columns the existing row is kept.
    fn upsert_suffix(&self, key: &[&str], update: &[&str]) -> String;

    /// Suffix after `INSERT INTO table (…) VALUES (…)` that, when a row with the same `key`
    /// already exists, replaces its `cols` and `version` only when the offered `version` is
    /// greater than the stored one; an equal or older offer leaves the row unchanged. `cols`
    /// must not contain `version` or a key column.
    fn upsert_if_newer_suffix(&self, table: &str, key: &[&str], cols: &[&str], version: &str) -> String;

    /// `DELETE` of the oldest rows (by `id`) of `table` with `column` below a cutoff. Binds the
    /// cutoff first, then the maximum number of rows.
    fn purge_sql_on(&self, table: &str, column: &str) -> String;

    /// [`Dialect::purge_sql_on`] on the `ts_us` column.
    fn purge_sql(&self, table: &str) -> String {
        self.purge_sql_on(table, "ts_us")
    }

    /// `DELETE` of at most N rows of `table`, in no particular order, with `column` below a
    /// cutoff; for tables keyed without an `id` column. Binds the cutoff first, then the maximum
    /// number of rows.
    fn purge_sql_unordered(&self, table: &str, column: &str) -> String;

    /// Placeholder limit of one statement.
    fn max_bind_params(&self) -> usize;

    /// Query with one placeholder (the table name) returning `COUNT(*)` of matching tables in the
    /// current database.
    fn table_exists_sql(&self) -> &'static str;

    /// Query returning the number of free pages the database file keeps after deletes, for a
    /// backend that does not give them back by itself; `None` otherwise.
    fn free_pages_sql(&self) -> Option<&'static str>;

    /// Statement that gives at most `pages` free pages back to the file system; `None` for a
    /// backend that needs none.
    fn reclaim_pages_sql(&self, pages: u32) -> Option<String>;

    /// Rows per multi-row `INSERT` for a table with `columns` columns.
    fn batch_rows(&self, columns: usize) -> usize {
        (BATCH_BIND_LIMIT.min(self.max_bind_params()) / columns.max(1)).max(1)
    }
}

/// MySQL 8.4.
#[derive(Debug, Clone, Copy, Default)]
pub struct MySqlDialect;

/// SQLite (bundled).
#[derive(Debug, Clone, Copy, Default)]
pub struct SqliteDialect;

impl Dialect for MySqlDialect {
    fn backend(&self) -> DbBackend {
        DbBackend::MySql
    }

    fn insert_ignore(&self) -> &'static str {
        "INSERT IGNORE"
    }

    fn upsert_suffix(&self, key: &[&str], update: &[&str]) -> String {
        // The row alias form replaces the deprecated VALUES() function (MySQL 8.0.19+). MySQL
        // matches on any unique key, so `key` is only used for the keep-existing form.
        if update.is_empty() {
            // The offered key equals the stored one, so the assignment changes nothing.
            let k = key.first().copied().unwrap_or("id");
            return format!(" AS new ON DUPLICATE KEY UPDATE {k} = new.{k}");
        }
        let sets = update
            .iter()
            .map(|c| format!("{c} = new.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" AS new ON DUPLICATE KEY UPDATE {sets}")
    }

    fn upsert_if_newer_suffix(&self, table: &str, _key: &[&str], cols: &[&str], version: &str) -> String {
        // Assignments run left to right and later ones see the values set by earlier ones, so
        // every column is decided against the stored version before the version itself moves.
        let mut sets: Vec<String> = cols
            .iter()
            .filter(|c| **c != version)
            .map(|c| format!("{c} = IF(new.{version} > {table}.{version}, new.{c}, {table}.{c})"))
            .collect();
        sets.push(format!("{version} = GREATEST({table}.{version}, new.{version})"));
        format!(" AS new ON DUPLICATE KEY UPDATE {}", sets.join(", "))
    }

    fn purge_sql_on(&self, table: &str, column: &str) -> String {
        format!("DELETE FROM {table} WHERE {column} < ? ORDER BY id LIMIT ?")
    }

    fn purge_sql_unordered(&self, table: &str, column: &str) -> String {
        format!("DELETE FROM {table} WHERE {column} < ? LIMIT ?")
    }

    fn max_bind_params(&self) -> usize {
        65_535
    }

    fn table_exists_sql(&self) -> &'static str {
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = ?"
    }

    fn free_pages_sql(&self) -> Option<&'static str> {
        None
    }

    fn reclaim_pages_sql(&self, _pages: u32) -> Option<String> {
        None
    }
}

impl Dialect for SqliteDialect {
    fn backend(&self) -> DbBackend {
        DbBackend::Sqlite
    }

    fn insert_ignore(&self) -> &'static str {
        "INSERT OR IGNORE"
    }

    fn upsert_suffix(&self, key: &[&str], update: &[&str]) -> String {
        let keys = key.join(", ");
        if update.is_empty() {
            return format!(" ON CONFLICT ({keys}) DO NOTHING");
        }
        let sets = update
            .iter()
            .map(|c| format!("{c} = excluded.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" ON CONFLICT ({keys}) DO UPDATE SET {sets}")
    }

    fn upsert_if_newer_suffix(&self, table: &str, key: &[&str], cols: &[&str], version: &str) -> String {
        let mut sets: Vec<String> = cols
            .iter()
            .filter(|c| **c != version)
            .map(|c| format!("{c} = excluded.{c}"))
            .collect();
        sets.push(format!("{version} = excluded.{version}"));
        format!(
            " ON CONFLICT ({}) DO UPDATE SET {} WHERE excluded.{version} > {table}.{version}",
            key.join(", "),
            sets.join(", ")
        )
    }

    fn purge_sql_on(&self, table: &str, column: &str) -> String {
        format!("DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE {column} < ? ORDER BY id LIMIT ?)")
    }

    fn purge_sql_unordered(&self, table: &str, column: &str) -> String {
        format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} WHERE {column} < ? LIMIT ?)")
    }

    fn max_bind_params(&self) -> usize {
        32_766
    }

    fn table_exists_sql(&self) -> &'static str {
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?"
    }

    fn free_pages_sql(&self) -> Option<&'static str> {
        Some("PRAGMA freelist_count")
    }

    fn reclaim_pages_sql(&self, pages: u32) -> Option<String> {
        Some(format!("PRAGMA incremental_vacuum({})", pages.max(1)))
    }
}

/// Dialect of `backend`.
pub fn dialect_for(backend: DbBackend) -> &'static dyn Dialect {
    match backend {
        DbBackend::MySql => &MySqlDialect,
        DbBackend::Sqlite => &SqliteDialect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_ignore_keywords() {
        assert_eq!(MySqlDialect.insert_ignore(), "INSERT IGNORE");
        assert_eq!(SqliteDialect.insert_ignore(), "INSERT OR IGNORE");
    }

    #[test]
    fn upsert_suffixes() {
        assert_eq!(
            MySqlDialect.upsert_suffix(&["symbol"], &["price", "ts_us"]),
            " AS new ON DUPLICATE KEY UPDATE price = new.price, ts_us = new.ts_us"
        );
        assert_eq!(
            MySqlDialect.upsert_suffix(&["symbol"], &[]),
            " AS new ON DUPLICATE KEY UPDATE symbol = new.symbol"
        );
        assert_eq!(
            SqliteDialect.upsert_suffix(&["market", "symbol"], &["price"]),
            " ON CONFLICT (market, symbol) DO UPDATE SET price = excluded.price"
        );
        assert_eq!(
            SqliteDialect.upsert_suffix(&["symbol"], &[]),
            " ON CONFLICT (symbol) DO NOTHING"
        );
    }

    #[test]
    fn conditional_upserts_assign_the_version_last() {
        assert_eq!(
            MySqlDialect.upsert_if_newer_suffix("position_pnl", &["trading_day", "node_key"], &["fee", "tax", "version"], "version"),
            " AS new ON DUPLICATE KEY UPDATE fee = IF(new.version > position_pnl.version, new.fee, position_pnl.fee), tax = IF(new.version > position_pnl.version, new.tax, position_pnl.tax), version = GREATEST(position_pnl.version, new.version)"
        );
        assert_eq!(
            SqliteDialect.upsert_if_newer_suffix("position_mark", &["trading_day", "market", "symbol"], &["mark", "kind"], "ts_us"),
            " ON CONFLICT (trading_day, market, symbol) DO UPDATE SET mark = excluded.mark, kind = excluded.kind, ts_us = excluded.ts_us WHERE excluded.ts_us > position_mark.ts_us"
        );
        // Only the version: the stored row keeps the higher one.
        assert_eq!(
            MySqlDialect.upsert_if_newer_suffix("t", &["k"], &[], "v"),
            " AS new ON DUPLICATE KEY UPDATE v = GREATEST(t.v, new.v)"
        );
        let mysql = MySqlDialect.upsert_if_newer_suffix("t", &["k"], &["a", "b", "c"], "v");
        assert!(mysql.ends_with(", v = GREATEST(t.v, new.v)"), "{mysql}");
        assert_eq!(
            mysql.matches("IF(new.v > t.v").count(),
            3,
            "every column is decided against the stored version"
        );
    }

    #[test]
    fn purge_statements_bind_cutoff_then_limit() {
        assert_eq!(
            MySqlDialect.purge_sql("log_event"),
            "DELETE FROM log_event WHERE ts_us < ? ORDER BY id LIMIT ?"
        );
        assert_eq!(
            SqliteDialect.purge_sql("audit_event"),
            "DELETE FROM audit_event WHERE id IN (SELECT id FROM audit_event WHERE ts_us < ? ORDER BY id LIMIT ?)"
        );
        assert_eq!(
            SqliteDialect.purge_sql_on("position_pnl_history", "as_of_us"),
            "DELETE FROM position_pnl_history WHERE id IN (SELECT id FROM position_pnl_history WHERE as_of_us < ? ORDER BY id LIMIT ?)"
        );
        assert_eq!(
            MySqlDialect.purge_sql_on("position_pnl_history", "as_of_us"),
            "DELETE FROM position_pnl_history WHERE as_of_us < ? ORDER BY id LIMIT ?"
        );
        assert_eq!(
            MySqlDialect.purge_sql_unordered("quote_cna_bar", "bar_end_us"),
            "DELETE FROM quote_cna_bar WHERE bar_end_us < ? LIMIT ?"
        );
        assert_eq!(
            SqliteDialect.purge_sql_unordered("quote_cna_bar", "bar_end_us"),
            "DELETE FROM quote_cna_bar WHERE rowid IN (SELECT rowid FROM quote_cna_bar WHERE bar_end_us < ? LIMIT ?)"
        );
        for d in [dialect_for(DbBackend::MySql), dialect_for(DbBackend::Sqlite)] {
            assert_eq!(d.purge_sql("t").matches('?').count(), 2);
            assert_eq!(d.purge_sql_unordered("t", "c").matches('?').count(), 2);
            assert_eq!(d.table_exists_sql().matches('?').count(), 1);
        }
    }

    #[test]
    fn batch_sizes_stay_under_every_limit() {
        assert_eq!(MySqlDialect.max_bind_params(), 65_535);
        assert_eq!(SqliteDialect.max_bind_params(), 32_766);
        // A 14-column insert: 2,142 rows, 29,988 placeholders.
        for d in [dialect_for(DbBackend::MySql), dialect_for(DbBackend::Sqlite)] {
            let rows = d.batch_rows(14);
            assert_eq!(rows, 2_142);
            assert!(rows * 14 <= BATCH_BIND_LIMIT);
            assert_eq!(d.batch_rows(0), BATCH_BIND_LIMIT);
            assert_eq!(d.batch_rows(1_000_000), 1);
        }
    }

    #[test]
    fn only_sqlite_reclaims_free_pages() {
        assert_eq!(MySqlDialect.free_pages_sql(), None);
        assert_eq!(MySqlDialect.reclaim_pages_sql(100), None);
        assert_eq!(SqliteDialect.free_pages_sql(), Some("PRAGMA freelist_count"));
        assert_eq!(
            SqliteDialect.reclaim_pages_sql(1_000).as_deref(),
            Some("PRAGMA incremental_vacuum(1000)")
        );
        assert_eq!(
            SqliteDialect.reclaim_pages_sql(0).as_deref(),
            Some("PRAGMA incremental_vacuum(1)"),
            "0 would free every page at once"
        );
    }

    #[test]
    fn dialect_matches_backend() {
        assert_eq!(dialect_for(DbBackend::MySql).backend(), DbBackend::MySql);
        assert_eq!(dialect_for(DbBackend::Sqlite).backend(), DbBackend::Sqlite);
    }
}
