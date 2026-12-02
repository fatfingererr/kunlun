//! K6a inbound path from order to reply.
//!
//! - [`server`]: `redundant_tcp_server` listener, source allowlist, and one sequential worker.
//! - [`validate`]: payload discriminator and FIX dialect validation; invalid reports enter dead-letter with a reason code.
//!
//! Payload format: `[0x01 PayloadKind::FixReport][one FIX 4.4 message (35=8 or 35=9)]`.

pub mod server;
pub mod validate;

pub use server::{spawn_listener, IntakeWorker};
pub use validate::{extract_fix, peer_allowed, validate_fix, Rejection};
