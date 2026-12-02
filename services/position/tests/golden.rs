//! Golden tests: hand-computed examples reproduced to the last unit.
//!
//! Examples 1–9 use one account `A0010000001` and one A-share X (CNY, two decimal places) with a
//! 0.1% fee on both sides rounded up to 0.01, unless stated otherwise. The reference day-PnL
//! cases use unscaled quantities, a zero rate, and single-price marks. The round examples show
//! the established cost (the FIFO average cost) and the liquidation cost of X at price scale 2,
//! so both carry six decimal places.
//!
//! The drawdown examples follow one round of X with a 0.01% fee and a 0.05% stamp tax on sales
//! over seven days (closes, a partial sale, reads during a day, the close to zero, a new round on
//! the same day), a fill that crosses zero, and accounts, a fund, and the total whose series are
//! made of opening lots valued at their closes; the reads show the max drawdown over deposits of
//! 1,000,000 and the recovery factor as the trading App and kunlun-cli do.

use std::collections::BTreeMap;
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{
    bp_pct_text, centi_text, Amount, Ccy, CcyDp, ChargeSource, Charges, DrawdownEnded, DrawdownNow, DrawdownTrack,
    DrawdownWindow, OrderKey, OrderRow, PositionKey, Qty, SymbolKey, TradeClass,
};
use kunlun_position::engine::book::{Applied, Ledger, LedgerSettings};
use kunlun_position::engine::calc::{self, PnlFigures, SymMarks};
use kunlun_position::engine::charges::{ChargeModel, ChargeRule, ConfigCharges, MarketCharges, SideFilter};
use kunlun_position::engine::drawdown::{Closes, DrawdownNode, Extremes};
use kunlun_position::engine::fifo::{FillEffect, Lot};
use kunlun_position::engine::{Fill, FillSource};

const D1: u32 = 20261029;
const D2: u32 = 20261030;

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn x() -> SymbolKey {
    SymbolKey::new(Market::CnA, "600000")
}

fn key(account: &str, sym: &SymbolKey) -> PositionKey {
    PositionKey::new(account.parse().unwrap(), sym.clone(), TradeClass::Cash)
}

fn marks(m: &str, m_prev: &str) -> impl Fn(&SymbolKey) -> SymMarks {
    let marks = SymMarks::new(px(m), px(m_prev));
    move |_: &SymbolKey| marks
}

/// Model with the given CNY rules and the default FX rules.
fn cna_model(fee: &str, tax: &str, tax_side: SideFilter) -> ConfigCharges {
    let mut markets = BTreeMap::new();
    markets.insert(
        Market::CnA,
        MarketCharges {
            fee: ChargeRule::new(fee.parse().unwrap(), SideFilter::Both).unwrap(),
            tax: ChargeRule::new(tax.parse().unwrap(), tax_side).unwrap(),
        },
    );
    ConfigCharges::new(markets, CcyDp::new())
}

/// A ledger with a charge model, a running ExecID counter, and the current day.
struct Desk {
    ledger: Ledger,
    model: ConfigCharges,
    seq: u64,
    day: u32,
}

impl Desk {
    fn new(model: ConfigCharges) -> Self {
        Self {
            ledger: Ledger::new(LedgerSettings::default()),
            model,
            seq: 0,
            day: D1,
        }
    }

    fn build(&mut self, account: &str, sym: &SymbolKey, order: u64, side: Side, qty: Qty, price: &str) -> Fill {
        self.seq += 1;
        let p = px(price);
        let ccy = Ccy::for_symbol(sym.market, &sym.symbol).unwrap();
        let prefix = sym.market.exec_id_prefix();
        let mut fill = Fill {
            exec_id: Arc::from(format!("{prefix}{}{:010}", self.day, self.seq)),
            exec_seq: self.seq,
            trading_day: self.day,
            order_id: order,
            key: key(account, sym),
            ccy,
            side,
            qty,
            amount: Amount::of(&p, qty).unwrap(),
            px: p,
            ch: Charges::ZERO,
            ch_source: ChargeSource::Config,
            transact_time_us: 0,
            cum_qty: qty as u64,
            order_qty: qty as u64,
            source: FillSource::Live,
        };
        let (ch, src) = self.model.charges(&fill.charge_ctx());
        fill.ch = ch;
        fill.ch_source = src;
        fill
    }

    fn apply(&mut self, fill: &Fill) -> FillEffect {
        match self.ledger.apply_fill(fill).unwrap() {
            Applied::Fill(e) => *e,
            Applied::Duplicate => panic!("unexpected duplicate {}", fill.exec_id),
            Applied::Recomputed(_) => panic!("unexpected recomputation for {}", fill.exec_id),
        }
    }

    fn fill(&mut self, account: &str, sym: &SymbolKey, order: u64, side: Side, qty: Qty, price: &str) -> FillEffect {
        let f = self.build(account, sym, order, side, qty, price);
        self.apply(&f)
    }

    fn roll(&mut self, market: Market, to_day: u32) {
        self.roll_at(market, to_day, &[]);
    }

    /// Roll with the closes `(symbol, close)` of the ending day.
    fn roll_at(&mut self, market: Market, to_day: u32, closes: &[(&SymbolKey, &str)]) {
        let closes: Closes = closes.iter().map(|(s, p)| ((*s).clone(), px(p))).collect();
        self.ledger.roll(market, to_day, &closes, &Extremes::new()).unwrap();
        self.day = to_day;
    }
}

/// `(day_pnl, fee, day_net, realized, unrealized)` of a row.
fn five(f: &PnlFigures) -> [Amount; 5] {
    [f.day_pnl, f.fee, f.day_net, f.realized, f.unrealized]
}

fn five_of(v: [&str; 5]) -> [Amount; 5] {
    v.map(amt)
}

fn row(rows: &[(OrderRow, PnlFigures)], order: u64, day: u32) -> PnlFigures {
    rows.iter()
        .find(|(r, _)| *r == OrderRow::Order(OrderKey::new(day, order)))
        .map(|(_, f)| *f)
        .unwrap_or_else(|| panic!("no row for order {order}"))
}

fn carry_row(rows: &[(OrderRow, PnlFigures)]) -> PnlFigures {
    assert_eq!(rows[0].0, OrderRow::Carry, "the carry row comes first");
    rows[0].1
}

/// Example 1 fills: O1 buy 2,000 @ 100; O2 buy 1,000 @ 106; O3 sell 1,000 @ 110.
fn example_1(desk: &mut Desk, account: &str) -> [FillEffect; 3] {
    let s = x();
    [
        desk.fill(account, &s, 1, Side::Buy, 2000, "100"),
        desk.fill(account, &s, 2, Side::Buy, 1000, "106"),
        desk.fill(account, &s, 3, Side::Sell, 1000, "110"),
    ]
}

#[test]
fn example_1_single_day_partial_close() {
    let mut desk = Desk::new(ConfigCharges::default());
    let k = key("A0010000001", &x());

    let e1 = desk.fill("A0010000001", &x(), 1, Side::Buy, 2000, "100");
    assert_eq!((e1.open_ch.fee, e1.realized), (amt("200"), Amount::ZERO));
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!((b.qty(), b.cost()), (2000, amt("200200")));

    desk.fill("A0010000001", &x(), 2, Side::Buy, 1000, "106");
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!((b.qty(), b.cost()), (3000, amt("306306")));
    let lots: Vec<_> = b.lots.iter().map(|l| (l.qty, l.px, l.ch.fee)).collect();
    assert_eq!(lots, vec![(2000, px("100"), amt("200")), (1000, px("106"), amt("106"))]);

    let e3 = desk.fill("A0010000001", &x(), 3, Side::Sell, 1000, "110");
    assert_eq!(e3.matches.len(), 1);
    let m = &e3.matches[0];
    assert_eq!(
        (m.qty, m.open_ch.fee, m.cost, m.close_ch.fee),
        (1000, amt("100"), amt("100100"), amt("110"))
    );
    assert_eq!(e3.realized, amt("9790"));
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!((b.qty(), b.cost()), (2000, amt("206206")));
    let lots: Vec<_> = b.lots.iter().map(|l| (l.qty, l.px, l.ch.fee)).collect();
    assert_eq!(lots, vec![(1000, px("100"), amt("100")), (1000, px("106"), amt("106"))]);

    let mk = marks("108", "108");
    let rows = desk.ledger.order_rows(&k, &mk);
    assert_eq!(rows.len(), 4);
    assert_eq!(
        five(&row(&rows, 1, D1)),
        five_of(["16000", "200", "15800", "0", "7900"])
    );
    assert_eq!(five(&row(&rows, 2, D1)), five_of(["2000", "106", "1894", "0", "1894"]));
    assert_eq!(five(&row(&rows, 3, D1)), five_of(["2000", "110", "1890", "9790", "0"]));
    assert_eq!(carry_row(&rows), PnlFigures::default());

    let sym = desk.ledger.symbol_figures(&k, &mk).unwrap();
    assert_eq!(five(&sym), five_of(["20000", "416", "19584", "9790", "9794"]));
    // I1–I4: the rows add up to the track; I5.
    assert_eq!(rows.iter().map(|(_, f)| *f).sum::<PnlFigures>(), sym);
    let u_start = calc::u_start(&desk.ledger.book(&k).unwrap().agg(), &px("108"));
    assert_eq!(u_start, Amount::ZERO);
    assert_eq!(sym.day_net, sym.realized + sym.unrealized - u_start);

    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(b.avg_cost(0), Some(px("103.1030")));
    assert_eq!(b.avg_px(0), Some(px("103.0000")));
    assert!(desk.ledger.verify(&mk).is_clean());
}

#[test]
fn example_2_carry_in_and_full_close() {
    let mut desk = Desk::new(ConfigCharges::default());
    let k = key("A0010000001", &x());
    example_1(&mut desk, "A0010000001");
    desk.roll(Market::CnA, D2);

    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(
        (b.q_open, b.cost_open, b.carry_qty, b.carry_cost),
        (2000, amt("206206"), 2000, amt("206206"))
    );

    let e4 = desk.fill("A0010000001", &x(), 4, Side::Sell, 2000, "105");
    assert_eq!(e4.close_ch.fee, amt("210"));
    let per_lot: Vec<_> = e4
        .matches
        .iter()
        .map(|m| (m.qty, m.open_ch.fee, m.close_ch.fee, m.realized, m.open_day))
        .collect();
    assert_eq!(
        per_lot,
        vec![
            (1000, amt("100"), amt("105"), amt("4795"), D1),
            (1000, amt("106"), amt("105"), amt("-1211"), D1)
        ]
    );
    assert_eq!(e4.realized, amt("3584"));
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(
        (b.qty(), b.cost(), b.carry_qty, b.carry_cost),
        (0, Amount::ZERO, 0, Amount::ZERO)
    );

    let mk = marks("104", "108");
    let rows = desk.ledger.order_rows(&k, &mk);
    assert_eq!(rows.len(), 2, "carry row and O4; the first day's orders were archived");
    let carry = carry_row(&rows);
    assert_eq!(
        (carry.carry, carry.day_pnl, carry.day_net, carry.unrealized),
        (amt("-8000"), amt("-8000"), amt("-8000"), Amount::ZERO)
    );
    assert_eq!(five(&row(&rows, 4, D2)), five_of(["2000", "210", "1790", "3584", "0"]));

    let sym = desk.ledger.symbol_figures(&k, &mk).unwrap();
    assert_eq!(five(&sym), five_of(["-6000", "210", "-6210", "3584", "0"]));
    let u_start = calc::u_start(&desk.ledger.book(&k).unwrap().agg(), &px("108"));
    assert_eq!(u_start, amt("9794"));
    assert_eq!(sym.day_net, sym.realized + sym.unrealized - u_start);
    assert_eq!(rows.iter().map(|(_, f)| *f).sum::<PnlFigures>(), sym);

    // Two days together: 320,000 sold − 306,000 bought − 626 fees.
    assert_eq!((sym.cum_realized, sym.cum_fee), (amt("13374"), amt("626")));
    assert_eq!(amt("19584") + sym.day_net, amt("13374"));
    assert!(desk.ledger.verify(&mk).is_clean());
}

#[test]
fn example_3_single_day_flip() {
    let mut desk = Desk::new(ConfigCharges::default());
    let k = key("A0010000001", &x());
    desk.fill("A0010000001", &x(), 5, Side::Buy, 1000, "100");
    let e6 = desk.fill("A0010000001", &x(), 6, Side::Sell, 3000, "110");
    assert_eq!((e6.close_ch.fee, e6.open_ch.fee), (amt("110"), amt("220")));
    assert_eq!(e6.realized, amt("9790"));
    let opened = e6.opened.as_ref().unwrap();
    assert_eq!((opened.qty, opened.px, opened.ch.fee), (-2000, px("110"), amt("220")));
    assert_eq!(desk.ledger.book(&k).unwrap().cost(), amt("-219780"));

    let mk = marks("105", "105");
    let rows = desk.ledger.order_rows(&k, &mk);
    assert_eq!(five(&row(&rows, 5, D1)), five_of(["5000", "100", "4900", "0", "0"]));
    assert_eq!(
        five(&row(&rows, 6, D1)),
        five_of(["15000", "330", "14670", "9790", "9780"])
    );
    let sym = desk.ledger.symbol_figures(&k, &mk).unwrap();
    assert_eq!(sym.day_net, amt("19570"));
    assert_eq!(sym.day_net, sym.realized + sym.unrealized);
    assert!(desk.ledger.verify(&mk).is_clean());
}

#[test]
fn example_4_five_levels_and_a_mark_move() {
    let mut desk = Desk::new(ConfigCharges::default());
    example_1(&mut desk, "A0010000001");
    desk.fill("A0010000002", &x(), 7, Side::Buy, 1000, "107");
    let e8 = desk.fill("B0020000003", &x(), 8, Side::Sell, 500, "109");
    assert_eq!(e8.open_ch.fee, amt("54.50"));

    let a1: FullAccount = "A0010000001".parse().unwrap();
    let a2: FullAccount = "A0010000002".parse().unwrap();
    let b3: FullAccount = "B0020000003".parse().unwrap();
    let cny = (Market::CnA, Ccy::CNY);
    let one = |m: BTreeMap<(Market, Ccy), PnlFigures>| {
        assert_eq!(m.len(), 1);
        m[&cny]
    };

    let mk = marks("108", "108");
    // Order level (account 1) and symbol level.
    let k1 = key("A0010000001", &x());
    let rows = desk.ledger.order_rows(&k1, &mk);
    assert_eq!(
        rows.iter().map(|(_, f)| *f).sum::<PnlFigures>(),
        desk.ledger.symbol_figures(&k1, &mk).unwrap()
    );
    // Account level.
    let acc1 = one(desk.ledger.account_figures(&a1, &mk));
    let acc2 = one(desk.ledger.account_figures(&a2, &mk));
    let acc3 = one(desk.ledger.account_figures(&b3, &mk));
    assert_eq!(five(&acc1), five_of(["20000", "416", "19584", "9790", "9794"]));
    assert_eq!(five(&acc2), five_of(["1000", "107", "893", "0", "893"]));
    assert_eq!(five(&acc3), five_of(["500", "54.50", "445.50", "0", "445.50"]));
    // Fund level.
    let a001 = one(desk.ledger.fund_figures(b"A001", &mk));
    let b002 = one(desk.ledger.fund_figures(b"B002", &mk));
    assert_eq!(five(&a001), five_of(["21000", "523", "20477", "9790", "10687"]));
    assert_eq!(five(&b002), five_of(["500", "54.50", "445.50", "0", "445.50"]));
    assert_eq!(a001, acc1 + acc2);
    assert_eq!(b002, acc3);
    assert_eq!(desk.ledger.fund_accounts(b"A001"), 2);
    // Total level.
    let total = one(desk.ledger.total_figures(&mk));
    assert_eq!(
        [total.day_pnl, total.fee, total.day_net],
        [amt("21500"), amt("577.50"), amt("20922.50")]
    );
    assert_eq!(total, a001 + b002);
    assert_eq!(total.day_net, total.realized + total.unrealized);

    // The mark moves from 108 to 110: every level adds ΣQ × 2; fees do not change.
    let mk = marks("110", "108");
    let day_pnl = |a: &FullAccount| one(desk.ledger.account_figures(a, &mk)).day_pnl;
    assert_eq!(
        [day_pnl(&a1), day_pnl(&a2), day_pnl(&b3)],
        [amt("24000"), amt("3000"), amt("-500")]
    );
    let a001 = one(desk.ledger.fund_figures(b"A001", &mk));
    let b002 = one(desk.ledger.fund_figures(b"B002", &mk));
    let total = one(desk.ledger.total_figures(&mk));
    assert_eq!([a001.day_pnl, a001.day_net], [amt("27000"), amt("26477")]);
    assert_eq!([b002.day_pnl, b002.day_net], [amt("-500"), amt("-554.50")]);
    assert_eq!([total.day_pnl, total.day_net], [amt("26500"), amt("25922.50")]);
    let accounts = [a1, a2, b3]
        .iter()
        .map(|a| one(desk.ledger.account_figures(a, &mk)))
        .sum::<PnlFigures>();
    assert_eq!(total, accounts);
    assert!(desk.ledger.verify(&mk).is_clean());
}

#[test]
fn example_5_one_close_over_several_lots() {
    let mut desk = Desk::new(ConfigCharges::default());
    let k = key("A0010000001", &x());
    let fees: Vec<Amount> = [("1", "100.00"), ("2", "101.00"), ("3", "106.00")]
        .iter()
        .map(|(o, p)| {
            desk.fill("A0010000001", &x(), o.parse().unwrap(), Side::Buy, 1, p)
                .open_ch
                .fee
        })
        .collect();
    assert_eq!(fees, vec![amt("0.10"), amt("0.11"), amt("0.11")]);
    assert_eq!(desk.ledger.book(&k).unwrap().cost(), amt("307.32"));

    let e = desk.fill("A0010000001", &x(), 4, Side::Sell, 2, "104.00");
    assert_eq!(e.close_ch.fee, amt("0.21"));
    let per_lot: Vec<_> = e
        .matches
        .iter()
        .map(|m| (m.open_ch.fee, m.close_ch.fee, m.realized))
        .collect();
    assert_eq!(
        per_lot,
        vec![
            (amt("0.10"), amt("0.10"), amt("3.80")),
            (amt("0.11"), amt("0.11"), amt("2.78"))
        ]
    );
    assert_eq!(e.realized, amt("6.58"));
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(
        (b.qty(), b.cost(), b.lots.front().unwrap().ch.fee),
        (1, amt("106.11"), amt("0.11"))
    );
}

#[test]
fn example_6_partial_closes_release_opening_fees() {
    let mut desk = Desk::new(ConfigCharges::default());
    let k = key("A0010000001", &x());
    let e = desk.fill("A0010000001", &x(), 1, Side::Buy, 3, "33.33");
    assert_eq!(e.open_ch.fee, amt("0.10"));
    assert_eq!(desk.ledger.book(&k).unwrap().cost(), amt("100.09"));

    let expected = [
        ("0.03", "33.36", "0.60", 2, "0.07"),
        ("0.03", "33.36", "0.60", 1, "0.04"),
        ("0.04", "33.37", "0.59", 0, "0"),
    ];
    let mut total = Amount::ZERO;
    for (i, (open_fee, cost, realized, left, left_fee)) in expected.into_iter().enumerate() {
        let e = desk.fill("A0010000001", &x(), 2 + i as u64, Side::Sell, 1, "34.00");
        assert_eq!(e.close_ch.fee, amt("0.04"));
        let m = &e.matches[0];
        assert_eq!(
            (m.open_ch.fee, m.cost, m.realized),
            (amt(open_fee), amt(cost), amt(realized)),
            "sale {}",
            i + 1
        );
        let b = desk.ledger.book(&k).unwrap();
        assert_eq!(b.qty(), left);
        assert_eq!(b.lots.charges().fee, amt(left_fee));
        total += e.realized;
    }
    // 102.00 sold − 99.99 bought − 0.22 fees.
    assert_eq!(total, amt("1.79"));
    assert!(desk.ledger.book(&k).unwrap().lots.is_empty());
}

#[test]
fn example_7_partial_closes_of_one_lot_with_supplied_fees() {
    // Buy 2 (notional 60,000, fee 60), then sell 1 twice (32,000 each, fee 32 each).
    let k = key("A0010000001", &x());

    // Charges supplied with the fills; the configured rate is zero.
    let mut desk = Desk::new(cna_model("0", "0", SideFilter::Both));
    let with_fee = |desk: &mut Desk, order, side, price: &str, fee: &str| {
        let mut f = desk.build(
            "A0010000001",
            &x(),
            order,
            side,
            if side == Side::Buy { 2 } else { 1 },
            price,
        );
        assert_eq!(f.ch, Charges::ZERO, "rate 0 charges nothing");
        f.ch = Charges::new(amt(fee), Amount::ZERO);
        f.ch_source = ChargeSource::Report;
        desk.apply(&f).realized
    };
    let realized = [
        with_fee(&mut desk, 1, Side::Buy, "30000", "60"),
        with_fee(&mut desk, 2, Side::Sell, "32000", "32"),
        with_fee(&mut desk, 3, Side::Sell, "32000", "32"),
    ];
    assert_eq!(realized, [Amount::ZERO, amt("1938"), amt("1938")]);
    assert_eq!(realized.iter().sum::<Amount>(), amt("3876"));
    assert!(desk.ledger.book(&k).unwrap().lots.is_empty());

    // The same fees come out of the default 0.1% rule.
    let mut desk = Desk::new(ConfigCharges::default());
    desk.fill("A0010000001", &x(), 1, Side::Buy, 2, "30000");
    let r2 = desk.fill("A0010000001", &x(), 2, Side::Sell, 1, "32000").realized;
    let r3 = desk.fill("A0010000001", &x(), 3, Side::Sell, 1, "32000").realized;
    assert_eq!(r2 + r3, amt("3876"));

    // Without any charges the gain is the plain 4,000.
    let mut desk = Desk::new(cna_model("0", "0", SideFilter::Both));
    desk.fill("A0010000001", &x(), 1, Side::Buy, 2, "30000");
    let r2 = desk.fill("A0010000001", &x(), 2, Side::Sell, 1, "32000").realized;
    let r3 = desk.fill("A0010000001", &x(), 3, Side::Sell, 1, "32000").realized;
    assert_eq!(r2 + r3, amt("4000"));
}

#[test]
fn example_8_round_up_to_the_minor_unit() {
    let mut desk = Desk::new(ConfigCharges::default());
    let cases = [
        (SymbolKey::new(Market::CnA, "600519"), 100, "10.05", "1.01"),
        (SymbolKey::new(Market::Fx, "EURUSD"), 100_000, "1.08345", "108.35"),
        (SymbolKey::new(Market::Fx, "USDJPY"), 100_000, "151.237", "15124"),
    ];
    for (i, (sym, qty, price, fee)) in cases.into_iter().enumerate() {
        let f = desk.build("A0010000001", &sym, 100 + i as u64, Side::Buy, qty, price);
        assert_eq!(f.ch, Charges::new(amt(fee), Amount::ZERO), "{sym}");
        desk.apply(&f);
        assert_eq!(desk.ledger.order(&f.order_key()).unwrap().fee, amt(fee));
    }
    let a: FullAccount = "A0010000001".parse().unwrap();
    let by = desk.ledger.account_figures(&a, &|s: &SymbolKey| {
        let p = match &*s.symbol {
            "EURUSD" => px("1.08345"),
            "USDJPY" => px("151.237"),
            _ => px("10.05"),
        };
        SymMarks::new(p, p)
    });
    let fees: Vec<_> = by.iter().map(|((m, c), f)| (*m, *c, f.fee)).collect();
    assert_eq!(
        fees,
        vec![
            (Market::Fx, Ccy::JPY, amt("15124")),
            (Market::Fx, Ccy::USD, amt("108.35")),
            (Market::CnA, Ccy::CNY, amt("1.01"))
        ]
    );
}

#[test]
fn example_9_fee_and_tax_in_separate_columns() {
    let mut desk = Desk::new(cna_model("0.001", "0.0005", SideFilter::Sell));
    let k = key("A0010000001", &x());
    let [_, _, e3] = example_1(&mut desk, "A0010000001");
    assert_eq!(e3.close_ch, Charges::new(amt("110"), amt("55")));
    assert_eq!(
        (e3.matches[0].close_ch.fee, e3.matches[0].close_ch.tax),
        (amt("110"), amt("55"))
    );
    assert_eq!(e3.realized, amt("9735"));

    let mk = marks("108", "108");
    let sym = desk.ledger.symbol_figures(&k, &mk).unwrap();
    assert_eq!(
        [sym.day_pnl, sym.fee, sym.tax, sym.day_net, sym.realized, sym.unrealized],
        [
            amt("20000"),
            amt("416"),
            amt("55"),
            amt("19529"),
            amt("9735"),
            amt("9794"),
        ]
    );
    assert_eq!(sym.day_net, sym.realized + sym.unrealized);
    let o3 = row(&desk.ledger.order_rows(&k, &mk), 3, D1);
    assert_eq!((o3.fee, o3.tax, o3.realized), (amt("110"), amt("55"), amt("9735")));

    // Tax on buys as well: it enters the lot cost like the fee and is released by the close.
    let mut desk = Desk::new(cna_model("0.001", "0.0005", SideFilter::Both));
    let [e1, e2, e3] = example_1(&mut desk, "A0010000001");
    assert_eq!((e1.open_ch.tax, e2.open_ch.tax), (amt("100"), amt("53")));
    assert_eq!(e3.matches[0].open_ch, Charges::new(amt("100"), amt("50")));
    // 110,000 − (100,000 + 100 + 50) − 110 − 55
    assert_eq!(e3.realized, amt("9685"));
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(b.lots.charges(), Charges::new(amt("206"), amt("103")));
    let sym = desk.ledger.symbol_figures(&k, &mk).unwrap();
    assert_eq!((sym.fee, sym.tax), (amt("416"), amt("208")));
    assert_eq!(sym.day_net, sym.realized + sym.unrealized);
    assert!(desk.ledger.verify(&mk).is_clean());
}

#[test]
fn reference_day_pnl_cases() {
    // Unscaled quantities, no charges, one price per mark.
    let zero = || Desk::new(cna_model("0", "0", SideFilter::Both));
    let k = key("A0010000001", &x());

    // #1 and #2: buy 2 @ 100, buy 1 @ 106, sell 1 @ 110; mark 108.
    let mut desk = zero();
    desk.fill("A0010000001", &x(), 1, Side::Buy, 2, "100");
    desk.fill("A0010000001", &x(), 2, Side::Buy, 1, "106");
    desk.fill("A0010000001", &x(), 3, Side::Sell, 1, "110");
    let d1 = desk.ledger.symbol_figures(&k, &marks("108", "108")).unwrap();
    assert_eq!(d1.day_pnl, amt("20"));
    assert_eq!((d1.realized, d1.unrealized), (amt("10"), amt("10")));

    // #3: next day, sell 2 @ 105, close 104 after a 108 close.
    desk.roll(Market::CnA, D2);
    desk.fill("A0010000001", &x(), 4, Side::Sell, 2, "105");
    let d2 = desk.ledger.symbol_figures(&k, &marks("104", "108")).unwrap();
    assert_eq!([d2.carry, d2.trading, d2.day_pnl], [amt("-8"), amt("2"), amt("-6")]);
    // Two days: 320 sold − 306 bought.
    assert_eq!(d1.day_pnl + d2.day_pnl, amt("14"));
    assert_eq!(d2.cum_realized, amt("14"));

    // #4: buy 1 @ 100, sell 3 @ 110, mark 105.
    let mut desk = zero();
    desk.fill("A0010000001", &x(), 1, Side::Buy, 1, "100");
    desk.fill("A0010000001", &x(), 2, Side::Sell, 3, "110");
    let f = desk.ledger.symbol_figures(&k, &marks("105", "105")).unwrap();
    assert_eq!(f.day_pnl, amt("20"));
    assert_eq!((f.realized, f.unrealized), (amt("10"), amt("10")));
}

#[test]
fn round_of_a_long_position_through_a_flip() {
    // No charges. Each step: the fill, then EC and LC of the track.
    let mut desk = Desk::new(cna_model("0", "0", SideFilter::Both));
    let k = key("A0010000001", &x());
    let steps = [
        (Side::Buy, 1000, "10", "10.000000", None),
        (Side::Buy, 1000, "12", "11.000000", None),
        (Side::Sell, 500, "13", "11.333333", Some("13.000000")),
        (Side::Buy, 500, "11", "11.250000", Some("13.000000")),
        (Side::Sell, 2500, "14", "14.000000", None),
    ];
    for (i, (side, qty, price, ec, lc)) in steps.into_iter().enumerate() {
        desk.fill("A0010000001", &x(), i as u64 + 1, side, qty, price);
        let b = desk.ledger.book(&k).unwrap();
        assert_eq!(b.avg_cost(2), Some(px(ec)), "EC after step {}", i + 1);
        assert_eq!(b.round.lc(2), lc.map(px), "LC after step {}", i + 1);
        assert_eq!(b.round.since_day, D1);
    }
    // The flip closes 2,000 @ 14: the round ends at (500 × 13 + 2,000 × 14) ÷ 2,500 and the
    // short 500 @ 14 starts the next round.
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(b.round.ended_lc(2), Some(px("13.800000")));
    assert_eq!(
        b.round.ended_today.map(|(side, leg)| (side, leg.qty, leg.amt)),
        Some((1, 2500, amt("34500")))
    );
    assert_eq!((b.round.side, b.round.lc.qty, b.qty()), (-1, 0, -500));
    assert!(desk.ledger.verify(&marks("14", "14")).is_clean());

    // Next day the ended round is gone; the short round carries on from the first day.
    desk.roll(Market::CnA, D2);
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!((b.round.ended_lc(2), b.round.since_day, b.round.side), (None, D1, -1));
    // Covering 200 @ 13.50 and the last 300 @ 13 ends it at (2,700 + 3,900) ÷ 500.
    desk.fill("A0010000001", &x(), 6, Side::Buy, 200, "13.50");
    assert_eq!(desk.ledger.book(&k).unwrap().round.lc(2), Some(px("13.500000")));
    desk.fill("A0010000001", &x(), 7, Side::Buy, 300, "13");
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(
        (b.round.ended_lc(2), b.round.is_running(), b.avg_cost(2)),
        (Some(px("13.200000")), false, None)
    );
}

#[test]
fn liquidation_cost_is_net_of_fee_and_tax() {
    // Sell 500 @ 13 with a fee of 1.63 and a stamp tax of 3.25 from 1,000 bought @ 10.
    let mut desk = Desk::new(cna_model("0", "0", SideFilter::Both));
    let k = key("A0010000001", &x());
    desk.fill("A0010000001", &x(), 1, Side::Buy, 1000, "10");
    let mut sale = desk.build("A0010000001", &x(), 2, Side::Sell, 500, "13");
    sale.ch = Charges::new(amt("1.63"), amt("3.25"));
    sale.ch_source = ChargeSource::Report;
    let e = desk.apply(&sale);
    let b = desk.ledger.book(&k).unwrap();
    // (6,500 − 1.63 − 3.25) ÷ 500 = 12.99024; without charges the sale averages 13.
    assert_eq!(
        (b.round.lc.qty, b.round.lc.amt, b.round.lc.fee, b.round.lc.tax),
        (500, amt("6500"), amt("1.63"), amt("3.25"))
    );
    assert_eq!(b.round.lc(2), Some(px("12.990240")));
    assert_eq!(b.round.lc.avg_px(2), Some(px("13.000000")));
    // EC stays the cost of the lots left; (LC − cost of the lots sold) × 500 is the realized PnL.
    assert_eq!(b.avg_cost(2), Some(px("10.000000")));
    assert_eq!(e.realized, amt("1495.12"));
    assert_eq!(Amount::per_unit(&px("2.99024")).saturating_mul_qty(500), e.realized);
}

#[test]
fn rollover_keeps_cumulative_figures_and_order_rows_consistent() {
    let mut desk = Desk::new(ConfigCharges::default());
    let k = key("A0010000001", &x());
    example_1(&mut desk, "A0010000001");
    let out = desk
        .ledger
        .roll(Market::CnA, D2, &Closes::new(), &Extremes::new())
        .unwrap();
    desk.day = D2;
    assert_eq!(out.archived_orders.len(), 3);
    assert_eq!(
        out.archived_orders.iter().map(|o| o.realized).sum::<Amount>(),
        amt("9790")
    );
    // A new order on the second day partly closes the carried lots.
    desk.fill("A0010000001", &x(), 10, Side::Sell, 500, "109");
    let mk = marks("109", "108");
    let rows = desk.ledger.order_rows(&k, &mk);
    let carry = carry_row(&rows);
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!((b.carry_qty, b.q_open), (1500, 2000));
    // 1,500 carried (500 left of L1 with 50 of its fee, plus L2 with 106).
    assert_eq!(b.carry_cost, amt("50050") + amt("106106"));
    assert_eq!(
        carry.unrealized,
        Amount::from_units(109).saturating_mul_qty(1500) - b.carry_cost
    );
    assert_eq!(carry.cum_realized, amt("9790"));
    assert_eq!(
        rows.iter().map(|(_, f)| *f).sum::<PnlFigures>(),
        desk.ledger.symbol_figures(&k, &mk).unwrap()
    );
    assert!(desk.ledger.verify(&mk).is_clean());
}

// ========== Drawdown ==========

/// Trading days of the drawdown examples: `N[0]` is the day before the first trade, `N[1]` to
/// `N[7]` are D1 to D7 of the worked example.
const N: [u32; 9] = [
    20261112, 20261113, 20261114, 20261115, 20261116, 20261117, 20261118, 20261119, 20261120,
];

/// The worked example's charges: a fee of 0.01% on both sides, a stamp tax of 0.05% on sales.
fn dd_model() -> ConfigCharges {
    cna_model("0.0001", "0.0005", SideFilter::Sell)
}

fn window(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
    DrawdownWindow {
        since_day,
        base: amt(base),
        peak: amt(peak),
        mdd: amt(mdd),
    }
}

/// Max drawdown and recovery factor of a read as the App shows them over `capital`.
fn shown(now: DrawdownNow, capital: Option<&str>) -> (String, String) {
    let s = now.shown(capital.map(amt));
    (
        s.mdd_bp.map_or_else(|| "—".to_string(), bp_pct_text),
        centi_text(s.recovery_centi),
    )
}

fn texts(pct: &str, rf: &str) -> (String, String) {
    (pct.to_string(), rf.to_string())
}

/// An opening lot of `qty` at `price` opened the day before `N[0]`, without charges.
fn opening_lot(id: &str, qty: Qty, price: &str) -> Lot {
    Lot {
        open_exec_id: Arc::from(id),
        open_order: OrderKey::new(N[0] - 1, 0),
        open_day: N[0] - 1,
        qty,
        px: px(price),
        ch: Charges::ZERO,
    }
}

fn sym(code: &str) -> SymbolKey {
    SymbolKey::new(Market::CnA, code)
}

/// P&L to date of a track at `mark`.
fn s_of(desk: &Desk, k: &PositionKey, mark: &str) -> Amount {
    calc::to_date(&desk.ledger.symbol_figures(k, &marks(mark, mark)).unwrap())
}

fn dd_of(desk: &Desk, k: &PositionKey) -> DrawdownTrack {
    *desk.ledger.track_drawdown(k).unwrap()
}

#[test]
fn drawdown_of_a_round_day_by_day() {
    let mut desk = Desk::new(dd_model());
    desk.day = N[0];
    desk.ledger.set_day(Market::CnA, N[0]).unwrap();
    let acc: FullAccount = "A0010000001".parse().unwrap();
    let k = key("A0010000001", &x());
    // 100 shares of Y valued at their own price at every close: the account's series starts at 0
    // on N[0] and is X's from then on.
    let y = sym("600001");
    desk.ledger
        .seed_lot(&key("A0010000001", &y), Ccy::CNY, opening_lot("seed-y", 100, "5.00"))
        .unwrap();
    desk.roll_at(Market::CnA, N[1], &[(&y, "5.00")]);
    let account = |desk: &Desk| *desk.ledger.account_window(&acc, Market::CnA, Ccy::CNY).unwrap();
    assert_eq!(account(&desk), window(N[0], "0", "0", "0"));

    // T1. D1: buy 10,000 @ 10.00 (fee 10.00): the round's window starts at S = 0.
    desk.fill("A0010000001", &x(), 1, Side::Buy, 10_000, "10.00");
    assert_eq!(dd_of(&desk, &k).window, Some(window(N[1], "0", "0", "0")));
    // The closes of D1–D5; D4 sells 5,000 @ 10.30 (fee 5.15, tax 25.75) before its close.
    let closes = ["10.20", "10.50", "9.90", "10.10", "10.80"];
    let want = [
        ("1990", "0"),
        ("4990", "0"),
        ("4990", "6000"),
        ("4990", "6000"),
        ("5459.10", "6000"),
    ];
    for (i, (close, (peak, mdd))) in closes.iter().zip(want).enumerate() {
        if i == 3 {
            let e = desk.fill("A0010000001", &x(), 4, Side::Sell, 5000, "10.30");
            assert_eq!(e.realized, amt("1464.10"));
            assert_eq!(
                dd_of(&desk, &k).window,
                Some(window(N[1], "0", "4990", "6000")),
                "a partial sale is no point"
            );
        }
        desk.roll_at(Market::CnA, N[i + 2], &[(&x(), *close), (&y, "5.00")]);
        assert_eq!(
            dd_of(&desk, &k),
            DrawdownTrack {
                window: Some(window(N[1], "0", peak, mdd)),
                ended: None
            },
            "close of {}",
            N[i + 1]
        );
        assert_eq!(
            account(&desk),
            window(N[0], "0", peak, mdd),
            "the account at the close of {}",
            N[i + 1]
        );
    }
    let after_d5 = dd_of(&desk, &k);
    assert_eq!(
        shown(after_d5.at(s_of(&desk, &k, "10.80")).unwrap(), Some("1000000")),
        texts("0.60%", "0.91")
    );

    // T3 and T16. D6: reads at 9.70, 9.50, and 9.80 extend the window without changing it.
    let reads = [
        ("9.70", "-40.90", "6000", "0.60%", "-0.01"),
        ("9.50", "-1040.90", "6500", "0.65%", "-0.16"),
        ("9.80", "459.10", "6000", "0.60%", "0.08"),
    ];
    for (mark, s, mdd, pct, rf) in reads {
        assert_eq!(s_of(&desk, &k, mark), amt(s));
        let now = after_d5.at(amt(s)).unwrap();
        assert_eq!((now.peak, now.mdd), (amt("5459.10"), amt(mdd)), "{mark}");
        assert_eq!(shown(now, Some("1000000")), texts(pct, rf), "{mark}");
        // The account holds X and Y (at 5.00): the summary reads the same at the same price.
        let mk = |s: &SymbolKey| {
            if *s == x() {
                SymMarks::new(px(mark), px("10.80"))
            } else {
                SymMarks::new(px("5.00"), px("5.00"))
            }
        };
        let s_acc = calc::to_date(&desk.ledger.account_figures(&acc, &mk)[&(Market::CnA, Ccy::CNY)]);
        assert_eq!(s_acc, amt(s));
        assert_eq!(
            shown(account(&desk).at(s_acc), Some("1000000")),
            texts(pct, rf),
            "summary at {mark}"
        );
    }
    assert_eq!(dd_of(&desk, &k), after_d5, "reads change nothing");
    desk.roll_at(Market::CnA, N[7], &[(&x(), "9.80"), (&y, "5.00")]);
    assert_eq!(
        dd_of(&desk, &k).window,
        Some(window(N[1], "0", "5459.10", "6000")),
        "the close is the official point"
    );

    // T4. D7: selling the other 5,000 @ 10.00 (fee 5.00, tax 25.00) realizes −35.00: the round
    // ends at S = 1,429.10 with its max drawdown of 6,000.00.
    desk.fill("A0010000001", &x(), 7, Side::Sell, 5000, "10.00");
    let ended = DrawdownEnded {
        mdd: amt("6000"),
        pnl: amt("1429.10"),
    };
    assert_eq!(
        dd_of(&desk, &k),
        DrawdownTrack {
            window: None,
            ended: Some(ended)
        }
    );
    assert_eq!(
        shown(
            DrawdownNow {
                peak: Amount::ZERO,
                mdd: ended.mdd,
                pnl: ended.pnl
            },
            Some("1000000")
        ),
        texts("0.60%", "0.24")
    );
    let b = desk.ledger.book(&k).unwrap();
    assert_eq!(
        (b.round.is_running(), b.avg_cost(2), b.round.ended_lc(2)),
        (false, None, Some(px("10.143910"))),
        "EC, LC, and the drawdown reset at the same moment"
    );

    // T5 and T17. Buying 3,000 again @ 10.10 (fee 3.03) starts the next round at S = 1,429.10.
    desk.fill("A0010000001", &x(), 8, Side::Buy, 3000, "10.10");
    let t = dd_of(&desk, &k);
    assert_eq!(
        t,
        DrawdownTrack {
            window: Some(window(N[7], "1429.10", "1429.10", "0")),
            ended: Some(ended)
        }
    );
    // Right after the fill the opening fee is a drawdown of 3.03: 0.0303 bp shows 0.00%, and the
    // recovery factor shows 0.00 with it; without deposits it shows -1.00.
    let now = t.at(s_of(&desk, &k, "10.10")).unwrap();
    assert_eq!((now.mdd, now.pnl), (amt("3.03"), amt("-3.03")));
    assert_eq!(shown(now, Some("1000000")), texts("0.00%", "0.00"));
    assert!(now.shown(Some(amt("1000000"))).below_one_bp);
    assert_eq!(shown(now, None), texts("—", "-1.00"));
    assert_eq!(shown(now, Some("0")), texts("—", "-1.00"));
    // The close of 10.00: the new round fell 303.03; the round that ended is forgotten.
    desk.roll_at(Market::CnA, N[8], &[(&x(), "10.00"), (&y, "5.00")]);
    let t = dd_of(&desk, &k);
    assert_eq!(
        t,
        DrawdownTrack {
            window: Some(window(N[7], "1429.10", "1429.10", "303.03")),
            ended: None
        }
    );
    assert_eq!(
        shown(t.at(amt("1126.07")).unwrap(), Some("1000000")),
        texts("0.03%", "-1.00")
    );
    // T16. The account does not start again: 0.60% and 1,126.07 ÷ 6,000.00 = 0.19.
    assert_eq!(account(&desk), window(N[0], "0", "5459.10", "6000"));
    assert_eq!(
        shown(account(&desk).at(amt("1126.07")), Some("1000000")),
        texts("0.60%", "0.19")
    );
    assert_eq!(
        desk.ledger.fund_window(b"A001", Market::CnA, Ccy::CNY),
        Some(&account(&desk))
    );
    assert_eq!(desk.ledger.total_window(Market::CnA, Ccy::CNY), Some(&account(&desk)));
    assert!(desk.ledger.verify(&marks("10.00", "10.00")).is_clean());
}

#[test]
fn taking_profit_is_no_drawdown() {
    // T2. No charges: 1,000 bought @ 10.00 close at 12.00; half is sold @ 12.00 the next day,
    // which closes at 12.00 again.
    let mut desk = Desk::new(cna_model("0", "0", SideFilter::Both));
    let k = key("A0010000001", &x());
    desk.fill("A0010000001", &x(), 1, Side::Buy, 1000, "10.00");
    desk.roll_at(Market::CnA, D2, &[(&x(), "12.00")]);
    desk.fill("A0010000001", &x(), 2, Side::Sell, 500, "12.00");
    desk.roll_at(Market::CnA, 20261031, &[(&x(), "12.00")]);
    assert_eq!(dd_of(&desk, &k).window, Some(window(D1, "0", "2000", "0")));
}

#[test]
fn a_fill_that_crosses_zero_ends_one_round_and_starts_the_next() {
    // T6. A fee of 0.01%, no tax. D1: buy 1,000 @ 10.00 (fee 1.00), close 10.50: S = 499.
    let mut desk = Desk::new(cna_model("0.0001", "0", SideFilter::Both));
    let k = key("A0010000001", &x());
    desk.fill("A0010000001", &x(), 1, Side::Buy, 1000, "10.00");
    desk.roll_at(Market::CnA, D2, &[(&x(), "10.50")]);
    assert_eq!(dd_of(&desk, &k).window, Some(window(D1, "0", "499", "0")));
    // D2: sell 3,000 @ 9.80 (fee 2.94; 0.98 on the closing third) realizes −201.98: the long
    // round ends 700.98 below its peak, the short one starts there.
    let e = desk.fill("A0010000001", &x(), 2, Side::Sell, 3000, "9.80");
    assert_eq!((e.close_ch.fee, e.realized), (amt("0.98"), amt("-201.98")));
    let t = dd_of(&desk, &k);
    let ended = DrawdownEnded {
        mdd: amt("700.98"),
        pnl: amt("-201.98"),
    };
    assert_eq!(
        t,
        DrawdownTrack {
            window: Some(window(D2, "-201.98", "-201.98", "0")),
            ended: Some(ended)
        }
    );
    assert_eq!(
        shown(
            DrawdownNow {
                peak: Amount::ZERO,
                mdd: ended.mdd,
                pnl: ended.pnl
            },
            Some("1000000")
        ),
        texts("0.07%", "-0.29")
    );
    // The opening fee of 1.96 is a drawdown of the moment only.
    assert_eq!(t.at(s_of(&desk, &k, "9.80")).unwrap().mdd, amt("1.96"));
    desk.roll_at(Market::CnA, 20261031, &[(&x(), "9.60")]);
    assert_eq!(dd_of(&desk, &k).window, Some(window(D2, "-201.98", "196.06", "0")));
    assert!(desk.ledger.verify(&marks("9.60", "9.60")).is_clean());
}

#[test]
fn accounts_funds_and_the_total_measure_their_own_series() {
    // Opening lots of 1,000 @ 10.00 valued at the closes: account A0010000001 holds A and B,
    // A0010000002 holds Z (its fund A001 is the two of them), B0020000003 holds W.
    let mut desk = Desk::new(cna_model("0", "0", SideFilter::Both));
    desk.day = N[0];
    desk.ledger.set_day(Market::CnA, N[0]).unwrap();
    let holdings = [
        ("A0010000001", "600000"),
        ("A0010000001", "600001"),
        ("A0010000002", "600002"),
        ("B0020000003", "600003"),
    ];
    for (account, code) in holdings {
        desk.ledger
            .seed_lot(&key(account, &sym(code)), Ccy::CNY, opening_lot(code, 1000, "10.00"))
            .unwrap();
    }
    // S of A: 0, 3,000, −2,000, 1,000, 4,000; B: 0, −1,000, 2,500, −3,000, 1,000; Z: 0, −500,
    // 1,500, 2,500, 1,000; W: 0, 100, −100, 0, 0.
    let closes = [
        ["10", "10", "10", "10"],
        ["13", "9", "9.5", "10.1"],
        ["8", "12.5", "11.5", "9.9"],
        ["11", "7", "12.5", "10"],
        ["14", "11", "11", "10"],
    ];
    let roll = |desk: &mut Desk, to_day: u32, c: &[&str; 4]| {
        let syms: Vec<SymbolKey> = holdings.iter().map(|(_, code)| sym(code)).collect();
        let pairs: Vec<(&SymbolKey, &str)> = syms.iter().zip(c.iter().copied()).collect();
        desk.roll_at(Market::CnA, to_day, &pairs);
    };
    for (i, c) in closes.iter().enumerate() {
        roll(&mut desk, N[i + 1], c);
    }
    let l = &desk.ledger;
    let node = |n: DrawdownNode| *l.node_window(n, Market::CnA, Ccy::CNY).unwrap();
    let a1: FullAccount = "A0010000001".parse().unwrap();
    let a2: FullAccount = "A0010000002".parse().unwrap();
    // T7: the account's drawdown is neither the sum nor the largest of its positions'.
    let track = |account: &str, code: &str| l.track_drawdown(&key(account, &sym(code))).unwrap().window.unwrap();
    assert_eq!(
        (track("A0010000001", "600000").mdd, track("A0010000001", "600001").mdd),
        (amt("5000"), amt("5500"))
    );
    assert_eq!(node(DrawdownNode::Account(a1)), window(N[0], "0", "5000", "4000"));
    assert_eq!(
        shown(track("A0010000001", "600000").at(amt("4000")), Some("2000000")),
        texts("0.25%", "0.80")
    );
    assert_eq!(
        shown(track("A0010000001", "600001").at(amt("1000")), Some("2000000")),
        texts("0.28%", "0.18")
    );
    assert_eq!(
        shown(node(DrawdownNode::Account(a1)).at(amt("5000")), Some("2000000")),
        texts("0.20%", "1.25")
    );
    // T9: the fund measures the sum of its accounts: 1,500, 0.05% of 3,000,000, 4.00.
    assert_eq!(node(DrawdownNode::Account(a2)), window(N[0], "0", "2500", "1500"));
    assert_eq!(
        shown(node(DrawdownNode::Account(a2)).at(amt("1000")), Some("1000000")),
        texts("0.15%", "0.67")
    );
    assert_eq!(node(DrawdownNode::Fund(*b"A001")), window(N[0], "0", "6000", "1500"));
    assert_eq!(
        shown(node(DrawdownNode::Fund(*b"A001")).at(amt("6000")), Some("3000000")),
        texts("0.05%", "4.00")
    );
    assert_eq!(node(DrawdownNode::Fund(*b"B002")), window(N[0], "0", "100", "200"));
    // The total: 0, 1,600, 1,900, 500, 6,000.
    assert_eq!(node(DrawdownNode::Total), window(N[0], "0", "6000", "1400"));
    assert_eq!(l.node_windows().len(), 3 + 2 + 1);

    // T15: closes that do not move (a weekend, a holiday) change no window.
    let before = (l.node_windows().clone(), track("A0010000001", "600000"));
    roll(&mut desk, N[6], &closes[4]);
    roll(&mut desk, N[7], &closes[4]);
    let l = &desk.ledger;
    let after = (
        l.node_windows().clone(),
        l.track_drawdown(&key("A0010000001", &x())).unwrap().window.unwrap(),
    );
    assert_eq!(after, before);
    assert_eq!(l.kept_days(Market::CnA), vec![N[5], N[6]]);
    assert!(l.verify(&marks("10", "10")).is_clean());
}
