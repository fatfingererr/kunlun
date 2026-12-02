//! Accounting shard framework for the account service (not the risk engine itself).
//!
//! - [`AccountKey`]: account key; convertible to and from [`crate::account_id::FullAccount`].
//! - [`Change`]: accounting change events such as new orders, cancels, replaces, execution
//!   reports, quota releases, and the pre-checks and withdrawals of off-hours queued orders.
//! - [`Dispatcher`]: routes each `Change` to a fixed shard by account, ensuring events for the
//!   same account are processed in order.
//! - [`Shard`]: the receiving end and context of a shard worker; risk decisions are made by an
//!   engine injected on the account side.
//!
//! `Dispatcher` and `Shard` use crossbeam channels and require the `concurrency` feature;
//! the account key and event types are not affected by the feature.

pub mod change;
#[cfg(feature = "concurrency")]
pub mod dispatcher;
#[cfg(feature = "concurrency")]
pub mod shard;
pub mod types;

pub use change::{
    exchange_reply_seq, CachedOriginal, Change, LeavesChange, QueuedExposure, RMFailedEvent, RMPassedEvent,
    RejectReason, ReleaseReason, ReplyKind,
};
#[cfg(feature = "concurrency")]
pub use dispatcher::Dispatcher;
#[cfg(feature = "concurrency")]
pub use shard::{shard_no, DirectoryUpdate, Shard, ShardContext, ShardMessage};
pub use types::AccountKey;
