//! IP connection-layer defense, shared by external listeners (gateway, dispatch's DMA entry point).
//!
//! Subsystems:
//! - `blacklist`: IP blacklist with TTL, LRU eviction, and sliding-window failure counting.
//! - `connection_guard`: three-layer gate (global concurrency, per-IP concurrency, per-IP rate), returning quotas via RAII permits.
//! - `handshake_timeout`: handshake timeout wrapper that prevents slow connections from holding resources indefinitely.
//! - `silent_reject`: silent rejector that closes normally after a random delay without sending any bytes.
//! - `config`: TOML schema and loader for the defense settings.
//!
//! Design principles:
//! - The blacklist only decides "whether to block"; it never writes any bytes to the peer.
//! - The gate only decides "whether the current connection count or rate exceeds the limit"; it does not ban directly.
//! - The silent rejector only decides "what to say when rejecting" (the answer is: nothing).

pub mod blacklist;
pub mod config;
pub mod connection_guard;
pub mod handshake_timeout;
pub mod silent_reject;

pub use blacklist::{
    BanReason, BlacklistConfig, BlacklistDecision, BlacklistEntry, BlacklistSnapshot, BlacklistThresholds,
    EscalationResult, FailureKind, IpBlacklist,
};
pub use config::DefenseConfig;
pub use connection_guard::{ConnectionGuard, ConnectionGuardConfig, ConnectionPermit, GuardDeny, GuardMetrics};
pub use handshake_timeout::{with_handshake_timeout, HandshakeTimeoutError};
pub use silent_reject::{silent_reject, SilentRejectReason};
