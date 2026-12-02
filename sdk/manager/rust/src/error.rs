//! Error type of every fallible manager SDK call.
//!
//! [`Error`] separates transport failures (I/O, TLS, a lost connection), server answers (a
//! refused login, a failed operation, with the server's [`ManagerError`] JSON), the retry queue's
//! own outcomes (full, timed out, stopped) and misuse (unknown queue entry, invalid
//! configuration). [`Error::is_retriable`] follows the error catalog for server codes.
//!
//! `Display` is English. The type serializes as
//! `{"kind", "message", "retriable", "code", "request_id", "error"}` so it can cross the Tauri
//! bridge unchanged (`error` is the server's error JSON when there is one).

use std::sync::Arc;

use kunlun_common::error_catalog;
use kunlun_common::manager::ManagerError;
use serde::ser::SerializeStruct;
use serde::Serialize;

/// Error returned by the manager SDK.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    /// Network I/O failed (refused, reset, DNS).
    #[error("I/O error: {0}")]
    Io(#[source] Arc<std::io::Error>),
    /// The TLS handshake failed or the trust anchor is unusable.
    #[error("TLS error: {0}")]
    Tls(String),
    /// A frame or an answer could not be encoded or decoded.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// Nothing arrived in time; the payload names what was awaited.
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    /// No session at the moment (the client is reconnecting); a read was not sent.
    #[error("not connected to kunlun-system")]
    Disconnected,
    /// The client stopped (closed, or it gave up reconnecting).
    #[error("the manager client is closed")]
    Closed,
    /// The options are incomplete or invalid.
    #[error("invalid configuration: {0}")]
    Config(String),
    /// The login was refused (`0x82` with a non-zero status).
    #[error("login refused: {0}")]
    LoginRejected(Box<ManagerError>),
    /// The operation failed with a code that is not retried (or a read failed).
    #[error("{0}")]
    Server(Box<ManagerError>),
    /// The retry queue is full: the system is paused, try later. The write was not sent.
    #[error("system paused, try later: {limit} writes are already waiting for a retry")]
    QueueFull {
        /// The queue's limit.
        limit: usize,
    },
    /// The write was retried until the retry time limit; it stays in the queue to be resubmitted
    /// with a new id or discarded.
    #[error("request {request_id} was not completed within the retry time limit")]
    RetryTimedOut {
        /// Idempotency key of the write.
        request_id: String,
        /// The last answer, when there was one.
        last_error: Option<Box<ManagerError>>,
    },
    /// Retrying was stopped by the user; the write was not applied.
    #[error("retrying request {request_id} was stopped")]
    Stopped {
        /// Idempotency key of the write.
        request_id: String,
    },
    /// The entry awaits confirmation (the write may be committed) and cannot be stopped.
    #[error("request {request_id} awaits confirmation and cannot be stopped")]
    NotStoppable {
        /// Idempotency key of the write.
        request_id: String,
    },
    /// No queue entry has this idempotency key, or not in a state allowing the action.
    #[error("no matching queue entry for request {request_id}")]
    UnknownEntry {
        /// Idempotency key asked for.
        request_id: String,
    },
    /// The entry's parameters were not kept (they held a password), so it cannot be resubmitted.
    #[error("request {request_id} cannot be resubmitted: its parameters were not kept")]
    NotResumable {
        /// Idempotency key of the write.
        request_id: String,
    },
    /// The result did not decode into the operation's result type.
    #[error("unexpected result: {0}")]
    Decode(String),
    /// [`crate::ManagerClient::relogin`] was called while no login is awaited.
    #[error("the client is not waiting for a login")]
    NotWaitingForLogin,
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(Arc::new(e))
    }
}

impl From<kunlun_client::ClientError> for Error {
    fn from(e: kunlun_client::ClientError) -> Self {
        use kunlun_client::ClientError as C;
        match e {
            C::Io(io) => Error::Io(io),
            C::Tls(t) => Error::Tls(t),
            C::Timeout(what) => Error::Timeout(what),
            C::Config(c) => Error::Config(c),
            C::Closed => Error::Closed,
            other => Error::Protocol(other.to_string()),
        }
    }
}

impl Error {
    /// Whether waiting and trying again can succeed: transport failures and timeouts, and server
    /// codes the error catalog marks retriable.
    pub fn is_retriable(&self) -> bool {
        match self {
            Error::Io(_) | Error::Timeout(_) | Error::Disconnected => true,
            Error::LoginRejected(e) | Error::Server(e) => error_catalog::is_retriable(e.code),
            Error::QueueFull { .. } => true,
            _ => false,
        }
    }

    /// The server's error JSON, for a refused login or a failed operation (and the last answer of
    /// a timed-out write).
    pub fn manager_error(&self) -> Option<&ManagerError> {
        match self {
            Error::LoginRejected(e) | Error::Server(e) => Some(e),
            Error::RetryTimedOut { last_error, .. } => last_error.as_deref(),
            _ => None,
        }
    }

    /// Error catalog code of the server's answer.
    pub fn code(&self) -> Option<u32> {
        self.manager_error().map(|e| e.code)
    }

    /// Idempotency key the error is about.
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Error::RetryTimedOut { request_id, .. }
            | Error::Stopped { request_id }
            | Error::NotStoppable { request_id }
            | Error::UnknownEntry { request_id }
            | Error::NotResumable { request_id } => Some(request_id),
            Error::Server(e) => e.request_id.as_deref(),
            _ => None,
        }
    }

    /// Short machine name of the variant (`kind` of the serialized form).
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Io(_) => "io",
            Error::Tls(_) => "tls",
            Error::Protocol(_) => "protocol",
            Error::Timeout(_) => "timeout",
            Error::Disconnected => "disconnected",
            Error::Closed => "closed",
            Error::Config(_) => "config",
            Error::LoginRejected(_) => "login_rejected",
            Error::Server(_) => "server",
            Error::QueueFull { .. } => "queue_full",
            Error::RetryTimedOut { .. } => "retry_timed_out",
            Error::Stopped { .. } => "stopped",
            Error::NotStoppable { .. } => "not_stoppable",
            Error::UnknownEntry { .. } => "unknown_entry",
            Error::NotResumable { .. } => "not_resumable",
            Error::Decode(_) => "decode",
            Error::NotWaitingForLogin => "not_waiting_for_login",
        }
    }
}

impl Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("Error", 6)?;
        s.serialize_field("kind", self.kind())?;
        s.serialize_field("message", &self.to_string())?;
        s.serialize_field("retriable", &self.is_retriable())?;
        s.serialize_field("code", &self.code())?;
        s.serialize_field("request_id", &self.request_id())?;
        s.serialize_field("error", &self.manager_error())?;
        s.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::{ManagerErrorCode, StoreUnavailableReason};

    #[test]
    fn retriability_follows_the_catalog() {
        let e6100 = ManagerError::store_unavailable(StoreUnavailableReason::DataUnavailable, 1_000, 1);
        assert!(Error::Server(Box::new(e6100.clone())).is_retriable());
        assert!(Error::LoginRejected(Box::new(ManagerError::from_code(6003, "x"))).is_retriable());
        assert!(!Error::Server(Box::new(ManagerError::new(
            ManagerErrorCode::InsufficientBankBalance,
            "x"
        )))
        .is_retriable());
        assert!(!Error::LoginRejected(Box::new(ManagerError::from_code(2200, "x"))).is_retriable());
        assert!(Error::Disconnected.is_retriable() && Error::Timeout("answer").is_retriable());
        assert!(!Error::Closed.is_retriable() && !Error::Tls("x".into()).is_retriable());
        let timed_out = Error::RetryTimedOut {
            request_id: "r-1".into(),
            last_error: Some(Box::new(e6100)),
        };
        assert_eq!((timed_out.code(), timed_out.request_id()), (Some(6100), Some("r-1")));
    }

    #[test]
    fn serialized_form_carries_the_server_error() {
        let e = ManagerError::new(ManagerErrorCode::StaleVersion, "version 3 is not 4").with_request_id("r-9");
        let v = serde_json::to_value(Error::Server(Box::new(e))).unwrap();
        assert_eq!(v["kind"], "server");
        assert_eq!(v["code"], 4103);
        assert_eq!(v["request_id"], "r-9");
        assert_eq!(v["retriable"], false);
        assert_eq!(v["error"]["slug"], "stale_version");
        assert!(v["message"].as_str().unwrap().contains("E4103"));
        let v = serde_json::to_value(Error::QueueFull { limit: 20 }).unwrap();
        assert_eq!(
            (v["kind"].as_str(), v["error"].is_null(), v["code"].is_null()),
            (Some("queue_full"), true, true)
        );
        assert!(v["message"].as_str().unwrap().starts_with("system paused, try later"));
    }
}
