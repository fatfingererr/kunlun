//! The risk plan of one account (query kind 10, [`RiskPlan`]): what the engine holds, as the
//! trading client shows it. Every market the configuration lists has a market item ([`markets`]),
//! `off` ones included, so a client reads each market's mode without guessing it from the rows.
//! Pools are ordered by currency and name the tracked markets that use them; symbols are ordered by
//! market and symbol, and only tracked markets have symbol rows.

use std::collections::BTreeSet;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::risk::{RiskPlan, RiskPlanHeader, RiskPlanMarket, RiskPlanPool, RiskPlanSymbol};

use crate::config::RiskConfig;
use crate::rules::Rulebook;
use crate::types::Store;

/// The market items of a plan: one per market `config` lists, in market order, with its mode and
/// whether its orders are accepted now (`ready`).
pub fn markets(config: &RiskConfig, ready: impl Fn(Market) -> bool) -> Vec<RiskPlanMarket> {
    config
        .markets
        .keys()
        .map(|m| RiskPlanMarket {
            market: *m,
            mode: config.mode(*m),
            ready: ready(*m),
        })
        .collect()
}

/// The plan of `account`; `ready` is the engine's readiness for the current day and `markets` the
/// market items ([`markets`]).
///
/// A pool names the tracked markets whose rules serve its currency and the tracked markets with an
/// order holding it (an FX pair quoted in a currency the market does not usually serve); an `off`
/// market is never named, whatever orders it still has.
pub fn build(
    store: &Store,
    account: &FullAccount,
    config: &RiskConfig,
    rules: &Rulebook,
    ready: bool,
    markets: Vec<RiskPlanMarket>,
) -> RiskPlan {
    let state = store.account(account);
    let version = state
        .and_then(|s| s.applied)
        .filter(|k| Some(k.day) == store.day)
        .map_or(0, |k| k.version);
    let header = RiskPlanHeader {
        day: store.day,
        ready,
        synced_us: if store.day.is_some() { store.synced_us } else { 0 },
        version,
    };
    let tracked = config.tracked_markets();
    let mut pools = Vec::new();
    let mut symbols = Vec::new();
    if let Some(s) = state {
        for (ccy, p) in &s.pools {
            let mut users: BTreeSet<Market> = tracked
                .iter()
                .copied()
                .filter(|m| rules.get(*m).is_some_and(|r| r.serves_pool(*ccy)))
                .collect();
            users.extend(
                s.orders
                    .values()
                    .filter(|o| o.pool == *ccy && tracked.contains(&o.market))
                    .map(|o| o.market),
            );
            pools.push(RiskPlanPool {
                ccy: *ccy,
                base_cash: p.base_cash,
                adj_margin: p.adj_margin,
                adj_funding: p.adj_funding,
                limit_input: p.input,
                limit: p.limit,
                used: p.used,
                remaining: p.remaining(),
                source: p.source,
                set_us: p.set_us,
                clamped: p.clamped,
                markets: users.into_iter().collect(),
            });
        }
        for m in &tracked {
            let Some(book) = s.books.get(m) else {
                continue;
            };
            let unit = rules
                .get(*m)
                .map_or(kunlun_common::risk::QtyUnit::for_market(*m), |r| r.qty_unit());
            let sell_rule = rules.get(*m).is_some_and(|r| r.has_sellable_rule());
            for (name, sym) in book {
                symbols.push(RiskPlanSymbol {
                    market: *m,
                    mode: config.mode(*m),
                    symbol: name.clone(),
                    qty_unit: unit,
                    base_qty: sym.base_qty,
                    lower: sym.lower,
                    upper: sym.upper,
                    lower_input: sym.lower_input,
                    upper_input: sym.upper_input,
                    qty_now: sym.qty_now(),
                    working_buy: sym.wb,
                    working_sell: sym.ws,
                    sellable: if sell_rule {
                        Some(sym.sellable().unwrap_or(-sym.sold - sym.ws))
                    } else {
                        None
                    },
                    source: sym.source,
                    set_us: sym.set_us,
                });
            }
        }
    }
    RiskPlan {
        header,
        markets,
        pools,
        symbols,
    }
}
