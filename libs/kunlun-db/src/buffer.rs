//! What owners with a MySQL primary and a local SQLite buffer share.
//!
//! | Item | Responsibility |
//! |---|---|
//! | [`Primary`] | The database writes go to normally: a local SQLite file open for the life of the service, or MySQL kept by the connection supervisor (its pool only while it is ready) |
//! | [`BufferDb`] | The local buffer file: created and migrated with the owner's schema on first use, then kept open |
//! | [`file_bytes`] | Size of a SQLite database, for size limits and status views |
//!
//! The buffer uses the same migrations as the primary, so a buffered row has the same columns
//! and can be read with the same statements. What the buffer holds, the order of its replay, and
//! what happens to a row the primary refuses belong to the owner: kunlun-quote copies its tables
//! chunk by chunk and gives up a refused row, while the system store of kunlun-data replays whole
//! write sets in sequence order and never gives one up. The mode machines therefore stay with the
//! owners, built on these pieces.

use std::path::Path;
use std::sync::Arc;

use crate::config::{DatabaseConfig, DbBackend};
use crate::migrate::{self, Schema};
use crate::pool::{DbPool, PoolHandle};
use crate::target::DbTarget;

/// The primary database of an owner.
#[derive(Debug, Clone)]
pub enum Primary {
    /// A local SQLite file, open for the life of the service.
    Local(DbPool),
    /// MySQL kept by the connection supervisor: the pool while it is ready, `None` otherwise.
    Remote(PoolHandle),
}

impl Primary {
    /// The pool, when the primary is ready.
    pub fn get(&self) -> Option<DbPool> {
        match self {
            Primary::Local(p) => Some(p.clone()),
            Primary::Remote(h) => h.get(),
        }
    }

    /// Whether the primary is a local file (and therefore needs no buffer).
    pub fn is_local(&self) -> bool {
        matches!(self, Primary::Local(_))
    }
}

/// The local SQLite buffer of a MySQL primary.
pub struct BufferDb {
    /// Target of the file.
    pub target: DbTarget,
    /// Connection settings of the file (backend SQLite).
    pub cfg: DatabaseConfig,
    /// The owner's migrations, applied when the file is opened.
    pub schema: Arc<Schema>,
    /// The open pool, once opened.
    pub pool: Option<DbPool>,
}

impl std::fmt::Debug for BufferDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufferDb")
            .field("path", &self.cfg.sqlite_path)
            .field("open", &self.pool.is_some())
            .finish()
    }
}

impl BufferDb {
    /// A buffer at `target` with `cfg`, not opened yet.
    pub fn new(target: DbTarget, cfg: DatabaseConfig, schema: Arc<Schema>) -> Self {
        Self {
            target,
            cfg,
            schema,
            pool: None,
        }
    }

    /// Open the file (created when missing) and apply its migrations; later calls return the
    /// open pool. A failure leaves the buffer closed and names the cause.
    pub async fn open(&mut self) -> Result<DbPool, String> {
        if let Some(p) = &self.pool {
            return Ok(p.clone());
        }
        let pool = DbPool::open(&self.target, &self.cfg)
            .await
            .map_err(|e| self.target.describe(&e))?;
        if let Err(e) = migrate::prepare(pool.pool(), DbBackend::Sqlite, &self.schema, true).await {
            pool.close().await;
            return Err(format!("buffer migrations: {e}"));
        }
        self.pool = Some(pool.clone());
        Ok(pool)
    }

    /// The open pool, if any.
    pub fn pool(&self) -> Option<&DbPool> {
        self.pool.as_ref()
    }

    /// Path of the file.
    pub fn path(&self) -> &Path {
        &self.cfg.sqlite_path
    }

    /// Whether the file exists and is not empty (a buffer left from an earlier run may hold rows).
    pub fn has_file(&self) -> bool {
        std::fs::metadata(&self.cfg.sqlite_path).is_ok_and(|m| m.len() > 0)
    }

    /// Close the pool, if open.
    pub async fn close(&mut self) {
        if let Some(p) = self.pool.take() {
            p.close().await;
        }
    }
}

/// Size of a SQLite database (pages times page size); `None` for MySQL or on error.
pub async fn file_bytes(pool: &DbPool) -> Option<u64> {
    if pool.backend() != DbBackend::Sqlite {
        return None;
    }
    let mut c = pool.pool().acquire().await.ok()?;
    let pages: i64 = sqlx::query_scalar("PRAGMA page_count").fetch_one(&mut *c).await.ok()?;
    let size: i64 = sqlx::query_scalar("PRAGMA page_size").fetch_one(&mut *c).await.ok()?;
    u64::try_from(pages.saturating_mul(size)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::tests::test_schema;
    use crate::pool::DbHealth;
    use crate::target::SqliteLocation;

    #[tokio::test]
    async fn the_buffer_opens_once_with_the_owners_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b").join("buffer.sqlite3");
        let cfg = DatabaseConfig {
            backend: DbBackend::Sqlite,
            sqlite_path: path.clone(),
            ..DatabaseConfig::default()
        };
        let mut buf = BufferDb::new(
            DbTarget::from_config(&cfg).unwrap(),
            cfg,
            Arc::new(test_schema("_buffer_migrations")),
        );
        assert!(!buf.has_file());
        assert!(buf.pool().is_none());
        let pool = buf.open().await.unwrap();
        assert!(buf.has_file());
        assert_eq!(buf.path(), path.as_path());
        assert!(migrate::status(pool.pool(), DbBackend::Sqlite, &buf.schema)
            .await
            .unwrap()
            .is_current());
        // A second open returns the same pool.
        let again = buf.open().await.unwrap();
        sqlx::raw_sql("INSERT INTO beta (k) VALUES (1)")
            .execute(again.pool())
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM beta")
            .fetch_one(pool.pool())
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert!(file_bytes(&pool).await.unwrap() > 0);
        assert!(format!("{buf:?}").contains("open: true"));
        buf.close().await;
        assert!(buf.pool().is_none());
    }

    #[tokio::test]
    async fn a_primary_yields_its_pool_only_while_ready() {
        let target = DbTarget::sqlite(SqliteLocation::Memory("buffer-primary".into())).unwrap();
        let pool = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
        let local = Primary::Local(pool.clone());
        assert!(local.is_local() && local.get().is_some());
        let health = DbHealth::new(&target);
        let remote = Primary::Remote(health.pool_handle());
        assert!(!remote.is_local());
        assert!(remote.get().is_none(), "nothing is published before the schema check");
        pool.close().await;
    }
}
