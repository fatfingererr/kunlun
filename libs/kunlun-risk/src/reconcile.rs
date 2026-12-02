//! Reconciliation of the order table with the account service's order cache after a restart. It
//! only reports differences (to log and count); nothing is corrected.
//!
//! | Kind | Meaning |
//! |---|---|
//! | `missing_in_engine` | the cache has a working order of a tracked market the engine does not hold |
//! | `missing_in_cache` | the engine holds working quantity of an order the cache does not list |
//! | `leaves` | working quantities differ |
//! | `filled` | filled quantities differ |
//! | `working` | a symbol's working buy or sell quantity differs from the sum of its orders |

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{classify_symbol, Market};
use kunlun_common::order_types::Side;

use crate::config::RiskConfig;
use crate::types::Store;

/// One order as the order cache holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSummary {
    /// Account.
    pub full_account: FullAccount,
    /// Order ID.
    pub order_id: u64,
    /// Market (`None`: told by the symbol's shape).
    pub market: Option<Market>,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// Order quantity.
    pub qty: u64,
    /// Filled quantity.
    pub cum_qty: u64,
    /// Working quantity.
    pub leaves_qty: u64,
}

/// What differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MismatchKind {
    /// The cache has a working order the engine does not hold.
    MissingInEngine,
    /// The engine holds working quantity of an order the cache does not list.
    MissingInCache,
    /// Working quantities differ.
    Leaves,
    /// Filled quantities differ.
    Filled,
    /// A symbol's working quantity differs from the sum of its orders.
    Working,
}

impl MismatchKind {
    /// Text form.
    pub const fn as_str(self) -> &'static str {
        match self {
            MismatchKind::MissingInEngine => "missing_in_engine",
            MismatchKind::MissingInCache => "missing_in_cache",
            MismatchKind::Leaves => "leaves",
            MismatchKind::Filled => "filled",
            MismatchKind::Working => "working",
        }
    }
}

/// One difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mismatch {
    /// Account.
    pub account: FullAccount,
    /// Order (`None` for a symbol total).
    pub order_id: Option<u64>,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// What differs.
    pub kind: MismatchKind,
    /// The engine's number.
    pub engine: i64,
    /// The cache's number (for `working`: the sum of the engine's orders).
    pub cache: i64,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "acct={} market={} symbol={} side={:?} kind={} engine={} cache={}",
            self.account,
            self.market,
            self.symbol,
            self.side,
            self.kind.as_str(),
            self.engine,
            self.cache
        )?;
        if let Some(id) = self.order_id {
            write!(f, " order={id}")?;
        }
        Ok(())
    }
}

fn qty(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// Compares the engine's orders of tracked markets with `orders`, the cache's orders of every
/// account of the shard.
pub fn compare(store: &Store, config: &RiskConfig, orders: &[OrderSummary]) -> Vec<Mismatch> {
    let mut out = Vec::new();
    let mut listed: BTreeSet<(FullAccount, u64)> = BTreeSet::new();
    for s in orders {
        listed.insert((s.full_account, s.order_id));
        let Some(market) = s.market.or_else(|| classify_symbol(&s.symbol).market()) else {
            continue;
        };
        if !config.mode(market).is_tracked() {
            continue;
        }
        let state = store.account(&s.full_account);
        let mk = |kind, engine, cache| Mismatch {
            account: s.full_account,
            order_id: Some(s.order_id),
            market,
            symbol: s.symbol.clone(),
            side: s.side,
            kind,
            engine,
            cache,
        };
        match state.and_then(|st| st.orders.get(&s.order_id)) {
            Some(o) => {
                if o.leaves != qty(s.leaves_qty) {
                    out.push(mk(MismatchKind::Leaves, o.leaves, qty(s.leaves_qty)));
                }
                if o.filled != qty(s.cum_qty) {
                    out.push(mk(MismatchKind::Filled, o.filled, qty(s.cum_qty)));
                }
            }
            None => {
                if s.leaves_qty > 0 {
                    let finished = state.is_some_and(|st| st.finished.contains(&s.order_id));
                    let kind = if finished {
                        MismatchKind::Leaves
                    } else {
                        MismatchKind::MissingInEngine
                    };
                    out.push(mk(kind, 0, qty(s.leaves_qty)));
                }
            }
        }
    }
    for (fa, st) in &store.accounts {
        let mut sums: BTreeMap<(Market, &str, u8), i64> = BTreeMap::new();
        for (id, o) in &st.orders {
            *sums.entry((o.market, o.symbol.as_str(), o.side.as_u8())).or_default() += o.leaves;
            if o.leaves > 0 && config.mode(o.market).is_tracked() && !listed.contains(&(*fa, *id)) {
                out.push(Mismatch {
                    account: *fa,
                    order_id: Some(*id),
                    market: o.market,
                    symbol: o.symbol.clone(),
                    side: o.side,
                    kind: MismatchKind::MissingInCache,
                    engine: o.leaves,
                    cache: 0,
                });
            }
        }
        for (m, book) in &st.books {
            for (name, sym) in book {
                for (side, working) in [(Side::Buy, sym.wb), (Side::Sell, sym.ws)] {
                    let sum = sums.get(&(*m, name.as_str(), side.as_u8())).copied().unwrap_or(0);
                    if working != sum {
                        out.push(Mismatch {
                            account: *fa,
                            order_id: None,
                            market: *m,
                            symbol: name.clone(),
                            side,
                            kind: MismatchKind::Working,
                            engine: working,
                            cache: sum,
                        });
                    }
                }
            }
        }
    }
    out
}
