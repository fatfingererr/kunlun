//! The manager protocol: what kunlun-manager-app and kunlun-system say to each other in JSON.
//!
//! The frames are client frame v1 ([`crate::wire::manager`]); this module defines their JSON:
//!
//! | Frame | JSON |
//! |---|---|
//! | `0x02 ManagerLogin` | [`LoginRequest`]: password or resume token |
//! | `0x82 ManagerLoginResponse` | [`Reply`]`<`[`LoginResult`]`>` |
//! | `0x30 ManagerRequest` | [`Call`]: `{"op": "…", "request_id": "…", "params": {…}}` ([`ops::Op`]) |
//! | `0xB0 ManagerResponse` | [`Reply`]`<T>` with the result type of the operation |
//! | `0xB1 ManagerEvent` | [`event::Event`] |
//!
//! # Requests and idempotency
//!
//! A [`Call`] names the operation, its parameters and, for every write, a `request_id`: the
//! idempotency key (1–36 letters, digits, `-`, `_`; a UUID in practice). kunlun-system keeps
//! `(user, request_id)`; a write sent again with the same key, after a timeout, a reconnect or
//! an E6100, is answered with the original result and `replayed: true` instead of being applied
//! twice. The frame header's `u32 request_id` only pairs frames on one connection.
//!
//! # Answers
//!
//! ```json
//! { "result": { … } }                      // success; frame status 0
//! { "result": { … }, "replayed": true }    // the original result of a repeated request_id
//! { "error": { "code": 6100, … } }         // failure; frame status = code (see error)
//! ```
//!
//! A client retries only codes the error catalog marks retriable (E6100, E6102, E6103, and the
//! other retriable codes of the catalog), with the same `request_id`, waiting at least
//! `retry_after_ms`.
//!
//! | Module | Contents |
//! |---|---|
//! | [`error`] | [`ManagerErrorCode`] (E2300–E9204), the error JSON [`ManagerError`], [`StoreUnavailableReason`], [`CostBasisReason`] |
//! | [`model`] | Users, funds, accounts, banks, ledger and audit rows, publications, store and launcher state, risk settings, tasks |
//! | [`ops`] | [`ops::Op`]: every operation, its parameters and its result |
//! | [`event`] | [`event::Event`]: `store.mode`, `account.emergency`, `transfer.state`, `directory.published`, `session.revoked`, `risk.changed`, `task.changed`, `announcement` |
//! | [`check`] | Field rules shared with the directory, the system store and the system queries |

pub mod check;
pub mod error;
pub mod event;
pub mod model;
pub mod ops;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use error::{CostBasisReason, InDoubtRef, ManagerError, ManagerErrorCode, StoreUnavailableReason};
pub use event::{Event, EventBody};
pub use model::Secret;
pub use ops::{Op, SessionInfo};

/// Version of the manager protocol; the login carries the client's and the session the
/// server's.
pub const MANAGER_PROTOCOL_VERSION: u16 = 1;

/// Catalog code of a malformed field (`invalid_field`).
const INVALID_FIELD: u32 = 4005;
/// Catalog code of an unknown operation (`unsupported_message`).
const UNSUPPORTED_MESSAGE: u32 = 4004;

/// A parameter that breaks a rule, with the error code the answer carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamError {
    /// Error catalog code: 4005 for a malformed field, or a manager code (E4100 for a new fund
    /// code, E2301 for a password).
    pub code: u32,
    /// What is wrong.
    pub detail: String,
    /// Finer reason the error JSON carries in `reason` (for example `qty_lot` of an E4106).
    pub reason: Option<String>,
}

impl ParamError {
    /// A malformed field (E4005).
    pub fn field(detail: impl Into<String>) -> Self {
        Self {
            code: INVALID_FIELD,
            detail: detail.into(),
            reason: None,
        }
    }

    /// A rule with its own manager code.
    pub fn code(code: ManagerErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code: code.code(),
            detail: detail.into(),
            reason: None,
        }
    }

    /// Sets the finer reason.
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// The error JSON.
    pub fn to_error(&self) -> ManagerError {
        let e = ManagerError::from_code(self.code, self.detail.clone());
        match &self.reason {
            Some(r) => e.with_reason(r.clone()),
            None => e,
        }
    }
}

impl std::fmt::Display for ParamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "E{:04}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ParamError {}

/// Why a request JSON cannot be served.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    /// Not a JSON object with a string `op` (E4005).
    #[error("request is not a manager call: {0}")]
    Json(String),
    /// An operation this version does not know (E4004).
    #[error("unknown operation {0:?}")]
    UnknownOp(String),
    /// The parameters do not decode (E4005).
    #[error("parameters of {op} do not decode: {detail}")]
    Params {
        /// Operation.
        op: &'static str,
        /// What is wrong.
        detail: String,
    },
    /// A rule is broken.
    #[error("{0}")]
    Invalid(ParamError),
}

impl CallError {
    /// Error catalog code of the answer.
    pub fn code(&self) -> u32 {
        match self {
            CallError::UnknownOp(_) => UNSUPPORTED_MESSAGE,
            CallError::Json(_) | CallError::Params { .. } => INVALID_FIELD,
            CallError::Invalid(p) => p.code,
        }
    }

    /// The error JSON; a broken rule keeps its finer reason.
    pub fn to_error(&self) -> ManagerError {
        let e = ManagerError::from_code(self.code(), self.to_string());
        match self {
            CallError::Invalid(ParamError { reason: Some(r), .. }) => e.with_reason(r.clone()),
            _ => e,
        }
    }
}

#[derive(Deserialize)]
struct RawCall {
    op: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    params: Option<Value>,
}

/// The JSON of `0x30 ManagerRequest`: an operation, its parameters, and the idempotency key of a
/// write.
///
/// ```json
/// { "op": "transfer.allocate", "request_id": "r-77",
///   "params": { "full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 50000000 } }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// Idempotency key; required for writes ([`Op::is_write`]).
    pub request_id: Option<String>,
    /// Operation and parameters.
    pub op: Op,
}

impl Call {
    /// A read.
    pub fn read(op: Op) -> Self {
        Self { request_id: None, op }
    }

    /// A write with its idempotency key.
    pub fn write(request_id: impl Into<String>, op: Op) -> Self {
        Self {
            request_id: Some(request_id.into()),
            op,
        }
    }

    /// JSON text: `op`, `params` (always an object) and `request_id` when present.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut v = serde_json::to_value(&self.op)?;
        if let (Some(id), Value::Object(m)) = (&self.request_id, &mut v) {
            m.insert("request_id".into(), Value::String(id.clone()));
        }
        serde_json::to_vec(&v)
    }

    /// Decode and check a request: an unknown `op` is [`CallError::UnknownOp`], parameters
    /// that do not decode are [`CallError::Params`], and broken rules (including a write
    /// without `request_id`) are [`CallError::Invalid`]. Absent or `null` parameters read as
    /// `{}`; unknown fields are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, CallError> {
        let raw: RawCall = serde_json::from_slice(bytes).map_err(|e| CallError::Json(e.to_string()))?;
        let Some(&name) = Op::NAMES.iter().find(|n| **n == raw.op) else {
            return Err(CallError::UnknownOp(raw.op));
        };
        let params = match raw.params {
            None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
            Some(p) => p,
        };
        let op: Op = serde_json::from_value(serde_json::json!({ "op": name, "params": params })).map_err(|e| {
            CallError::Params {
                op: name,
                detail: e.to_string(),
            }
        })?;
        let call = Self {
            request_id: raw.request_id,
            op,
        };
        call.validate().map_err(CallError::Invalid)?;
        Ok(call)
    }

    /// Checks the idempotency key (required for a write) and the parameters.
    pub fn validate(&self) -> Result<(), ParamError> {
        match &self.request_id {
            Some(id) => check::check_request_id(id).map_err(ParamError::field)?,
            None if self.op.is_write() => {
                return Err(ParamError::field(format!(
                    "{} changes state and needs a request_id",
                    self.op.name()
                )));
            }
            None => {}
        }
        self.op.validate()
    }
}

/// The JSON answer of `0xB0` and `0x82`: a result or an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply<T> {
    /// The result (success).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    /// The error (failure).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ManagerError>,
    /// The result is the original one of a repeated `request_id`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replayed: bool,
}

impl<T> Reply<T> {
    /// A success.
    pub fn ok(result: T) -> Self {
        Self {
            result: Some(result),
            error: None,
            replayed: false,
        }
    }

    /// The original success of a repeated `request_id`.
    pub fn replayed(result: T) -> Self {
        Self {
            result: Some(result),
            error: None,
            replayed: true,
        }
    }

    /// A failure.
    pub fn err(error: ManagerError) -> Self {
        Self {
            result: None,
            error: Some(error),
            replayed: false,
        }
    }

    /// Status of the frame header: 0 or the error code.
    pub fn status(&self) -> u16 {
        self.error.as_ref().map_or(0, ManagerError::status)
    }

    /// The result or the error (boxed: the error JSON is large and rare).
    pub fn into_result(self) -> Result<T, Box<ManagerError>> {
        match (self.result, self.error) {
            (_, Some(e)) => Err(Box::new(e)),
            (Some(r), None) => Ok(r),
            (None, None) => Err(Box::new(ManagerError::from_code(
                INVALID_FIELD,
                "answer has neither result nor error",
            ))),
        }
    }
}

impl<T: Serialize> Reply<T> {
    /// JSON text.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }
}

impl<T: DeserializeOwned> Reply<T> {
    /// Decode JSON text and check that exactly one of `result` and `error` is present.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let reply: Self = serde_json::from_slice(bytes).map_err(|e| format!("answer is not a manager reply: {e}"))?;
        if reply.result.is_some() == reply.error.is_some() {
            return Err("an answer carries exactly one of result and error".into());
        }
        Ok(reply)
    }
}

/// The credential of a login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoginCredential {
    /// Username and password.
    Password {
        /// Username.
        username: String,
        /// Password.
        password: Secret,
    },
    /// The resume token of an earlier session of the same user (after a reconnect).
    Resume {
        /// Token from [`LoginResult::resume_token`].
        token: Secret,
    },
}

/// The JSON of `0x02 ManagerLogin`, the first frame of a manager connection.
///
/// ```json
/// { "kind": "password", "username": "mgr01", "password": "…", "protocol_version": 1, "client_version": "0.0.1" }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    /// Credential.
    #[serde(flatten)]
    pub credential: LoginCredential,
    /// Manager protocol version of the client.
    pub protocol_version: u16,
    /// Version of the manager-app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
}

impl LoginRequest {
    /// JSON text.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode and check a login: the username, the password field shape (the policy is not
    /// checked at login), the token and the client version.
    pub fn decode(bytes: &[u8]) -> Result<Self, ParamError> {
        let login: Self = serde_json::from_slice(bytes)
            .map_err(|e| ParamError::field(format!("login is not a manager login: {e}")))?;
        match &login.credential {
            LoginCredential::Password { username, password } => {
                check::check_username(username).map_err(ParamError::field)?;
                check::check_password_field("password", password.expose()).map_err(ParamError::field)?;
            }
            LoginCredential::Resume { token } => {
                check::check_text("token", token.expose(), 256, false).map_err(ParamError::field)?
            }
        }
        if let Some(v) = &login.client_version {
            check::check_text("client_version", v, 64, true).map_err(ParamError::field)?;
        }
        Ok(login)
    }
}

/// The result of a successful login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginResult {
    /// The session.
    pub session: SessionInfo,
    /// Token to log in again after a reconnect without the password.
    pub resume_token: Secret,
    /// Expiry of the token.
    pub resume_expires_us: i64,
}

#[cfg(test)]
mod tests;
