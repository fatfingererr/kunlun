//! FIFO in ExecID order whatever the arrival order, late fills, and corrected closes.
//!
//! Ledger level (property tests): the fills of a day applied in any order give the state and the
//! final FIFO matches of applying them in ExecID order; fills of the two kept earlier days
//! delivered after the rollover give the state of delivering them on time, on every kept day and
//! today; the invariants hold after every rebuild. A late fill that adds or removes a zero
//! crossing rebuilds the round and the drawdown window of its track on its day and every day
//! after it. The state includes the drawdown of every track, account, fund, and the total, with
//! the closes of every rollover as its points (and, in the cases with price ranges, the adverse
//! points of the days before them); closes of the kept days corrected afterwards, in any order,
//! give the state of rolling with the corrected closes.
//!
//! Engine level: an out-of-order report rebuilds its track (WAL `Recalc` records with the new
//! revision, the same figures and final matches as ExecID order, the same state after a
//! restart); a recalculation record lost after its fill record is written again at recovery; a
//! late fill writes a new end-of-day revision equal to the end of day of an on-time run and is
//! exported with that revision; a corrected close (re-mark) revises the day and moves PnL to the
//! next day without changing their sum, and leaves the ledger (drawdown included) as a run whose
//! rollover froze the corrected close.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use kunlun_common::engine::EngineOutput;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{
    Amount, Ccy, ChargeSource, Charges, DrawdownEnded, DrawdownTrack, DrawdownWindow, PnlLevel, PositionKey, Qty,
    SymbolKey, TradeClass,
};
use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome, RecoveryReport};
use kunlun_position::engine::book::{Applied, Ledger, LedgerSettings, LedgerState};
use kunlun_position::engine::calc::SymMarks;
use kunlun_position::engine::charges::{ChargeModel, ConfigCharges};
use kunlun_position::engine::drawdown::{Closes, DayRange, DdStep, Extremes};
use kunlun_position::engine::round::{Leg, Round};
use kunlun_position::engine::{Fill, FillSource};
use kunlun_position::export::batch::{eod_records, EodRecords};
use kunlun_position::export::cursor::{ExportCursorRec, WalPos};
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::query::views::{self, PnlFilter};
use kunlun_position::quote::QuoteUpdate;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::wal::{PositionWal, WalRecord};
use kunlun_position::store::{self, eod};
use proptest::prelude::*;
use serde_json::Value;

use common::*;

// ========== Ledger level ==========

const D1: u32 = 20261020;
const ACCOUNTS: [&str; 3] = ["A0010000001", "A0010000002", "B0020000003"];
const SYMBOLS: [&str; 2] = ["600519", "000001"];

#[derive(Clone, Debug)]
struct Spec {
    acct: usize,
    sym: usize,
    buy: bool,
    qty: Qty,
    tick: i64,
}

fn spec() -> impl Strategy<Value = Spec> {
    (0..ACCOUNTS.len(), 0..SYMBOLS.len(), any::<bool>(), 1..400i64, 0..300i64).prop_map(
        |(acct, sym, buy, qty, tick)| Spec {
            acct,
            sym,
            buy,
            qty,
            tick,
        },
    )
}

fn track(s: &Spec) -> PositionKey {
    PositionKey::new(
        fa(ACCOUNTS[s.acct]),
        SymbolKey::new(Market::CnA, SYMBOLS[s.sym]),
        TradeClass::Cash,
    )
}

/// Fill number `seq` of `day`, its own order, charged by the default rules.
fn make(seq: u64, day: u32, s: &Spec) -> Fill {
    let px = Price {
        mantissa: 10_000 + s.tick,
        scale: 2,
    };
    let mut f = Fill {
        exec_id: Arc::from(format!("A{day}{seq:010}")),
        exec_seq: seq,
        trading_day: day,
        order_id: u64::from(day % 100) * 1_000_000 + seq,
        key: track(s),
        ccy: Ccy::CNY,
        side: if s.buy { Side::Buy } else { Side::Sell },
        qty: s.qty,
        amount: Amount::of(&px, s.qty).unwrap(),
        px,
        ch: Charges::ZERO,
        ch_source: ChargeSource::Config,
        transact_time_us: 1_792_000_000_000_000 + i64::from(day % 100) * 86_400_000_000 + seq as i64,
        cum_qty: s.qty as u64,
        order_qty: s.qty as u64,
        source: FillSource::Live,
    };
    let (ch, src) = ConfigCharges::default().charges(&f.charge_ctx());
    f.ch = ch;
    f.ch_source = src;
    f
}

fn settings() -> LedgerSettings {
    LedgerSettings::default()
}

/// The state without the FIFO revisions (they count rebuilds, which depend on the arrival order).
fn without_revs(mut s: LedgerState) -> LedgerState {
    for p in &mut s.positions {
        for b in p.classes.values_mut() {
            b.fifo_rev = 0;
        }
    }
    for h in &mut s.history {
        for p in h.positions.values_mut() {
            for b in p.classes.values_mut() {
                b.fifo_rev = 0;
            }
        }
    }
    s
}

/// One FIFO match as a reader compares it.
type MatchKey = (String, String, Qty, Amount, Amount, Amount, Amount);

fn match_key(close: &str, m: &kunlun_position::engine::fifo::Match) -> MatchKey {
    (
        close.to_string(),
        m.open_exec_id.to_string(),
        m.qty,
        m.cost,
        m.realized,
        m.open_ch.total(),
        m.close_ch.total(),
    )
}

/// The FIFO matches the ledger handed out, per (track, day) and revision: what kunlun-data stores.
#[derive(Default)]
struct Matches {
    rows: BTreeMap<(PositionKey, u32), BTreeMap<u32, BTreeSet<MatchKey>>>,
}

impl Matches {
    fn record(&mut self, ledger: &Ledger, fill: &Fill, applied: &Applied) {
        match applied {
            Applied::Fill(e) => {
                let rev = ledger.book(&fill.key).map_or(0, |b| b.fifo_rev);
                let set = self
                    .rows
                    .entry((fill.key.clone(), fill.trading_day))
                    .or_default()
                    .entry(rev)
                    .or_default();
                set.extend(e.matches.iter().map(|m| match_key(&fill.exec_id, m)));
            }
            Applied::Recomputed(r) => {
                for d in &r.days {
                    let set = self
                        .rows
                        .entry((fill.key.clone(), d.day))
                        .or_default()
                        .entry(d.fifo_rev)
                        .or_default();
                    for (f, e) in &d.fills {
                        set.extend(e.matches.iter().map(|m| match_key(&f.exec_id, m)));
                    }
                }
            }
            Applied::Duplicate => {}
        }
    }

    /// The matches of each (track, day) at the revision the ledger ends with.
    fn current(&self, ledger: &Ledger) -> BTreeMap<(PositionKey, u32), BTreeSet<MatchKey>> {
        let mut out = BTreeMap::new();
        for ((key, day), revs) in &self.rows {
            let rev = if ledger.day(key.market()) == Some(*day) {
                ledger.book(key).map_or(0, |b| b.fifo_rev)
            } else {
                ledger
                    .kept_day(key.market(), *day)
                    .and_then(|h| h.book(key))
                    .map_or(0, |b| b.fifo_rev)
            };
            let set = revs.get(&rev).cloned().unwrap_or_default();
            if !set.is_empty() {
                out.insert((key.clone(), *day), set);
            }
        }
        out
    }

    /// The matches a reader taking the highest stored revision of each (track, day) sees.
    fn newest(&self) -> BTreeMap<(PositionKey, u32), BTreeSet<MatchKey>> {
        self.rows
            .iter()
            .filter_map(|(k, revs)| revs.iter().next_back().map(|(_, s)| (k.clone(), s.clone())))
            .filter(|(_, s)| !s.is_empty())
            .collect()
    }
}

fn marks(_: &SymbolKey) -> SymMarks {
    SymMarks::new(
        Price {
            mantissa: 10_150,
            scale: 2,
        },
        Price {
            mantissa: 10_050,
            scale: 2,
        },
    )
}

/// Closes of `day` (`D1` and the days after it): a different price per symbol and day.
fn closes_of(day: u32) -> Closes {
    let d = i64::from(day - D1);
    Closes::from([
        (
            SymbolKey::new(Market::CnA, SYMBOLS[0]),
            Price {
                mantissa: 10_037 + 113 * d,
                scale: 2,
            },
        ),
        (
            SymbolKey::new(Market::CnA, SYMBOLS[1]),
            Price {
                mantissa: 10_260 - 171 * d,
                scale: 2,
            },
        ),
    ])
}

fn apply_all(ledger: &mut Ledger, db: &mut Matches, fills: &[&Fill]) -> Result<(), TestCaseError> {
    for f in fills {
        let applied = ledger
            .apply_fill(f)
            .map_err(|e| TestCaseError::fail(format!("{}: {e}", f.exec_id)))?;
        prop_assert!(!matches!(applied, Applied::Duplicate), "{} applied twice", f.exec_id);
        db.record(ledger, f, &applied);
        let report = ledger.verify(&marks);
        prop_assert!(report.is_clean(), "after {}: {report:?}", f.exec_id);
    }
    Ok(())
}

/// A day of fills and an arrival order.
fn shuffled_day() -> impl Strategy<Value = (Vec<Spec>, Vec<usize>)> {
    prop::collection::vec(spec(), 1..50).prop_flat_map(|v| {
        let n = v.len();
        (Just(v), Just((0..n).collect::<Vec<_>>()).prop_shuffle())
    })
}

/// Three days of fills, which fills of the first two days arrive late, and their arrival order.
fn late_days() -> impl Strategy<Value = (Vec<Vec<Spec>>, Vec<bool>, Vec<usize>)> {
    prop::collection::vec(prop::collection::vec(spec(), 1..20), 3..=3).prop_flat_map(|days| {
        let early = days[0].len() + days[1].len();
        (
            Just(days),
            prop::collection::vec(prop::bool::weighted(0.3), early),
            Just((0..early).collect::<Vec<_>>()).prop_shuffle(),
        )
    })
}

/// Close ticks of the two ended days per symbol.
type CloseTicks = [[i64; 2]; 2];

/// A corrected close: ended day (0 or 1), symbol, tick.
type Correction = (usize, usize, i64);

/// Three days of fills, the close ticks of the two ended days, and corrections in their arrival
/// order.
fn corrected_days() -> impl Strategy<Value = (Vec<Vec<Spec>>, CloseTicks, Vec<Correction>)> {
    (
        prop::collection::vec(prop::collection::vec(spec(), 1..20), 3..=3),
        [[0..300i64, 0..300i64], [0..300i64, 0..300i64]],
        prop::collection::vec((0..2usize, 0..2usize, 0..300i64), 0..5),
    )
}

/// Closes of ended day `d` (0 or 1) from `ticks`.
fn ticked_closes(ticks: &CloseTicks, d: usize) -> Closes {
    (0..SYMBOLS.len())
        .map(|s| {
            (
                SymbolKey::new(Market::CnA, SYMBOLS[s]),
                Price {
                    mantissa: 10_000 + ticks[d][s],
                    scale: 2,
                },
            )
        })
        .collect()
}

/// Price ranges of `day` when `ranged` (none otherwise): per symbol a low below and a high above
/// every price of the fills and closes, different per symbol and day.
fn ranges_of(ranged: bool, day: u32) -> Extremes {
    if !ranged {
        return Extremes::new();
    }
    let d = i64::from(day - D1);
    (0..SYMBOLS.len())
        .map(|s| {
            let (low, high) = (9_700 + 13 * d + 7 * s as i64, 10_400 + 29 * d + 11 * s as i64);
            (
                SymbolKey::new(Market::CnA, SYMBOLS[s]),
                DayRange::new(
                    Price {
                        mantissa: low,
                        scale: 2,
                    },
                    Price {
                        mantissa: high,
                        scale: 2,
                    },
                )
                .unwrap(),
            )
        })
        .collect()
}

/// A ledger with `fills` of three days, rolled with the closes of `ticks` and, when `ranged`, the
/// price ranges of [`ranges_of`].
fn three_days(fills: &[Vec<Fill>], ticks: &CloseTicks, ranged: bool) -> Result<Ledger, TestCaseError> {
    let mut l = Ledger::new(settings());
    l.set_day(Market::CnA, D1).unwrap();
    let mut db = Matches::default();
    for (d, day) in fills.iter().enumerate() {
        if d > 0 {
            l.roll(
                Market::CnA,
                D1 + d as u32,
                &ticked_closes(ticks, d - 1),
                &ranges_of(ranged, D1 + d as u32 - 1),
            )
            .unwrap();
        }
        apply_all(&mut l, &mut db, &day.iter().collect::<Vec<_>>())?;
    }
    Ok(l)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// T13: closes of the kept days corrected after the fact, in any order, give the drawdown of
    /// every track, account, fund, and the total of rolling with the corrected closes, with or
    /// without the price ranges of the days.
    #[test]
    fn corrected_closes_give_the_drawdown_of_the_right_closes((days, ticks, corrections) in corrected_days(), ranged in any::<bool>()) {
        let fills: Vec<Vec<Fill>> = days
            .iter()
            .enumerate()
            .map(|(d, specs)| specs.iter().enumerate().map(|(i, s)| make(i as u64 + 1, D1 + d as u32, s)).collect())
            .collect();
        let mut right = ticks;
        for (d, s, t) in &corrections {
            right[*d][*s] = *t;
        }
        let a = three_days(&fills, &right, ranged)?;
        let mut b = three_days(&fills, &ticks, ranged)?;
        for (d, s, t) in &corrections {
            let sym = SymbolKey::new(Market::CnA, SYMBOLS[*s]);
            let px = Price { mantissa: 10_000 + t, scale: 2 };
            let kept = b.correct_close(&sym, D1 + *d as u32, px);
            prop_assert!(kept);
            let report = b.verify(&marks);
            prop_assert!(report.is_clean(), "{report:?}");
        }
        prop_assert_eq!(b.state(), a.state());
    }

    #[test]
    fn arrival_order_does_not_change_the_day((specs, order) in shuffled_day()) {
        let fills: Vec<Fill> = specs.iter().enumerate().map(|(i, s)| make(i as u64 + 1, D1, s)).collect();
        let mut a = Ledger::new(settings());
        let mut da = Matches::default();
        apply_all(&mut a, &mut da, &fills.iter().collect::<Vec<_>>())?;
        let mut b = Ledger::new(settings());
        let mut db = Matches::default();
        apply_all(&mut b, &mut db, &order.iter().map(|i| &fills[*i]).collect::<Vec<_>>())?;

        prop_assert_eq!(without_revs(b.state()), without_revs(a.state()));
        prop_assert_eq!(b.rollup(), a.rollup());
        for (k, _, _) in a.books() {
            prop_assert_eq!(b.symbol_figures(&k, &marks), a.symbol_figures(&k, &marks));
            prop_assert_eq!(b.order_rows(&k, &marks), a.order_rows(&k, &marks));
        }
        // The final matches are those of ExecID order, and a reader of the newest stored revision
        // of each track and day sees them (a day of one track always keeps having matches when
        // only the order of its own fills changes).
        prop_assert_eq!(db.current(&b), da.current(&a));
        prop_assert_eq!(db.newest(), da.current(&a));
    }

    #[test]
    fn late_fills_give_the_state_of_on_time_fills((days, late, order) in late_days(), ranged in any::<bool>()) {
        let fills: Vec<Vec<Fill>> = days
            .iter()
            .enumerate()
            .map(|(d, specs)| specs.iter().enumerate().map(|(i, s)| make(i as u64 + 1, D1 + d as u32, s)).collect())
            .collect();
        // On time: every day in ExecID order, rolled in between.
        // The market is on the first day before any fill, as the clock sets it at startup.
        let mut a = Ledger::new(settings());
        a.set_day(Market::CnA, D1).unwrap();
        let mut da = Matches::default();
        for (d, day) in fills.iter().enumerate() {
            if d > 0 {
                a.roll(Market::CnA, D1 + d as u32, &closes_of(D1 + d as u32 - 1), &ranges_of(ranged, D1 + d as u32 - 1)).unwrap();
            }
            apply_all(&mut a, &mut da, &day.iter().collect::<Vec<_>>())?;
        }
        // Late: the marked fills of the first two days arrive on the third day, in any order.
        let early: Vec<&Fill> = fills[0].iter().chain(fills[1].iter()).collect();
        let mut b = Ledger::new(settings());
        b.set_day(Market::CnA, D1).unwrap();
        let mut db = Matches::default();
        for (d, day) in fills.iter().enumerate() {
            if d > 0 {
                b.roll(Market::CnA, D1 + d as u32, &closes_of(D1 + d as u32 - 1), &ranges_of(ranged, D1 + d as u32 - 1)).unwrap();
            }
            let on_time: Vec<&Fill> = day.iter().filter(|f| d == 2 || !late[early.iter().position(|e| e.exec_id == f.exec_id).unwrap()]).collect();
            apply_all(&mut b, &mut db, &on_time)?;
        }
        prop_assert_eq!(b.kept_days(Market::CnA), vec![D1, D1 + 1]);
        let delayed: Vec<&Fill> = order.iter().filter(|i| late[**i]).map(|i| early[*i]).collect();
        apply_all(&mut b, &mut db, &delayed)?;

        prop_assert_eq!(without_revs(b.state()), without_revs(a.state()));
        prop_assert_eq!(b.rollup(), a.rollup());
        for (k, _, _) in a.books() {
            prop_assert_eq!(b.symbol_figures(&k, &marks), a.symbol_figures(&k, &marks));
            prop_assert_eq!(b.order_rows(&k, &marks), a.order_rows(&k, &marks));
        }
        for d in [D1, D1 + 1] {
            let (x, y) = (b.day_ledger(Market::CnA, d).unwrap(), a.day_ledger(Market::CnA, d).unwrap());
            prop_assert_eq!(x.total_figures(&marks), y.total_figures(&marks));
            prop_assert!(x.verify(&marks).is_clean());
        }
        prop_assert_eq!(db.current(&b), da.current(&a));
    }
}

/// Fill `seq` of `day` by the first account in 600519 at `px`, without charges.
fn plain(seq: u64, day: u32, buy: bool, qty: Qty, px: &str) -> Fill {
    let p: Price = px.parse().unwrap();
    Fill {
        px: p,
        amount: Amount::of(&p, qty).unwrap(),
        ch: Charges::ZERO,
        ..make(
            seq,
            day,
            &Spec {
                acct: 0,
                sym: 0,
                buy,
                qty,
                tick: 0,
            },
        )
    }
}

/// Closes of 600519 for the fills of [`plain`]: 14.00 on the first day, 12.50 on the second.
fn plain_closes(day: u32) -> Closes {
    let px = if day == D1 { "14" } else { "12.50" };
    Closes::from([(SymbolKey::new(Market::CnA, SYMBOLS[0]), px.parse().unwrap())])
}

/// Three days of fills: on time (every day in ExecID order) and with `late` (fills of the first
/// day) held back until the third day, both rolled with [`plain_closes`]. Returns both ledgers,
/// the second one before the late fills arrive.
fn on_time_and_held_back(days: &[Vec<Fill>; 3], late: &[Fill]) -> (Ledger, Ledger) {
    let mut a = Ledger::new(settings());
    let mut b = Ledger::new(settings());
    for l in [&mut a, &mut b] {
        l.set_day(Market::CnA, D1).unwrap();
    }
    for (d, fills) in days.iter().enumerate() {
        if d > 0 {
            a.roll(
                Market::CnA,
                D1 + d as u32,
                &plain_closes(D1 + d as u32 - 1),
                &Extremes::new(),
            )
            .unwrap();
            b.roll(
                Market::CnA,
                D1 + d as u32,
                &plain_closes(D1 + d as u32 - 1),
                &Extremes::new(),
            )
            .unwrap();
        }
        let mut all: Vec<&Fill> = fills
            .iter()
            .chain(late.iter().filter(|f| d == 0 && f.trading_day == D1))
            .collect();
        all.sort_by_key(|f| f.exec_seq);
        for f in all {
            a.apply_fill(f).unwrap();
        }
        for f in fills {
            b.apply_fill(f).unwrap();
        }
    }
    (a, b)
}

/// The round and opening round of the first account's 600519 on kept day `day`, or today.
fn rounds_on(l: &Ledger, day: u32) -> (Round, Round) {
    let k = PositionKey::new(
        fa(ACCOUNTS[0]),
        SymbolKey::new(Market::CnA, SYMBOLS[0]),
        TradeClass::Cash,
    );
    let b = if l.day(Market::CnA) == Some(day) {
        l.book(&k)
    } else {
        l.kept_day(Market::CnA, day).and_then(|h| h.book(&k))
    };
    let b = b.unwrap();
    (b.round.clone(), b.round_open.clone())
}

/// The drawdown of the first account's 600519 at the end of kept day `day` (before its close),
/// or today.
fn dd_on(l: &Ledger, day: u32) -> DrawdownTrack {
    let k = PositionKey::new(
        fa(ACCOUNTS[0]),
        SymbolKey::new(Market::CnA, SYMBOLS[0]),
        TradeClass::Cash,
    );
    let b = if l.day(Market::CnA) == Some(day) {
        l.book(&k)
    } else {
        l.kept_day(Market::CnA, day).and_then(|h| h.book(&k))
    };
    b.unwrap().dd
}

fn amt(s: &str) -> Amount {
    s.parse().unwrap()
}

fn window(since_day: u32, base: &str, peak: &str, mdd: &str) -> Option<DrawdownWindow> {
    Some(DrawdownWindow {
        since_day,
        base: amt(base),
        peak: amt(peak),
        mdd: amt(mdd),
    })
}

fn ended(mdd: &str, pnl: &str) -> Option<DrawdownEnded> {
    Some(DrawdownEnded {
        mdd: amt(mdd),
        pnl: amt(pnl),
    })
}

fn leg(qty: Qty, amt: &str) -> Leg {
    Leg {
        qty,
        amt: amt.parse().unwrap(),
        fee: Amount::ZERO,
        tax: Amount::ZERO,
    }
}

fn running(since_day: u32, side: i8, lc: Leg) -> Round {
    Round {
        since_day,
        side,
        lc,
        ended_today: None,
    }
}

#[test]
fn a_late_fill_that_adds_a_zero_crossing_rebuilds_the_rounds_of_the_following_days() {
    // Day 1: buy 1,000 @ 10 (the sale of 400 @ 12 arrives on day 3). Day 2: sell 600 @ 13, buy
    // 300 @ 11. Day 3: sell 700 @ 14.
    let late = plain(2, D1, false, 400, "12");
    let days = [
        vec![plain(1, D1, true, 1000, "10")],
        vec![plain(1, D1 + 1, false, 600, "13"), plain(2, D1 + 1, true, 300, "11")],
        vec![plain(1, D1 + 2, false, 700, "14")],
    ];
    let (a, mut b) = on_time_and_held_back(&days, std::slice::from_ref(&late));
    // Without the sale the position stays long until day 3, where the round of 1,300 closes
    // (600 @ 13, 700 @ 14) and nothing is left.
    let (today, open) = rounds_on(&b, D1 + 2);
    assert_eq!(open, running(D1, 1, leg(600, "7800")));
    assert_eq!(
        today,
        Round {
            ended_today: Some((1, leg(1300, "17600"))),
            ..Round::default()
        }
    );
    assert_eq!(today.ended_lc(2), Some("13.538461".parse().unwrap()));
    // Its window took the closes of 14.00 (S = 4,000) and 12.50 (S = 3,250) and ends at 4,300.
    assert_eq!(
        dd_on(&b, D1 + 2),
        DrawdownTrack {
            window: None,
            ended: ended("750", "4300")
        }
    );
    let account = |l: &Ledger| l.account_window(&fa(ACCOUNTS[0]), Market::CnA, Ccy::CNY).copied();
    assert_eq!(account(&b), window(D1, "4000", "4000", "750"));

    assert!(matches!(b.apply_fill(&late), Ok(Applied::Recomputed(r)) if r.is_late()));
    // With it, day 2's sale brings the position to zero: the round of 1,000 (400 @ 12, 600 @ 13)
    // ends on day 2, the buy of 300 starts the next one, which day 3's sale closes before going
    // short 400.
    let expected = [
        (running(D1, 1, leg(400, "4800")), Round::default()),
        (
            Round {
                since_day: D1 + 1,
                side: 1,
                lc: Leg::default(),
                ended_today: Some((1, leg(1000, "12600"))),
            },
            running(D1, 1, leg(400, "4800")),
        ),
        (
            Round {
                since_day: D1 + 2,
                side: -1,
                lc: Leg::default(),
                ended_today: Some((1, leg(300, "4200"))),
            },
            running(D1 + 1, 1, Leg::default()),
        ),
    ];
    for (d, want) in expected.iter().enumerate() {
        let day = D1 + d as u32;
        assert_eq!(&rounds_on(&b, day), want, "day {day}");
        assert_eq!(rounds_on(&a, day), rounds_on(&b, day), "on time, day {day}");
    }
    assert_eq!(rounds_on(&b, D1 + 1).0.ended_lc(2), Some("12.600000".parse().unwrap()));
    // The drawdown follows (T12): the close of day 1 is S = 800 + 600 × 4 = 3,200; day 2's sale
    // ends that round at 2,600 (600 below its peak) and its buy starts the next at 2,600, which
    // the close of 12.50 takes to 3,050; day 3's sale ends it at 3,500 and starts the short one.
    let expected = [
        DrawdownTrack {
            window: window(D1, "0", "0", "0"),
            ended: None,
        },
        DrawdownTrack {
            window: window(D1 + 1, "2600", "2600", "0"),
            ended: ended("600", "2600"),
        },
        DrawdownTrack {
            window: window(D1 + 2, "3500", "3500", "0"),
            ended: ended("0", "900"),
        },
    ];
    for (d, want) in expected.iter().enumerate() {
        let day = D1 + d as u32;
        assert_eq!(&dd_on(&b, day), want, "day {day}");
        assert_eq!(dd_on(&a, day), dd_on(&b, day), "on time, day {day}");
    }
    assert_eq!(account(&b), window(D1, "3200", "3200", "150"));
    assert_eq!(account(&b), account(&a));
    assert_eq!(without_revs(b.state()), without_revs(a.state()));
    assert!(b.verify(&marks).is_clean(), "{:?}", b.verify(&marks));
}

#[test]
fn a_late_fill_that_removes_a_zero_crossing_rebuilds_the_rounds_of_the_following_days() {
    // Day 1: buy 500 @ 10, sell 500 @ 11 (the buy of 300 @ 10.50 between them arrives on day 3).
    // Day 2: buy 100 @ 12. Day 3: sell 400 @ 13.
    let late = plain(2, D1, true, 300, "10.50");
    let days = [
        vec![plain(1, D1, true, 500, "10"), plain(3, D1, false, 500, "11")],
        vec![plain(1, D1 + 1, true, 100, "12")],
        vec![plain(1, D1 + 2, false, 400, "13")],
    ];
    let (a, mut b) = on_time_and_held_back(&days, std::slice::from_ref(&late));
    // Without the buy the round ends on day 1, the next starts on day 2 and ends on day 3 after
    // 100, the rest of the sale going short 300.
    assert_eq!(
        rounds_on(&b, D1).0,
        Round {
            ended_today: Some((1, leg(500, "5500"))),
            ..Round::default()
        }
    );
    assert_eq!(rounds_on(&b, D1 + 1).0, running(D1 + 1, 1, Leg::default()));
    assert_eq!(
        rounds_on(&b, D1 + 2).0,
        Round {
            since_day: D1 + 2,
            side: -1,
            lc: Leg::default(),
            ended_today: Some((1, leg(100, "1300")))
        }
    );

    assert!(matches!(b.apply_fill(&late), Ok(Applied::Recomputed(r)) if r.is_late()));
    // With it, one round runs from day 1 to day 3: 500 @ 11 on day 1, 400 @ 13 on day 3.
    let expected = [
        (running(D1, 1, leg(500, "5500")), Round::default()),
        (running(D1, 1, leg(500, "5500")), running(D1, 1, leg(500, "5500"))),
        (
            Round {
                ended_today: Some((1, leg(900, "10700"))),
                ..Round::default()
            },
            running(D1, 1, leg(500, "5500")),
        ),
    ];
    for (d, want) in expected.iter().enumerate() {
        let day = D1 + d as u32;
        assert_eq!(&rounds_on(&b, day), want, "day {day}");
        assert_eq!(rounds_on(&a, day), rounds_on(&b, day), "on time, day {day}");
    }
    assert_eq!(rounds_on(&b, D1 + 2).0.ended_lc(2), Some("11.888888".parse().unwrap()));
    // One window too: the closes of 14.00 (S = 1,550) and 12.50 (S = 1,150) and the end at
    // 1,350; without the buy the first round ended at 500 on day 1.
    let expected = [
        DrawdownTrack {
            window: window(D1, "0", "0", "0"),
            ended: None,
        },
        DrawdownTrack {
            window: window(D1, "0", "1550", "0"),
            ended: None,
        },
        DrawdownTrack {
            window: None,
            ended: ended("400", "1350"),
        },
    ];
    for (d, want) in expected.iter().enumerate() {
        let day = D1 + d as u32;
        assert_eq!(&dd_on(&b, day), want, "day {day}");
        assert_eq!(dd_on(&a, day), dd_on(&b, day), "on time, day {day}");
    }
    let account = |l: &Ledger| l.account_window(&fa(ACCOUNTS[0]), Market::CnA, Ccy::CNY).copied();
    assert_eq!(account(&b), window(D1, "1550", "1550", "400"));
    assert_eq!(without_revs(b.state()), without_revs(a.state()));
    assert!(b.verify(&marks).is_clean(), "{:?}", b.verify(&marks));
}

#[test]
fn fills_of_a_day_out_of_order_give_the_drawdown_of_exec_id_order() {
    // T11. Day 1: buy 1,000 @ 10, close 14.00. Day 2: sell 1,000 @ 12 (ExecID 3) closes the
    // round, but a buy of 200 @ 11.50 (ExecID 2) arrives after it, and a sale of 500 @ 12.50
    // (ExecID 4) crosses zero.
    let day2 = [
        plain(2, D1 + 1, true, 200, "11.50"),
        plain(3, D1 + 1, false, 1000, "12"),
        plain(4, D1 + 1, false, 500, "12.50"),
    ];
    let run = |order: [usize; 3]| {
        let mut l = Ledger::new(settings());
        l.apply_fill(&plain(1, D1, true, 1000, "10")).unwrap();
        l.roll(Market::CnA, D1 + 1, &plain_closes(D1), &Extremes::new())
            .unwrap();
        for i in order {
            l.apply_fill(&day2[i]).unwrap();
        }
        l
    };
    let ordered = run([0, 1, 2]);
    let mut shuffled = run([1, 2, 0]);
    assert_eq!(without_revs(shuffled.state()), without_revs(ordered.state()));
    // ExecID order: 1,200 held after the buy, 200 after the first sale; the second sale closes
    // them (realizing 2,000 + 200) at S = 2,200 and goes short 300 there.
    let want = DrawdownTrack {
        window: window(D1 + 1, "2200", "2200", "0"),
        ended: ended("1800", "2200"),
    };
    assert_eq!(dd_on(&ordered, D1 + 1), want);
    let k = PositionKey::new(
        fa(ACCOUNTS[0]),
        SymbolKey::new(Market::CnA, SYMBOLS[0]),
        TradeClass::Cash,
    );
    let (x, y) = (shuffled.book(&k).unwrap(), ordered.book(&k).unwrap());
    assert_eq!((&x.dd, &x.dd_open, &x.dd_steps), (&y.dd, &y.dd_open, &y.dd_steps));
    assert_eq!(x.dd_steps, vec![DdStep::End(amt("2200")), DdStep::Open(amt("2200"))]);
    assert!(shuffled.verify(&marks).is_clean());
    // The next close carries the same window either way.
    let mut ordered = ordered;
    for l in [&mut shuffled, &mut ordered] {
        l.roll(Market::CnA, D1 + 2, &plain_closes(D1 + 1), &Extremes::new())
            .unwrap();
    }
    assert_eq!(without_revs(shuffled.state()), without_revs(ordered.state()));
}

// ========== Engine level ==========

const DAY: u32 = 20261030;
const NEXT: u32 = 20261031;
/// 00:10 Shanghai on the 31st: A-shares roll, FX does not.
const CNA_ROLLED: &str = "2026-10-30T16:10:00Z";

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
    metrics: Arc<PositionMetrics>,
}

impl Rig {
    fn new(dir: &Path) -> Self {
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = dir.join("position");
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        Self {
            cfg,
            clock: TestClock::at(T0),
            metrics: Arc::new(PositionMetrics::default()),
        }
    }

    fn open(&self) -> (Engine, RecoveryReport) {
        let settings = EngineSettings::from_config(&self.cfg);
        let dl = Arc::new(DeadLetterWriter::new(&self.cfg.position.data_dir));
        let (mut e, r) = Engine::recover(
            settings,
            self.cfg.ledger_settings().unwrap(),
            self.cfg.charges.model().unwrap(),
            dl,
            self.metrics.clone(),
            self.clock.clock(),
        )
        .unwrap();
        e.check_days();
        (e, r)
    }

    fn data_dir(&self) -> &Path {
        &self.cfg.position.data_dir
    }
}

fn send(e: &mut Engine, out: &EngineOutput, seq: u64) -> IngestOutcome {
    let report = decode::decode(
        frame(out, 1000 + seq, seq, false),
        &DecodeCtx::default(),
        FillSource::Live,
    )
    .unwrap();
    e.ingest(report)
}

/// Every PnL row of every level and every lot, without the times of the read.
fn figures(e: &Engine) -> Vec<Value> {
    let mut out = Vec::new();
    for level in PnlLevel::ALL {
        out.extend(
            views::pnl(e, level, &PnlFilter::default())["rows"]
                .as_array()
                .unwrap()
                .iter()
                .cloned(),
        );
    }
    out.extend(
        views::lots(e, &PnlFilter::default())["lots"]
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    out.into_iter().map(without_fifo_rev).collect()
}

/// A row without its FIFO revision (it counts rebuilds, which depend on the arrival order).
fn without_fifo_rev(mut row: Value) -> Value {
    if let Value::Object(m) = &mut row {
        m.remove("fifo_rev");
    }
    row
}

/// FIFO revision of the symbol row of `account` in 600519 on the current day.
fn symbol_fifo_rev(e: &Engine, account: &str) -> u64 {
    let rows = views::pnl(e, PnlLevel::Symbol, &PnlFilter::default());
    rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["full_account"] == account && r["symbol"] == "600519")
        .and_then(|r| r["fifo_rev"].as_u64())
        .unwrap()
}

/// Order ID of order `i` of `day`.
fn oid(day: u32, i: u64) -> u64 {
    9000 + u64::from(day % 100) * 10 + i
}

/// Reports of one day: two accounts trading 600519, with distinct transaction times in ExecID
/// order. Returns (acks, fills) in ExecID order of the fills.
fn day_reports(day: u32) -> (Vec<EngineOutput>, Vec<EngineOutput>) {
    let t = |seq: u64| 1_793_334_000_000_000 + seq as i64 * 1_000;
    let orders = [
        (
            Order::new("A0010000001", oid(day, 0), "600519", Side::Buy, 2000, day),
            "100.00",
        ),
        (
            Order::new("A0010000001", oid(day, 1), "600519", Side::Buy, 1000, day),
            "106.00",
        ),
        (
            Order::new("A0010000001", oid(day, 2), "600519", Side::Sell, 1000, day),
            "110.00",
        ),
        (
            Order::new("B0020000003", oid(day, 3), "600519", Side::Sell, 500, day),
            "109.00",
        ),
        (
            Order::new("A0010000001", oid(day, 4), "600519", Side::Sell, 1500, day),
            "104.00",
        ),
        (
            Order::new("B0020000003", oid(day, 5), "600519", Side::Buy, 200, day),
            "105.00",
        ),
    ];
    let acks = orders
        .iter()
        .enumerate()
        .map(|(i, (o, _))| timed(o.new_ack(100 + i as u64), t(100 + i as u64)))
        .collect();
    let fills = orders
        .iter()
        .enumerate()
        .map(|(i, (o, px))| timed(o.fill(i as u64 + 1, o.qty, px, o.qty), t(i as u64 + 1)))
        .collect();
    (acks, fills)
}

#[test]
fn out_of_order_reports_give_the_exec_id_order_result_with_a_new_revision() {
    let dir = tempfile::tempdir().unwrap();
    let reference = Rig::new(&dir.path().join("ref"));
    let (mut r, _) = reference.open();
    let (acks, fills) = day_reports(DAY);
    for (i, out) in acks.iter().chain(fills.iter()).enumerate() {
        send(&mut r, out, i as u64 + 1);
    }

    let rig = Rig::new(&dir.path().join("sub"));
    let (mut e, _) = rig.open();
    for (i, out) in acks.iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    // The sale of 9003 (ExecID 3) arrives last.
    let mut seq = 100;
    for i in [0usize, 1, 3, 4, 5] {
        seq += 1;
        assert_eq!(send(&mut e, &fills[i], seq), IngestOutcome::Filled, "fill {i}");
    }
    assert_eq!(send(&mut e, &fills[2], seq + 1), IngestOutcome::Recomputed);
    assert_eq!(PositionMetrics::get(&rig.metrics.fills_out_of_order), 1);
    assert_eq!(PositionMetrics::get(&rig.metrics.fifo_recalcs), 1);
    let k = PositionKey::new(
        fa("A0010000001"),
        SymbolKey::new(Market::CnA, "600519"),
        TradeClass::Cash,
    );
    assert_eq!(e.ledger().book(&k).unwrap().fifo_rev, 1);
    assert_eq!(
        (symbol_fifo_rev(&e, "A0010000001"), symbol_fifo_rev(&r, "A0010000001")),
        (1, 0),
        "the symbol row names the revision"
    );
    assert_eq!(figures(&e), figures(&r), "the figures of ExecID order");
    assert!(e.verify());

    // The WAL holds the rebuilt day's matches with the new revision: the newest revision of
    // every track and day has the matches of ExecID order.
    e.wal().fsync_if_dirty();
    r.wal().fsync_if_dirty();
    let recalcs: Vec<_> = wal_records(rig.data_dir())
        .into_iter()
        .filter_map(|w| if let WalRecord::Recalc(x) = w { Some(x) } else { None })
        .collect();
    assert_eq!(recalcs.len(), 1);
    assert_eq!(
        (recalcs[0].fifo_rev, recalcs[0].cause.as_str(), recalcs[0].day),
        (1, "out_of_order", DAY)
    );
    let mine = exported_matches(rig.data_dir());
    let theirs = exported_matches(reference.data_dir());
    assert_eq!(mine.get(&("A0010000001".into(), "600519".into(), DAY)).unwrap().0, 1);
    assert_eq!(match_sets(&mine), match_sets(&theirs));

    // A restart replays the WAL into the same state, without restoring anything.
    let before = (e.ledger().state(), figures(&e));
    drop(e);
    let (e, report) = rig.open();
    assert_eq!((report.replay_errors, report.recalcs_restored), (0, 0));
    assert_eq!((e.ledger().state(), figures(&e)), before);
}

#[test]
fn a_recalculation_record_lost_after_its_fill_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(&dir.path().join("a"));
    let (mut e, _) = rig.open();
    let (acks, fills) = day_reports(DAY);
    for (i, out) in acks.iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    // A's first fill comes after its second and third, B's first after its second.
    for (n, i) in [1usize, 2, 0, 5, 3, 4].into_iter().enumerate() {
        send(&mut e, &fills[i], 50 + n as u64);
    }
    e.wal().fsync_if_dirty();
    let state = e.ledger().state();
    drop(e);
    let records = wal_records(rig.data_dir());
    let recalcs = records.iter().filter(|r| matches!(r, WalRecord::Recalc(_))).count();
    assert!(recalcs >= 2, "two fills arrived out of order: {recalcs}");

    // The same WAL without its recalculation records (as if the process died after each fill
    // record).
    let copy = Rig::new(&dir.path().join("b"));
    let day = store::day_dirs(rig.data_dir())[0];
    let wal = PositionWal::open(&store::day_dir(copy.data_dir(), day), day, 0, 1 << 20);
    for r in records.iter().filter(|r| !matches!(r, WalRecord::Recalc(_))) {
        wal.append(r, 1).unwrap();
    }
    wal.close();
    let (e, report) = copy.open();
    assert_eq!(report.recalcs_restored, recalcs as u64);
    assert_eq!(e.ledger().state(), state);
    e.wal().fsync_if_dirty();
    assert_eq!(
        wal_records(copy.data_dir())
            .iter()
            .filter(|r| matches!(r, WalRecord::Recalc(_)))
            .count(),
        recalcs
    );
    assert_eq!(
        match_sets(&exported_matches(copy.data_dir())),
        match_sets(&exported_matches(rig.data_dir()))
    );
}

/// End-of-day rows without the time the file was written.
fn eod_rows(data_dir: &Path, day: u32, revision: u32) -> Vec<Value> {
    eod::read_revision(data_dir, Market::CnA, day, revision)
        .unwrap()
        .unwrap()
        .rows
        .into_iter()
        .map(|mut r| {
            if let Value::Object(m) = &mut r {
                m.remove("mark_ts_us");
                m.remove("oldest_mark_ts_us");
            }
            without_fifo_rev(r)
        })
        .collect()
}

#[test]
fn a_late_fill_revises_the_end_of_day_and_carries_into_today() {
    let dir = tempfile::tempdir().unwrap();
    let (acks, fills) = day_reports(DAY);
    let (next_acks, next_fills) = day_reports(NEXT);
    // A's sale of 1,500 on the 30th arrives on the 31st: it changes the lots the 31st starts with.
    let late = 4usize;
    let run = |name: &str, on_time: bool| {
        let rig = Rig::new(&dir.path().join(name));
        let (mut e, _) = rig.open();
        let mut seq = 0;
        let mut next = |e: &mut Engine, out: &EngineOutput| {
            seq += 1;
            send(e, out, seq)
        };
        for out in &acks {
            next(&mut e, out);
        }
        for (i, out) in fills.iter().enumerate() {
            if on_time || i != late {
                next(&mut e, out);
            }
        }
        rig.clock.set(CNA_ROLLED);
        e.check_days();
        assert_eq!(e.ledger().day(Market::CnA), Some(NEXT));
        for out in next_acks.iter().chain(next_fills.iter().take(4)) {
            next(&mut e, out);
        }
        let outcome = if on_time {
            None
        } else {
            Some(next(&mut e, &fills[late]))
        };
        (rig, e, outcome)
    };
    let (reference, r, _) = run("ref", true);
    let (rig, mut e, outcome) = run("sub", false);
    assert_eq!(outcome, Some(IngestOutcome::Recomputed));
    assert_eq!(PositionMetrics::get(&rig.metrics.late_fills_recomputed), 1);
    assert_eq!(PositionMetrics::get(&rig.metrics.eod_revisions), 1);

    // Today's figures are those of the on-time run, and so is the drawdown of every track (today
    // and on the kept day) and of every account, fund, and the total.
    assert_eq!(figures(&e), figures(&r));
    assert!(e.verify());
    assert_eq!(e.ledger().node_windows(), r.ledger().node_windows());
    assert!(!e.ledger().node_windows().is_empty());
    for (k, _, b) in r.ledger().books() {
        assert_eq!(
            (&e.ledger().book(&k).unwrap().dd, &e.ledger().book(&k).unwrap().dd_open),
            (&b.dd, &b.dd_open),
            "{k}"
        );
        let kept = |x: &Engine| {
            x.ledger()
                .kept_day(Market::CnA, DAY)
                .and_then(|h| h.book(&k))
                .map(|b| b.dd)
        };
        assert_eq!(kept(&e), kept(&r), "{k} on the 30th");
    }
    // The 30th has a second end of day equal to the on-time run's; the first stays as written.
    assert_eq!(eod::revisions(rig.data_dir(), Market::CnA, DAY), vec![0, 1]);
    assert_eq!(eod_rows(rig.data_dir(), DAY, 1), eod_rows(reference.data_dir(), DAY, 0));
    assert_ne!(eod_rows(rig.data_dir(), DAY, 0), eod_rows(rig.data_dir(), DAY, 1));
    let rev = eod::read_revision(rig.data_dir(), Market::CnA, DAY, 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        (rev.summary["revision"].as_u64(), rev.summary["cause"].as_str()),
        (Some(1), Some("late_fill"))
    );
    let first = eod::read_revision(rig.data_dir(), Market::CnA, DAY, 0)
        .unwrap()
        .unwrap();
    let records = eod_records(Market::CnA, DAY, &rev).unwrap();
    let v0 = eod_records(Market::CnA, DAY, &first).unwrap().pnl[0].version;
    assert!(records
        .pnl
        .iter()
        .all(|p| p.revision == 1 && p.is_final && p.version > v0));
    assert!(records.lots.iter().all(|l| l.revision == 1));
    // The final symbol row of the rebuilt track names the 30th's new FIFO revision, the other
    // track's keeps its own; today's live row names the rebuilt 31st's.
    let final_rev = |records: &EodRecords, account: &str| {
        records
            .pnl
            .iter()
            .find(|p| p.level == PnlLevel::Symbol.as_u8() && p.full_account.as_deref() == Some(account))
            .map(|p| p.fifo_rev)
    };
    assert_eq!(final_rev(&records, "A0010000001"), Some(1));
    assert_eq!(final_rev(&records, "B0020000003"), Some(0));
    assert_eq!(
        final_rev(&eod_records(Market::CnA, DAY, &first).unwrap(), "A0010000001"),
        Some(0)
    );
    assert_eq!(symbol_fifo_rev(&e, "A0010000001"), 1);
    // An export cursor that acknowledged the first revision still owes the second.
    let mut cursor = ExportCursorRec {
        fills: Some(WalPos::start(DAY)),
        eod: Vec::new(),
    };
    cursor.set_eod(Market::CnA, DAY, 0);
    assert!(cursor.eod_pending(Market::CnA, DAY, 1));
    // The late fill's own record is dated the 30th; the rebuilt 31st is a recalculation.
    e.wal().fsync_if_dirty();
    let recs = wal_records(rig.data_dir());
    let late_fill = recs.iter().find_map(|w| {
        if let WalRecord::Fill(f) = w {
            (f.fill.trading_day == DAY && f.fill.order_id == oid(DAY, 4) && f.fifo_rev == 1).then_some(f)
        } else {
            None
        }
    });
    assert!(late_fill.is_some(), "the late fill with the 30th's new revision");
    assert!(recs
        .iter()
        .any(|w| matches!(w, WalRecord::Recalc(x) if x.day == NEXT && x.cause == "late_fill")));
    assert_eq!(
        match_sets(&exported_matches(rig.data_dir())),
        match_sets(&exported_matches(reference.data_dir()))
    );
    // The kept orders of the 30th include the late order.
    assert!(e.archive()[&Market::CnA][&DAY]
        .iter()
        .any(|o| o.key.order_id == oid(DAY, 4) && o.fills == 1));

    // A restart replays the late fill from the WAL (the last snapshot is the rollover's) into
    // the same state and writes no further revision.
    assert_eq!(send(&mut e, &next_fills[4], 999), IngestOutcome::Filled);
    let before = (e.ledger().state(), figures(&e));
    drop(e);
    let (e, report) = rig.open();
    assert_eq!(report.snapshot_day, Some(DAY));
    assert_eq!(report.replay_errors, 0);
    assert_eq!((e.ledger().state(), figures(&e)), before);
    assert_eq!(eod::revisions(rig.data_dir(), Market::CnA, DAY), vec![0, 1]);
}

fn quote(day: u32, last: &str, prev_close: Option<&str>, close: Option<&str>) -> QuoteUpdate {
    QuoteUpdate {
        quotes: vec![QuoteSnapshot {
            market: 2,
            symbol: "600519".into(),
            trading_day: day,
            last: Some(last.into()),
            bid: None,
            ask: None,
            prev_close: prev_close.map(String::from),
            close: close.map(String::from),
            ts_us: 1_793_390_000_000_000,
            status: QuoteStatus::Normal,
            ..QuoteSnapshot::default()
        }],
        unknown: Vec::new(),
        bars: Vec::new(),
    }
}

fn total_day_pnl(rows: &[Value]) -> Amount {
    rows.iter()
        .find(|r| r["level"] == "total" && r.get("kind").is_none_or(|k| k == "pnl"))
        .map(|r| r["day_pnl"].as_str().unwrap().parse().unwrap())
        .unwrap()
}

#[test]
fn a_corrected_close_moves_pnl_between_the_days() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    let (acks, fills) = day_reports(DAY);
    for (i, out) in acks.iter().chain(fills.iter()).enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    // The last trade (105.00) becomes the close of the 30th.
    rig.clock.set(CNA_ROLLED);
    e.check_days();
    let first_eod = total_day_pnl(
        &eod::read_revision(rig.data_dir(), Market::CnA, DAY, 0)
            .unwrap()
            .unwrap()
            .rows,
    );
    let today = |e: &Engine| {
        total_day_pnl(
            views::pnl(e, PnlLevel::Total, &PnlFilter::default())["rows"]
                .as_array()
                .unwrap(),
        )
    };
    // A quote of the 31st at 108.00 is today's mark.
    e.apply_quotes(quote(NEXT, "108.00", None, None));
    let before = first_eod + today(&e);
    assert_eq!(PositionMetrics::get(&rig.metrics.remarks), 0);

    // Its previous close says the 30th closed at 106.00: the 30th is revised and today's carry
    // is measured from 106.00; the sum of the two days does not move.
    e.apply_quotes(quote(NEXT, "108.00", Some("106.00"), None));
    assert_eq!(PositionMetrics::get(&rig.metrics.remarks), 1);
    assert_eq!(eod::revisions(rig.data_dir(), Market::CnA, DAY), vec![0, 1]);
    let revised = eod::read_revision(rig.data_dir(), Market::CnA, DAY, 1)
        .unwrap()
        .unwrap();
    assert_eq!(revised.summary["closes"][0]["close"], "106.00");
    assert_eq!(revised.summary["cause"], "remark");
    let second_eod = total_day_pnl(&revised.rows);
    assert_ne!(second_eod, first_eod);
    assert_eq!(second_eod + today(&e), before);
    assert_eq!(
        e.marks().prev_close(&SymbolKey::new(Market::CnA, "600519")),
        Some("106.00".parse().unwrap())
    );
    // The same previous close again changes nothing.
    e.apply_quotes(quote(NEXT, "108.00", Some("106.00"), None));
    assert_eq!(PositionMetrics::get(&rig.metrics.remarks), 1);

    // A late official close of the 30th itself (106.50) revises it once more.
    e.apply_quotes(quote(DAY, "108.00", None, Some("106.50")));
    assert_eq!(PositionMetrics::get(&rig.metrics.remarks), 2);
    let third = eod::read_day(rig.data_dir(), Market::CnA, DAY).unwrap().unwrap();
    assert_eq!(
        (third.revision, third.summary["closes"][0]["close"].as_str()),
        (2, Some("106.50"))
    );
    assert_eq!(total_day_pnl(&third.rows) + today(&e), before);
    assert!(e.verify());
    assert!(wal_records(rig.data_dir())
        .iter()
        .any(|w| matches!(w, WalRecord::Adjustment(a) if a.day == DAY && a.kind == "close")));

    // A restart replays the corrections (after the rollover's snapshot) without writing more
    // revisions.
    let prev = e.marks().prev_close(&SymbolKey::new(Market::CnA, "600519"));
    let ledger = e.ledger().state();
    drop(e);
    let (e, report) = rig.open();
    assert_eq!(report.replay_errors, 0);
    assert_eq!(e.marks().prev_close(&SymbolKey::new(Market::CnA, "600519")), prev);
    assert_eq!(eod::revisions(rig.data_dir(), Market::CnA, DAY), vec![0, 1, 2]);
    assert_eq!(e.ledger().state(), ledger, "the drawdown replays with the corrections");
}

#[test]
fn a_corrected_close_gives_the_drawdown_of_the_right_close() {
    // T13 on the engine: the 30th closes at the last trade (105.00) and is corrected to 106.00,
    // then to 106.50; a reference run has the official close of 106.50 before the rollover.
    let dir = tempfile::tempdir().unwrap();
    let (acks, fills) = day_reports(DAY);
    let run = |name: &str, official_before: bool| {
        let rig = Rig::new(&dir.path().join(name));
        let (mut e, _) = rig.open();
        for (i, out) in acks.iter().chain(fills.iter()).enumerate() {
            send(&mut e, out, i as u64 + 1);
        }
        if official_before {
            e.apply_quotes(quote(DAY, "105.00", None, Some("106.50")));
        }
        rig.clock.set(CNA_ROLLED);
        e.check_days();
        if !official_before {
            e.apply_quotes(quote(NEXT, "108.00", Some("106.00"), None));
            e.apply_quotes(quote(DAY, "108.00", None, Some("106.50")));
        }
        e.apply_quotes(quote(NEXT, "108.00", Some("106.50"), None));
        (rig, e)
    };
    let (reference, r) = run("ref", true);
    let (rig, e) = run("sub", false);
    assert_eq!(
        (
            PositionMetrics::get(&reference.metrics.remarks),
            PositionMetrics::get(&rig.metrics.remarks)
        ),
        (0, 2)
    );
    let sym = SymbolKey::new(Market::CnA, "600519");
    assert_eq!(
        r.ledger()
            .kept_day(Market::CnA, DAY)
            .unwrap()
            .closes
            .as_ref()
            .map(|c| c[&sym]),
        Some("106.50".parse().unwrap())
    );
    // The same windows everywhere: the kept day, today's tracks, the accounts, funds, and total.
    assert_eq!(e.ledger().state(), r.ledger().state());
    let a = fa("A0010000001");
    assert!(e.ledger().account_window(&a, Market::CnA, Ccy::CNY).is_some());
    assert!(e.verify());
}
