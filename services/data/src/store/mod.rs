//! Model layer: one trait plus one SQL implementation per domain.
//!
//! Each domain lives in its own module (`store/<domain>.rs`) with a trait that the rest of the
//! service depends on and a `Sql<Domain>Store` that implements it on the shared `AnyPool`. Stores
//! take backend differences from [`crate::db::dialect::Dialect`] only, and each store method has
//! a contract test that runs on SQLite in memory and, when configured, on MySQL.
//!
//! Every store method reports failures as [`StoreError`], whose class decides what the caller
//! does next:
//!
//! | Class | Meaning | Examples | Caller |
//! |---|---|---|---|
//! | transient | The database or the connection is in a bad state; the same statement can succeed later | database not ready yet, connection lost, timeout, pool exhausted, TLS failure, MySQL 1205 lock wait timeout and 1213 deadlock, `SQLITE_BUSY`, `SQLITE_LOCKED`, disk full | retry with backoff, then spool |
//! | permanent | The statement or the data is rejected and retrying cannot help | syntax error, value too long, constraint violation other than deduplication, decode error | isolate the row, then dead-letter |
//!
//! | Module | Table |
//! |---|---|
//! | [`log`] | `log_event`: [`log::LogStore`], [`log::SqlLogStore`] |
//! | [`audit`] | `audit_event`: [`audit::AuditStore`], [`audit::SqlAuditStore`] |
//! | [`position`] | `position_fill`, `position_fifo_match`, `position_pnl`, `position_pnl_history`, `position_mark`, `position_lot_eod`, `position_target_event`: [`position::PositionStore`], [`position::SqlPositionStore`] |
//! | [`memory`] | In-memory implementation of every store, and a fault-injecting wrapper |
//!
//! # Unsigned values
//!
//! The Any driver only carries signed integers. Unsigned fields are stored with their bit pattern
//! in the signed column of the same width ([`to_db_u64`], [`to_db_u32`]) and mapped back on read
//! ([`from_db_u64`], [`from_db_u32`]). Every value up to the signed maximum is therefore stored as
//! itself and sorts as expected; only values above it (none that kunlun produces: order IDs stop
//! at `i64::MAX`, dispatch session IDs are `unix seconds << 24` and stay below `2^63` for the next
//! seventeen millennia, and `boot_id` has 63 bits) would appear negative in SQL, and they still
//! read back unchanged.

pub mod audit;
pub mod log;
pub mod memory;
pub mod position;

pub use kunlun_db::errors::{classify, classify_mysql, classify_sqlite, is_connection_error, ErrorClass};

/// Result of an insert: how many rows were stored and how many were already there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InsertOutcome {
    /// Rows stored by this call.
    pub inserted: u64,
    /// Rows skipped because they were already stored (their `(boot_id, seq)`, or the natural key
    /// of a position record, or a version that is not newer).
    pub duplicates: u64,
}

impl InsertOutcome {
    /// Outcome of a call that offered `rows` rows and stored `inserted` of them.
    pub fn of(rows: usize, inserted: u64) -> Self {
        Self {
            inserted,
            duplicates: (rows as u64).saturating_sub(inserted),
        }
    }

    /// Add another outcome.
    pub fn add(&mut self, other: InsertOutcome) {
        self.inserted += other.inserted;
        self.duplicates += other.duplicates;
    }
}

/// Unsigned 64-bit value as stored in a `BIGINT` column (same bit pattern).
pub const fn to_db_u64(v: u64) -> i64 {
    v as i64
}

/// Value of a `BIGINT` column holding an unsigned 64-bit value.
pub const fn from_db_u64(v: i64) -> u64 {
    v as u64
}

/// Unsigned 32-bit value as stored in an `INT` column (same bit pattern).
pub const fn to_db_u32(v: u32) -> i32 {
    v as i32
}

/// Value of an `INT` column holding an unsigned 32-bit value.
pub const fn from_db_u32(v: i32) -> u32 {
    v as u32
}

/// Store failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// The database or the connection failed; retry later.
    #[error("transient database error: {0}")]
    Transient(String),
    /// The statement or data was rejected; retrying cannot help.
    #[error("permanent database error: {0}")]
    Permanent(String),
}

impl StoreError {
    /// The database is not connected with a verified schema yet; the writer waits and retries.
    pub fn not_ready() -> Self {
        StoreError::Transient("database is not ready (see /ready for the reason)".into())
    }

    /// Class of this error.
    pub fn class(&self) -> ErrorClass {
        match self {
            StoreError::Transient(_) => ErrorClass::Transient,
            StoreError::Permanent(_) => ErrorClass::Permanent,
        }
    }

    /// Whether the caller should retry.
    pub fn is_transient(&self) -> bool {
        self.class() == ErrorClass::Transient
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        let message = e.to_string();
        match classify(&e) {
            ErrorClass::Transient => StoreError::Transient(message),
            ErrorClass::Permanent => StoreError::Permanent(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_failures_are_transient() {
        for e in [
            sqlx::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
            sqlx::Error::Tls("handshake".into()),
            sqlx::Error::Protocol("unexpected packet".into()),
            sqlx::Error::PoolTimedOut,
            sqlx::Error::PoolClosed,
            sqlx::Error::WorkerCrashed,
        ] {
            assert!(is_connection_error(&e), "{e}");
            let s = StoreError::from(e);
            assert!(s.is_transient(), "{s}");
            assert_eq!(s.class(), ErrorClass::Transient);
        }
    }

    #[test]
    fn statement_and_data_failures_are_permanent() {
        for e in [
            sqlx::Error::RowNotFound,
            sqlx::Error::ColumnNotFound("x".into()),
            sqlx::Error::Decode("bad".into()),
            sqlx::Error::Configuration("bad url".into()),
        ] {
            assert!(!is_connection_error(&e), "{e}");
            let s = StoreError::from(e);
            assert!(!s.is_transient(), "{s}");
            assert!(s.to_string().starts_with("permanent database error: "), "{s}");
        }
    }

    #[test]
    fn unsigned_values_keep_their_bit_pattern() {
        for v in [0, 1, 42, i64::MAX as u64, i64::MAX as u64 + 1, u64::MAX] {
            assert_eq!(from_db_u64(to_db_u64(v)), v);
        }
        assert_eq!(to_db_u64(i64::MAX as u64), i64::MAX);
        assert_eq!(to_db_u64(u64::MAX), -1);
        for v in [0, 7, i32::MAX as u32, u32::MAX] {
            assert_eq!(from_db_u32(to_db_u32(v)), v);
        }
        assert!(StoreError::not_ready().is_transient());
        let mut o = InsertOutcome::of(10, 7);
        assert_eq!(
            o,
            InsertOutcome {
                inserted: 7,
                duplicates: 3
            }
        );
        o.add(InsertOutcome::of(2, 2));
        assert_eq!(
            o,
            InsertOutcome {
                inserted: 9,
                duplicates: 3
            }
        );
    }

    #[test]
    fn mysql_error_numbers() {
        for n in [1205, 1213, 1040, 1053, 1927, 4031] {
            assert_eq!(classify_mysql(n), ErrorClass::Transient, "{n}");
        }
        // Syntax error, data too long, duplicate entry, unknown column.
        for n in [1064, 1406, 1062, 1054] {
            assert_eq!(classify_mysql(n), ErrorClass::Permanent, "{n}");
        }
    }

    #[test]
    fn sqlite_result_codes() {
        // SQLITE_BUSY, SQLITE_BUSY_SNAPSHOT (517), SQLITE_LOCKED, SQLITE_IOERR_WRITE (778), SQLITE_FULL.
        for c in [5, 517, 6, 778, 13] {
            assert_eq!(classify_sqlite(c), ErrorClass::Transient, "{c}");
        }
        // SQLITE_ERROR (syntax), SQLITE_CONSTRAINT_UNIQUE (2067), SQLITE_TOOBIG, SQLITE_MISMATCH.
        for c in [1, 2067, 18, 20] {
            assert_eq!(classify_sqlite(c), ErrorClass::Permanent, "{c}");
        }
    }

    #[tokio::test]
    async fn real_sqlite_errors_are_classified() {
        use sqlx::Connection;
        sqlx::any::install_default_drivers();
        let mut conn = sqlx::AnyConnection::connect("sqlite::memory:").await.unwrap();
        let syntax = sqlx::query("SELEC 1").execute(&mut conn).await.unwrap_err();
        assert_eq!(classify(&syntax), ErrorClass::Permanent);
        sqlx::query("CREATE TABLE t (k INTEGER PRIMARY KEY)")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("INSERT INTO t (k) VALUES (1)")
            .execute(&mut conn)
            .await
            .unwrap();
        let dup = sqlx::query("INSERT INTO t (k) VALUES (1)")
            .execute(&mut conn)
            .await
            .unwrap_err();
        assert_eq!(classify(&dup), ErrorClass::Permanent);
        assert!(matches!(StoreError::from(dup), StoreError::Permanent(_)));
    }
}
