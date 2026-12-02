//! The risk settings of an account as the manager protocol shows them ([`RiskView`],
//! [`RiskSummary`]), and the use of each pool estimated from the position service's orders.
//!
//! | Field | From |
//! |---|---|
//! | `version`, settings, `set_us`, `set_by` | the `risk` projection, when it belongs to the current risk day |
//! | `base_cash`, `adjustments.margin`, `base_qty`, `synced_us` | the day's baseline row (`null` while it is pending; an account the baseline does not name starts from nothing) |
//! | `adjustments.funding_adj` | the projection's funding adjustments of the day |
//! | `limit`, `lower`, `upper` | the risk crate's conversion over the effective baseline |
//! | `used_est` | the risk crate's estimate over the day's fills and the working FX orders (at the mark), plus what the open A-share buy orders hold; `null` without an answer of the position service |
//! | `qty_now` | the position service's cash-class position |
//! | `mode`, `market_off` | the modes and markets the account service named in its baseline request |
//!
//! Pools: every currency of the baseline cash, of a limit setting or of a funding adjustment,
//! and CNY for an account trading A-shares. Levels: every symbol held at the baseline or with a
//! setting, held ones first (largest absolute baseline first), then by symbol.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{
    risk_level_key, risk_limit_key, RiskAdjustments, RiskLevelView, RiskMarketSummary, RiskMarketView, RiskPoolView,
    RiskSummary, RiskView, UserRef,
};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::admin::{CashQuery, PnlQuery, PnlRow, PositionFilter};
use kunlun_common::position::{Amount, Ccy, FundScope, PnlLevel, PositionAdminQuery, AMOUNT_SCALE};
use kunlun_common::risk::{QtyUnit, RiskDay};
use kunlun_risk::{EstimateItem, Validator};
use serde_json::Value;

use super::events::{level_state, limit_state, margin_of};
use super::projection::Projection;
use super::AccountDay;
use crate::position_link::{PositionError, PositionLink};
use crate::store::model::Account;
use crate::store::State;

/// What a view reads besides the account.
pub struct Ctx<'a> {
    /// The state.
    pub state: &'a State,
    /// Market rules.
    pub validator: &'a Validator,
    /// The current risk day.
    pub day: RiskDay,
}

/// The position service's figures of the accounts of one read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PositionRead {
    /// Cash-class position now, per account, market and symbol.
    pub qty: BTreeMap<(FullAccount, Market, String), i64>,
    /// The day's fills of each account, one item per order (its quantity and average price),
    /// by order id.
    pub fills: BTreeMap<FullAccount, Vec<EstimateItem>>,
    /// The working FX orders of each account, priced at the mark.
    pub working: BTreeMap<FullAccount, Vec<EstimateItem>>,
    /// What open A-share buy orders hold, per account and currency.
    pub orders: BTreeMap<(FullAccount, Ccy), Amount>,
}

fn u64_of(r: &PnlRow, k: &str) -> u64 {
    r.extra.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn item(r: &PnlRow, side: Side, price: Price, qty: u64) -> Option<EstimateItem> {
    let symbol = r.extra.get("symbol").and_then(Value::as_str)?.to_string();
    (qty > 0).then_some(EstimateItem {
        market: r.market,
        symbol,
        side,
        price,
        qty,
    })
}

impl PositionRead {
    /// The figures of order, symbol and cash answers.
    pub fn of(orders: &[PnlRow], symbols: &[PnlRow], cash: &[kunlun_common::position::admin::CashRow]) -> Self {
        let mut out = Self::default();
        for r in symbols {
            let (Some(a), Some(sym)) = (r.full_account, r.extra.get("symbol").and_then(Value::as_str)) else {
                continue;
            };
            if u64_of(r, "trade_class") == 0 {
                out.qty.insert(
                    (a, r.market, sym.to_string()),
                    r.extra.get("qty").and_then(Value::as_i64).unwrap_or(0),
                );
            }
        }
        let mut by_id: Vec<(u64, FullAccount, EstimateItem, bool)> = Vec::new();
        for r in orders {
            let Some(a) = r.full_account else {
                continue;
            };
            if r.extra.get("row").and_then(Value::as_str) != Some("order") || u64_of(r, "trade_class") != 0 {
                continue;
            }
            let Ok(side) = serde_json::from_value::<Side>(r.extra.get("side").cloned().unwrap_or(Value::Null)) else {
                continue;
            };
            let id = u64_of(r, "order_id");
            let fill_qty = u64_of(r, "fill_qty");
            let fill_amt = r
                .extra
                .get("fill_amt")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Amount>().ok());
            if let Some(px) = fill_amt.and_then(|amt| amt.per_qty_trunc(i64::try_from(fill_qty).ok()?, AMOUNT_SCALE)) {
                if let Some(it) = item(r, side, px, fill_qty) {
                    by_id.push((id, a, it, true));
                }
            }
            let status =
                serde_json::from_value::<OrdStatus>(r.extra.get("status").cloned().unwrap_or(Value::Null)).ok();
            let open = status.is_none_or(|s| !s.is_terminal());
            let leaves = u64_of(r, "order_qty").saturating_sub(u64_of(r, "cum_qty"));
            let mark = r
                .extra
                .get("mark")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Price>().ok());
            if r.market == Market::Fx && open && leaves > 0 {
                if let Some(it) = mark.and_then(|px| item(r, side, px, leaves)) {
                    by_id.push((id, a, it, false));
                }
            }
        }
        by_id.sort_by_key(|(id, _, _, _)| *id);
        for (_, a, it, fill) in by_id {
            if fill {
                out.fills.entry(a).or_default().push(it)
            } else {
                out.working.entry(a).or_default().push(it)
            }
        }
        for c in cash {
            if !c.orders.is_zero() {
                out.orders.insert((c.full_account, c.ccy), c.orders);
            }
        }
        out
    }

    /// The estimated use of every pool of `full` over `basis`.
    pub fn used(
        &self,
        validator: &Validator,
        basis: &kunlun_risk::AccountBasis<'_>,
        full: &FullAccount,
    ) -> BTreeMap<Ccy, Amount> {
        let none = Vec::new();
        let mut used = validator.estimate_used(
            basis,
            self.fills.get(full).unwrap_or(&none),
            self.working.get(full).unwrap_or(&none),
        );
        for ((a, ccy), held) in self.orders.range((*full, Ccy([0; 3]))..) {
            if a != full {
                break;
            }
            *used.entry(*ccy).or_default() += *held;
        }
        used
    }
}

/// Reads the orders and cash (and, with `positions`, the symbol rows) of `funds` (or one
/// `account`) from the position service.
pub async fn read_position(
    link: &PositionLink,
    funds: FundScope,
    account: Option<FullAccount>,
    positions: bool,
) -> Result<PositionRead, PositionError> {
    let filter = PositionFilter {
        account,
        ..PositionFilter::default()
    };
    let orders_q = PositionAdminQuery::Pnl(PnlQuery {
        request_id: link.query_id(),
        level: PnlLevel::Order,
        funds: funds.clone(),
        filter: filter.clone(),
    });
    let cash_q = PositionAdminQuery::Cash(CashQuery {
        request_id: link.query_id(),
        funds: funds.clone(),
        account,
        ccy: None,
    });
    let symbols_q = PositionAdminQuery::Pnl(PnlQuery {
        request_id: link.query_id(),
        level: PnlLevel::Symbol,
        funds,
        filter,
    });
    let (orders, cash) = tokio::join!(link.ask(&orders_q), link.ask(&cash_q));
    let (orders, cash) = (orders?, cash?);
    let symbols = if positions {
        link.ask(&symbols_q).await?.rows
    } else {
        Vec::new()
    };
    Ok(PositionRead::of(&orders.rows, &symbols, &cash.cash))
}

fn user_ref(state: &State, id: Option<u64>) -> Option<UserRef> {
    let u = state.user(id?)?;
    Some(UserRef {
        id: u.id,
        username: u.username.clone(),
        display_name: u.display_name.clone(),
    })
}

/// What a view and a summary share: the pools and the levels of each market.
struct Parts {
    version: u64,
    synced_us: Option<i64>,
    pools: Vec<RiskPoolView>,
    markets: Vec<(RiskMarketView, u32)>,
}

fn parts(cx: &Ctx<'_>, a: &Account, pos: Option<&PositionRead>, with_levels: bool) -> Parts {
    let projection = Projection::of(a);
    let settings = projection.for_day(cx.day);
    let ad = AccountDay::of(cx.state, a, cx.day);
    let basis = ad.basis(&settings.funding_adj);
    let v = cx.validator;
    let mut ccys: BTreeSet<Ccy> = BTreeSet::new();
    if let Some(b) = &ad.baseline {
        ccys.extend(b.cash.iter().map(|c| c.ccy));
    }
    ccys.extend(settings.limits.iter().map(|l| l.ccy));
    ccys.extend(settings.funding_adj.iter().map(|f| f.ccy));
    if a.markets.contains(&Market::CnA) {
        ccys.insert(Ccy::CNY);
    }
    let used = pos.map(|p| p.used(v, &basis, &a.full_account));
    let pools = ccys
        .into_iter()
        .map(|ccy| {
            let setting = settings.limit(ccy);
            let state = limit_state(v, &basis, ccy, setting);
            RiskPoolView {
                ccy,
                base_cash: ad
                    .baseline
                    .as_ref()
                    .map(|b| b.cash_of(ccy).map_or(Amount::ZERO, |c| c.cash)),
                adjustments: RiskAdjustments {
                    margin: margin_of(v, &basis, ccy),
                    funding_adj: settings.funding_adj(ccy),
                },
                limit_input: state.input,
                limit: state.limit,
                clamped: state.clamped,
                used_est: used.as_ref().map(|u| u.get(&ccy).copied().unwrap_or(Amount::ZERO)),
                source: state.source,
                set_us: setting.and_then(|s| s.set_us),
                set_by: setting.and_then(|_| user_ref(cx.state, projection.set_by(&risk_limit_key(ccy)))),
                markets: Market::ALL
                    .into_iter()
                    .filter(|m| a.markets.contains(m) && v.rules().get(*m).is_some_and(|r| r.serves_pool(ccy)))
                    .collect(),
            }
        })
        .collect();
    let markets = Market::ALL
        .into_iter()
        .filter(|m| a.markets.contains(m))
        .map(|m| {
            let rules = v.rules().get(m);
            let mut symbols: BTreeSet<String> = settings.levels_of(m).iter().map(|l| l.symbol.clone()).collect();
            if let (Some(b), Some(r)) = (&ad.baseline, rules) {
                symbols.extend(
                    b.positions
                        .iter()
                        .filter(|p| p.market == m && r.baseline_position(p).base_qty != 0)
                        .map(|p| p.symbol.clone()),
                );
            }
            let count = u32::try_from(symbols.len()).unwrap_or(u32::MAX);
            let mut levels: Vec<RiskLevelView> = if with_levels {
                symbols
                    .iter()
                    .map(|sym| {
                        let setting = settings.level(m, sym);
                        let st = level_state(v, &basis, m, sym, setting);
                        RiskLevelView {
                            symbol: sym.clone(),
                            base_qty: v.base_qty(&basis, m, sym),
                            qty_now: pos.map(|p| p.qty.get(&(a.full_account, m, sym.clone())).copied().unwrap_or(0)),
                            lower_input: st.lower_input,
                            lower: st.lower,
                            upper_input: st.upper_input,
                            upper: st.upper,
                            source: st.source,
                            set_us: setting.and_then(|s| s.set_us),
                            set_by: setting
                                .and_then(|_| user_ref(cx.state, projection.set_by(&risk_level_key(m, sym)))),
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            levels.sort_by(|x, y| {
                let size = |l: &RiskLevelView| l.base_qty.or(l.qty_now).unwrap_or(0).unsigned_abs();
                size(y).cmp(&size(x)).then_with(|| x.symbol.cmp(&y.symbol))
            });
            let day = ad.day_baseline.as_ref();
            let view = RiskMarketView {
                market: m,
                mode: day.and_then(|d| d.modes.get(&m).copied()),
                market_off: day.is_some_and(|d| !d.markets.contains(&m)),
                qty_unit: QtyUnit::for_market(m),
                levels,
            };
            (view, count)
        })
        .collect();
    Parts {
        version: projection.version(),
        synced_us: ad.day_baseline.as_ref().map(|d| d.synced_us),
        pools,
        markets,
    }
}

/// The view of `a` (`risk.get` and the writes); `pos` the position service's figures, `None`
/// without them.
pub fn risk_view(cx: &Ctx<'_>, a: &Account, pos: Option<&PositionRead>) -> RiskView {
    let p = parts(cx, a, pos, true);
    RiskView {
        full_account: a.full_account,
        fund_code: a.fund_code.clone(),
        version: p.version,
        day: Some(cx.day),
        synced_us: p.synced_us,
        pools: p.pools,
        markets: p.markets.into_iter().map(|(m, _)| m).collect(),
    }
}

/// The `risk.list` row of `a`.
pub fn risk_summary(cx: &Ctx<'_>, a: &Account, pos: Option<&PositionRead>) -> RiskSummary {
    let projection = Projection::of(a);
    let settings = projection.for_day(cx.day);
    let p = parts(cx, a, pos, false);
    RiskSummary {
        full_account: a.full_account,
        fund_code: a.fund_code.clone(),
        name: a.name.clone(),
        version: p.version,
        day: Some(cx.day),
        synced_us: p.synced_us,
        pools: p.pools,
        markets: p
            .markets
            .into_iter()
            .map(|(m, count)| RiskMarketSummary {
                market: m.market,
                market_off: m.market_off,
                levels: count,
                adjusted: u32::try_from(settings.levels_of(m.market).len()).unwrap_or(u32::MAX),
            })
            .collect(),
        last_change_us: projection.changed_us,
        last_change_by: projection.changed_by.and_then(|id| user_ref(cx.state, Some(id))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::position::admin::CashRow;
    use kunlun_common::position::admin::PnlFigures;
    use serde_json::{json, Map};

    fn row(level: PnlLevel, market: Market, extra: Value) -> PnlRow {
        PnlRow {
            level,
            node_key: String::new(),
            fund: Some("B001".into()),
            full_account: Some("B0010000001".parse().unwrap()),
            market,
            ccy: if market == Market::Fx { Ccy::USD } else { Ccy::CNY },
            trading_day: Some(20261110),
            accounts: None,
            funds: None,
            lc: None,
            lc_qty: None,
            round_since_day: None,
            ended_lc: None,
            ended_qty: None,
            dd_since_day: None,
            dd_base: None,
            dd_peak: None,
            mdd: None,
            mdd_capital: None,
            ended_mdd: None,
            ended_round_pnl: None,
            cash: None,
            intraday_sum: None,
            session: None,
            transfer_pnl: None,
            figures: PnlFigures::default(),
            extra: match extra {
                Value::Object(m) => m,
                _ => Map::new(),
            },
        }
    }

    #[test]
    fn orders_become_fills_and_working_fx_orders() {
        let a: FullAccount = "B0010000001".parse().unwrap();
        let orders = [
            row(
                PnlLevel::Order,
                Market::CnA,
                json!({"row": "carry", "symbol": "600519", "qty": 100}),
            ),
            row(
                PnlLevel::Order,
                Market::Fx,
                json!({"row": "order", "symbol": "EURUSD", "trade_class": 0, "order_id": 9, "side": "Buy", "status": "PartiallyFilled", "order_qty": 100000, "cum_qty": 40000, "fill_qty": 40000, "fill_amt": "43338", "mark": "1.0840"}),
            ),
            row(
                PnlLevel::Order,
                Market::CnA,
                json!({"row": "order", "symbol": "600519", "trade_class": 0, "order_id": 7, "side": "Buy", "status": "Filled", "order_qty": 100, "cum_qty": 100, "fill_qty": 100, "fill_amt": "150000"}),
            ),
            row(
                PnlLevel::Order,
                Market::CnA,
                json!({"row": "order", "symbol": "000001", "trade_class": 0, "order_id": 8, "side": "Buy", "status": "New", "order_qty": 1000, "cum_qty": 0, "fill_qty": 0, "fill_amt": "0"}),
            ),
        ];
        let symbols = [row(
            PnlLevel::Symbol,
            Market::CnA,
            json!({"symbol": "600519", "trade_class": 0, "qty": 2100, "q_open": 2000}),
        )];
        let cash = [CashRow {
            fund: "B001".into(),
            full_account: a,
            ccy: Ccy::CNY,
            transfers: Amount::ZERO,
            flows: Amount::ZERO,
            cash: Amount::ZERO,
            orders: "12000".parse().unwrap(),
            margin: Amount::ZERO,
            recallable: Amount::ZERO,
        }];
        let r = PositionRead::of(&orders, &symbols, &cash);
        let fills = &r.fills[&a];
        assert_eq!(
            fills.iter().map(|f| (f.symbol.as_str(), f.qty)).collect::<Vec<_>>(),
            [("600519", 100), ("EURUSD", 40_000)],
            "by order id"
        );
        assert_eq!(
            fills[1].price,
            "1.08345".parse::<Price>().unwrap().rescale(AMOUNT_SCALE).unwrap()
        );
        assert_eq!(
            r.working[&a]
                .iter()
                .map(|w| (w.symbol.as_str(), w.qty, w.price))
                .collect::<Vec<_>>(),
            [("EURUSD", 60_000, "1.0840".parse().unwrap())],
            "A-share orders count by their held cash"
        );
        assert_eq!(r.qty[&(a, Market::CnA, "600519".to_string())], 2100);
        assert_eq!(r.orders[&(a, Ccy::CNY)], "12000".parse::<Amount>().unwrap());
    }
}
