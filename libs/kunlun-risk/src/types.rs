//! Engine state: the [`Store`] of one shard with its accounts, and per account the limit pools,
//! the symbol books and the order table.
//!
//! The state only ever changes through [`crate::apply::apply`] of a write-ahead log record, so the
//! in-memory state, a snapshot plus the records after it, and the full log replayed from the
//! start are the same value. Everything serializes to JSON for the snapshot; maps are ordered so
//! the snapshot of a state is always the same bytes.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{LevelBound, LimitInput, RiskDay, RiskSettings, SettingSource};

/// State of one shard's engine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    /// Current risk day (`None` before the first baseline).
    pub day: Option<RiskDay>,
    /// Directory publication that started the day.
    #[serde(default)]
    pub generation: u64,
    /// `funding` generation the position service had acknowledged at the baseline.
    #[serde(default)]
    pub funding_generation: u64,
    /// When the baseline was read (microseconds since the Unix epoch).
    #[serde(default)]
    pub synced_us: i64,
    /// Markets with a baseline for `day`.
    #[serde(default)]
    pub markets: BTreeSet<Market>,
    /// Sequence number of the last record applied.
    #[serde(default)]
    pub last_lsn: u64,
    /// Accounts.
    #[serde(default)]
    pub accounts: BTreeMap<FullAccount, AccountState>,
}

impl Store {
    /// The account `account`, if it has state.
    pub fn account(&self, account: &FullAccount) -> Option<&AccountState> {
        self.accounts.get(account)
    }
}

/// Key of the settings applied to an account: risk day, then version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SettingsKey {
    /// Risk day of the settings.
    pub day: RiskDay,
    /// Version of the settings.
    pub version: u64,
}

/// State of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountState {
    /// The newest settings received (any day); `None` when the account has only defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<RiskSettings>,
    /// Key of the newest settings applied; kept when the settings are cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<SettingsKey>,
    /// Highest report sequence the position service had booked at the baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_seq_hwm: Option<u64>,
    /// A fill above `reply_seq_hwm` arrived since the baseline.
    #[serde(default)]
    pub past_hwm: bool,
    /// Limit pools by currency.
    #[serde(default)]
    pub pools: BTreeMap<Ccy, PoolState>,
    /// Symbol books by market and symbol.
    #[serde(default)]
    pub books: BTreeMap<Market, BTreeMap<String, SymbolState>>,
    /// Orders with quantity still working, or awaiting the end of a replace.
    #[serde(default)]
    pub orders: BTreeMap<u64, OpenOrder>,
    /// Orders of the day that left the table (fully filled, or closed with nothing in flight).
    #[serde(default)]
    pub finished: BTreeSet<u64>,
    /// Orders whose terminal release (cancel, expiry, rejection, failed forwarding) was applied.
    #[serde(default)]
    pub released: BTreeSet<u64>,
    /// Report sequences applied, by order.
    #[serde(default)]
    pub applied_seqs: BTreeMap<u64, BTreeSet<u64>>,
    /// Fills of markets whose baseline is the live position, since the last baseline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub day_fills: Vec<DayFill>,
}

impl AccountState {
    /// The pool of `ccy`.
    pub fn pool(&self, ccy: Ccy) -> Option<&PoolState> {
        self.pools.get(&ccy)
    }

    /// The book entry of `symbol` in `market`.
    pub fn symbol(&self, market: Market, symbol: &str) -> Option<&SymbolState> {
        self.books.get(&market).and_then(|b| b.get(symbol))
    }

    /// Whether the report sequence `seq` of `order_id` was applied.
    pub fn seq_applied(&self, order_id: u64, seq: u64) -> bool {
        self.applied_seqs.get(&order_id).is_some_and(|s| s.contains(&seq))
    }

    /// Whether `order_id` was held today (still working or finished).
    pub fn knows_order(&self, order_id: u64) -> bool {
        self.orders.contains_key(&order_id) || self.finished.contains(&order_id)
    }

    /// The settings in effect on `day`: the intent when it belongs to that day.
    pub fn settings_for(&self, day: RiskDay) -> Option<&RiskSettings> {
        self.intent.as_ref().filter(|s| s.day == day)
    }
}

/// One limit pool (account × currency).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolState {
    /// Cash at the baseline.
    pub base_cash: Amount,
    /// Deducted from the baseline: the unrealized loss of margin positions (not below 0).
    pub adj_margin: Amount,
    /// Net cash transferred since the baseline (signed).
    pub adj_funding: Amount,
    /// The limit as given.
    pub input: LimitInput,
    /// Where the limit comes from.
    pub source: SettingSource,
    /// When the manager set it (0 for the default).
    pub set_us: i64,
    /// The limit as an amount.
    pub limit: Amount,
    /// An amount above the effective baseline was cut to it.
    pub clamped: bool,
    /// Use of the pool by every market.
    pub used: Amount,
}

impl Default for PoolState {
    fn default() -> Self {
        Self {
            base_cash: Amount::ZERO,
            adj_margin: Amount::ZERO,
            adj_funding: Amount::ZERO,
            input: LimitInput::DEFAULT,
            source: SettingSource::Default,
            set_us: 0,
            limit: Amount::ZERO,
            clamped: false,
            used: Amount::ZERO,
        }
    }
}

impl PoolState {
    /// The effective baseline: `max(0, base_cash − adj_margin + adj_funding)`.
    pub fn effective_base(&self) -> Amount {
        crate::convert::effective_base(self.base_cash, self.adj_margin, self.adj_funding)
    }

    /// `limit − used` (may be negative).
    pub fn remaining(&self) -> Amount {
        self.limit - self.used
    }
}

/// One symbol of an account (account × market × symbol).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolState {
    /// Position at the baseline (signed).
    pub base_qty: i64,
    /// Quantity the market's own rule lets the account sell at the baseline (A-shares T+1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sellable_base: Option<i64>,
    /// Bought today.
    pub bought: i64,
    /// Sold today.
    pub sold: i64,
    /// Working buy quantity.
    pub wb: i64,
    /// Working sell quantity.
    pub ws: i64,
    /// Lower inventory level.
    pub lower: i64,
    /// Upper inventory level.
    pub upper: i64,
    /// Lower level as given.
    pub lower_input: LevelBound,
    /// Upper level as given.
    pub upper_input: LevelBound,
    /// Where the levels come from.
    pub source: SettingSource,
    /// When the manager set them (0 for the default).
    pub set_us: i64,
}

impl Default for SymbolState {
    /// A symbol not held at the baseline and without a setting: levels `[0, 0]`.
    fn default() -> Self {
        Self {
            base_qty: 0,
            sellable_base: None,
            bought: 0,
            sold: 0,
            wb: 0,
            ws: 0,
            lower: 0,
            upper: 0,
            lower_input: LevelBound::DEFAULT_LOWER,
            upper_input: LevelBound::DEFAULT_UPPER,
            source: SettingSource::Default,
            set_us: 0,
        }
    }
}

impl SymbolState {
    /// `base_qty + bought − sold`.
    pub fn qty_now(&self) -> i64 {
        self.base_qty.saturating_add(self.bought).saturating_sub(self.sold)
    }

    /// What the market's own rule still lets the account sell: the sellable baseline minus the
    /// day's sells and the working sells; `None` where the market has no such rule.
    pub fn sellable(&self) -> Option<i64> {
        self.sellable_base
            .map(|b| b.saturating_sub(self.sold).saturating_sub(self.ws))
    }
}

/// How a replace request changes an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplaceSpec {
    /// New limit price.
    Price {
        /// Price.
        price: Price,
    },
    /// New total order quantity.
    Qty {
        /// Quantity.
        qty: u64,
    },
}

/// A replace request that passed and whose outcome has not arrived.
///
/// An order may have several at once. A `ReplaceSuccess` settles the one whose new price or new
/// quantity matches the report, the oldest when none matches; a `ReplaceReject` reverts the
/// oldest; a replace that definitely did not leave the account service reverts the newest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReplace {
    /// ID of the replace request.
    pub request_id: u64,
    /// The change asked for.
    pub change: ReplaceSpec,
    /// Reserved price before the request.
    pub reserved_before: Price,
    /// Reserved price after the request.
    pub reserved_after: Price,
    /// Working quantity added at the request.
    pub leaves_delta: i64,
    /// Opening part added at the request.
    pub open_delta: i64,
    /// Closing part added at the request.
    pub close_delta: i64,
    /// Pool use added at the request.
    pub usage_delta: Amount,
}

/// One order in the table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOrder {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// A market order (no reserved price).
    #[serde(default)]
    pub market_order: bool,
    /// Pool the order uses.
    pub pool: Ccy,
    /// Price the use was measured at; only ever rises.
    pub reserved_px: Price,
    /// Total order quantity.
    pub qty: i64,
    /// Working quantity (also counted in the symbol's working buy or sell quantity).
    pub leaves: i64,
    /// Filled quantity.
    pub filled: i64,
    /// Unfilled part that opens a position (holds the pool).
    pub open_left: i64,
    /// Unfilled part that closes a position.
    pub close_left: i64,
    /// Pool use held for the unfilled opening part.
    pub held: Amount,
    /// Version of the market rules that measured the order.
    pub rules_version: u32,
    /// Risk day the order was held on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<RiskDay>,
    /// Its terminal release was applied; it stays while fills are in flight.
    #[serde(default)]
    pub closed: bool,
    /// Held although the checks refused it (shadow mode).
    #[serde(default)]
    pub shadow: bool,
    /// Replace requests awaiting their outcome, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_replaces: Vec<PendingReplace>,
    /// IDs of every replace request seen for the order.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub replace_ids: BTreeSet<u64>,
}

impl OpenOrder {
    /// Whether nothing works any more: no working quantity and no replace awaiting its outcome.
    pub fn is_done(&self) -> bool {
        self.leaves <= 0 && self.pending_replaces.is_empty()
    }
}

/// A fill of a market whose baseline is the live position, kept until the next baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayFill {
    /// Report sequence.
    pub reply_seq: u64,
    /// When it was recorded (microseconds since the Unix epoch).
    pub ts_us: i64,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Signed quantity (buy positive).
    pub qty: i64,
}
