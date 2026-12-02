//! kunlun-reply: reply service.
//!
//! Processing pipeline (a single worker, handled sequentially in inbound order):
//!
//! ```text
//! order ─K6a envelope ([0x01][FIX])─► intake
//!   → fix-log (raw FIX persisted to disk)
//!   → dialect validation (failures go to dead-letter; commit happens as usual)
//!   → AccountResolver (default reads Tag 57 + Tag 1)
//!   → reply_seq (requests a sequence range from system, K10)
//!   → Ver=11 frame ([0x06][11][reply_seq u48][fund 4][account 7][FIX])
//!   ─K6b envelope─► dispatch
//!   ─K14 envelope (bounded copy, [position_link] enabled = true)─► position
//! Only after dispatch acks the message do we commit the K6a (end-to-end at-least-once);
//! the position copy never holds a commit back
//! ```
//!
//! Modules:
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`app`] | Startup, shutdown, and error codes |
//! | [`config`] | `reply.toml` structure and validation |
//! | [`intake`] | K6a listener, source whitelist, sequential worker |
//! | [`resolve`] | Account resolution interface and Tag 57 + Tag 1 implementation |
//! | [`seq`] | reply_seq range management and sequence allocation |
//! | [`forward`] | K6b outbound channel and "commit upstream only after downstream ack" tracking; K14 copy to position with a circuit breaker |
//! | [`fix_log`] | Raw FIX persistence |
//! | [`dead_letter`] | Persistence of failed replies |
//! | [`metrics`] | Counters |

pub mod app;
pub mod config;
pub mod dead_letter;
pub mod fix_log;
pub mod forward;
pub mod intake;
pub mod metrics;
pub mod resolve;
pub mod seq;

/// Role label (8 characters) used by this service on envelope handshakes and system connections.
pub const ROLE: &str = "reply   ";

/// Service name used when requesting sequence ranges from system.
pub const SERVICE_NAME: &str = "kunlun-reply";
