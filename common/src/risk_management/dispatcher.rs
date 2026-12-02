use crossbeam_channel::Sender;
use log::{debug, warn};
use std::collections::HashMap;
use std::sync::Arc;

use super::change::Change;
use super::shard::{shard_no, ShardMessage};
use super::types::AccountKey;

/// Routes each `Change` to the corresponding shard by account.
///
/// - Uses a mapping table to ensure events for the same account always go to the same shard and
///   are processed in order.
/// - The mapping table is read-only once built and can be safely shared across threads.
/// - Optional hash fallback ([`Dispatcher::with_hash_fallback`]): accounts missing from the table
///   are routed by `sharding::shard_for(full_account, num_shards)`, so accounts added at runtime
///   (for example from a database) do not require rebuilding the table. Without it, unknown
///   accounts are returned to the caller.
pub struct Dispatcher {
    /// Shard senders (one Sender per Shard)
    shard_txs: Vec<Sender<ShardMessage>>,
    /// Number of shards
    num_shards: usize,
    /// Account-to-shard mapping table (used in ordered-assignment mode)
    account_to_shard: Arc<HashMap<AccountKey, usize>>,
    /// Route accounts missing from the table by hash instead of rejecting them
    hash_fallback: bool,
}

impl Dispatcher {
    /// Creates a new Dispatcher (routing via the mapping table)
    ///
    /// # Arguments
    /// - `shard_txs`: list of shard senders
    /// - `account_to_shard`: account-to-shard mapping table
    ///
    /// `shard_txs` may be empty (0 shards) — this corresponds to the zero-shards graceful path
    /// of `control_channel::handle_stop_sending`, in which case `route_shard`/`broadcast` are
    /// both no-ops.
    pub fn new(shard_txs: Vec<Sender<ShardMessage>>, account_to_shard: HashMap<AccountKey, usize>) -> Self {
        let num_shards = shard_txs.len();

        Self {
            shard_txs,
            num_shards,
            account_to_shard: Arc::new(account_to_shard),
            hash_fallback: false,
        }
    }

    /// Hash-only routing: every account goes to `shard_for(full_account, num_shards)`.
    pub fn hashed(shard_txs: Vec<Sender<ShardMessage>>) -> Self {
        Self::new(shard_txs, HashMap::new()).with_hash_fallback()
    }

    /// Accounts missing from the mapping table are routed by hash
    /// (`shard_for(full_account, num_shards)`) instead of being returned to the caller.
    pub fn with_hash_fallback(mut self) -> Self {
        self.hash_fallback = true;
        self
    }

    /// Shard chosen by hash for an account (same rule as `sharding::shard_for` on the 11-char
    /// full account); `None` when there are no shards.
    pub fn hash_shard(&self, account: &AccountKey) -> Option<usize> {
        if self.num_shards == 0 {
            return None;
        }
        let key = format!("{}{}", account.fund_code, account.account_id);
        Some(crate::sharding::shard_for(&key, self.num_shards))
    }

    /// Routing function: looks up which Shard the account_id should be dispatched to
    ///
    /// # Routing rules
    /// Uses the mapping table; returns None when the account is not in the table
    ///
    /// # Properties
    /// - The same account_id always routes to the same shard
    /// - Ensures Changes for the same account are processed in order
    #[inline]
    pub fn route_shard(&self, account: &AccountKey) -> Option<usize> {
        match self.account_to_shard.get(account) {
            Some(idx) => Some(*idx),
            None if self.hash_fallback => self.hash_shard(account),
            None => None,
        }
    }

    /// Batch routing: dispatches multiple Changes to their corresponding Shards
    ///
    /// # Arguments
    /// - `changes`: list of Changes to dispatch
    ///
    /// # Behavior
    /// - Looks up the shard_idx from each Change's account_id
    /// - Sends to the corresponding Shard over the channel
    /// - Logs a warning when the account is not in the mapping table
    pub fn route_batch(&self, changes: Vec<Change>) {
        for change in changes {
            let account = change.account();

            match self.route_shard(&account) {
                Some(shard_idx) => {
                    if let Err(e) = self.shard_txs[shard_idx].send(ShardMessage::Change(change)) {
                        let shd = shard_no(shard_idx);
                        warn!("common.rmdisp: rm-path.shard.send.failed shd={shd} err=\"{e}\"");
                    }
                }
                None => {
                    warn!("common.rmdisp: rm-path.shard.no-mapping acct={account}");
                }
            }
        }
    }

    /// Single routing: dispatches one Change to the corresponding Shard.
    ///
    /// When the account is not in the mapping table, the `Change` is **handed back to the
    /// caller** (`Err`) intact rather than dropped on the spot.
    ///
    /// This return value is deliberate: the mapping table is built from the account list the
    /// account service is responsible for, so a lookup miss means the account does not belong
    /// to this service at all — yet by then the order has already been assigned an ID and
    /// written into the order cache. Dropping it here would leave the client stuck at
    /// "sent, awaiting report" until it times out on its own, while the order in the cache
    /// stays live forever. Only the caller holds the channel to reply to the client, so the
    /// failure must be returned.
    ///
    /// `#[must_use]`: ignoring the return value would silently swallow the order again, so the
    /// compiler enforces handling.
    #[must_use = "when the account is not in this service's mapping table the client must be replied to, otherwise the order silently disappears"]
    #[allow(clippy::result_large_err)]
    pub fn route_single(&self, change: Change) -> Result<(), Change> {
        let account = change.account();

        #[cfg(target_os = "linux")]
        let tid = unsafe { libc::syscall(libc::SYS_gettid) as i64 };
        #[cfg(not(target_os = "linux"))]
        let tid = 0i64;

        match self.route_shard(&account) {
            Some(shard_idx) => {
                let shd = shard_no(shard_idx);
                debug!("common.rmdisp: rm-path.shard.route.dispatch acct={account} shd={shd} tid={tid}");

                match self.shard_txs[shard_idx].send(ShardMessage::Change(change)) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        warn!("common.rmdisp: rm-path.shard.send.failed shd={shd} err=\"{e}\"");
                        // The shard worker has exited, so this one also has nobody to handle
                        // it; recover the Change and hand it back to the caller to reply to
                        // the client, for the same reason as no-mapping.
                        match e.into_inner() {
                            ShardMessage::Change(c) => Err(c),
                            _ => Ok(()),
                        }
                    }
                }
            }
            None => {
                warn!("common.rmdisp: rm-path.shard.no-mapping acct={account} whitelist=group tid={tid}");
                Err(change)
            }
        }
    }

    /// Returns the number of Shards
    pub fn num_shards(&self) -> usize {
        self.num_shards
    }

    /// Broadcasts a message to all Shards (for lifecycle control such as InitEngine /
    /// ShutdownEngine)
    pub fn broadcast(&self, msg_factory: impl Fn() -> ShardMessage) {
        for (idx, tx) in self.shard_txs.iter().enumerate() {
            if let Err(e) = tx.send(msg_factory()) {
                let shd = shard_no(idx);
                warn!("common.rmdisp: rm-path.shard.broadcast.failed shd={shd} err=\"{e}\"");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_id::FullAccount;
    use crate::market::Price;
    use crate::order_types::{OrdType, Side, TimeInForce};
    use crate::wire::order::OrderNew;
    use crossbeam_channel::{unbounded, Receiver};

    fn order_for(account: &str, order_id: u64) -> Change {
        let fa: FullAccount = format!("A001{account}").parse().unwrap();
        Change::from_new_order(
            OrderNew {
                order_id,
                full_account: fa,
                client_order_id: format!("CL-{order_id}"),
                market: None,
                symbol: "EURUSD".into(),
                side: Side::Buy,
                ord_type: OrdType::Limit,
                tif: TimeInForce::Day,
                price: Price::new(108345, 5).unwrap(),
                qty: 1000,
            },
            1,
        )
    }

    fn dispatcher(num_shards: usize, accounts: &[&str]) -> (Dispatcher, Vec<Receiver<ShardMessage>>) {
        let mut txs = Vec::new();
        let mut rxs = Vec::new();
        for _ in 0..num_shards {
            let (tx, rx) = unbounded();
            txs.push(tx);
            rxs.push(rx);
        }
        let mapping = accounts
            .iter()
            .enumerate()
            .map(|(i, a)| (AccountKey::new("A001", a), i % num_shards.max(1)))
            .collect();
        (Dispatcher::new(txs, mapping), rxs)
    }

    #[test]
    fn same_account_always_routes_to_same_shard() {
        let (d, _rx) = dispatcher(2, &["0000001", "0000002", "0000003"]);
        let key = AccountKey::new("A001", "0000001");
        let first = d.route_shard(&key);
        assert!(first.is_some());
        for _ in 0..10 {
            assert_eq!(d.route_shard(&key), first);
        }
        assert_eq!(d.route_shard(&AccountKey::new("A001", "9999999")), None);
        assert_eq!(d.num_shards(), 2);
    }

    #[test]
    fn route_single_delivers_or_returns_change() {
        let (d, rxs) = dispatcher(2, &["0000001", "0000002"]);
        assert!(d.route_single(order_for("0000002", 7)).is_ok());
        let msg = rxs[1].try_recv().unwrap();
        assert!(matches!(msg, ShardMessage::Change(c) if c.order_id() == Some(7)));

        let unknown = order_for("0000099", 8);
        let back = d.route_single(unknown.clone()).unwrap_err();
        assert_eq!(back, unknown);
    }

    #[test]
    fn hash_fallback_routes_unknown_accounts_consistently() {
        let (d, rxs) = dispatcher(3, &["0000001"]);
        let d = d.with_hash_fallback();
        let known = AccountKey::new("A001", "0000001");
        assert_eq!(d.route_shard(&known), Some(0), "mapping table takes precedence");
        let unknown = AccountKey::new("A001", "0000099");
        let expected = crate::sharding::shard_for("A0010000099", 3);
        assert_eq!(d.route_shard(&unknown), Some(expected));
        assert!(d.route_single(order_for("0000099", 9)).is_ok());
        assert!(matches!(rxs[expected].try_recv().unwrap(), ShardMessage::Change(c) if c.order_id() == Some(9)));

        let (txs, _rxs2): (Vec<_>, Vec<_>) = (0..4).map(|_| unbounded()).unzip();
        let h = Dispatcher::hashed(txs);
        assert_eq!(
            h.route_shard(&unknown),
            Some(crate::sharding::shard_for("A0010000099", 4))
        );
        let (none, _) = dispatcher(0, &[]);
        assert_eq!(none.with_hash_fallback().route_shard(&unknown), None);
    }

    #[test]
    fn route_single_returns_change_when_shard_is_gone() {
        let (d, rxs) = dispatcher(1, &["0000001"]);
        drop(rxs);
        assert!(d.route_single(order_for("0000001", 1)).is_err());
    }

    #[test]
    fn route_batch_preserves_per_account_order() {
        let (d, rxs) = dispatcher(2, &["0000001", "0000002"]);
        let changes = (1..=6)
            .map(|i| order_for(if i % 2 == 0 { "0000002" } else { "0000001" }, i))
            .collect();
        d.route_batch(changes);
        let ids = |rx: &Receiver<ShardMessage>| -> Vec<u64> {
            rx.try_iter()
                .filter_map(|m| match m {
                    ShardMessage::Change(c) => c.order_id(),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(ids(&rxs[0]), vec![1, 3, 5]);
        assert_eq!(ids(&rxs[1]), vec![2, 4, 6]);
    }

    #[test]
    fn broadcast_reaches_every_shard_and_zero_shards_is_noop() {
        let (d, rxs) = dispatcher(3, &[]);
        d.broadcast(|| ShardMessage::InitEngine);
        for rx in &rxs {
            assert!(matches!(rx.try_recv().unwrap(), ShardMessage::InitEngine));
        }
        let (empty, _) = dispatcher(0, &[]);
        empty.broadcast(|| ShardMessage::ShutdownEngine);
        assert_eq!(empty.num_shards(), 0);
    }
}
