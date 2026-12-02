//! Whether a failed statement can succeed later.
//!
//! | Class | Meaning | Examples | Caller |
//! |---|---|---|---|
//! | transient | The database or the connection is in a bad state; the same statement can succeed later | connection lost, timeout, pool exhausted, TLS failure, MySQL 1205 lock wait timeout and 1213 deadlock, `SQLITE_BUSY`, `SQLITE_LOCKED`, disk full | retry with backoff, then fall back (spool, buffer) |
//! | permanent | The statement or the data is rejected and retrying cannot help | syntax error, value too long, constraint violation, decode error | isolate the row, then give it up |

use std::fmt;

use sqlx::error::DatabaseError;

/// Whether retrying the same statement can succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// Retry later.
    Transient,
    /// Retrying cannot help.
    Permanent,
}

impl fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorClass::Transient => "transient",
            ErrorClass::Permanent => "permanent",
        })
    }
}

/// Class of a sqlx error.
pub fn classify(e: &sqlx::Error) -> ErrorClass {
    if is_connection_error(e) {
        return ErrorClass::Transient;
    }
    match e {
        sqlx::Error::Database(db) => classify_database_error(db.as_ref()),
        _ => ErrorClass::Permanent,
    }
}

/// Whether `e` means the connection itself failed (as opposed to the server rejecting a
/// statement).
pub fn is_connection_error(e: &sqlx::Error) -> bool {
    matches!(
        e,
        sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::Protocol(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::WorkerCrashed
            | sqlx::Error::BeginFailed
    )
}

fn classify_database_error(db: &dyn DatabaseError) -> ErrorClass {
    if let Some(m) = db.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>() {
        return classify_mysql(m.number());
    }
    if db.try_downcast_ref::<sqlx::sqlite::SqliteError>().is_some() {
        if let Some(code) = db.code().and_then(|c| c.parse::<i32>().ok()) {
            return classify_sqlite(code);
        }
    }
    ErrorClass::Permanent
}

/// Class of a MySQL server error number.
pub fn classify_mysql(number: u16) -> ErrorClass {
    match number {
        // Too many connections, server shutdown, network read/write errors and timeouts, query
        // interrupted, lock wait timeout, deadlock, connection killed, statement timeout, idle
        // disconnect.
        1040 | 1053 | 1158 | 1159 | 1160 | 1161 | 1205 | 1213 | 1317 | 1927 | 3024 | 4031 => ErrorClass::Transient,
        _ => ErrorClass::Permanent,
    }
}

/// Class of a SQLite (extended) result code.
pub fn classify_sqlite(code: i32) -> ErrorClass {
    // The primary result code is the low byte of the extended code.
    match code & 0xff {
        // SQLITE_BUSY, SQLITE_LOCKED, SQLITE_NOMEM, SQLITE_READONLY, SQLITE_INTERRUPT,
        // SQLITE_IOERR, SQLITE_FULL, SQLITE_CANTOPEN, SQLITE_PROTOCOL.
        5 | 6 | 7 | 8 | 9 | 10 | 13 | 14 | 15 => ErrorClass::Transient,
        _ => ErrorClass::Permanent,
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
            assert_eq!(classify(&e), ErrorClass::Transient);
        }
        assert_eq!(ErrorClass::Transient.to_string(), "transient");
    }

    #[test]
    fn statement_failures_are_permanent() {
        for e in [
            sqlx::Error::RowNotFound,
            sqlx::Error::ColumnNotFound("x".into()),
            sqlx::Error::Decode("bad".into()),
            sqlx::Error::Configuration("bad url".into()),
        ] {
            assert!(!is_connection_error(&e), "{e}");
            assert_eq!(classify(&e), ErrorClass::Permanent);
        }
    }

    #[test]
    fn server_codes() {
        for n in [1205, 1213, 1040, 1053, 1927, 4031] {
            assert_eq!(classify_mysql(n), ErrorClass::Transient, "{n}");
        }
        for n in [1064, 1406, 1062, 1054] {
            assert_eq!(classify_mysql(n), ErrorClass::Permanent, "{n}");
        }
        for c in [5, 517, 6, 778, 13] {
            assert_eq!(classify_sqlite(c), ErrorClass::Transient, "{c}");
        }
        for c in [1, 2067, 18, 20] {
            assert_eq!(classify_sqlite(c), ErrorClass::Permanent, "{c}");
        }
    }
}
