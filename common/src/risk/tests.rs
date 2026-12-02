//! Round trips and pinned layouts of the risk control protocol: the settings JSON of the
//! `trading` view, the K7 baseline request and answers, the body kind 8 answer and the change
//! notification text.

use std::collections::BTreeMap;

use serde_json::json;

use super::plan::{
    HEADER_LEN, ITEM_HEADER, ITEM_MARKET, ITEM_POOL, ITEM_PREFIX_LEN, ITEM_SYMBOL, MARKET_LEN, POOL_FIXED_LEN,
    SYMBOL_FIXED_LEN,
};
use super::*;
use crate::account_id::FullAccount;
use crate::position::wire::{split_answer, AnswerItem, ANSWER_ITEMS_MAX};
use crate::position::{Ccy, AMOUNT_SCALE};
use crate::wire::client::{
    decode_frame, Downstream, MsgType, NotificationKind, QueryBody, QueryResponse, MAX_FRAME_LEN,
};
use crate::wire::codec::{Reader, WireError};

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn day(s: &str) -> RiskDay {
    s.parse().unwrap()
}

fn acct(s: &str) -> FullAccount {
    s.parse().unwrap()
}

// ========== Shared types ==========

#[test]
fn risk_days_have_a_text_and_a_wire_form() {
    let d = day("2026-11-10");
    assert_eq!(
        (d.yyyymmdd(), d.to_string(), format!("{d:?}")),
        (20261110, "2026-11-10".to_string(), "RiskDay(2026-11-10)".to_string())
    );
    assert_eq!(d.date(), chrono::NaiveDate::from_ymd_opt(2026, 11, 10).unwrap());
    assert_eq!(RiskDay::from_date(d.date()), Some(d));
    assert_eq!(serde_json::to_value(d).unwrap(), json!("2026-11-10"));
    assert_eq!(serde_json::from_value::<RiskDay>(json!("2026-11-10")).unwrap(), d);
    assert!(day("2026-11-09") < d && d < day("2026-12-01"));
    assert_eq!(
        RiskDay::from_yyyymmdd(20240229).map(|d| d.to_string()),
        Some("2024-02-29".into())
    );
    for bad in [0, 20261131, 20250229, 20261300, 9991231, 100000101] {
        assert_eq!(RiskDay::from_yyyymmdd(bad), None, "{bad}");
    }
    for bad in [
        "20261110",
        "2026-1-10",
        "2026-11-1",
        "2026/11/10",
        "2026-11-31",
        "+026-11-10",
        "2026-11-10 ",
        "",
    ] {
        assert!(bad.parse::<RiskDay>().is_err(), "{bad:?}");
    }
    assert!(
        serde_json::from_value::<RiskDay>(json!(20261110)).is_err(),
        "a JSON day is text"
    );
}

#[test]
fn small_enums_have_wire_and_text_forms() {
    for m in RiskMode::ALL {
        assert_eq!(RiskMode::from_u8(m.as_u8()), Some(m));
        assert_eq!(serde_json::to_value(m).unwrap(), m.as_str());
    }
    assert_eq!((RiskMode::from_u8(3), RiskMode::default()), (None, RiskMode::Off));
    assert!(!RiskMode::Off.is_tracked() && RiskMode::Shadow.is_tracked() && RiskMode::Enforce.is_tracked());
    assert_eq!(
        serde_json::from_value::<RiskMode>(json!("shadow")).unwrap(),
        RiskMode::Shadow
    );
    for s in [SettingSource::Default, SettingSource::Manager] {
        assert_eq!(SettingSource::from_u8(s.as_u8()), Some(s));
        assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
    }
    assert_eq!(SettingSource::from_u8(2), None);
    assert_eq!(
        (QtyUnit::for_market(Market::CnA), QtyUnit::for_market(Market::Fx)),
        (QtyUnit::Shares, QtyUnit::BaseUnits)
    );
    assert_eq!(
        (QtyUnit::Shares.as_u8(), QtyUnit::BaseUnits.as_u8(), QtyUnit::from_u8(2)),
        (0, 1, None)
    );
    assert_eq!(serde_json::to_value(QtyUnit::BaseUnits).unwrap(), "base_units");
    assert_eq!(
        (LimitMode::from_u8(1), LimitMode::from_u8(2)),
        (Some(LimitMode::Amount), None)
    );
    assert_eq!(
        (BoundMode::from_u8(1), BoundMode::from_u8(2)),
        (Some(BoundMode::Qty), None)
    );
}

#[test]
fn limits_read_with_or_without_their_mode() {
    let pct: LimitInput = serde_json::from_value(json!({"mode": "pct", "pct_bp": 5000})).unwrap();
    assert_eq!(pct, LimitInput::Pct { bp: 5000 });
    assert_eq!(
        serde_json::from_value::<LimitInput>(json!({"pct_bp": 5000})).unwrap(),
        pct
    );
    let amount: LimitInput = serde_json::from_value(json!({"mode": "amount", "amount": "50000.00"})).unwrap();
    assert_eq!(amount, LimitInput::Amount { amount: amt("50000") });
    assert_eq!(
        serde_json::from_value::<LimitInput>(json!({"amount": "50000"})).unwrap(),
        amount
    );
    // Written with the mode, the amount in its shortest form.
    assert_eq!(
        serde_json::to_value(pct).unwrap(),
        json!({"mode": "pct", "pct_bp": 5000})
    );
    assert_eq!(
        serde_json::to_value(amount).unwrap(),
        json!({"mode": "amount", "amount": "50000"})
    );
    for bad in [
        json!({}),
        json!({"mode": "pct"}),
        json!({"pct_bp": 1, "amount": "1"}),
        json!({"mode": "amount", "pct_bp": 1}),
        json!({"pct_bp": -1}),
        json!({"mode": "share", "pct_bp": 1}),
    ] {
        assert!(serde_json::from_value::<LimitInput>(bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(
        (LimitInput::default(), LimitInput::DEFAULT.mode()),
        (LimitInput::Pct { bp: 10_000 }, LimitMode::Pct)
    );
    assert!(LimitInput::Pct { bp: 10_000 }.validate().is_ok());
    assert!(LimitInput::Pct { bp: 10_001 }.validate().is_err());
    assert!(LimitInput::Amount { amount: Amount::ZERO }.validate().is_ok());
    assert!(LimitInput::Amount { amount: amt("-0.01") }.validate().is_err());
}

#[test]
fn levels_carry_exactly_one_of_their_two_forms() {
    assert_eq!(
        serde_json::from_value::<LevelBound>(json!({"pct_bp": -2000})).unwrap(),
        LevelBound::Pct { bp: -2000 }
    );
    assert_eq!(
        serde_json::from_value::<LevelBound>(json!({"qty": -50000})).unwrap(),
        LevelBound::Qty { qty: -50_000 }
    );
    assert_eq!(
        serde_json::to_value(LevelBound::Qty { qty: 0 }).unwrap(),
        json!({"qty": 0})
    );
    assert_eq!(
        serde_json::to_value(LevelBound::DEFAULT_LOWER).unwrap(),
        json!({"pct_bp": -5000})
    );
    for bad in [
        json!({}),
        json!({"pct_bp": 1, "qty": 1}),
        json!({"qty": "1"}),
        json!({"pct_bp": 3_000_000_000_i64}),
    ] {
        assert!(serde_json::from_value::<LevelBound>(bad.clone()).is_err(), "{bad}");
    }
    for b in [
        LevelBound::Pct { bp: -5000 },
        LevelBound::Qty { qty: i64::MIN },
        LevelBound::DEFAULT_UPPER,
    ] {
        assert_eq!(LevelBound::from_input(b.mode(), b.input()), Some(b));
    }
    assert_eq!(LevelBound::from_input(BoundMode::Pct, i64::from(i32::MAX) + 1), None);
}

#[test]
fn level_symbols_follow_the_market_shape() {
    assert!(check_level_symbol(Market::CnA, "600519").is_ok());
    assert!(
        check_level_symbol(Market::CnA, "510300").is_ok(),
        "an ETF has six digits too"
    );
    assert!(check_level_symbol(Market::Fx, "GBPUSD").is_ok());
    for (m, bad) in [
        (Market::CnA, "60051"),
        (Market::CnA, "EURUSD"),
        (Market::Fx, "eurusd"),
        (Market::Fx, "600519"),
        (Market::Fx, "EURUSD1"),
    ] {
        assert!(check_level_symbol(m, bad).is_err(), "{m} {bad}");
    }
}

// ========== Settings ==========

const SETTINGS: &str = r#"{"version":7, "day":"2026-11-10",
 "limits":[{"ccy":"CNY","mode":"pct","pct_bp":5000},
           {"ccy":"USD","mode":"amount","amount":"50000.00"}],
 "funding_adj":[{"ccy":"CNY","amount":"0.00","generation":12}],
 "levels":{
   "cna":[{"symbol":"000001","lower":{"pct_bp":-2000},"upper":{"pct_bp":1000}},
          {"symbol":"000002","lower":{"qty":0},"upper":{"qty":5000}}],
   "fx": [{"symbol":"GBPUSD","lower":{"qty":-50000},"upper":{"qty":0}}]}}"#;

#[test]
fn settings_read_the_documented_shape() {
    let s: RiskSettings = serde_json::from_str(SETTINGS).unwrap();
    assert!(s.validate().is_ok(), "{:?}", s.validate());
    assert_eq!((s.version, s.day), (7, day("2026-11-10")));
    assert_eq!(s.limit_input(Ccy::CNY), LimitInput::Pct { bp: 5000 });
    assert_eq!(s.limit_input(Ccy::USD), LimitInput::Amount { amount: amt("50000") });
    assert_eq!(
        s.limit_input(Ccy::JPY),
        LimitInput::DEFAULT,
        "a currency without a setting has the default"
    );
    assert_eq!(
        (s.funding_adj(Ccy::CNY), s.funding_adj(Ccy::USD)),
        (Amount::ZERO, Amount::ZERO)
    );
    assert_eq!(s.levels_of(Market::CnA).len(), 2);
    let l = s.level(Market::CnA, "000002").unwrap();
    assert_eq!(
        (l.lower, l.upper),
        (Some(LevelBound::Qty { qty: 0 }), Some(LevelBound::Qty { qty: 5000 }))
    );
    assert_eq!(
        s.level(Market::Fx, "GBPUSD").unwrap().lower_or_default(),
        LevelBound::Qty { qty: -50_000 }
    );
    assert!(s.level(Market::Fx, "EURUSD").is_none());
    assert!(!s.is_default());
    // Written back in the canonical form and read again unchanged.
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(
        v["limits"][1],
        json!({"ccy": "USD", "mode": "amount", "amount": "50000"})
    );
    assert_eq!(
        v["funding_adj"][0],
        json!({"ccy": "CNY", "amount": "0", "generation": 12})
    );
    assert_eq!(serde_json::from_value::<RiskSettings>(v).unwrap(), s);
}

#[test]
fn settings_leave_out_what_is_absent() {
    let mut s = RiskSettings::new(1, day("2026-11-10"));
    assert!(s.is_default());
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        json!({"version": 1, "day": "2026-11-10"})
    );
    s.levels.insert(
        Market::CnA,
        vec![LevelSetting::from_row(
            LevelRow {
                symbol: "000002".into(),
                lower: None,
                upper: Some(LevelBound::Qty { qty: 5000 }),
            },
            Some(7),
        )],
    );
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(
        v["levels"],
        json!({"cna": [{"symbol": "000002", "upper": {"qty": 5000}, "set_us": 7}]})
    );
    let back: RiskSettings = serde_json::from_value(v).unwrap();
    assert_eq!(back, s);
    let row = back.level(Market::CnA, "000002").unwrap();
    assert_eq!(
        (row.lower_or_default(), row.upper_or_default()),
        (LevelBound::DEFAULT_LOWER, LevelBound::Qty { qty: 5000 })
    );
    assert!(back.validate().is_ok());
    // Every map key is a market's text form.
    assert!(serde_json::from_str::<RiskSettings>(r#"{"version":1,"day":"2026-11-10","levels":{"us":[]}}"#).is_err());
}

#[test]
fn settings_rules() {
    let good: RiskSettings = serde_json::from_str(SETTINGS).unwrap();
    let mut s = good.clone();
    s.limits.push(LimitSetting {
        ccy: Ccy::CNY,
        input: LimitInput::Pct { bp: 1 },
        set_us: None,
    });
    assert!(s.validate().unwrap_err().contains("CNY"));
    let mut s = good.clone();
    s.limits[0].input = LimitInput::Pct { bp: 10_001 };
    assert!(s.validate().is_err());
    let mut s = good.clone();
    s.funding_adj.push(FundingAdj {
        ccy: Ccy::CNY,
        amount: amt("1"),
        generation: 13,
    });
    assert!(s.validate().unwrap_err().contains("funding_adj"));
    let mut s = good.clone();
    s.levels.get_mut(&Market::CnA).unwrap()[1].symbol = "000001".into();
    assert!(s.validate().unwrap_err().contains("repeat"));
    let mut s = good.clone();
    s.levels.get_mut(&Market::Fx).unwrap()[0].symbol = "600519".into();
    assert!(s.validate().is_err(), "an A-share symbol among the FX levels");
    let mut s = good;
    let row = &mut s.levels.get_mut(&Market::CnA).unwrap()[0];
    (row.lower, row.upper) = (None, None);
    assert!(s.validate().unwrap_err().contains("neither"));
    assert!(LevelRow {
        symbol: "600519".into(),
        lower: None,
        upper: None
    }
    .validate(Market::CnA)
    .is_err());
    assert!(LevelRow {
        symbol: "600519".into(),
        lower: Some(LevelBound::Qty { qty: 0 }),
        upper: None
    }
    .validate(Market::CnA)
    .is_ok());
}

// ========== K7 baseline ==========

fn baseline() -> RiskBaseline {
    RiskBaseline {
        day: day("2026-11-10"),
        generation: 41,
        funding_generation: 41,
        synced_us: 1_762_732_803_000_000,
        markets: vec![Market::CnA, Market::Fx],
        accounts: vec![
            BaselineAccount {
                full_account: acct("A0010000001"),
                fund_code: Some("A001".into()),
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
                        qty: 2000,
                        q_open: 2000,
                        synced_us: None,
                    },
                    BaselinePosition {
                        market: Market::Fx,
                        symbol: "EURUSD".into(),
                        qty: 200_000,
                        q_open: 150_000,
                        synced_us: Some(1_762_740_000_000_000),
                    },
                ],
                reply_seq_hwm: Some(88_123),
            },
            BaselineAccount {
                full_account: acct("A0010000002"),
                fund_code: None,
                cash: vec![],
                positions: vec![],
                reply_seq_hwm: None,
            },
        ],
    }
}

#[test]
fn baseline_requests_carry_their_action() {
    let mut req = RiskBaselineRequest::new(day("2026-11-10"), 41, vec![Market::CnA], "kunlun-account");
    req.modes.insert(Market::CnA, RiskMode::Shadow);
    let text = String::from_utf8(req.to_json().unwrap()).unwrap();
    assert_eq!(
        text,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"modes":{"cna":"shadow"},"service":"kunlun-account"}"#
    );
    assert_eq!(RiskBaselineRequest::from_json(text.as_bytes()).unwrap(), req);
    // Without modes, as the specification's example.
    let plain = RiskBaselineRequest::from_json(
        br#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"service":"account"}"#,
    )
    .unwrap();
    assert!(plain.modes.is_empty());
    assert!(!String::from_utf8(plain.to_json().unwrap()).unwrap().contains("modes"));
    assert_eq!(ACTION_RISK_BASELINE, "risk_baseline");
    for bad in [
        r#"{"action":"allocate_range","day":"2026-11-10","generation":41,"markets":["cna"],"service":"a"}"#,
        r#"{"day":"2026-11-10","generation":41,"markets":["cna"],"service":"a"}"#,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":[],"service":"a"}"#,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna","cna"],"service":"a"}"#,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":0,"markets":["cna"],"service":"a"}"#,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"service":""}"#,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"modes":{"fx":"shadow"},"service":"a"}"#,
        r#"{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"modes":{"cna":"off"},"service":"a"}"#,
        r#"{"action":"risk_baseline","day":"20261110","generation":41,"markets":["cna"],"service":"a"}"#,
    ] {
        assert!(RiskBaselineRequest::from_json(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn baseline_answers_round_trip_by_status() {
    let ok = RiskBaselineReply::Ok(baseline());
    let v: serde_json::Value = serde_json::from_slice(&ok.to_json().unwrap()).unwrap();
    assert_eq!(
        (v["status"].as_str(), v["day"].as_str(), v["generation"].as_u64()),
        (Some("ok"), Some("2026-11-10"), Some(41))
    );
    assert_eq!(
        v["accounts"][0]["cash"][1],
        json!({"ccy": "USD", "cash": "100000", "margin": "5000"})
    );
    assert_eq!(
        v["accounts"][0]["positions"][0],
        json!({"market": "cna", "symbol": "600519", "qty": 2000, "q_open": 2000})
    );
    assert_eq!(v["accounts"][0]["reply_seq_hwm"], 88_123);
    assert!(v["accounts"][1].get("reply_seq_hwm").is_none() && v["accounts"][1].get("fund_code").is_none());
    let back = RiskBaselineReply::from_json(&ok.to_json().unwrap()).unwrap();
    assert_eq!(back, ok);
    assert_eq!(back.retry_after_ms(), None);
    let RiskBaselineReply::Ok(b) = back else { unreachable!() };
    let a = b.account(&acct("A0010000001")).unwrap();
    assert_eq!(a.cash_of(Ccy::USD).map(|c| c.margin), Some(amt("5000")));
    assert_eq!(
        a.position(Market::Fx, "EURUSD").map(|p| (p.qty, p.q_open)),
        Some((200_000, 150_000))
    );
    assert!(b.account(&acct("A0010000003")).is_none());
    for (text, want) in [
        (
            r#"{"status":"not_ready","retry_after_ms":5000}"#,
            RiskBaselineReply::NotReady { retry_after_ms: 5000 },
        ),
        (
            r#"{"status":"unavailable","retry_after_ms":2000}"#,
            RiskBaselineReply::Unavailable { retry_after_ms: 2000 },
        ),
    ] {
        let r = RiskBaselineReply::from_json(text.as_bytes()).unwrap();
        assert_eq!(r, want);
        assert_eq!(String::from_utf8(r.to_json().unwrap()).unwrap(), text);
        assert!(r.retry_after_ms().is_some());
    }
    // An answer written by a position service without report sequences decodes too.
    let minimal = r#"{"status":"ok","day":"2026-11-10","generation":3,"funding_generation":3,"synced_us":1,"markets":["cna"],
                     "accounts":[{"full_account":"A0010000001","cash":[{"ccy":"CNY","cash":"5"}]}]}"#;
    let RiskBaselineReply::Ok(m) = RiskBaselineReply::from_json(minimal.as_bytes()).unwrap() else {
        panic!("not ok")
    };
    assert_eq!(
        (
            m.accounts[0].reply_seq_hwm,
            m.accounts[0].cash[0].margin,
            m.accounts[0].positions.len()
        ),
        (None, Amount::ZERO, 0)
    );
}

#[test]
fn broken_baseline_answers_are_errors() {
    assert_eq!(RiskBaselineReply::from_json(b""), Err(RiskBaselineError::Empty));
    // An earlier kunlun-system refuses the action.
    let refused = RiskBaselineReply::from_json(
        br#"{"ok":false,"error":"failed to parse request: unknown variant `risk_baseline`"}"#,
    );
    assert!(matches!(refused, Err(RiskBaselineError::Refused(e)) if e.contains("unknown variant")));
    assert!(matches!(
        RiskBaselineReply::from_json(br#"{"status":"done"}"#),
        Err(RiskBaselineError::Json(_))
    ));
    assert!(matches!(
        RiskBaselineReply::from_json(b"nope"),
        Err(RiskBaselineError::Json(_))
    ));
    let mut b = baseline();
    b.markets = vec![Market::CnA];
    let text = RiskBaselineReply::Ok(b).to_json().unwrap();
    assert!(
        matches!(RiskBaselineReply::from_json(&text), Err(RiskBaselineError::Invalid(e)) if e.contains("outside")),
        "an FX position in a CNA-only answer"
    );
    let mut b = baseline();
    b.accounts[1].full_account = acct("A0010000001");
    assert!(b.validate().unwrap_err().contains("twice"));
    let mut b = baseline();
    b.accounts[0].cash[1].ccy = Ccy::CNY;
    assert!(b.validate().unwrap_err().contains("currency"));
    let mut b = baseline();
    b.accounts[0].positions[1] = b.accounts[0].positions[0].clone();
    assert!(b.validate().unwrap_err().contains("repeats"));
}

// ========== Query kind 10 answer ==========

fn pool_cny() -> RiskPlanPool {
    RiskPlanPool {
        ccy: Ccy::CNY,
        base_cash: amt("1200000"),
        adj_margin: Amount::ZERO,
        adj_funding: Amount::ZERO,
        limit_input: LimitInput::Pct { bp: 5000 },
        limit: amt("600000"),
        used: amt("510000"),
        remaining: amt("90000"),
        source: SettingSource::Manager,
        set_us: 1_762_740_000_000_000,
        clamped: false,
        markets: vec![Market::CnA],
    }
}

fn pool_usd() -> RiskPlanPool {
    RiskPlanPool {
        ccy: Ccy::USD,
        base_cash: amt("100000"),
        adj_margin: amt("5000"),
        adj_funding: amt("-0.5"),
        limit_input: LimitInput::Amount { amount: amt("120000") },
        limit: amt("94999.5"),
        used: amt("8601.5"),
        remaining: amt("86398"),
        source: SettingSource::Manager,
        set_us: 7,
        clamped: true,
        markets: vec![Market::Fx],
    }
}

fn row_600519() -> RiskPlanSymbol {
    RiskPlanSymbol {
        market: Market::CnA,
        mode: RiskMode::Enforce,
        symbol: "600519".into(),
        qty_unit: QtyUnit::Shares,
        base_qty: 2000,
        lower: 1000,
        upper: 3000,
        lower_input: LevelBound::DEFAULT_LOWER,
        upper_input: LevelBound::DEFAULT_UPPER,
        qty_now: 2000,
        working_buy: 300,
        working_sell: 0,
        sellable: Some(2000),
        source: SettingSource::Default,
        set_us: 0,
    }
}

fn row_gbpusd() -> RiskPlanSymbol {
    RiskPlanSymbol {
        market: Market::Fx,
        mode: RiskMode::Shadow,
        symbol: "GBPUSD".into(),
        qty_unit: QtyUnit::BaseUnits,
        base_qty: 0,
        lower: -50_000,
        upper: 0,
        lower_input: LevelBound::Qty { qty: -50_000 },
        upper_input: LevelBound::Qty { qty: 0 },
        qty_now: -50_000,
        working_buy: 0,
        working_sell: 0,
        sellable: None,
        source: SettingSource::Manager,
        set_us: 9,
    }
}

fn markets() -> Vec<RiskPlanMarket> {
    vec![
        RiskPlanMarket {
            market: Market::Fx,
            mode: RiskMode::Shadow,
            ready: true,
        },
        RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Enforce,
            ready: true,
        },
    ]
}

fn plan() -> RiskPlan {
    RiskPlan {
        header: RiskPlanHeader {
            day: Some(day("2026-11-10")),
            ready: true,
            synced_us: 1_762_732_803_000_000,
            version: 8,
        },
        markets: markets(),
        pools: vec![pool_cny(), pool_usd()],
        symbols: vec![row_600519(), row_gbpusd()],
    }
}

fn round_trip(resp: &QueryResponse) -> QueryResponse {
    let frame = Downstream::QueryResponse(resp.clone()).to_frame().unwrap();
    let (raw, used) = decode_frame(&frame).unwrap().unwrap();
    assert_eq!(used, frame.len());
    let Downstream::QueryResponse(back) = Downstream::from_raw(&raw).unwrap() else {
        panic!("not a query response")
    };
    back
}

#[test]
fn plan_answers_round_trip() {
    let parts = plan().answer(21);
    assert_eq!(parts.len(), 1);
    assert_eq!((parts[0].request_id, parts[0].is_last, parts[0].status), (21, true, 0));
    let back = round_trip(&parts[0]);
    assert_eq!(back, parts[0]);
    let QueryBody::RiskPlan(items) = back.body else {
        panic!("not a risk plan")
    };
    assert_eq!(RiskPlan::from_items(items).unwrap(), plan());
    // A header alone, before the first risk day.
    let empty = RiskPlan {
        header: RiskPlanHeader {
            day: None,
            ready: false,
            synced_us: 0,
            version: 0,
        },
        markets: vec![],
        pools: vec![],
        symbols: vec![],
    };
    let back = round_trip(&empty.clone().answer(1)[0]);
    let QueryBody::RiskPlan(items) = back.body else {
        panic!("not a risk plan")
    };
    assert_eq!(RiskPlan::from_items(items).unwrap(), empty);
    // An error status without a body, as for any other kind.
    let refused = QueryResponse {
        request_id: 2,
        is_last: true,
        status: 4004,
        body: QueryBody::Empty,
    };
    assert_eq!(round_trip(&refused), refused);
}

#[test]
fn plan_items_are_as_long_as_they_say() {
    for item in plan().into_items() {
        let mut out = Vec::new();
        item.encode(&mut out).unwrap();
        assert_eq!(out.len(), item.encoded_len(), "{item:?}");
        assert_eq!(
            usize::from(u16::from_be_bytes([out[1], out[2]])),
            out.len() - ITEM_PREFIX_LEN
        );
    }
    assert_eq!(
        (HEADER_LEN, POOL_FIXED_LEN, SYMBOL_FIXED_LEN, MARKET_LEN),
        (21, 131, 88, 3)
    );
}

#[test]
fn plan_body_layout_matches_the_spec() {
    let resp = QueryResponse {
        request_id: 7,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(vec![
            RiskPlanItem::Header(plan().header),
            RiskPlanItem::Pool(pool_cny()),
            RiskPlanItem::Symbol(row_600519()),
        ]),
    };
    let p = Downstream::QueryResponse(resp).encode_payload().unwrap();
    assert_eq!(&p[..4], &7u32.to_be_bytes());
    assert_eq!(p[4], 8, "body kind of the risk plan");
    assert_eq!(&p[8..12], &3u32.to_be_bytes(), "count");
    assert_eq!(p[12], AMOUNT_SCALE, "amount scale");
    // Header at 13: kind, length 21, day, ready, synced_us, version.
    assert_eq!((p[13], &p[14..16]), (ITEM_HEADER, &21u16.to_be_bytes()[..]));
    assert_eq!(&p[16..20], &20261110u32.to_be_bytes());
    assert_eq!(p[20], 1);
    assert_eq!(&p[21..29], &1_762_732_803_000_000i64.to_be_bytes());
    assert_eq!(&p[29..37], &8u64.to_be_bytes());
    // Pool at 37.
    let pool = &p[37..];
    assert_eq!((pool[0], &pool[1..3]), (ITEM_POOL, &132u16.to_be_bytes()[..]));
    let f = &pool[3..];
    assert_eq!(&f[..3], b"CNY");
    assert_eq!(&f[3..19], &amt("1200000").0.to_be_bytes(), "base_cash");
    assert_eq!(&f[19..35], &0i128.to_be_bytes(), "adj_margin");
    assert_eq!(&f[35..51], &0i128.to_be_bytes(), "adj_funding");
    assert_eq!(f[51], 0, "limit_mode pct");
    assert_eq!(&f[52..56], &5000u32.to_be_bytes(), "limit_pct_bp");
    assert_eq!(&f[56..72], &0i128.to_be_bytes(), "limit_amount unused");
    assert_eq!(&f[72..88], &amt("600000").0.to_be_bytes(), "limit");
    assert_eq!(&f[88..104], &amt("510000").0.to_be_bytes(), "used");
    assert_eq!(&f[104..120], &amt("90000").0.to_be_bytes(), "remaining");
    assert_eq!(f[120], 1, "source manager");
    assert_eq!(&f[121..129], &1_762_740_000_000_000i64.to_be_bytes(), "set_us");
    assert_eq!(
        (f[129], f[130], f[131]),
        (0, 1, Market::CnA.as_u8()),
        "clamped, one market, A-shares"
    );
    // Symbol after the pool.
    let sym = &pool[3 + 132..];
    assert_eq!((sym[0], &sym[1..3]), (ITEM_SYMBOL, &94u16.to_be_bytes()[..]));
    let f = &sym[3..];
    assert_eq!((f[0], f[1]), (Market::CnA.as_u8(), 2), "market, mode enforce");
    assert_eq!(&f[2..9], &[6, b'6', b'0', b'0', b'5', b'1', b'9']);
    assert_eq!(f[9], 0, "qty_unit shares");
    assert_eq!(&f[10..18], &2000i64.to_be_bytes(), "base_qty");
    assert_eq!(&f[18..26], &1000i64.to_be_bytes(), "lower");
    assert_eq!(&f[26..34], &3000i64.to_be_bytes(), "upper");
    assert_eq!(
        (f[34], &f[35..43]),
        (0, &(-5000i64).to_be_bytes()[..]),
        "lower pct -50%"
    );
    assert_eq!((f[43], &f[44..52]), (0, &5000i64.to_be_bytes()[..]), "upper pct +50%");
    assert_eq!(&f[52..60], &2000i64.to_be_bytes(), "qty_now");
    assert_eq!(&f[60..68], &300i64.to_be_bytes(), "working_buy");
    assert_eq!(&f[68..76], &0i64.to_be_bytes(), "working_sell");
    assert_eq!((f[76], &f[77..85]), (1, &2000i64.to_be_bytes()[..]), "sellable");
    assert_eq!(
        (f[85], &f[86..94]),
        (0, &0i64.to_be_bytes()[..]),
        "source default, set_us"
    );
    assert_eq!(p.len(), 13 + 3 + 21 + 3 + 132 + 3 + 94);
}

#[test]
fn market_items_have_a_fixed_layout() {
    let resp = QueryResponse {
        request_id: 7,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(vec![
            RiskPlanItem::Header(plan().header),
            RiskPlanItem::Market(RiskPlanMarket {
                market: Market::Fx,
                mode: RiskMode::Off,
                ready: true,
            }),
            RiskPlanItem::Market(RiskPlanMarket {
                market: Market::CnA,
                mode: RiskMode::Shadow,
                ready: false,
            }),
        ]),
    };
    let p = Downstream::QueryResponse(resp).encode_payload().unwrap();
    assert_eq!(&p[8..12], &3u32.to_be_bytes(), "count");
    // After the header at 13 (3 + 21 bytes): kind 4, length 3, market, mode, ready.
    assert_eq!(&p[37..43], &[ITEM_MARKET, 0, 3, Market::Fx.as_u8(), 0, 1]);
    assert_eq!(&p[43..49], &[ITEM_MARKET, 0, 3, Market::CnA.as_u8(), 1, 0]);
    assert_eq!(p.len(), 49);
    // Read back, with the plan's accessor.
    let Downstream::QueryResponse(back) = Downstream::decode(MsgType::QueryResponse.as_u8(), &p).unwrap() else {
        panic!("not a query response")
    };
    let QueryBody::RiskPlan(items) = back.body else {
        panic!("not a risk plan")
    };
    let plan = RiskPlan::from_items(items).unwrap();
    assert_eq!(
        plan.market(Market::CnA),
        Some(&RiskPlanMarket {
            market: Market::CnA,
            mode: RiskMode::Shadow,
            ready: false
        })
    );
    assert_eq!(
        plan.market(Market::Fx).map(|m| (m.mode, m.ready)),
        Some((RiskMode::Off, true))
    );
    // A writer sends the markets right after the header.
    let items = self::plan().into_items();
    assert!(matches!(
        (&items[0], &items[1], &items[2], &items[3]),
        (
            RiskPlanItem::Header(_),
            RiskPlanItem::Market(_),
            RiskPlanItem::Market(_),
            RiskPlanItem::Pool(_)
        )
    ));
    // A market, mode or ready flag this version does not know is an error; so is a short item.
    for (offset, value) in [(40, 9), (41, 3), (42, 2)] {
        let mut bad = p.clone();
        bad[offset] = value;
        assert!(
            Downstream::decode(MsgType::QueryResponse.as_u8(), &bad).is_err(),
            "byte {offset} = {value}"
        );
    }
    assert!(matches!(
        RiskPlanItem::decode(&mut Reader::new(&[ITEM_MARKET, 0, 2, 1, 1]), 1),
        Err(WireError::Truncated { .. })
    ));
    // Bytes after the three known fields are ignored.
    let longer = [ITEM_MARKET, 0, 5, Market::Fx.as_u8(), 2, 1, 0xAB, 0xCD];
    assert_eq!(
        RiskPlanItem::decode(&mut Reader::new(&longer), 1).unwrap(),
        RiskPlanItem::Market(RiskPlanMarket {
            market: Market::Fx,
            mode: RiskMode::Enforce,
            ready: true
        })
    );
}

#[test]
fn answers_without_market_items_read_with_no_markets() {
    // A header, a pool and a symbol only: the markets are empty and every other field reads.
    let items = vec![
        RiskPlanItem::Header(plan().header),
        RiskPlanItem::Pool(pool_cny()),
        RiskPlanItem::Symbol(row_600519()),
    ];
    let resp = QueryResponse {
        request_id: 4,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(items),
    };
    let back = round_trip(&resp);
    let QueryBody::RiskPlan(items) = back.body else {
        panic!("not a risk plan")
    };
    let p = RiskPlan::from_items(items).unwrap();
    assert_eq!(
        p,
        RiskPlan {
            header: plan().header,
            markets: vec![],
            pools: vec![pool_cny()],
            symbols: vec![row_600519()]
        }
    );
    assert_eq!(p.market(Market::CnA), None);
    // With the markets the whole plan round-trips.
    assert_eq!(plan().market(Market::Fx).map(|m| m.mode), Some(RiskMode::Shadow));
    assert_eq!(plan().market(Market::CnA).map(|m| m.mode), Some(RiskMode::Enforce));
}

#[test]
fn readers_skip_unknown_items_and_unknown_trailing_fields() {
    // A body with an unknown item kind 9 between the header and a symbol whose item carries two
    // more bytes than this version knows.
    let mut body = Vec::new();
    RiskPlanItem::Header(plan().header).encode(&mut body).unwrap();
    body.extend_from_slice(&[9, 0, 4, 1, 2, 3, 4]);
    let mut sym = Vec::new();
    RiskPlanItem::Symbol(row_gbpusd()).encode(&mut sym).unwrap();
    let len = u16::from_be_bytes([sym[1], sym[2]]) + 2;
    sym[1..3].copy_from_slice(&len.to_be_bytes());
    sym.extend_from_slice(&[0xAB, 0xCD]);
    body.extend_from_slice(&sym);
    let mut payload = Vec::new();
    payload.extend_from_slice(&5u32.to_be_bytes());
    payload.extend_from_slice(&[8, 1, 0, 0]);
    payload.extend_from_slice(&3u32.to_be_bytes());
    payload.push(AMOUNT_SCALE);
    payload.extend_from_slice(&body);
    let Downstream::QueryResponse(r) = Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap() else {
        panic!("not a query response")
    };
    let QueryBody::RiskPlan(items) = r.body else {
        panic!("not a risk plan")
    };
    assert_eq!(
        items,
        vec![RiskPlanItem::Header(plan().header), RiskPlanItem::Symbol(row_gbpusd())]
    );
    // Reading one item of an unknown kind on its own is an error.
    assert!(RiskPlanItem::decode(&mut Reader::new(&[9, 0, 0]), 1).is_err());
    // An item shorter than its known fields is an error.
    let mut short = Vec::new();
    RiskPlanItem::Header(plan().header).encode(&mut short).unwrap();
    short[2] -= 1;
    short.pop();
    assert!(matches!(
        RiskPlanItem::decode(&mut Reader::new(&short), 1),
        Err(WireError::Truncated { .. })
    ));
}

#[test]
fn malformed_plan_items_are_errors() {
    let resp = QueryResponse {
        request_id: 1,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(vec![RiskPlanItem::Symbol(row_600519())]),
    };
    let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
    let decode = |p: &[u8]| Downstream::decode(MsgType::QueryResponse.as_u8(), p);
    // Fields of the symbol start at 13 + 3: market, mode, symbol (7), unit, three quantities,
    // lower mode at +34, upper mode at +43, has_sellable at +76, source at +85.
    let at = 16;
    for (offset, value) in [(0, 9), (1, 3), (9, 2), (34, 2), (43, 7), (76, 2), (85, 2)] {
        let mut bad = payload.clone();
        bad[at + offset] = value;
        assert!(decode(&bad).is_err(), "byte {offset} = {value}");
    }
    let mut bad = payload.clone();
    bad[at + 35..at + 43].copy_from_slice(&(i64::from(i32::MIN) - 1).to_be_bytes());
    assert!(decode(&bad).is_err(), "basis points outside i32");
    assert!(decode(&payload[..payload.len() - 1]).is_err(), "truncated");
    let mut long = payload.clone();
    long.push(0);
    assert!(matches!(decode(&long), Err(WireError::TrailingBytes(1))));
    // A header whose day is not a date.
    let resp = QueryResponse {
        request_id: 1,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(vec![RiskPlanItem::Header(plan().header)]),
    };
    let mut bad = Downstream::QueryResponse(resp).encode_payload().unwrap();
    bad[16..20].copy_from_slice(&20261131u32.to_be_bytes());
    assert!(decode(&bad).is_err());
    // A pool's limit mode and clamped flag.
    let resp = QueryResponse {
        request_id: 1,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(vec![RiskPlanItem::Pool(pool_usd())]),
    };
    let payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
    for (offset, value) in [(51, 2), (120, 3), (129, 2), (131, 9)] {
        let mut bad = payload.clone();
        bad[16 + offset] = value;
        assert!(decode(&bad).is_err(), "pool byte {offset} = {value}");
    }
}

#[test]
fn smaller_amount_scales_are_rescaled() {
    let resp = QueryResponse {
        request_id: 3,
        is_last: true,
        status: 0,
        body: QueryBody::RiskPlan(vec![RiskPlanItem::Pool(pool_cny())]),
    };
    let mut payload = Downstream::QueryResponse(resp).encode_payload().unwrap();
    payload[12] = 2;
    let Downstream::QueryResponse(back) = Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).unwrap() else {
        panic!("not a query response")
    };
    let QueryBody::RiskPlan(items) = back.body else {
        panic!("not a risk plan")
    };
    let RiskPlanItem::Pool(p) = &items[0] else {
        panic!("not a pool")
    };
    assert_eq!(p.limit, Amount(amt("600000").0 * 100_000_000));
    assert_eq!(
        p.limit_input,
        LimitInput::Pct { bp: 5000 },
        "basis points are not amounts"
    );
    payload[12] = AMOUNT_SCALE + 1;
    assert!(Downstream::decode(MsgType::QueryResponse.as_u8(), &payload).is_err());
}

#[test]
fn large_plans_span_frames_and_assemble() {
    let mut big = plan();
    big.symbols = (0..2_000)
        .map(|i| RiskPlanSymbol {
            symbol: format!("{:06}", 600_000 + i),
            ..row_600519()
        })
        .collect();
    let parts = big.clone().answer(30);
    assert!(parts.len() > 1, "{} parts", parts.len());
    let mut items = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        assert_eq!(p.is_last, i + 1 == parts.len());
        let frame = Downstream::QueryResponse(p.clone()).to_frame().unwrap();
        assert!(frame.len() <= MAX_FRAME_LEN + 4, "{}", frame.len());
        let QueryBody::RiskPlan(v) = round_trip(p).body else {
            panic!("not a risk plan")
        };
        items.extend(v);
    }
    assert!(matches!(items[0], RiskPlanItem::Header(_)), "the header comes first");
    assert_eq!(RiskPlan::from_items(items).unwrap(), big);
    const { assert!(ANSWER_ITEMS_MAX > SYMBOL_FIXED_LEN) };
    // The generic splitter handles the items the same way.
    assert_eq!(
        split_answer(30, big.clone().into_items(), QueryBody::RiskPlan),
        big.answer(30)
    );
}

#[test]
fn plans_need_exactly_one_header() {
    let no_header = vec![RiskPlanItem::Pool(pool_cny())];
    assert!(RiskPlan::from_items(no_header).is_err());
    let mut two = plan().into_items();
    two.push(RiskPlanItem::Header(plan().header));
    assert!(RiskPlan::from_items(two).is_err());
    // Items in any order.
    let mut items = plan().into_items();
    items.reverse();
    let p = RiskPlan::from_items(items).unwrap();
    assert_eq!(p.header, plan().header);
    assert!(p.pool(Ccy::CNY).is_some() && p.pool(Ccy::JPY).is_none());
    assert!(p.symbol(Market::Fx, "GBPUSD").is_some() && p.symbol(Market::CnA, "GBPUSD").is_none());
}

#[test]
fn what_a_client_can_still_trade() {
    let r = row_600519();
    assert_eq!((r.buyable(), r.can_sell()), (700, 1000));
    let capped = RiskPlanSymbol {
        lower: 0,
        sellable: Some(150),
        ..row_600519()
    };
    assert_eq!(capped.can_sell(), 150, "T+1 caps the level");
    let short = row_gbpusd();
    assert_eq!((short.buyable(), short.can_sell()), (50_000, 0));
    let over = RiskPlanSymbol {
        qty_now: 3500,
        ..row_600519()
    };
    assert_eq!(over.buyable(), 0, "never negative");
    assert_eq!(pool_usd().effective_base(), amt("94999.5"));
    let under = RiskPlanPool {
        base_cash: amt("100"),
        adj_margin: amt("300"),
        ..pool_usd()
    };
    assert_eq!(under.effective_base(), Amount::ZERO);
}

// ========== Notification kind 6 ==========

#[test]
fn risk_change_notifications_name_the_day_and_version() {
    let c = RiskChanged {
        day: day("2026-11-10"),
        version: 8,
    };
    assert_eq!(c.text(), "risk plan changed day=2026-11-10 version=8");
    let n = c.notification(1_762_740_000_000);
    assert_eq!((n.kind, n.market, n.ts_ms), (6, None, 1_762_740_000_000));
    assert_eq!(NotificationKind::from_u16(n.kind), Some(NotificationKind::RiskChanged));
    let frame = Downstream::Notification(n.clone()).to_frame().unwrap();
    let (raw, _) = decode_frame(&frame).unwrap().unwrap();
    assert_eq!(Downstream::from_raw(&raw).unwrap(), Downstream::Notification(n.clone()));
    assert_eq!(RiskChanged::parse(&n.text), Some(c));
    assert_eq!(
        RiskChanged::parse("risk plan changed version=9 day=2026-11-11 shards=4"),
        Some(RiskChanged {
            day: day("2026-11-11"),
            version: 9
        })
    );
    for bad in [
        "market halted",
        "risk plan changed",
        "risk plan changed day=2026-11-10",
        "risk plan changed day=x version=1",
    ] {
        assert_eq!(RiskChanged::parse(bad), None, "{bad}");
    }
}

#[test]
fn settings_round_trip_through_a_trading_view_map() {
    // Settings of several accounts keyed by account, as the account service keeps them.
    let s: RiskSettings = serde_json::from_str(SETTINGS).unwrap();
    let map = BTreeMap::from([(acct("A0010000001"), s.clone())]);
    let text = serde_json::to_string(&map).unwrap();
    let back: BTreeMap<FullAccount, RiskSettings> = serde_json::from_str(&text).unwrap();
    assert_eq!(back[&acct("A0010000001")], s);
}
