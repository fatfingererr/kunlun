//! Reports of one account arriving in every order end in the same state: settlement uses the
//! change each report carries, never totals. Fills of one report line keep their order; cancels
//! (on another line) may come anywhere, also before the fills they leave in flight.

use std::collections::BTreeMap;

use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::Ccy;
use kunlun_common::risk::RiskMode;
use kunlun_common::risk_management::ReplyKind;

use super::*;

/// Every ordering of `n` events in which the events of `line` keep their relative order.
fn orderings(n: usize, line: &[usize]) -> Vec<Vec<usize>> {
    fn go(rest: &mut Vec<usize>, cur: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if rest.is_empty() {
            out.push(cur.clone());
            return;
        }
        for i in 0..rest.len() {
            let ev = rest.remove(i);
            cur.push(ev);
            go(rest, cur, out);
            cur.pop();
            rest.insert(i, ev);
        }
    }
    let mut all = Vec::new();
    go(&mut (0..n).collect(), &mut Vec::new(), &mut all);
    all.retain(|o| {
        let pos: Vec<usize> = line.iter().map(|e| o.iter().position(|x| x == e).unwrap()).collect();
        pos.windows(2).all(|w| w[0] < w[1])
    });
    all
}

fn fingerprint(e: &Engine) -> String {
    let st = e.store().account(&fa()).unwrap();
    let orders: BTreeMap<_, _> = st
        .orders
        .iter()
        .map(|(k, v)| (*k, (v.leaves, v.filled, v.open_left, v.close_left, v.held, v.closed)))
        .collect();
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        st.pools, st.books, orders, st.finished, st.released, st.applied_seqs
    )
}

#[test]
fn fx_reports_converge_in_every_arrival_order() {
    let events = [
        trade(1, "EURUSD", Side::Buy, 30_000, "1.08400", 1),
        trade(1, "EURUSD", Side::Buy, 20_000, "1.08450", 2),
        trade(2, "EURUSD", Side::Sell, 210_000, "1.08700", 3),
        cancel(1, "EURUSD", Side::Buy, 50_000, 0),
        cancel(2, "EURUSD", Side::Sell, 40_000, 0),
    ];
    let all = orderings(events.len(), &[0, 1, 2]);
    assert_eq!(all.len(), 20);
    let mut seen = None;
    for order in all {
        let dir = tempfile::tempdir().unwrap();
        let mut e = open(dir.path(), &config(&[(Market::Fx, RiskMode::Enforce)]));
        let d = day("2026-11-10");
        e.expect_day(d);
        e.on_settings(
            &acct(),
            Some(&with_level(
                settings(1, d),
                Market::Fx,
                "EURUSD",
                Some(-300_000),
                Some(600_000),
            )),
        )
        .unwrap();
        e.on_baseline(&baseline(
            d,
            &[Market::Fx],
            vec![account_row(
                vec![cash(Ccy::USD, "100000", "0")],
                vec![pos(Market::Fx, "EURUSD", 200_000, 0)],
            )],
        ))
        .unwrap();
        assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(1, Market::Fx, "EURUSD", Side::Buy, "1.08500", 100_000),
        ));
        assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(2, Market::Fx, "EURUSD", Side::Sell, "1.08600", 250_000),
        ));
        for i in &order {
            e.apply_report(&acct(), &events[*i]).unwrap();
        }
        // Repeated deliveries change nothing.
        for i in [0, 3, 2] {
            assert!(!e.apply_report(&acct(), &events[i]).unwrap());
        }
        let st = e.store().account(&fa()).unwrap();
        assert!(st.orders.is_empty(), "{order:?}: {:?}", st.orders);
        // Fill costs: 30,000 × 1.084 × 5 % + 20,000 × 1.0845 × 5 % + 10,000 × 1.087 × 5 %.
        assert_eq!(
            pool(&e, Ccy::USD).used,
            amt("1626.00") + amt("1084.50") + amt("543.50"),
            "{order:?}"
        );
        assert_eq!(sym(&e, Market::Fx, "EURUSD").qty_now(), 200_000 + 50_000 - 210_000);
        let fp = fingerprint(&e);
        match &seen {
            None => seen = Some(fp),
            Some(first) => assert_eq!(first, &fp, "{order:?}"),
        }
    }
}

#[test]
fn a_share_reports_converge_in_every_arrival_order() {
    let events: Vec<ReplyKind> = vec![
        trade(1, "600519", Side::Buy, 300, "9.90", 1),
        trade(1, "600519", Side::Buy, 200, "9.80", 2),
        cancel(1, "600519", Side::Buy, 500, 0),
        trade(2, "600519", Side::Sell, 100, "10.10", 3),
        cancel(2, "600519", Side::Sell, 100, 0),
    ];
    let all = orderings(events.len(), &[0, 1, 3]);
    let mut seen = None;
    for order in all {
        let dir = tempfile::tempdir().unwrap();
        let mut e = open(dir.path(), &config(&[(Market::CnA, RiskMode::Enforce)]));
        let d = day("2026-11-10");
        e.expect_day(d);
        e.on_baseline(&baseline(
            d,
            &[Market::CnA],
            vec![account_row(
                vec![cash(Ccy::CNY, "100000", "0")],
                vec![pos(Market::CnA, "600519", 2000, 2000)],
            )],
        ))
        .unwrap();
        assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(1, Market::CnA, "600519", Side::Buy, "10.00", 1000),
        ));
        assert_pass(&e.check_new_order(
            &acct(),
            &limit_order(2, Market::CnA, "600519", Side::Sell, "10.10", 200),
        ));
        for i in &order {
            e.apply_report(&acct(), &events[*i]).unwrap();
        }
        assert_eq!(pool(&e, Ccy::CNY).used, amt("2970") + amt("1960"), "{order:?}");
        let s = sym(&e, Market::CnA, "600519");
        assert_eq!((s.qty_now(), s.wb, s.ws), (2400, 0, 0), "{order:?}");
        let fp = fingerprint(&e);
        match &seen {
            None => seen = Some(fp),
            Some(first) => assert_eq!(first, &fp, "{order:?}"),
        }
    }
}
