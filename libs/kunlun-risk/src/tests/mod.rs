//! Engine tests: the worked examples of the A-share and FX rules, the market-independent core
//! with fake rules, arrival-order convergence, recovery and the `risk-wal` tool.

mod cna_example;
mod core;
mod fx_example;
mod permutations;
mod recovery;
mod tool;

use std::path::Path;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdType, Side, TimeInForce};
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{
    BaselineAccount, BaselineCash, BaselinePosition, LevelBound, LevelSetting, LimitInput, LimitSetting, RiskBaseline,
    RiskDay, RiskMode, RiskSettings,
};
use kunlun_common::risk_management::{AccountKey, LeavesChange, ReplyKind};
use kunlun_common::wire::codec::ReplaceChange;
use kunlun_common::wire::order::{OrderNew, OrderReplace};

use crate::config::{MarketConfig, RiskConfig};
use crate::engine::{Decision, Engine, Verdict};
use crate::types::{PoolState, SymbolState};

pub(crate) const ACCOUNT: &str = "A0010000001";

pub(crate) fn fa() -> FullAccount {
    ACCOUNT.parse().unwrap()
}

pub(crate) fn acct() -> AccountKey {
    AccountKey::from(&fa())
}

pub(crate) fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

pub(crate) fn px(s: &str) -> Price {
    s.parse().unwrap()
}

pub(crate) fn day(s: &str) -> RiskDay {
    s.parse().unwrap()
}

/// A configuration with `modes` and 1 MiB log files.
pub(crate) fn config(modes: &[(Market, RiskMode)]) -> RiskConfig {
    let mut cfg = RiskConfig::with_modes(modes);
    cfg.wal_prealloc_mb = 1;
    cfg
}

pub(crate) fn config_with(market: Market, mc: MarketConfig) -> RiskConfig {
    let mut cfg = config(&[]);
    cfg.markets.insert(market, mc);
    cfg
}

pub(crate) fn open(dir: &Path, cfg: &RiskConfig) -> Engine {
    Engine::open(dir, cfg).unwrap()
}

pub(crate) fn limit_order(id: u64, market: Market, symbol: &str, side: Side, price: &str, qty: u64) -> OrderNew {
    OrderNew {
        order_id: id,
        full_account: fa(),
        client_order_id: format!("N{id}"),
        market: Some(market),
        symbol: symbol.into(),
        side,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: px(price),
        qty,
    }
}

pub(crate) fn market_order(id: u64, market: Market, symbol: &str, side: Side, qty: u64) -> OrderNew {
    OrderNew {
        ord_type: OrdType::Market,
        price: Price::ZERO,
        ..limit_order(id, market, symbol, side, "1", qty)
    }
}

pub(crate) fn replace(request_id: u64, orig: u64, change: ReplaceChange) -> OrderReplace {
    OrderReplace {
        order_id: request_id,
        orig_order_id: orig,
        full_account: fa(),
        client_order_id: format!("R{request_id}"),
        orig_client_order_id: format!("N{orig}"),
        change,
    }
}

pub(crate) fn trade(id: u64, symbol: &str, side: Side, qty: u64, price: &str, seq: u64) -> ReplyKind {
    ReplyKind::TradeReport {
        account: acct(),
        order_id: id,
        symbol: symbol.into(),
        side,
        filled_qty: qty,
        filled_price: px(price),
        reply_seq: Some(seq),
    }
}

pub(crate) fn cancel(id: u64, symbol: &str, side: Side, before: u64, after: u64) -> ReplyKind {
    ReplyKind::CancelSuccess {
        account: acct(),
        order_id: id,
        symbol: symbol.into(),
        side,
        original_price: None,
        original_quantity: before,
        filled_quantity: 0,
        leaves_change: Some(LeavesChange { before, after }),
    }
}

pub(crate) fn cash(ccy: Ccy, cash: &str, margin: &str) -> BaselineCash {
    BaselineCash {
        ccy,
        cash: amt(cash),
        margin: amt(margin),
    }
}

pub(crate) fn pos(market: Market, symbol: &str, qty: i64, q_open: i64) -> BaselinePosition {
    BaselinePosition {
        market,
        symbol: symbol.into(),
        qty,
        q_open,
        synced_us: None,
    }
}

pub(crate) fn account_row(cash: Vec<BaselineCash>, positions: Vec<BaselinePosition>) -> BaselineAccount {
    BaselineAccount {
        full_account: fa(),
        fund_code: Some("A001".into()),
        cash,
        positions,
        reply_seq_hwm: None,
    }
}

pub(crate) fn baseline(d: RiskDay, markets: &[Market], accounts: Vec<BaselineAccount>) -> RiskBaseline {
    RiskBaseline {
        day: d,
        generation: 7,
        funding_generation: 7,
        synced_us: crate::engine::now_us(),
        markets: markets.to_vec(),
        accounts,
    }
}

pub(crate) fn settings(version: u64, d: RiskDay) -> RiskSettings {
    RiskSettings::new(version, d)
}

pub(crate) fn with_limit(mut s: RiskSettings, ccy: Ccy, bp: u32) -> RiskSettings {
    s.limits.retain(|l| l.ccy != ccy);
    s.limits.push(LimitSetting {
        ccy,
        input: LimitInput::Pct { bp },
        set_us: Some(1_000),
    });
    s
}

pub(crate) fn with_level(
    mut s: RiskSettings,
    market: Market,
    symbol: &str,
    lower: Option<i64>,
    upper: Option<i64>,
) -> RiskSettings {
    let rows = s.levels.entry(market).or_default();
    rows.retain(|r| r.symbol != symbol);
    rows.push(LevelSetting {
        symbol: symbol.into(),
        lower: lower.map(|qty| LevelBound::Qty { qty }),
        upper: upper.map(|qty| LevelBound::Qty { qty }),
        set_us: Some(2_000),
    });
    s
}

pub(crate) fn pool(e: &Engine, ccy: Ccy) -> PoolState {
    e.store()
        .account(&fa())
        .and_then(|s| s.pool(ccy))
        .cloned()
        .unwrap_or_default()
}

pub(crate) fn sym(e: &Engine, market: Market, symbol: &str) -> SymbolState {
    e.store()
        .account(&fa())
        .and_then(|s| s.symbol(market, symbol))
        .cloned()
        .unwrap_or_default()
}

#[track_caller]
pub(crate) fn assert_pass(d: &Decision) {
    assert_eq!(d.verdict, Verdict::Pass, "{d:?}");
}

#[track_caller]
pub(crate) fn assert_reject(d: &Decision, code: u16, text: &str) {
    match &d.verdict {
        Verdict::Reject { code: c, text: t } => {
            assert_eq!(c.as_u16(), code, "{t}");
            assert_eq!(t, text);
        }
        Verdict::Pass => panic!("expected {code} {text}, got a pass"),
    }
}
