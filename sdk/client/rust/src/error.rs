//! Error type returned by every fallible SDK call.
//!
//! [`ClientError`] separates transport failures (I/O, TLS), protocol failures (wire format),
//! server decisions (login rejection), and local conditions (timeout, closed connection,
//! invalid configuration). [`ClientError::is_retryable`] tells whether backing off and trying
//! again can succeed; for login rejections the answer comes from the shared error catalog, so
//! the SDK and the servers agree on which codes are transient.
//!
//! `Display` is always English. Localised descriptions live in [`crate::i18n`].

use std::sync::Arc;

use kunlun_common::error::RejectCode;
use kunlun_common::error_catalog;
use kunlun_common::wire::WireError;

/// Error returned by the SDK.
///
/// The type is `Clone` so that it can travel inside [`crate::Event`]s; I/O errors are shared
/// behind an `Arc` for that reason.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ClientError {
    /// Network I/O failed: connection refused or reset, DNS failure, or the connection was
    /// closed before the login response arrived.
    #[error("I/O error: {0}")]
    Io(#[source] Arc<std::io::Error>),
    /// The TLS handshake failed, typically because the server certificate could not be
    /// verified against the configured trust anchor, or the trust anchor itself is unusable.
    #[error("TLS error: {0}")]
    Tls(String),
    /// A message could not be encoded or decoded, including local validation of an order
    /// before it is queued.
    #[error("protocol error: {0}")]
    Wire(#[from] WireError),
    /// The server rejected the login with a reject code and an English text.
    #[error("login rejected: {}: {text}", code_label(.code))]
    LoginRejected {
        /// [`RejectCode`] value
        code: u16,
        /// Server text (English)
        text: String,
    },
    /// A response did not arrive in time; the payload names what was awaited.
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    /// The session is not logged in (disconnected, reconnecting, or closed), so nothing was sent.
    #[error("connection is closed")]
    Closed,
    /// The connection options are incomplete or invalid.
    #[error("invalid configuration: {0}")]
    Config(String),
}

fn code_label(code: &u16) -> String {
    match RejectCode::from_u16(*code) {
        Some(c) => format!("code {code} ({})", c.slug()),
        None => format!("code {code}"),
    }
}

impl From<std::io::Error> for ClientError {
    fn from(e: std::io::Error) -> Self {
        ClientError::Io(Arc::new(e))
    }
}

impl ClientError {
    /// Whether backing off and trying again can succeed.
    ///
    /// - I/O failures and timeouts are transient.
    /// - Login rejections follow the error catalog (`6000`, `6003` and the like are
    ///   retryable; `2200`, `2201` are not). Unknown codes are treated as not retryable.
    /// - TLS failures point at a trust or configuration mismatch; retrying them would also
    ///   count towards the gateway's per-IP ban, so they are not retryable.
    /// - Wire errors, invalid configuration, and a closed session are not retryable.
    pub fn is_retryable(&self) -> bool {
        match self {
            ClientError::Io(_) | ClientError::Timeout(_) => true,
            ClientError::LoginRejected { code, .. } => error_catalog::is_retriable(u32::from(*code)),
            ClientError::Tls(_) | ClientError::Wire(_) | ClientError::Closed | ClientError::Config(_) => false,
        }
    }

    /// Typed reject code of a login rejection; `None` for other errors and for unknown codes.
    pub fn reject_code(&self) -> Option<RejectCode> {
        match self {
            ClientError::LoginRejected { code, .. } => RejectCode::from_u16(*code),
            _ => None,
        }
    }

    pub(crate) fn io(kind: std::io::ErrorKind, msg: impl Into<String>) -> Self {
        ClientError::Io(Arc::new(std::io::Error::new(kind, msg.into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryability_follows_the_catalog() {
        assert!(ClientError::LoginRejected {
            code: 6003,
            text: String::new()
        }
        .is_retryable());
        assert!(ClientError::LoginRejected {
            code: 6000,
            text: String::new()
        }
        .is_retryable());
        assert!(!ClientError::LoginRejected {
            code: 2200,
            text: String::new()
        }
        .is_retryable());
        assert!(!ClientError::LoginRejected {
            code: 2201,
            text: String::new()
        }
        .is_retryable());
        assert!(!ClientError::LoginRejected {
            code: 4242,
            text: String::new()
        }
        .is_retryable());
        assert!(ClientError::io(std::io::ErrorKind::ConnectionRefused, "refused").is_retryable());
        assert!(ClientError::Timeout("login response").is_retryable());
        assert!(!ClientError::Tls("bad certificate".into()).is_retryable());
        assert!(!ClientError::Closed.is_retryable());
        assert!(!ClientError::Config("missing".into()).is_retryable());
        assert!(!ClientError::Wire(WireError::UnknownType(1)).is_retryable());
    }

    #[test]
    fn display_is_english_and_names_the_slug() {
        let e = ClientError::LoginRejected {
            code: 2200,
            text: "login failed".into(),
        };
        assert_eq!(e.to_string(), "login rejected: code 2200 (login_failed): login failed");
        assert_eq!(e.reject_code(), Some(RejectCode::LoginFailed));
        let e = ClientError::LoginRejected {
            code: 4242,
            text: "x".into(),
        };
        assert_eq!(e.to_string(), "login rejected: code 4242: x");
        assert_eq!(
            ClientError::Timeout("query response").to_string(),
            "timed out waiting for query response"
        );
        assert_eq!(ClientError::Closed.to_string(), "connection is closed");
    }
}
