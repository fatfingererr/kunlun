//! Messages, context, and receiver for sharded workers.

use crossbeam_channel::{Receiver, Sender};
use std::collections::HashSet;
use std::sync::Arc;

use super::change::Change;
use super::types::AccountKey;

/// External shard number, starting at one.
///
/// The log `shd=` field, data directory name, and worker thread name all use this number.
/// Internal indexes remain zero-based; conversion occurs only here.
pub const fn shard_no(idx: usize) -> usize {
    idx + 1
}

/// Shard message for accounting changes and lifecycle control.
#[allow(clippy::large_enum_variant)]
pub enum ShardMessage {
    /// Accounting change.
    Change(Change),
    /// Initializes the risk engine after instrument and customer data are ready.
    InitEngine,
    /// Shuts down the risk engine and releases resources.
    ShutdownEngine,
    /// Drain barrier: when the worker reaches this message, all preceding changes have
    /// been processed in order. It then sends an empty acknowledgment on `ack_tx`.
    /// The worker is a standard thread, so it uses crossbeam rather than a Tokio channel.
    DrainBarrier {
        /// Completion notification.
        ack_tx: Sender<()>,
    },
    /// A newly applied directory publication of the account service's `trading` view: every
    /// shard hands it to its engine (`on_directory`), after the client data was replaced.
    Directory(Arc<DirectoryUpdate>),
    /// The baseline of a risk day as kunlun-system answered it: every shard hands the accounts
    /// it owns to its engine (`on_baseline`).
    RiskBaseline(Arc<crate::risk::RiskBaseline>),
}

/// The `trading` view of one directory publication, as the shards receive it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryUpdate {
    /// Generation of the publication.
    pub generation: u64,
    /// Every account of the view, in account order (status, markets, name, risk settings).
    pub entries: Vec<crate::directory::TradingEntry>,
}

/// Shard context.
pub struct ShardContext {
    /// Accounts assigned to this shard.
    pub accounts: HashSet<AccountKey>,
    /// Zero-based shard index.
    pub shard_id: usize,
}

/// Shard worker, with one thread per shard.
pub struct Shard {
    /// Zero-based shard index.
    pub id: usize,
    /// Message receiver.
    pub rx: Receiver<ShardMessage>,
    /// Context.
    pub ctx: ShardContext,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_no_is_one_based() {
        assert_eq!(shard_no(0), 1);
        assert_eq!(shard_no(7), 8);
        const FIRST: usize = shard_no(0);
        assert_eq!(FIRST, 1);
    }

    #[test]
    fn shard_context_holds_accounts() {
        let accounts: HashSet<AccountKey> = ["0000001", "0000002", "0000003"]
            .iter()
            .map(|a| AccountKey::new("A001", a))
            .collect();
        let ctx = ShardContext { accounts, shard_id: 0 };
        assert_eq!(ctx.accounts.len(), 3);
        assert!(ctx.accounts.contains(&AccountKey::new("A001", "0000002")));
    }
}
