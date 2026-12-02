//! Accounting change events (`Change`) and related types.
//!
//! - `kinds`: `Change`, `ReplyKind`, deduplication keys, and remaining quantity changes.
//! - `conversions`: constructs `ReplyKind` from report structures.
//! - `events`: rejection reasons and success or failure events.

mod conversions;
mod events;
mod kinds;
#[cfg(test)]
mod tests;

pub use conversions::CachedOriginal;
pub use events::{RMFailedEvent, RMPassedEvent, RejectReason};
pub use kinds::{exchange_reply_seq, Change, LeavesChange, QueuedExposure, ReleaseReason, ReplyKind};
