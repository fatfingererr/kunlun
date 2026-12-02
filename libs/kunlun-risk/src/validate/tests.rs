use kunlun_common::account_id::FullAccount;
use kunlun_common::risk::{BaselineCash, BaselinePosition, LevelSetting, LimitSetting, RiskDay};

use super::*;
use crate::config::MarketConfig;

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn row() -> BaselineAccount {
    BaselineAccount {
        full_account: "A0010000001".parse::<FullAccount>().unwrap(),
        fund_code: None,
        cash: vec![
            BaselineCash {
                ccy: Ccy::CNY,
                cash: amt("1200000"),
                margin: Amount::ZERO,
            },
            BaselineCash {
                ccy: Ccy::USD,
                cash: amt("100000"),
                margin: amt("5000"),
            },
        ],
        positions: vec![
            BaselinePosition {
                market: Market::CnA,
                symbol: "600519".into(),
                qty: 2100,
                q_open: 2000,
                synced_us: None,
            },
            BaselinePosition {
                market: Market::Fx,
                symbol: "EURUSD".into(),
                qty: 200_000,
                q_open: 0,
                synced_us: None,
            },
        ],
        reply_seq_hwm: None,
    }
}

const BOTH: &[Market] = &[Market::CnA, Market::Fx];

fn basis<'a>(row: Option<&'a BaselineAccount>, funding: &'a [FundingAdj]) -> AccountBasis<'a> {
    AccountBasis {
        markets: BOTH,
        baseline: row,
        baseline_markets: BOTH,
        funding_adj: funding,
    }
}

fn level(symbol: &str, lower: Option<LevelBound>, upper: Option<LevelBound>) -> LevelRow {
    LevelRow {
        symbol: symbol.into(),
        lower,
        upper,
    }
}

#[test]
fn error_codes() {
    assert_eq!(ValidateError::Field("x".into()).code(), 4005);
    assert_eq!(ValidateError::InvalidLevel("x".into()).code(), 4105);
    let e = ValidateError::LimitAboveCash {
        ccy: Ccy::CNY,
        amount: amt("2"),
        effective: amt("1"),
    };
    assert_eq!(e.code(), 5103);
    let m = e.to_manager_error();
    assert_eq!((m.code, m.slug.as_str()), (5103, "risk_limit_above_cash"));
    assert_eq!(
        ValidateError::InvalidLevel("x".into()).to_manager_error().slug,
        "risk_invalid_level"
    );
    assert_eq!(ValidateError::Field("x".into()).to_manager_error().code, 4005);
}

#[test]
fn limits() {
    let v = Validator::standard();
    let r = row();
    let funding = [FundingAdj {
        ccy: Ccy::CNY,
        amount: amt("-200000"),
        generation: 3,
    }];
    let b = basis(Some(&r), &funding);
    assert_eq!(v.effective_cash(&b, Ccy::CNY), Some(amt("1000000")));
    assert_eq!(v.effective_cash(&b, Ccy::USD), Some(amt("95000")));
    assert_eq!(v.effective_cash(&b, Ccy::JPY), Some(Amount::ZERO));
    assert!(v.check_limit(&b, Ccy::CNY, LimitInput::Pct { bp: 10_000 }).is_ok());
    assert!(matches!(
        v.check_limit(&b, Ccy::CNY, LimitInput::Pct { bp: 10_001 }),
        Err(ValidateError::Field(_))
    ));
    assert!(matches!(
        v.check_limit(&b, Ccy::CNY, LimitInput::Amount { amount: amt("-1") }),
        Err(ValidateError::Field(_))
    ));
    assert!(v
        .check_limit(&b, Ccy::CNY, LimitInput::Amount { amount: amt("1000000") })
        .is_ok());
    assert_eq!(
        v.check_limit(
            &b,
            Ccy::CNY,
            LimitInput::Amount {
                amount: amt("1000000.01")
            }
        ),
        Err(ValidateError::LimitAboveCash {
            ccy: Ccy::CNY,
            amount: amt("1000000.01"),
            effective: amt("1000000")
        })
    );
    assert_eq!(
        v.limit_as_amount(&b, Ccy::CNY, LimitInput::Pct { bp: 5000 }),
        Some((amt("500000"), false))
    );
    // While the baseline is pending, any amount is accepted (the engine cuts it later).
    let pending = basis(None, &[]);
    assert!(v
        .check_limit(
            &pending,
            Ccy::CNY,
            LimitInput::Amount {
                amount: amt("99999999")
            }
        )
        .is_ok());
    assert_eq!(v.limit_as_amount(&pending, Ccy::CNY, LimitInput::DEFAULT), None);
    // A currency no market of the account uses and no cash is held in.
    let cna_only = AccountBasis {
        markets: &[Market::CnA],
        ..basis(Some(&r), &[])
    };
    assert!(
        v.check_limit(&cna_only, Ccy::USD, LimitInput::DEFAULT).is_ok(),
        "held as cash"
    );
    assert!(matches!(
        v.check_limit(&cna_only, Ccy::JPY, LimitInput::DEFAULT),
        Err(ValidateError::Field(_))
    ));
    assert!(
        v.check_limit(&b, Ccy::JPY, LimitInput::DEFAULT).is_ok(),
        "FX may use JPY"
    );
}

#[test]
fn levels() {
    let v = Validator::standard();
    let r = row();
    let b = basis(Some(&r), &[]);
    let qty = |q| Some(LevelBound::Qty { qty: q });
    let pct = |bp| Some(LevelBound::Pct { bp });
    assert_eq!(v.base_qty(&b, Market::CnA, "600519"), Some(2000));
    assert_eq!(v.base_qty(&b, Market::Fx, "EURUSD"), Some(200_000));
    assert_eq!(v.base_qty(&b, Market::CnA, "000002"), Some(0));
    assert!(v
        .check_levels(
            &b,
            Market::CnA,
            &[
                level("600519", pct(-2000), pct(1000)),
                level("000002", qty(0), qty(5000))
            ]
        )
        .is_ok());
    assert_eq!(
        v.levels_as_numbers(&b, Market::CnA, &level("600519", pct(-2000), None)),
        (Some(1600), Some(3000))
    );
    // Lower above upper.
    assert!(matches!(
        v.check_levels(&b, Market::CnA, &[level("600519", qty(3500), None)]),
        Err(ValidateError::InvalidLevel(_))
    ));
    // Below zero where short positions are not allowed; allowed for FX.
    assert!(matches!(
        v.check_levels(&b, Market::CnA, &[level("000002", qty(-1), qty(5))]),
        Err(ValidateError::InvalidLevel(_))
    ));
    assert!(matches!(
        v.check_levels(&b, Market::CnA, &[level("600519", pct(-20_000), None)]),
        Err(ValidateError::InvalidLevel(_))
    ));
    assert!(v
        .check_levels(&b, Market::Fx, &[level("GBPUSD", qty(-50_000), qty(0))])
        .is_ok());
    // A percentage on a symbol not held.
    assert!(matches!(
        v.check_levels(&b, Market::Fx, &[level("GBPUSD", pct(-5000), qty(0))]),
        Err(ValidateError::InvalidLevel(_))
    ));
    // Shapes.
    assert!(matches!(
        v.check_levels(&b, Market::CnA, &[level("EURUSD", qty(0), None)]),
        Err(ValidateError::Field(_))
    ));
    assert!(matches!(
        v.check_levels(&b, Market::CnA, &[level("600519", None, None)]),
        Err(ValidateError::Field(_))
    ));
    assert!(matches!(
        v.check_levels(
            &b,
            Market::CnA,
            &[level("600519", qty(1), None), level("600519", qty(2), None)]
        ),
        Err(ValidateError::Field(_))
    ));
    // A market the account does not trade.
    let fx_only = AccountBasis {
        markets: &[Market::Fx],
        ..b
    };
    assert!(matches!(
        v.check_levels(&fx_only, Market::CnA, &[level("600519", qty(0), None)]),
        Err(ValidateError::InvalidLevel(_))
    ));
    // While the baseline is pending, percentages cannot be checked against the position.
    let pending = basis(None, &[]);
    assert!(v
        .check_levels(&pending, Market::Fx, &[level("GBPUSD", pct(-5000), qty(0))])
        .is_ok());
    assert!(matches!(
        v.check_levels(&pending, Market::CnA, &[level("000002", qty(10), qty(5))]),
        Err(ValidateError::InvalidLevel(_))
    ));
    assert_eq!(
        v.levels_as_numbers(&pending, Market::CnA, &level("000002", None, qty(5))),
        (None, Some(5))
    );
}

#[test]
fn a_level_given_as_zero_sets_none_on_its_side() {
    let v = Validator::standard();
    let r = row();
    let b = basis(Some(&r), &[]);
    let none = Some(LevelBound::NONE);
    let zero_pct = Some(LevelBound::Pct { bp: 0 });
    // Either side or both, on a held symbol and on one not held (0 % is no percentage of it).
    for (lower, upper) in [
        (none, none),
        (none, Some(LevelBound::Qty { qty: 3000 })),
        (Some(LevelBound::Qty { qty: 1000 }), none),
        (zero_pct, zero_pct),
    ] {
        assert!(
            v.check_levels(
                &b,
                Market::CnA,
                &[level("600519", lower, upper), level("000002", lower, upper)]
            )
            .is_ok(),
            "{lower:?} {upper:?}"
        );
    }
    // Shown without a quantity; the other side as before.
    assert_eq!(
        v.levels_as_numbers(&b, Market::CnA, &level("600519", none, None)),
        (None, Some(3000))
    );
    assert_eq!(
        v.levels_as_numbers(
            &b,
            Market::CnA,
            &level("600519", Some(LevelBound::Qty { qty: 1000 }), none)
        ),
        (Some(1000), None)
    );
    assert_eq!(
        v.levels_as_numbers(&b, Market::Fx, &level("EURUSD", zero_pct, None)),
        (None, Some(300_000))
    );
    // Lower above upper needs both: a lower level above where the upper one would be is fine
    // without an upper level.
    assert!(v
        .check_levels(
            &b,
            Market::CnA,
            &[level("600519", Some(LevelBound::Qty { qty: 9000 }), none)]
        )
        .is_ok());
    // A real percentage on a symbol not held still fails, and so does a negative A-share level.
    assert!(matches!(
        v.check_levels(
            &b,
            Market::CnA,
            &[level("000002", none, Some(LevelBound::Pct { bp: 1000 }))]
        ),
        Err(ValidateError::InvalidLevel(_))
    ));
    assert!(matches!(
        v.check_levels(
            &b,
            Market::CnA,
            &[level("600519", Some(LevelBound::Qty { qty: -1 }), none)]
        ),
        Err(ValidateError::InvalidLevel(_))
    ));
    // While the baseline is pending a side without a level needs none.
    let pending = basis(None, &[]);
    assert!(v
        .check_levels(&pending, Market::CnA, &[level("600519", none, zero_pct)])
        .is_ok());
    assert_eq!(
        v.levels_as_numbers(&pending, Market::CnA, &level("600519", none, None)),
        (None, None)
    );
}

#[test]
fn whole_settings() {
    let v = Validator::standard();
    let r = row();
    let b = basis(Some(&r), &[]);
    let d: RiskDay = "2026-11-10".parse().unwrap();
    let mut s = RiskSettings::new(4, d);
    s.limits.push(LimitSetting {
        ccy: Ccy::CNY,
        input: LimitInput::Pct { bp: 5000 },
        set_us: None,
    });
    s.levels.insert(
        Market::CnA,
        vec![LevelSetting {
            symbol: "000002".into(),
            lower: Some(LevelBound::Qty { qty: 0 }),
            upper: Some(LevelBound::Qty { qty: 5000 }),
            set_us: None,
        }],
    );
    assert!(v.check_settings(&b, &s).is_ok());
    s.limits.push(LimitSetting {
        ccy: Ccy::USD,
        input: LimitInput::Amount {
            amount: amt("95000.01"),
        },
        set_us: None,
    });
    assert!(matches!(
        v.check_settings(&b, &s),
        Err(ValidateError::LimitAboveCash { .. })
    ));
    s.limits.push(LimitSetting {
        ccy: Ccy::USD,
        input: LimitInput::Pct { bp: 1 },
        set_us: None,
    });
    assert!(matches!(v.check_settings(&b, &s), Err(ValidateError::Field(_))));
}

#[test]
fn estimates_follow_the_market_rules() {
    let v = Validator::new(&{
        let mut c = RiskConfig::default();
        c.markets.insert(
            Market::Fx,
            MarketConfig {
                margin_bp: Some(1000),
                ..MarketConfig::default()
            },
        );
        c
    });
    let r = row();
    let b = basis(Some(&r), &[]);
    let item = |market, symbol: &str, side, price: &str, qty| EstimateItem {
        market,
        symbol: symbol.into(),
        side,
        price: px(price),
        qty,
    };
    let fills = [
        item(Market::CnA, "600519", Side::Buy, "1690.00", 300),
        item(Market::CnA, "600519", Side::Sell, "1700.00", 1000),
        // Long 200,000: a sell of 250,000 closes 200,000 and opens 50,000.
        item(Market::Fx, "EURUSD", Side::Sell, "1.08000", 250_000),
    ];
    let working = [
        item(Market::CnA, "000002", Side::Buy, "8.50", 100),
        // Short 50,000 now: a buy of 30,000 only covers.
        item(Market::Fx, "EURUSD", Side::Buy, "1.07000", 30_000),
        // The working buy already covers 30,000 of the 50,000: 20,000 covers, 10,000 opens.
        item(Market::Fx, "EURUSD", Side::Buy, "1.07000", 30_000),
        item(Market::Fx, "USDJPY", Side::Buy, "150.000", 1000),
    ];
    let used = v.estimate_used(&b, &fills, &working);
    assert_eq!(used.get(&Ccy::CNY), Some(&(amt("507000") + amt("850"))));
    assert_eq!(used.get(&Ccy::USD), Some(&(amt("5400") + amt("1070"))));
    assert_eq!(used.get(&Ccy::JPY), Some(&amt("15000")));
    assert!(v.estimate_used(&basis(None, &[]), &[], &[]).is_empty());
}
