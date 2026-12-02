use std::collections::BTreeSet;

use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{BaselineCash, BaselinePosition, QtyUnit};
use kunlun_common::risk_management::QueuedExposure;

use super::*;
use crate::config::{MarketConfig, MarketOrderPolicy};
use crate::types::{OpenOrder, PendingReplace, ReplaceSpec};

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn order(market: Market, symbol: &str, side: Side, price: &str, open: i64, close: i64, held: &str) -> OpenOrder {
    OpenOrder {
        market,
        symbol: symbol.into(),
        side,
        market_order: false,
        pool: Ccy::for_symbol(market, symbol).unwrap(),
        reserved_px: px(price),
        qty: open + close,
        leaves: open + close,
        filled: 0,
        open_left: open,
        close_left: close,
        held: amt(held),
        rules_version: 1,
        day: None,
        closed: false,
        shadow: false,
        pending_replaces: Vec::new(),
        replace_ids: BTreeSet::new(),
    }
}

fn input<'a>(market: Market, symbol: &'a str, side: Side, price: &str, qty: i64) -> OrderInput<'a> {
    OrderInput {
        market,
        symbol,
        side,
        market_order: false,
        price: px(price),
        qty,
    }
}

#[test]
fn costs_round_up_when_taken_and_down_when_given_back() {
    assert_eq!(cost_ceil(&px("1.27001"), 3, 500, Ccy::USD).unwrap(), amt("0.20"));
    assert_eq!(cost_floor(&px("1.27001"), 3, 500, Ccy::USD).unwrap(), amt("0.19"));
    assert_eq!(cost_ceil(&px("150.250"), 10_000, 500, Ccy::JPY).unwrap(), amt("75125"));
    assert_eq!(cost_ceil(&px("150.251"), 1, 500, Ccy::JPY).unwrap(), amt("8"));
    assert_eq!(cost_ceil(&px("1700.00"), 500, 10_000, Ccy::CNY).unwrap(), amt("850000"));
    assert_eq!(cost_ceil(&px("8.50"), 100, 10_010, Ccy::CNY).unwrap(), amt("850.85"));
    assert_eq!(cost_ceil(&px("1"), 0, 500, Ccy::USD).unwrap(), Amount::ZERO);
    assert!(cost_ceil(&Price::new(i64::MAX, 0).unwrap(), i64::MAX, 500, Ccy::USD).is_err());
    assert_eq!(max_price(px("1.08"), px("1.0850")), px("1.0850"));
    assert_eq!(max_price(px("1.09"), px("1.0850")), px("1.09"));
}

#[test]
fn split_covers_the_opposite_position_first() {
    let long = SymbolView {
        qty_now: 200,
        wb: 0,
        ws: 50,
        ..SymbolView::default()
    };
    assert_eq!(split_open_close(Side::Sell, 100, &long), (0, 100));
    assert_eq!(split_open_close(Side::Sell, 200, &long), (50, 150));
    assert_eq!(split_open_close(Side::Buy, 100, &long), (100, 0));
    let short = SymbolView {
        qty_now: -100,
        wb: 30,
        ..SymbolView::default()
    };
    assert_eq!(split_open_close(Side::Buy, 100, &short), (30, 70));
    assert_eq!(split_open_close(Side::Sell, 100, &short), (100, 0));
}

#[test]
fn rounding_leaves_nothing_behind() {
    // 3 units held at 1.27001 × 5 % = 0.1905015 → 0.20; filled 1 + 1 + 1.
    let mut o = order(Market::Fx, "GBPUSD", Side::Buy, "1.27001", 3, 0, "0.20");
    let mut total = Amount::ZERO;
    for _ in 0..3 {
        let f = fill_at_rate(&o, 1, &px("1.27001"), 500).unwrap();
        o.held += f.held_delta;
        o.open_left -= f.open_used;
        o.leaves -= f.open_used;
        total += f.used_delta;
    }
    assert_eq!(o.held, Amount::ZERO);
    // Each fill costs 0.07 (rounded up): the pool keeps 0.21 for the three fills.
    assert_eq!(amt("0.20") + total, amt("0.21"));
    // Given back in two releases: the last one takes what is left.
    let o = order(Market::Fx, "GBPUSD", Side::Buy, "1.27001", 3, 0, "0.20");
    let r1 = release_at_rate(&o, 1, 500).unwrap();
    assert_eq!((r1.qty, r1.open_back, r1.usage_back), (1, 1, amt("0.06")));
    let o2 = OpenOrder {
        open_left: 2,
        leaves: 2,
        held: o.held - r1.usage_back,
        ..o.clone()
    };
    assert_eq!(release_at_rate(&o2, 5, 500).unwrap().usage_back, amt("0.14"));
}

#[test]
fn cna_rules() {
    let rules = CnaRules::new(&MarketConfig::default());
    assert_eq!(
        (rules.market(), rules.version(), rules.qty_unit(), rules.allows_short()),
        (Market::CnA, 1, QtyUnit::Shares, false)
    );
    assert_eq!(rules.pool_ccy("600519"), Some(Ccy::CNY));
    assert!(rules.serves_pool(Ccy::CNY) && !rules.serves_pool(Ccy::USD) && rules.has_sellable_rule());
    let sym = SymbolView {
        base_qty: 2000,
        qty_now: 2300,
        wb: 0,
        ws: 300,
        sold: 100,
        sellable_base: Some(2000),
    };
    let buy = rules
        .assess(&input(Market::CnA, "600519", Side::Buy, "1700.00", 300), &sym)
        .unwrap();
    assert_eq!(
        (buy.pool, buy.open, buy.close, buy.usage, buy.sellable, buy.refusal),
        (Ccy::CNY, 300, 0, amt("510000"), None, None)
    );
    let sell = rules
        .assess(&input(Market::CnA, "600519", Side::Sell, "1700.00", 300), &sym)
        .unwrap();
    assert_eq!(
        (sell.open, sell.close, sell.usage, sell.sellable),
        (0, 300, Amount::ZERO, Some(1600))
    );
    let mut mkt = input(Market::CnA, "000001", Side::Buy, "0", 100);
    mkt.market_order = true;
    let a = rules.assess(&mkt, &SymbolView::default()).unwrap();
    assert_eq!((a.refusal.unwrap().code.as_u16(), a.usage), (5019, Amount::ZERO));
    mkt.side = Side::Sell;
    assert!(rules.assess(&mkt, &SymbolView::default()).unwrap().refusal.is_none());
    let strict = CnaRules::new(&MarketConfig {
        market_order: Some(MarketOrderPolicy::Reject),
        sellable_check: Some(false),
        fee_reserve_bp: Some(10),
        ..MarketConfig::default()
    });
    let a = strict.assess(&mkt, &SymbolView::default()).unwrap();
    assert!(a.refusal.is_some() && a.sellable.is_none() && !strict.has_sellable_rule());
    assert_eq!(
        strict
            .assess(&input(Market::CnA, "600519", Side::Buy, "10.00", 100), &sym)
            .unwrap()
            .usage,
        amt("1001")
    );
    // Fill and release.
    let o = order(Market::CnA, "600519", Side::Buy, "1700.00", 300, 0, "510000");
    let f = rules.on_fill(&o, 300, &px("1690.00")).unwrap();
    assert_eq!(
        (f.open_used, f.held_delta, f.used_delta),
        (300, amt("-510000"), amt("-3000"))
    );
    let r = rules.on_release(&o, 100).unwrap();
    assert_eq!((r.qty, r.open_back, r.usage_back), (100, 100, amt("170000")));
    let s = order(Market::CnA, "600519", Side::Sell, "1700.00", 0, 300, "0");
    let f = rules.on_fill(&s, 300, &px("1800.00")).unwrap();
    assert_eq!((f.close_used, f.used_delta), (300, Amount::ZERO));
    assert_eq!(
        rules.on_replace(&o, ReplaceSpec::Qty { qty: 10 }, &sym).unwrap(),
        ReplaceOutcome::Unsupported
    );
    // Baseline and rules of a day.
    let p = BaselinePosition {
        market: Market::CnA,
        symbol: "600519".into(),
        qty: 2500,
        q_open: 2000,
        synced_us: None,
    };
    assert_eq!(
        rules.baseline_position(&p),
        BasePosition {
            base_qty: 2000,
            sellable_base: Some(2000)
        }
    );
    let neg = BaselinePosition { q_open: -3, ..p };
    assert_eq!(rules.baseline_position(&neg).base_qty, 0);
    assert_eq!(
        rules.margin_deduction(&BaselineCash {
            ccy: Ccy::CNY,
            cash: amt("1"),
            margin: amt("5")
        }),
        Amount::ZERO
    );
    assert!(!rules.carry_over(&o) && !rules.live_baseline());
    assert!(rules.validate_levels(-1, 10).is_err() && rules.validate_levels(0, 10).is_ok());
    let mut q = QueuedExposure::default();
    q.add(Side::Buy, &px("10.00"), 100);
    q.add(Side::Sell, &px("10.00"), 100);
    assert_eq!(rules.queued_usage(Side::Buy, &q), amt("1000"));
    assert_eq!(rules.queued_usage(Side::Sell, &q), Amount::ZERO);
}

#[test]
fn fx_rules() {
    let rules = FxRules::new(&MarketConfig {
        margin_overrides: [("USDJPY".to_string(), 300)].into(),
        ..MarketConfig::default()
    });
    assert_eq!(
        (
            rules.market(),
            rules.qty_unit(),
            rules.allows_short(),
            rules.has_sellable_rule()
        ),
        (Market::Fx, QtyUnit::BaseUnits, true, false)
    );
    assert_eq!((rules.margin_bp("EURUSD"), rules.margin_bp("USDJPY")), (500, 300));
    assert_eq!(
        (rules.pool_ccy("USDJPY"), rules.pool_ccy("GOLD")),
        (Some(Ccy::JPY), None)
    );
    assert!(rules.may_use_pool(Ccy::CNY) && !rules.serves_pool(Ccy::CNY) && !rules.may_use_pool(Ccy(*b"QQQ")));
    let sym = SymbolView {
        base_qty: 200_000,
        qty_now: 200_000,
        ..SymbolView::default()
    };
    let a = rules
        .assess(&input(Market::Fx, "EURUSD", Side::Sell, "1.08600", 250_000), &sym)
        .unwrap();
    assert_eq!(
        (a.pool, a.open, a.close, a.usage, a.sellable),
        (Ccy::USD, 50_000, 200_000, amt("2715.00"), None)
    );
    let a = rules
        .assess(
            &input(Market::Fx, "USDJPY", Side::Buy, "150.250", 10_000),
            &SymbolView::default(),
        )
        .unwrap();
    assert_eq!(a.usage, amt("45075"));
    let a = rules
        .assess(&input(Market::Fx, "GOLDXX", Side::Buy, "1", 1), &SymbolView::default())
        .unwrap();
    assert_eq!((a.pool, a.refusal.unwrap().code.as_u16()), (NO_CCY, 5010));
    let mut mkt = input(Market::Fx, "EURUSD", Side::Sell, "0", 1);
    mkt.market_order = true;
    assert_eq!(
        rules.assess(&mkt, &sym).unwrap().refusal.unwrap().text,
        "risk: market_order market=fx side=sell"
    );
    // Baseline: the live position; the unrealized loss is deducted.
    let p = BaselinePosition {
        market: Market::Fx,
        symbol: "EURUSD".into(),
        qty: -100,
        q_open: 50,
        synced_us: None,
    };
    assert_eq!(
        rules.baseline_position(&p),
        BasePosition {
            base_qty: -100,
            sellable_base: None
        }
    );
    let c = BaselineCash {
        ccy: Ccy::USD,
        cash: amt("100000"),
        margin: amt("5000"),
    };
    assert_eq!(rules.margin_deduction(&c), amt("5000"));
    assert_eq!(
        FxRules::new(&MarketConfig {
            deduct_unrealized_loss: Some(false),
            ..MarketConfig::default()
        })
        .margin_deduction(&c),
        Amount::ZERO
    );
    assert!(rules.live_baseline() && rules.carry_over(&order(Market::Fx, "EURUSD", Side::Buy, "1", 1, 0, "0")));
    assert_eq!(rules.queued_usage(Side::Buy, &QueuedExposure::default()), Amount::ZERO);
}

#[test]
fn fx_replace_and_revert() {
    let rules = FxRules::new(&MarketConfig::default());
    let sym = SymbolView {
        base_qty: 200_000,
        qty_now: 200_000,
        wb: 100_000,
        ..SymbolView::default()
    };
    let o = order(Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000, 0, "5425");
    let ReplaceOutcome::Assessed(up) = rules
        .on_replace(&o, ReplaceSpec::Price { price: px("1.08600") }, &sym)
        .unwrap()
    else {
        panic!("FX supports replacing");
    };
    assert_eq!(
        (up.reserved_after, up.usage_delta, up.leaves_delta),
        (px("1.08600"), amt("5"), 0)
    );
    let ReplaceOutcome::Assessed(down) = rules
        .on_replace(&o, ReplaceSpec::Price { price: px("1.0") }, &sym)
        .unwrap()
    else {
        panic!("FX supports replacing");
    };
    assert_eq!((down.reserved_after, down.usage_delta), (px("1.08500"), Amount::ZERO));
    let ReplaceOutcome::Assessed(more) = rules.on_replace(&o, ReplaceSpec::Qty { qty: 130_000 }, &sym).unwrap() else {
        panic!("FX supports replacing");
    };
    assert_eq!(
        (more.leaves_delta, more.open_delta, more.close_delta, more.usage_delta),
        (30_000, 30_000, 0, amt("1627.50"))
    );
    let ReplaceOutcome::Assessed(less) = rules.on_replace(&o, ReplaceSpec::Qty { qty: 60_000 }, &sym).unwrap() else {
        panic!("FX supports replacing");
    };
    assert_eq!((less.leaves_delta, less.usage_delta), (0, Amount::ZERO));
    assert!(rules.on_replace(&o, ReplaceSpec::Qty { qty: u64::MAX }, &sym).is_err());

    // Two price raises pending; reverting the first keeps the second's price.
    let p1 = PendingReplace {
        request_id: 1,
        change: ReplaceSpec::Price { price: px("1.08600") },
        reserved_before: px("1.08500"),
        reserved_after: px("1.08600"),
        leaves_delta: 0,
        open_delta: 0,
        close_delta: 0,
        usage_delta: amt("5"),
    };
    let p2 = PendingReplace {
        request_id: 2,
        change: ReplaceSpec::Price { price: px("1.08700") },
        reserved_before: px("1.08600"),
        reserved_after: px("1.08700"),
        leaves_delta: 0,
        open_delta: 0,
        close_delta: 0,
        usage_delta: amt("5"),
    };
    let raised = OpenOrder {
        reserved_px: px("1.08700"),
        held: amt("5435"),
        pending_replaces: vec![p1.clone(), p2.clone()],
        ..o.clone()
    };
    let r = rules.revert_replace(&raised, &p1).unwrap();
    assert_eq!((r.reserved_after, r.usage_back), (px("1.08700"), Amount::ZERO));
    let r = rules.revert_replace(&raised, &p2).unwrap();
    assert_eq!((r.reserved_after, r.usage_back), (px("1.08600"), amt("5")));
    // A quantity increase partly filled since: only what is left is taken back.
    let p3 = PendingReplace {
        request_id: 3,
        change: ReplaceSpec::Qty { qty: 130_000 },
        reserved_before: px("1.08500"),
        reserved_after: px("1.08500"),
        leaves_delta: 30_000,
        open_delta: 30_000,
        close_delta: 0,
        usage_delta: amt("1627.50"),
    };
    let grown = OpenOrder {
        open_left: 20_000,
        leaves: 20_000,
        held: amt("1085"),
        pending_replaces: vec![p3.clone()],
        ..o
    };
    let r = rules.revert_replace(&grown, &p3).unwrap();
    assert_eq!(
        (r.leaves_back, r.open_back, r.usage_back),
        (20_000, 20_000, amt("1085"))
    );
}

#[test]
fn rulebook_holds_every_market() {
    let book = Rulebook::standard();
    assert_eq!(book.markets().collect::<Vec<_>>(), vec![Market::Fx, Market::CnA]);
    assert_eq!(book.get(Market::CnA).unwrap().market(), Market::CnA);
    let only = Rulebook::from_rules(vec![Box::new(CnaRules::new(&MarketConfig::default()))]);
    assert!(only.get(Market::Fx).is_none());
}
