//! Engine recovery and day handling: WAL replay alone and on top of a snapshot rebuild the live
//! state exactly; a market rolls on the clock or on a fill of the next day, exports its end of
//! day, and keeps its orders; late fills are booked on their kept day or, beyond it,
//! dead-lettered; opening lots are imported once; client targets are WAL records that replay
//! alone or on top of a snapshot into the same target book, and their versions keep rising
//! across trading days; the rollover ends the targets of earlier days with the totals of their
//! day (0 for a day the service was down through), a late fill revises those totals, and a crash
//! between the rollover and its expiries is repaired at recovery. Every rollover's close is a
//! point of the drawdown windows (closes that do not move, as over a weekend, move none), the
//! rollovers replayed from the WAL give the windows of the live ones, and a snapshot without
//! drawdown state starts every window at the next close. The drawdown reaches the client answers
//! (query kind 5 argument 3, kind 6 argument 1), the admin and K27 rows (with the row's mark as
//! its point), and the end-of-day export (as the rollover leaves it), the same after a restart.

mod common;

use std::sync::Arc;

use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::{
    Amount, Ccy, DrawdownEnded, DrawdownTrack, DrawdownWindow, PnlDrawdown, PositionDrawdown, PositionKey,
    PositionTarget, SymbolKey, TargetSnapshot, TargetSource, TradeClass,
};
use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
use kunlun_common::wire::client::{QueryBody, QueryResponse, TargetAction, TargetSet};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome, RecoveryReport};
use kunlun_position::engine::calc::MarkSource;
use kunlun_position::engine::drawdown::NodeWindows;
use kunlun_position::engine::FillSource;
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::quote::QuoteUpdate;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::wal::{RolloverRec, TargetChange, TargetLegs, TargetRec, WalRecord};
use kunlun_position::store::{self, eod, snapshot};
use kunlun_position::targets::TargetKey;

use common::*;

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
    metrics: Arc<PositionMetrics>,
}

impl Rig {
    fn new(dir: &std::path::Path) -> Self {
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

    fn dead_letters(&self) -> Vec<String> {
        DeadLetterWriter::new(&self.cfg.position.data_dir)
            .read_all()
            .into_iter()
            .map(|d| d.reason)
            .collect()
    }
}

fn send(e: &mut Engine, out: &kunlun_common::engine::EngineOutput, seq: u64) -> IngestOutcome {
    let report = decode::decode(
        frame(out, 1000 + seq, seq, false),
        &DecodeCtx::default(),
        FillSource::Live,
    )
    .unwrap();
    e.ingest(report)
}

fn state(
    e: &Engine,
) -> (
    kunlun_position::engine::book::LedgerState,
    kunlun_position::engine::mark::MarkState,
) {
    (e.ledger().state(), e.marks().state().clone())
}

fn total_day_net(e: &Engine) -> Amount {
    e.ledger()
        .total_figures(&e.mark_view())
        .values()
        .map(|f| f.day_net)
        .sum()
}

fn key(account: &str, market: Market, symbol: &str) -> PositionKey {
    PositionKey::new(fa(account), SymbolKey::new(market, symbol), TradeClass::Cash)
}

#[test]
fn wal_replay_alone_rebuilds_the_live_state() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, report) = rig.open();
    assert_eq!(report.snapshot_day, None);
    assert_eq!(report.wal_day, 20261030);
    for (i, out) in example_4_reports().iter().enumerate() {
        let outcome = send(&mut e, out, i as u64 + 1);
        assert!(
            matches!(outcome, IngestOutcome::Filled | IngestOutcome::OrderEvent),
            "{outcome:?}"
        );
    }
    let before = state(&e);
    assert!(e.verify());
    // The last trade (109) is the mark: day_net of example 4 at M = 109.
    let f = e
        .ledger()
        .symbol_figures(&key("A0010000001", Market::CnA, "600519"), &e.mark_view())
        .unwrap();
    assert_eq!(f.realized, Amount::from_units(9790));
    drop(e);

    let (mut e, report) = rig.open();
    assert_eq!(report.snapshot_day, None);
    assert_eq!(report.replay_errors, 0);
    assert!(report.replayed >= 20, "{report:?}");
    assert_eq!(state(&e), before);
    // Every report is known: a resend is a duplicate and changes nothing.
    let reports = example_4_reports();
    assert_eq!(send(&mut e, &reports[5], 6), IngestOutcome::Duplicate);
    assert_eq!(state(&e), before);
}

#[test]
fn snapshot_plus_wal_tail_rebuilds_the_live_state() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate().take(6) {
        send(&mut e, out, i as u64 + 1);
    }
    assert!(e.write_snapshot("test"));
    let at_snapshot = e.wal().records();
    for (i, out) in reports.iter().enumerate().skip(6) {
        send(&mut e, out, i as u64 + 1);
    }
    let before = state(&e);
    let net = total_day_net(&e);
    drop(e);
    let (e, report) = rig.open();
    assert_eq!(report.snapshot_day, Some(20261030));
    assert_eq!(
        report.replayed,
        4 * 2,
        "two records per report after the snapshot (at {at_snapshot})"
    );
    assert_eq!(state(&e), before);
    assert_eq!(total_day_net(&e), net);
}

#[test]
fn rollover_on_the_clock_carries_positions_and_exports_the_day() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    let k = key("A0010000001", Market::CnA, "600519");
    // 00:10 Shanghai on the 31st: A-shares roll, FX (12:10 New York on the 30th) does not.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    assert_eq!(e.ledger().day(Market::Fx), Some(20261030));
    assert_eq!(e.wal_day(), 20261030, "the WAL follows the FX day");
    assert_eq!(PositionMetrics::get(&rig.metrics.rollovers), 1);
    let b = e.ledger().book(&k).unwrap();
    assert_eq!((b.day, b.q_open, b.carry_qty), (20261031, 2000, 2000));
    assert_eq!(b.cum.realized, Amount::from_units(9790));
    // The close (last trade 109) is now the previous close and the mark.
    let mk = e.mark_view();
    assert_eq!(
        mk.mark(&k.sym).unwrap().kind,
        kunlun_common::position::MarkKind::PrevClose
    );
    assert_eq!(mk.marks(&k.sym).m_prev, "109.00".parse().unwrap());
    // Orders of the 30th are kept for queries.
    let kept = &e.archive()[&Market::CnA][&20261030];
    assert_eq!(kept.len(), 5);
    assert!(e.ledger().orders().next().is_none());
    // End of day of the 30th: every lot and every node, with the close as the mark.
    let day = eod::read_day(&rig.cfg.position.data_dir, Market::CnA, 20261030)
        .unwrap()
        .unwrap();
    let lots = day.rows.iter().filter(|r| r["kind"] == "lot").count();
    assert_eq!(
        lots,
        2 + 1 + 1,
        "A0010000001 two lots, A0010000002 one, B0020000003 one"
    );
    let total = day
        .rows
        .iter()
        .find(|r| r["kind"] == "pnl" && r["level"] == "total")
        .unwrap();
    // Example 4 at M = 109: day_pnl 21,500 + 2,500 (Q 2,500 × 1) = 24,000; fee 577.50.
    assert_eq!(total["day_pnl"], "24000");
    assert_eq!(total["fee"], "577.5");
    assert_eq!(day.summary["closes"][0]["close"], "109.00");
    // The new day: carry only, figures from the previous close.
    assert_eq!(total_day_net(&e), Amount::ZERO);

    // FX rolls at 17:00 New York; the WAL moves to the new directory with a snapshot.
    rig.clock.set("2026-10-30T21:01:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::Fx), Some(20261031));
    assert_eq!(e.wal_day(), 20261031);
    let new_dir = store::day_dir(&rig.cfg.position.data_dir, 20261031);
    assert_eq!(snapshot::read(&new_dir).unwrap().unwrap().wal_records, 0);
    let before = state(&e);
    drop(e);
    let (e, report) = rig.open();
    assert_eq!(report.snapshot_day, Some(20261031));
    assert_eq!(state(&e), before);
}

#[test]
fn next_day_fill_rolls_first_and_late_fills_are_booked_or_dead_lettered() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    let o1 = Order::new("A0010000001", 1, "600519", Side::Buy, 1000, 20261030);
    assert_eq!(send(&mut e, &o1.fill(1, 1000, "10.00", 1000), 1), IngestOutcome::Filled);
    // A fill dated the 31st arrives before the clock moves: the market rolls first.
    let o2 = Order::new("A0010000001", 2, "600519", Side::Sell, 400, 20261031);
    assert_eq!(send(&mut e, &o2.fill(1, 400, "11.00", 400), 2), IngestOutcome::Filled);
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    let b = e.ledger().book(&key("A0010000001", Market::CnA, "600519")).unwrap();
    assert_eq!((b.q_open, b.qty(), b.carry_qty), (1000, 600, 600));
    // A fill of the 30th now is late: booked on the 30th and carried into the 31st.
    let o3 = Order::new("A0010000001", 3, "600519", Side::Buy, 100, 20261030);
    assert_eq!(
        send(&mut e, &o3.fill(2, 100, "10.00", 100), 3),
        IngestOutcome::Recomputed
    );
    assert_eq!(PositionMetrics::get(&rig.metrics.late_fills), 1);
    assert_eq!(PositionMetrics::get(&rig.metrics.late_fills_recomputed), 1);
    let b = e.ledger().book(&key("A0010000001", Market::CnA, "600519")).unwrap();
    assert_eq!((b.q_open, b.qty(), b.carry_qty), (1100, 700, 700));
    // Four days back is beyond keep_fill_days (2).
    let o4 = Order::new("A0010000001", 4, "600519", Side::Buy, 100, 20261027);
    assert_eq!(send(&mut e, &o4.fill(1, 100, "10.00", 100), 4), IngestOutcome::Late);
    assert_eq!(rig.dead_letters(), vec!["late_fill_expired"]);
    assert_eq!(PositionMetrics::get(&rig.metrics.late_fills_expired), 1);
    // The late report is still known: its resend is a duplicate.
    assert_eq!(
        send(&mut e, &o3.fill(2, 100, "10.00", 100), 3),
        IngestOutcome::Duplicate
    );
}

#[test]
fn order_events_update_current_and_kept_orders() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    let o = Order::new("A0010000001", 7, "EURUSD", Side::Buy, 100_000, 20261030);
    assert_eq!(send(&mut e, &o.new_ack(1), 1), IngestOutcome::OrderEvent);
    assert_eq!(
        send(&mut e, &o.fill(2, 40_000, "1.08345", 40_000), 2),
        IngestOutcome::Filled
    );
    let ok = kunlun_common::position::OrderKey::new(20261030, 7);
    assert_eq!(e.ledger().order(&ok).unwrap().status, OrdStatus::PartiallyFilled);
    // The FX day ends; the cancel of the remainder comes dated the next day.
    rig.clock.set("2026-10-30T21:01:00Z");
    e.check_days();
    let next = Order {
        day: 20261031,
        ..o.clone()
    };
    assert_eq!(send(&mut e, &next.cancel(1, 40_000), 3), IngestOutcome::OrderEvent);
    let kept = &e.archive()[&Market::Fx][&20261030][0];
    assert_eq!(
        (kept.status, kept.cum_qty, kept.fill_qty),
        (OrdStatus::Canceled, 40_000, 40_000)
    );
    assert!(
        e.ledger().orders().next().is_none(),
        "no stray order row on the new day"
    );
    let before = state(&e);
    let archive = e.archive().clone();
    drop(e);
    let (e, _) = rig.open();
    assert_eq!(state(&e), before);
    assert_eq!(e.archive(), &archive);
}

#[test]
fn fx_fill_report_marks_follow_fx_fills_only_and_survive_recovery() {
    use kunlun_common::position::admin::{CashQuery, PnlQuery, PositionFilter};
    use kunlun_common::position::{FundScope, PnlLevel, PositionAdminQuery};
    use kunlun_position::query::system::answer;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    // FX reports and A-share reports travel on different reply lines (the upper 32 bits).
    let (fx_line, cna_line) = (7u64 << 32, 9u64 << 32);
    let at = |e: &mut Engine, out: &kunlun_common::engine::EngineOutput, reply_seq: u64, msg_seq: u64| {
        e.ingest(
            decode::decode(
                frame(out, reply_seq, msg_seq, false),
                &DecodeCtx::default(),
                FillSource::Live,
            )
            .unwrap(),
        )
    };
    let (a1, a2) = (fa("A0010000001"), fa("A0010000002"));
    let eur = Order::new("A0010000001", 7, "EURUSD", Side::Buy, 100_000, 20261030);
    let jpy = Order::new("A0010000002", 8, "USDJPY", Side::Sell, 50_000, 20261030);
    let moutai = Order::new("A0010000001", 9, "600519", Side::Buy, 100, 20261030);
    assert_eq!(at(&mut e, &eur.new_ack(1), fx_line + 1, 1), IngestOutcome::OrderEvent);
    assert_eq!(e.fx_fill_seq(&a1), None, "an order event is no fill");
    assert_eq!(
        at(&mut e, &eur.fill(2, 40_000, "1.08345", 40_000), fx_line + 2, 2),
        IngestOutcome::Filled
    );
    assert_eq!(at(&mut e, &jpy.new_ack(3), fx_line + 3, 3), IngestOutcome::OrderEvent);
    assert_eq!(
        at(&mut e, &jpy.fill(4, 50_000, "150.125", 50_000), fx_line + 4, 4),
        IngestOutcome::Filled
    );
    assert_eq!(
        at(&mut e, &moutai.new_ack(5), cna_line + 50, 5),
        IngestOutcome::OrderEvent
    );
    assert_eq!(
        at(&mut e, &moutai.fill(6, 100, "1500.00", 100), cna_line + 51, 6),
        IngestOutcome::Filled
    );
    assert_eq!(
        e.fx_fill_seq(&a1),
        Some(fx_line + 2),
        "the A-share fill of the account does not move its FX mark"
    );
    assert_eq!(
        at(&mut e, &eur.fill(7, 10_000, "1.08350", 50_000), fx_line + 9, 7),
        IngestOutcome::Filled
    );
    assert_eq!(
        at(&mut e, &eur.cancel(8, 50_000), fx_line + 20, 8),
        IngestOutcome::OrderEvent
    );
    // A repeated fill is a duplicate whatever its reply_seq.
    assert_eq!(
        at(&mut e, &eur.fill(7, 10_000, "1.08350", 50_000), fx_line + 30, 7),
        IngestOutcome::Duplicate
    );
    let marks = |e: &Engine| {
        (
            e.fx_fill_seq(&a1),
            e.fx_fill_seq(&a2),
            e.fx_fill_seq(&fa("B0020000003")),
        )
    };
    assert_eq!(marks(&e), (Some(fx_line + 9), Some(fx_line + 4), None));

    // K27 answers carry the marks of the accounts of their rows, the full u64 values.
    let cash = answer(
        &e,
        &PositionAdminQuery::Cash(CashQuery {
            request_id: 1,
            funds: FundScope::All,
            account: None,
            ccy: None,
        }),
    );
    assert_eq!(
        cash.reply_seq_hwm,
        std::collections::BTreeMap::from([(a1, fx_line + 9), (a2, fx_line + 4)])
    );
    let one = PositionFilter {
        account: Some(a2),
        ..PositionFilter::default()
    };
    let syms = answer(
        &e,
        &PositionAdminQuery::Pnl(PnlQuery {
            request_id: 2,
            level: PnlLevel::Symbol,
            funds: FundScope::Only(vec!["A001".into()]),
            filter: one,
        }),
    );
    assert_eq!(
        (syms.reply_seq_hwm(&a2), syms.reply_seq_hwm(&a1)),
        (Some(fx_line + 4), None)
    );
    let cna_only = PositionFilter {
        market: Some(Market::CnA),
        ..PositionFilter::default()
    };
    let syms = answer(
        &e,
        &PositionAdminQuery::Pnl(PnlQuery {
            request_id: 3,
            level: PnlLevel::Symbol,
            funds: FundScope::All,
            filter: cna_only,
        }),
    );
    assert_eq!(
        syms.reply_seq_hwm(&a1),
        Some(fx_line + 9),
        "an account of the rows has its FX mark whatever market its rows are"
    );
    let totals = answer(
        &e,
        &PositionAdminQuery::Pnl(PnlQuery {
            request_id: 4,
            level: PnlLevel::Fund,
            funds: FundScope::All,
            filter: PositionFilter::default(),
        }),
    );
    assert!(totals.reply_seq_hwm.is_empty(), "fund rows name no account");

    // The WAL alone, then a snapshot, rebuild the marks.
    drop(e);
    let (e, _) = rig.open();
    assert_eq!(marks(&e), (Some(fx_line + 9), Some(fx_line + 4), None));
    assert!(e.write_snapshot("test"));
    drop(e);
    let (e, _) = rig.open();
    assert_eq!(marks(&e), (Some(fx_line + 9), Some(fx_line + 4), None));
}

#[test]
fn opening_lots_are_imported_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    let file = dir.path().join("opening.toml");
    std::fs::write(
        &file,
        "[[lot]]\nfull_account = \"A0010000001\"\nmarket = \"cna\"\nsymbol = \"600519\"\nopen_day = 20261029\nqty = 1000\npx = \"100.00\"\nfee = \"100\"\n"
    ).unwrap();
    rig.cfg.opening.file = file.clone();
    let (mut e, _) = rig.open();
    assert_eq!(e.import_opening(&file).unwrap(), 1);
    let k = key("A0010000001", Market::CnA, "600519");
    let b = e.ledger().book(&k).unwrap();
    assert_eq!(
        (b.q_open, b.carry_qty, b.cost_open),
        (1000, 1000, Amount::from_units(100_100))
    );
    let mk = e.mark_view();
    assert_eq!(mk.mark(&k.sym).unwrap().kind, kunlun_common::position::MarkKind::Seed);
    assert!(e.verify());
    drop(e);
    let (mut e, _) = rig.open();
    assert_eq!(
        e.import_opening(&file).unwrap(),
        0,
        "the same content is not imported twice"
    );
    assert_eq!(e.ledger().book(&k).unwrap().qty(), 1000);
    // A sale against the opening lot reduces the carry row.
    let o = Order::new("A0010000001", 1, "600519", Side::Sell, 400, 20261030);
    assert_eq!(send(&mut e, &o.fill(1, 400, "110.00", 400), 1), IngestOutcome::Filled);
    let rows = e.ledger().order_rows(&k, &e.mark_view());
    assert_eq!(rows.len(), 2);
    assert_eq!(e.ledger().book(&k).unwrap().carry_qty, 600);
    let f = e.ledger().symbol_figures(&k, &e.mark_view()).unwrap();
    // 400 × 110 − (40,000 + 40) − 44 = 3,916.
    assert_eq!(f.realized, Amount::from_units(3916));
}

fn change(
    symbol: &str,
    action: TargetAction,
    side: Option<Side>,
    amount_minor: u64,
    base_rev: u32,
    request_id: u32,
) -> PositionTarget {
    PositionTarget {
        session_id: 7_340_032_000_001,
        set: TargetSet {
            full_account: fa("A0010000001"),
            request_id,
            market: Market::CnA,
            symbol: symbol.into(),
            action,
            side,
            amount_minor,
            base_rev,
            note: String::new(),
        },
    }
}

fn set(symbol: &str, side: Side, amount_minor: u64, base_rev: u32, request_id: u32) -> PositionTarget {
    change(
        symbol,
        TargetAction::Set,
        Some(side),
        amount_minor,
        base_rev,
        request_id,
    )
}

fn clear(symbol: &str, base_rev: u32, request_id: u32) -> PositionTarget {
    change(symbol, TargetAction::Clear, None, 0, base_rev, request_id)
}

fn one_row(a: &QueryResponse) -> TargetSnapshot {
    match &a.body {
        QueryBody::Targets(rows) if rows.len() == 1 => rows[0].clone(),
        other => panic!("not one target row: {other:?}"),
    }
}

fn target_records(e: &Engine) -> Vec<kunlun_position::store::wal::TargetRec> {
    common::wal_records(&e.settings().data_dir)
        .into_iter()
        .filter_map(|r| match r {
            WalRecord::Target(t) => Some(*t),
            _ => None,
        })
        .collect()
}

fn targets_rig(dir: &std::path::Path) -> Rig {
    let mut rig = Rig::new(dir);
    rig.cfg.targets.enabled = true;
    // Every daily WAL directory stays, so the records of a whole week can be read back.
    rig.cfg.position.keep_wal_days = 30;
    rig
}

/// Buy and sell totals of `day`.
fn legs(day: u32, buy_qty: i64, buy_amt: i64, sell_qty: i64, sell_amt: i64) -> TargetLegs {
    TargetLegs {
        day,
        buy_qty,
        buy_amt: Amount::from_units(buy_amt),
        sell_qty,
        sell_amt: Amount::from_units(sell_amt),
    }
}

/// The target records of `action`.
fn records_of(e: &Engine, action: TargetChange) -> Vec<TargetRec> {
    target_records(e).into_iter().filter(|t| t.action == action).collect()
}

#[test]
fn targets_are_rebuilt_from_the_wal_and_from_a_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let rig = targets_rig(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    // T0 is Friday 2026-10-30 11:00 Shanghai: targets of today.
    let a = e.apply_target(&set("600519", Side::Buy, 300_000_000, 0, 1));
    assert_eq!((a.request_id, a.status), (1, 0));
    let r = one_row(&a);
    assert_eq!(
        (r.trading_day, r.rev, r.side, r.amount),
        (20261030, 1, Some(Side::Buy), Amount::from_units(3_000_000))
    );
    // Example 4: bought 2,000 at 100 and 1,000 at 106, sold 1,000 at 110.
    assert_eq!(
        (r.legs_day, r.day_buy_qty, r.day_buy_amt, r.day_sell_qty, r.day_sell_amt),
        (
            20261030,
            3000,
            Amount::from_units(306_000),
            1000,
            Amount::from_units(110_000)
        )
    );
    assert_eq!(e.apply_target(&set("000001", Side::Sell, 5_000_000, 0, 2)).status, 0);
    assert_eq!(e.apply_target(&clear("000001", 1, 3)).status, 0);
    // A resend writes nothing.
    let records = e.wal().records();
    assert_eq!(
        one_row(&e.apply_target(&set("600519", Side::Buy, 300_000_000, 0, 1))).rev,
        1
    );
    assert_eq!(e.wal().records(), records);
    let recs = target_records(&e);
    assert_eq!(
        recs.iter()
            .map(|t| (t.symbol.as_str(), t.action, t.rev, t.base_rev))
            .collect::<Vec<_>>(),
        [
            ("600519", TargetChange::Set, 1, 0),
            ("000001", TargetChange::Set, 1, 0),
            ("000001", TargetChange::Clear, 2, 1),
        ]
    );
    assert_eq!(
        (recs[2].prev_side, recs[2].prev_amount, recs[2].day),
        (Some(Side::Sell), Some(Amount::from_units(50_000)), 20261030)
    );
    assert_eq!((recs[0].session_id, recs[0].request_id), (7_340_032_000_001, 1));
    let book = e.targets().clone();
    let rows = e.target_rows(&fa("A0010000001"));
    assert_eq!(
        rows.iter()
            .map(|r| (r.symbol.as_str(), r.rev, r.side))
            .collect::<Vec<_>>(),
        [("600519", 1, Some(Side::Buy))],
        "a cleared symbol without a position has no row"
    );
    assert_eq!(PositionMetrics::get(&rig.metrics.targets_active), 1);
    drop(e);

    // The WAL alone.
    let (mut e, report) = rig.open();
    assert_eq!((report.snapshot_day, report.replay_errors), (None, 0));
    assert_eq!(e.targets(), &book);
    assert_eq!(e.target_rows(&fa("A0010000001")), rows);

    // A snapshot, and a change after it replayed on top.
    assert!(e.write_snapshot("test"));
    assert_eq!(e.snapshot().targets, book.dto());
    let a = e.apply_target(&set("600519", Side::Sell, 100_000_000, 1, 4));
    assert_eq!(
        (a.status, one_row(&a).rev, one_row(&a).prev_side),
        (0, 2, Some(Side::Buy))
    );
    let book = e.targets().clone();
    drop(e);
    let (mut e, report) = rig.open();
    assert_eq!(
        (report.snapshot_day, report.replayed, report.replay_errors),
        (Some(20261030), 1, 0)
    );
    assert_eq!(e.targets(), &book);
    // After the restart the same change is still a replay, and an old version a conflict with the
    // current row.
    let records = e.wal().records();
    assert_eq!(
        (
            e.apply_target(&set("600519", Side::Sell, 100_000_000, 1, 4)).status,
            e.wal().records()
        ),
        (0, records)
    );
    let a = e.apply_target(&set("600519", Side::Buy, 1, 0, 5));
    assert_eq!(a.status, RejectCode::TargetConflict.as_u16());
    assert_eq!(
        (one_row(&a).rev, one_row(&a).side, one_row(&a).amount),
        (2, Some(Side::Sell), Amount::from_units(1_000_000))
    );
    assert_eq!(e.targets(), &book);
}

#[test]
fn target_versions_keep_rising_across_trading_days() {
    let dir = tempfile::tempdir().unwrap();
    let rig = targets_rig(dir.path());
    let (mut e, _) = rig.open();
    assert_eq!(
        one_row(&e.apply_target(&set("000001", Side::Buy, 100, 0, 1))).trading_day,
        20261030
    );
    // After the close: Monday the 2nd.
    rig.clock.set("2026-10-30T07:30:00Z");
    let r = one_row(&e.apply_target(&set("600000", Side::Buy, 100, 0, 2)));
    assert_eq!((r.trading_day, r.legs_day), (20261102, 0));
    // Saturday: Friday's target ended (version 2), Monday's stays.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    let rows = e.target_rows(&fa("A0010000001"));
    assert_eq!(
        rows.iter()
            .map(|r| (r.symbol.as_str(), r.trading_day))
            .collect::<Vec<_>>(),
        [("600000", 20261102)]
    );
    // The old key keeps its version: base_rev 0 or 2 sets it again as version 3; 1 is gone.
    assert_eq!(
        e.apply_target(&set("000001", Side::Sell, 200, 1, 3)).status,
        RejectCode::TargetConflict.as_u16()
    );
    let r = one_row(&e.apply_target(&set("000001", Side::Sell, 200, 2, 5)));
    assert_eq!((r.rev, r.trading_day, r.prev_side), (3, 20261102, None));
    assert_eq!(
        e.apply_target(&clear("000001", 2, 4)).status,
        RejectCode::TargetConflict.as_u16()
    );
    let book = e.targets().clone();
    drop(e);
    // Replay rebuilds the same book whatever the clock says now: the target days are in the records.
    rig.clock.set("2026-11-02T03:00:00Z");
    let (e, report) = rig.open();
    assert_eq!(report.replay_errors, 0);
    assert_eq!(e.targets(), &book);
    assert_eq!(e.ledger().day(Market::CnA), Some(20261102));
    assert_eq!(
        e.target_rows(&fa("A0010000001")).len(),
        2,
        "Monday's targets of 000001 and 600000"
    );
}

#[test]
fn the_rollover_ends_the_targets_of_earlier_days_with_their_totals() {
    let dir = tempfile::tempdir().unwrap();
    let rig = targets_rig(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    // Friday 11:00: a target of today. Friday 16:00: one set for Monday.
    assert_eq!(e.apply_target(&set("600519", Side::Buy, 300_000_000, 0, 1)).status, 0);
    rig.clock.set("2026-10-30T08:00:00Z");
    let r = one_row(&e.apply_target(&set("000001", Side::Sell, 5_000_000, 0, 2)));
    assert_eq!(
        (r.trading_day, r.legs_day),
        (20261102, 0),
        "set on Friday evening, it belongs to Monday"
    );

    // Saturday 00:10: Friday's target ends with Friday's totals, taken before the books rolled.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    let expired = records_of(&e, TargetChange::Expire);
    assert_eq!(expired.len(), 1);
    let x = &expired[0];
    assert_eq!(
        (x.symbol.as_str(), x.rev, x.base_rev, x.revision, x.day),
        ("600519", 2, 1, 0, 20261030)
    );
    assert_eq!(
        (x.source, x.session_id, x.request_id, x.side, x.amount),
        (TargetSource::Rollover, 0, 0, None, None)
    );
    assert_eq!(
        (x.prev_side, x.prev_amount),
        (Some(Side::Buy), Some(Amount::from_units(3_000_000)))
    );
    // Example 4 for A0010000001: bought 2,000 at 100 and 1,000 at 106, sold 1,000 at 110.
    assert_eq!(x.legs, Some(legs(20261030, 3000, 306_000, 1000, 110_000)));
    // The expiry comes after the Rollover record it belongs to.
    let all = common::wal_records(&e.settings().data_dir);
    let roll = all
        .iter()
        .position(|r| matches!(r, WalRecord::Rollover(x) if x.market == Market::CnA && x.to_day == 20261031))
        .unwrap();
    let exp = all
        .iter()
        .position(|r| matches!(r, WalRecord::Target(t) if t.action == TargetChange::Expire))
        .unwrap();
    assert!(roll < exp, "Rollover at {roll}, expire at {exp}");
    assert_eq!(
        (
            PositionMetrics::get(&rig.metrics.target_expires),
            PositionMetrics::get(&rig.metrics.targets_active)
        ),
        (1, 1)
    );
    let k = TargetKey::new(fa("A0010000001"), Market::CnA, "600519");
    let st = e.targets().get(&k).unwrap();
    assert_eq!(
        (st.rev, st.active.is_none(), st.last_expire.unwrap().legs),
        (2, true, x.legs)
    );
    // Monday's target is still there; the row of 600519 shows the expiry as its last change.
    let rows = e.target_rows(&fa("A0010000001"));
    assert_eq!(
        rows.iter()
            .map(|r| (r.symbol.as_str(), r.rev, r.side, r.trading_day))
            .collect::<Vec<_>>(),
        [("000001", 1, Some(Side::Sell), 20261102), ("600519", 2, None, 20261031),]
    );
    assert_eq!(rows[1].source, TargetSource::Rollover);

    // Sunday's and Monday's rollovers keep Monday's target.
    rig.clock.set("2026-10-31T16:10:00Z");
    e.check_days();
    rig.clock.set("2026-11-01T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261102));
    assert_eq!(records_of(&e, TargetChange::Expire).len(), 1);
    assert_eq!(
        one_row(&e.apply_target(&set("000001", Side::Sell, 5_000_000, 0, 2))).legs_day,
        20261102,
        "in force on its day"
    );
    // Monday's rollover ends it with Monday's totals: nothing traded.
    rig.clock.set("2026-11-02T16:10:00Z");
    e.check_days();
    let expired = records_of(&e, TargetChange::Expire);
    assert_eq!(
        expired
            .iter()
            .map(|t| (t.symbol.as_str(), t.rev, t.day, t.legs))
            .collect::<Vec<_>>(),
        [
            (
                "600519",
                2,
                20261030,
                Some(legs(20261030, 3000, 306_000, 1000, 110_000))
            ),
            ("000001", 2, 20261102, Some(legs(20261102, 0, 0, 0, 0))),
        ]
    );
    assert_eq!(PositionMetrics::get(&rig.metrics.targets_active), 0);
    let book = e.targets().clone();
    let records = target_records(&e).len();
    drop(e);

    // Replay: the Rollover records end nothing, the expire records do; nothing is written again.
    let (e, report) = rig.open();
    assert_eq!((report.replay_errors, report.targets_restored), (0, 0));
    assert_eq!(e.targets(), &book);
    assert_eq!(target_records(&e).len(), records);
}

#[test]
fn a_target_of_a_day_the_service_was_down_through_ends_without_totals() {
    let dir = tempfile::tempdir().unwrap();
    let rig = targets_rig(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    // Friday 16:00: a target for Monday; the service then stays down until Tuesday.
    rig.clock.set("2026-10-30T08:00:00Z");
    assert_eq!(
        one_row(&e.apply_target(&set("600519", Side::Sell, 100_000_000, 0, 1))).trading_day,
        20261102
    );
    drop(e);
    rig.clock.set("2026-11-03T02:00:00Z");
    let (e, report) = rig.open();
    assert_eq!(report.targets_restored, 0, "the rollover on the clock ends it");
    assert_eq!(e.ledger().day(Market::CnA), Some(20261103));
    let expired = records_of(&e, TargetChange::Expire);
    assert_eq!(
        expired.iter().map(|t| (t.rev, t.day, t.legs)).collect::<Vec<_>>(),
        [(2, 20261102, Some(legs(20261102, 0, 0, 0, 0)))]
    );
}

#[test]
fn late_fills_revise_the_totals_of_an_expired_target() {
    let dir = tempfile::tempdir().unwrap();
    let rig = targets_rig(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    assert_eq!(e.apply_target(&set("600519", Side::Buy, 300_000_000, 0, 1)).status, 0);
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    assert_eq!(records_of(&e, TargetChange::Expire).len(), 1);
    let k = TargetKey::new(fa("A0010000001"), Market::CnA, "600519");

    // A late fill of Friday: 100 more bought at 107. One revise: the version of the expiry,
    // revision 1, the new totals; the version and the (absent) active target do not move.
    let late = Order::new("A0010000001", 9020, "600519", Side::Buy, 100, 20261030);
    assert_eq!(
        send(&mut e, &late.fill(11, 100, "107.00", 100), 11),
        IngestOutcome::Recomputed
    );
    let revised = records_of(&e, TargetChange::Revise);
    assert_eq!(revised.len(), 1);
    let r = &revised[0];
    assert_eq!(
        (r.rev, r.revision, r.base_rev, r.day, r.source),
        (2, 1, 1, 20261030, TargetSource::Rollover)
    );
    assert_eq!(
        (r.prev_side, r.prev_amount, r.side, r.amount),
        (Some(Side::Buy), Some(Amount::from_units(3_000_000)), None, None)
    );
    assert_eq!(r.legs, Some(legs(20261030, 3100, 316_700, 1000, 110_000)));
    let st = e.targets().get(&k).unwrap();
    assert_eq!(
        (st.rev, st.active.is_none(), st.last.as_ref().unwrap().action),
        (2, true, TargetChange::Expire)
    );
    assert_eq!(
        (st.last_expire.unwrap().revision, st.last_expire.unwrap().legs),
        (1, r.legs)
    );
    // A second late fill: revision 2.
    let late = Order::new("A0010000001", 9021, "600519", Side::Sell, 100, 20261030);
    assert_eq!(
        send(&mut e, &late.fill(12, 100, "110.00", 100), 12),
        IngestOutcome::Recomputed
    );
    let revised = records_of(&e, TargetChange::Revise);
    assert_eq!(
        revised.iter().map(|t| (t.revision, t.legs)).collect::<Vec<_>>(),
        [
            (1, Some(legs(20261030, 3100, 316_700, 1000, 110_000))),
            (2, Some(legs(20261030, 3100, 316_700, 1100, 121_000))),
        ]
    );
    assert_eq!(PositionMetrics::get(&rig.metrics.target_revisions), 2);
    // A late fill of another account revises nothing of this one (it has no target).
    let other = Order::new("A0010000002", 9022, "600519", Side::Buy, 100, 20261030);
    assert_eq!(
        send(&mut e, &other.fill(13, 100, "107.00", 100), 13),
        IngestOutcome::Recomputed
    );
    // A corrected close revises the end of day, never the totals.
    let close = QuoteSnapshot {
        market: 2,
        symbol: "600519".into(),
        trading_day: 20261030,
        close: Some("111.00".into()),
        ts_us: 1,
        status: QuoteStatus::Normal,
        ..QuoteSnapshot::default()
    };
    e.apply_quotes(QuoteUpdate {
        quotes: vec![close],
        ..QuoteUpdate::default()
    });
    assert_eq!(PositionMetrics::get(&rig.metrics.remarks), 1);
    assert_eq!(records_of(&e, TargetChange::Revise).len(), 2);
    let book = e.targets().clone();
    drop(e);

    // Replay applies the revisions as recorded and writes none.
    let (e, report) = rig.open();
    assert_eq!((report.replay_errors, report.targets_restored), (0, 0));
    assert_eq!(e.targets(), &book);
    assert_eq!(records_of(&e, TargetChange::Revise).len(), 2);
}

#[test]
fn a_crash_between_the_rollover_and_its_expiries_is_repaired_at_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let rig = targets_rig(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    assert_eq!(e.apply_target(&set("600519", Side::Buy, 300_000_000, 0, 1)).status, 0);
    // The Rollover record to Saturday is on disk, its expiry is not.
    let roll = RolloverRec {
        market: Market::CnA,
        from_day: Some(20261030),
        to_day: 20261031,
        closes: Vec::new(),
        extremes: Vec::new(),
        ts_us: 1,
    };
    e.wal().append(&WalRecord::Rollover(roll), 1).unwrap();
    drop(e);
    // Replaying the Rollover ends nothing; recovery then writes the expiry, with Friday's totals
    // from the books kept for late fills.
    let (e, report) = rig.open();
    assert_eq!((report.replay_errors, report.targets_restored), (0, 1));
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    let expired = records_of(&e, TargetChange::Expire);
    assert_eq!(
        expired
            .iter()
            .map(|t| (t.symbol.as_str(), t.rev, t.day, t.legs))
            .collect::<Vec<_>>(),
        [(
            "600519",
            2,
            20261030,
            Some(legs(20261030, 3000, 306_000, 1000, 110_000))
        )]
    );
    let book = e.targets().clone();
    drop(e);
    let (e, report) = rig.open();
    assert_eq!((report.targets_restored, e.targets()), (0, &book));
}

/// The drawdown of every track and the windows of every account, fund, and the total.
fn drawdown_state(e: &Engine) -> (Vec<(PositionKey, DrawdownTrack)>, NodeWindows) {
    (
        e.ledger().books().map(|(k, _, b)| (k, b.dd)).collect(),
        e.ledger().node_windows().clone(),
    )
}

#[test]
fn every_close_is_a_point_of_the_windows_and_a_weekend_moves_none() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    let k = key("A0010000001", Market::CnA, "600519");
    let a = fa("A0010000001");
    // Before the first close the rounds opened by the fills have their windows (from S = 0), the
    // accounts, funds, and total none.
    assert_eq!(
        e.ledger().book(&k).unwrap().dd.window,
        Some(DrawdownWindow::start(20261030, Amount::ZERO))
    );
    assert!(e.ledger().node_windows().is_empty());
    // Friday's close (the last trade, 109.00): A0010000001 holds 2,000 at a cost of 206,206
    // with 9,790 realized, S = 21,584; B0020000003 is short 500 from 109.00 with a fee of 54.50.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    let w = e.ledger().book(&k).unwrap().dd.window.unwrap();
    assert_eq!(
        (w.since_day, w.base, w.peak, w.mdd),
        (20261030, Amount::ZERO, Amount::from_units(21_584), Amount::ZERO)
    );
    assert_eq!(
        e.ledger().account_window(&a, Market::CnA, Ccy::CNY),
        Some(&DrawdownWindow::start(20261030, Amount::from_units(21_584)))
    );
    let short = e
        .ledger()
        .book(&key("B0020000003", Market::CnA, "600519"))
        .unwrap()
        .dd
        .window
        .unwrap();
    assert_eq!((short.peak, short.mdd), (Amount::ZERO, "54.5".parse().unwrap()));
    assert!(e.verify());

    // T15: Saturday and Sunday roll with the same close; no window moves.
    let friday = drawdown_state(&e);
    rig.clock.set("2026-10-31T16:10:00Z");
    e.check_days();
    rig.clock.set("2026-11-01T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261102));
    assert_eq!(drawdown_state(&e), friday);
    assert_eq!(e.ledger().kept_days(Market::CnA), vec![20261031, 20261101]);

    // The rollovers replayed from the WAL alone (every snapshot removed) give the same windows
    // as the live rollovers, to the last unit.
    let before = state(&e);
    drop(e);
    for d in store::day_dirs(&rig.cfg.position.data_dir) {
        let _ = std::fs::remove_file(snapshot::path(&store::day_dir(&rig.cfg.position.data_dir, d)));
    }
    let (e, report) = rig.open();
    assert_eq!((report.snapshot_day, report.replay_errors), (None, 0));
    assert_eq!(state(&e), before);
    assert_eq!(drawdown_state(&e), friday);
}

/// The drawdown fields of an admin or end-of-day row: the window, the capital, the round that
/// ended; `None` for `null`.
fn row_drawdown(row: &serde_json::Value) -> (Option<DrawdownWindow>, Option<Amount>, Option<DrawdownEnded>) {
    let amt = |k: &str| row[k].as_str().map(|s| s.parse::<Amount>().unwrap());
    let window = row["dd_since_day"].as_u64().map(|d| DrawdownWindow {
        since_day: d as u32,
        base: amt("dd_base").unwrap(),
        peak: amt("dd_peak").unwrap(),
        mdd: amt("mdd").unwrap(),
    });
    let ended = amt("ended_mdd").map(|mdd| DrawdownEnded {
        mdd,
        pnl: amt("ended_round_pnl").unwrap(),
    });
    (window, amt("mdd_capital"), ended)
}

/// The rows of every PnL level but `order` of `/admin/pnl`.
fn admin_rows(e: &Engine) -> Vec<serde_json::Value> {
    use kunlun_common::position::PnlLevel;
    use kunlun_position::query::views::{self, PnlFilter};
    [PnlLevel::Total, PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol]
        .iter()
        .flat_map(|l| {
            views::pnl(e, *l, &PnlFilter::default())["rows"]
                .as_array()
                .unwrap()
                .clone()
        })
        .collect()
}

/// The client answers of `account`: positions with their drawdowns (kind 5 argument 3, body kind
/// 12) and account PnL with its windows (kind 6 argument 1, body kind 13).
fn drawdown_answers(e: &Engine, account: &str) -> (Vec<PositionDrawdown>, Vec<PnlDrawdown>) {
    use kunlun_common::wire::client::{Query, QueryKind};
    use kunlun_position::query::client::answer;
    let ask = |kind| {
        answer(
            e,
            &Query {
                full_account: fa(account),
                request_id: 5,
                kind,
            },
        )
    };
    let positions = ask(QueryKind::PositionsDrawdown)
        .into_iter()
        .flat_map(|p| match p.body {
            QueryBody::PositionsDrawdown(v) => v,
            other => panic!("not body kind 12: {other:?}"),
        })
        .collect();
    let pnl = ask(QueryKind::AccountPnlDrawdown)
        .into_iter()
        .flat_map(|p| match p.body {
            QueryBody::PnlDrawdown(v) => v,
            other => panic!("not body kind 13: {other:?}"),
        })
        .collect();
    (positions, pnl)
}

#[test]
fn the_drawdown_reaches_the_answers_the_rows_and_the_end_of_day_export() {
    use kunlun_common::position::admin::{PnlQuery, PositionFilter};
    use kunlun_common::position::{FundScope, PnlLevel, PositionAdminQuery};
    use kunlun_position::export::batch::eod_records;
    use kunlun_position::query::client::{positions_costs, positions_drawdown};
    use kunlun_position::query::system;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    let mut reports = example_4_reports();
    // A0010000002 sells its 1,000 at 111 (fee 111): back at zero with 111,000 − 111 − 107,107.
    let o9 = Order::new("A0010000002", 9009, "600519", Side::Sell, 1000, 20261030);
    reports.extend([o9.new_ack(11), o9.fill(12, 1000, "111.00", 1000)]);
    for (i, out) in reports.iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    let u = |n: i64| Amount::from_units(n);
    let a = |s: &str| s.parse::<Amount>().unwrap();
    let (k2, k3) = (
        key("A0010000002", Market::CnA, "600519"),
        key("B0020000003", Market::CnA, "600519"),
    );
    let day = 20261030;

    // At the last trade, 111: A0010000001 holds 2,000 at a cost of 206,206 with 9,790 realized
    // (S = 25,584); B0020000003 is short 500 from 109 with a fee of 54.50 (S = −1,054.50). Their
    // rounds started at S = 0 today; the accounts, funds, and the total have no window before
    // their first close. Every account has a cash record (its fills) without deposits.
    let (p1, pnl1) = drawdown_answers(&e, "A0010000001");
    assert_eq!(
        p1.iter().map(|p| p.drawdown).collect::<Vec<_>>(),
        vec![DrawdownTrack {
            window: Some(DrawdownWindow::start(day, Amount::ZERO)),
            ended: None
        }]
    );
    assert_eq!(
        p1.iter().map(|p| p.clone().into_parts().0).collect::<Vec<_>>(),
        positions_costs(&e, &fa("A0010000001")),
        "the rest of the row is argument 2's"
    );
    assert_eq!((pnl1.len(), pnl1[0].drawdown), (1, None));
    let (p2, _) = drawdown_answers(&e, "A0010000002");
    assert_eq!(
        p2[0].drawdown,
        DrawdownTrack {
            window: None,
            ended: Some(DrawdownEnded {
                mdd: Amount::ZERO,
                pnl: u(3_782)
            })
        }
    );
    let rows = admin_rows(&e);
    let row = |rows: &[serde_json::Value], node: &str| {
        rows.iter()
            .find(|r| r["node_key"] == node)
            .cloned()
            .unwrap_or_else(|| panic!("no row {node}"))
    };
    let w = |base: Amount, peak: Amount, mdd: Amount| {
        Some(DrawdownWindow {
            since_day: day,
            base,
            peak,
            mdd,
        })
    };
    assert_eq!(
        row_drawdown(&row(&rows, "S|A0010000001|600519|0")),
        (w(Amount::ZERO, u(25_584), Amount::ZERO), Some(Amount::ZERO), None)
    );
    assert_eq!(
        row_drawdown(&row(&rows, "S|A0010000002|600519|0")),
        (
            None,
            Some(Amount::ZERO),
            Some(DrawdownEnded {
                mdd: Amount::ZERO,
                pnl: u(3_782)
            })
        )
    );
    assert_eq!(
        row_drawdown(&row(&rows, "S|B0020000003|600519|0")),
        (w(Amount::ZERO, Amount::ZERO, a("1054.5")), Some(Amount::ZERO), None)
    );
    for node in [
        "T",
        "F|A001",
        "F|B002",
        "A|A0010000001",
        "A|A0010000002",
        "A|B0020000003",
    ] {
        let r = row(&rows, node);
        assert_eq!(row_drawdown(&r), (None, None, None), "{node}");
        assert!(
            r.get("dd_since_day").is_some_and(serde_json::Value::is_null),
            "written as null: {r}"
        );
    }
    // Order rows carry no drawdown fields.
    let orders = kunlun_position::query::views::pnl(
        &e,
        PnlLevel::Order,
        &kunlun_position::query::views::PnlFilter::default(),
    );
    assert!(orders["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r.get("dd_since_day").is_none() && r.get("mdd").is_none()));

    // Friday's rollover at the last trade, 111.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    // The end of day: every row with the close applied, as the state after the rollover holds it;
    // the round that ended on the day is still on its row.
    let eod_day = eod::read_day(&rig.cfg.position.data_dir, Market::CnA, day)
        .unwrap()
        .unwrap();
    let eod_rows: Vec<serde_json::Value> = eod_day.rows.iter().filter(|r| r["kind"] == "pnl").cloned().collect();
    let node_of = |r: &serde_json::Value| -> Option<DrawdownWindow> {
        match r["level"].as_str().unwrap() {
            "total" => e.ledger().total_window(Market::CnA, Ccy::CNY).copied(),
            "fund" => {
                let b: [u8; 4] = r["fund"].as_str().unwrap().as_bytes().try_into().unwrap();
                e.ledger().fund_window(&b, Market::CnA, Ccy::CNY).copied()
            }
            "account" => e
                .ledger()
                .account_window(&fa(r["full_account"].as_str().unwrap()), Market::CnA, Ccy::CNY)
                .copied(),
            other => panic!("level {other}"),
        }
    };
    let mut checked = 0;
    for r in &eod_rows {
        match r["level"].as_str().unwrap() {
            "order" => assert!(r.get("dd_since_day").is_none(), "{r}"),
            "symbol" => {
                let k = PositionKey::new(
                    fa(r["full_account"].as_str().unwrap()),
                    SymbolKey::new(Market::CnA, r["symbol"].as_str().unwrap()),
                    TradeClass::Cash,
                );
                assert_eq!(row_drawdown(r).0, e.ledger().track_drawdown(&k).unwrap().window, "{r}");
                checked += 1;
            }
            _ => {
                assert_eq!(row_drawdown(r).0, node_of(r), "{r}");
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 9, "three symbols, three accounts, two funds, the total");
    let start = |s: Amount| Some(DrawdownWindow::start(day, s));
    assert_eq!(
        row_drawdown(&row(&eod_rows, "S|A0010000001|600519|0")).0,
        w(Amount::ZERO, u(25_584), Amount::ZERO)
    );
    assert_eq!(
        row_drawdown(&row(&eod_rows, "S|A0010000002|600519|0")),
        (
            None,
            Some(Amount::ZERO),
            Some(DrawdownEnded {
                mdd: Amount::ZERO,
                pnl: u(3_782)
            })
        )
    );
    assert_eq!(
        row_drawdown(&row(&eod_rows, "A|A0010000001")),
        (start(u(25_584)), Some(Amount::ZERO), None)
    );
    assert_eq!(row_drawdown(&row(&eod_rows, "F|A001")).0, start(u(29_366)));
    assert_eq!(row_drawdown(&row(&eod_rows, "T")).0, start(a("28311.5")));
    // The final K17 records carry the same drawdowns and pass the receiver's rules.
    let recs = eod_records(Market::CnA, day, &eod_day).unwrap();
    for r in &recs.pnl {
        r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
        let line = row(&eod_rows, &r.node_key);
        let want = match r.level {
            l if l == PnlLevel::Order.as_u8() => None,
            _ => {
                let (window, capital, ended) = row_drawdown(&line);
                kunlun_common::position::DrawdownRecord::of(window.as_ref(), capital, ended.as_ref())
            }
        };
        assert_eq!(r.drawdown, want, "{}", r.node_key);
    }
    assert_eq!(recs.pnl.iter().filter(|r| r.drawdown.is_some()).count(), 9);

    // The new day: the windows carried, the round that ended cleared; the account answers its
    // window.
    let (p1, pnl1) = drawdown_answers(&e, "A0010000001");
    assert_eq!(
        p1[0].drawdown,
        DrawdownTrack {
            window: w(Amount::ZERO, u(25_584), Amount::ZERO),
            ended: None
        }
    );
    assert_eq!(pnl1[0].drawdown, start(u(25_584)));
    assert_eq!(
        drawdown_answers(&e, "A0010000002").0[0].drawdown,
        DrawdownTrack::default(),
        "flat, no running round"
    );
    assert_eq!(
        drawdown_answers(&e, "B0020000003").0[0].drawdown.window,
        w(Amount::ZERO, Amount::ZERO, a("1054.5"))
    );
    // K27 rows are the admin rows, typed; the total of a limited scope has no window.
    let rows = admin_rows(&e);
    let k27 = |level, funds| {
        system::answer(
            &e,
            &PositionAdminQuery::Pnl(PnlQuery {
                request_id: 1,
                level,
                funds,
                filter: PositionFilter::default(),
            }),
        )
        .rows
    };
    for level in [PnlLevel::Total, PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol] {
        for r in k27(level, FundScope::All) {
            let (window, capital, ended) = row_drawdown(&row(&rows, &r.node_key));
            assert_eq!(
                (r.drawdown_window(), r.mdd_capital, r.ended_mdd, r.ended_round_pnl),
                (window, capital, ended.map(|x| x.mdd), ended.map(|x| x.pnl)),
                "{}",
                r.node_key
            );
            assert!(
                window.is_some() || r.node_key == "S|A0010000002|600519|0",
                "{}",
                r.node_key
            );
        }
    }
    let scoped = k27(PnlLevel::Total, FundScope::Only(vec!["A001".into()]));
    assert_eq!(
        (scoped.len(), scoped[0].drawdown_window(), scoped[0].mdd_capital),
        (1, None, None)
    );
    assert_eq!(
        k27(PnlLevel::Fund, FundScope::Only(vec!["A001".into()]))[0].drawdown_window(),
        start(u(29_366))
    );
    let shown = k27(PnlLevel::Account, FundScope::All)
        .iter()
        .find(|r| r.node_key == "A|A0010000001")
        .unwrap()
        .drawdown_shown()
        .unwrap();
    assert_eq!(
        (shown.mdd_bp, shown.recovery_centi),
        (None, 0),
        "no deposits: no percentage"
    );
    assert_eq!(
        e.ledger().book(&k3).unwrap().dd.window,
        w(Amount::ZERO, Amount::ZERO, a("1054.5"))
    );
    assert_eq!(e.ledger().book(&k2).unwrap().dd, DrawdownTrack::default());

    // A restart from the WAL: the same answers and rows.
    let before = (
        drawdown_answers(&e, "A0010000001"),
        drawdown_answers(&e, "B0020000003"),
        positions_drawdown(&e, &fa("A0010000002")),
        rows,
    );
    drop(e);
    let (e, report) = rig.open();
    assert_eq!(report.replay_errors, 0);
    let after = (
        drawdown_answers(&e, "A0010000001"),
        drawdown_answers(&e, "B0020000003"),
        positions_drawdown(&e, &fa("A0010000002")),
        admin_rows(&e),
    );
    assert_eq!(after, before);
}

#[test]
fn a_snapshot_without_drawdown_starts_the_windows_at_the_next_close() {
    // T14.
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    assert!(e.write_snapshot("test"));
    drop(e);
    // The snapshot as a service without drawdown state wrote it.
    let day_dir = store::day_dir(&rig.cfg.position.data_dir, 20261030);
    let mut v = serde_json::to_value(snapshot::read(&day_dir).unwrap().unwrap()).unwrap();
    for b in v["ledger"]["books"].as_array_mut().unwrap() {
        let m = b.as_object_mut().unwrap();
        for f in ["dd", "dd_open", "dd_start", "dd_steps"] {
            m.remove(f);
        }
    }
    v["ledger"].as_object_mut().unwrap().remove("node_dd");
    snapshot::write(&day_dir, &serde_json::from_value(v).unwrap()).unwrap();

    let (mut e, report) = rig.open();
    assert_eq!((report.snapshot_day, report.replayed), (Some(20261030), 0));
    // Held positions have no window until the next close.
    let k = key("A0010000001", Market::CnA, "600519");
    assert_eq!(e.ledger().book(&k).unwrap().dd, DrawdownTrack::default());
    assert!(e.verify());
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    let start = DrawdownWindow::start(20261030, Amount::from_units(21_584));
    assert_eq!(e.ledger().book(&k).unwrap().dd.window, Some(start));
    assert_eq!(
        e.ledger().account_window(&fa("A0010000001"), Market::CnA, Ccy::CNY),
        Some(&start)
    );
    assert!(e.verify());
}
