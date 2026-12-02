//! Max drawdown with the adverse extreme of every trading day: before the close point of a day
//! every window takes the P&L to date at the day's low (a long position) or high (a short one),
//! the sum of its tracks' for an account, a fund, and the total; the peak stays.
//!
//! The dev account A0010000004 gives the values of its three tracks and of the account, from its
//! end-of-day exports with the daily ranges of its symbols, and through a ledger that books its
//! fills day by day; days without ranges (the weekends) move nothing, and without any range the
//! values are those of the closes alone. On the engine the bars of the current day fold into the
//! client answers, the admin, K27, and K17 rows before the close; the rollover freezes the ranges
//! into its record and the end-of-day export; a replay of the WAL alone gives the state of the
//! live rollovers; a snapshot keeps the bars; and a late fill and a corrected close keep the
//! adverse points of their days.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{
    bp_pct_text, mdd_bp, Amount, Ccy, DrawdownTrack, DrawdownWindow, MarkPrice, PnlDrawdown, PnlLevel,
    PositionDrawdown, PositionKey, SymbolKey, TradeClass,
};
use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
use kunlun_common::wire::client::{Query, QueryBody, QueryKind};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome, RecoveryReport};
use kunlun_position::engine::backfill::{self, EodPoints};
use kunlun_position::engine::book::{Ledger, LedgerSettings, LedgerState};
use kunlun_position::engine::drawdown::{self, AtCloses, Closes, DayRange, DrawdownNode, Extremes, NodeWindows};
use kunlun_position::engine::mark::DayBar;
use kunlun_position::engine::FillSource;
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::query::views::{self, PnlFilter, ViewCtx};
use kunlun_position::quote::QuoteUpdate;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::dto::LedgerDto;
use kunlun_position::store::wal::WalRecord;
use kunlun_position::store::{self, eod, snapshot};
use serde_json::{json, Value};

use common::dev_a4::*;
use common::*;

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn w(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
    DrawdownWindow {
        since_day,
        base: a(base),
        peak: a(peak),
        mdd: a(mdd),
    }
}

fn cna(symbol: &str) -> SymbolKey {
    SymbolKey::new(Market::CnA, symbol)
}

fn key(account: &str, symbol: &str) -> PositionKey {
    PositionKey::new(fa(account), cna(symbol), TradeClass::Cash)
}

// ========== The dev account A0010000004 ==========

/// 601899 per trading day: the close, the adverse price (the day's low), and `S_adv`, the P&L to
/// date at it with the position of the close.
const ZIJIN_ADVERSE: [(u32, &str, &str, &str); 9] = [
    (20261112, "26.78", "26.70", "-6117.62"),
    (20261113, "26.38", "26.10", "-20481.07"),
    (20261116, "25.96", "25.58", "-46038.49"),
    (20261117, "25.99", "25.20", "-71982.42"),
    (20261118, "24.52", "24.22", "-204127.04"),
    (20261119, "23.88", "23.06", "-359335.04"),
    (20261120, "23.73", "22.56", "-426235.04"),
    (20261123, "24.26", "23.70", "-273703.04"),
    (20261124, "23.21", "23.05", "-365542.12"),
];

#[test]
fn the_end_of_day_history_with_its_ranges_gives_the_drawdowns_of_the_dev_account() {
    let dir = tempfile::tempdir().unwrap();
    let lines = eod_lines();
    let mut days: Vec<u32> = lines.iter().map(|l| l["d"].as_u64().unwrap() as u32).collect();
    days.dedup();
    for day in &days {
        eod::write_day(
            dir.path(),
            Market::CnA,
            *day,
            &eod_rows(&lines, *day),
            &json!({ "closes": [] }),
        )
        .unwrap();
    }
    let history: Vec<EodPoints> = eod::days(dir.path(), Market::CnA)
        .into_iter()
        .map(|d| {
            EodPoints::parse(
                Market::CnA,
                d,
                &eod::read_day(dir.path(), Market::CnA, d).unwrap().unwrap().rows,
            )
            .unwrap()
        })
        .collect();
    assert_eq!(history.len(), 20);
    let ranges = ranges();
    // The weekends have no range.
    for d in [20261107, 20261108, 20261114, 20261115, 20261121, 20261122] {
        assert!(!ranges.contains_key(&d), "{d}");
    }

    // 601899 day by day: the close and the low of the day, and the P&L to date at the low.
    for (day, close, low, s_adv) in ZIJIN_ADVERSE {
        let p = history
            .iter()
            .find(|h| h.day == day)
            .unwrap()
            .tracks
            .iter()
            .find(|t| t.key.sym == cna("601899"))
            .unwrap();
        assert_eq!(
            (p.close, ranges[&day][&cna("601899")].adverse(p.qty)),
            (Some(px(close)), Some(px(low))),
            "{day}"
        );
        assert_eq!(p.adverse_s(&ranges[&day]), Some(a(s_adv)), "{day}");
    }

    // With the extremes: the low of 11-20 (22.56 × 133,800 shares) below the peak of 11-17.
    let carried = backfill::carry_with_extremes(Market::CnA, &history, &ranges);
    for (symbol, since, base, peak, mdd) in WITH_EXTREMES {
        assert_eq!(
            carried.tracks[&(key(A4, symbol), Ccy::CNY)],
            DrawdownTrack {
                window: Some(w(since, base, peak, mdd)),
                ended: None
            },
            "{symbol}"
        );
    }
    for node in nodes_of_a4() {
        assert_eq!(
            carried.nodes[&(node, Market::CnA, Ccy::CNY)],
            account_with_extremes(),
            "{node:?}"
        );
    }
    // Over the deposits of 50,000,000: 0.86%, 0.65%, 0.27%, and 1.77% for the account.
    let pct = |mdd: &str| bp_pct_text(mdd_bp(a(mdd), a("50000000")).unwrap());
    assert_eq!(
        [pct("427801.62"), pct("322658.67"), pct("133352.54"), pct("882589.15")],
        ["0.86%", "0.65%", "0.27%", "1.77%"]
    );
    // 300433 went back to zero on 11-11 and carries nothing.
    assert!(!carried.tracks.contains_key(&(key(A4, "300433"), Ccy::CNY)));

    // With the closes alone, and with ranges that no day of the history has: the closes' values.
    let no_days: BTreeMap<u32, Extremes> = BTreeMap::from([(20261125, ranges[&20261124].clone())]);
    for c in [
        backfill::carry(Market::CnA, &history),
        backfill::carry_with_extremes(Market::CnA, &history, &no_days),
    ] {
        for ((symbol, since, base, peak, _), mdd) in WITH_EXTREMES.iter().zip(CLOSES_ONLY) {
            assert_eq!(
                c.tracks[&(key(A4, symbol), Ccy::CNY)].window,
                Some(w(*since, base, peak, mdd)),
                "{symbol}"
            );
        }
        assert_eq!(
            c.nodes[&(DrawdownNode::Account(fa(A4)), Market::CnA, Ccy::CNY)],
            account_closes_only()
        );
    }
}

/// The drawdown of every track and the windows of every node.
fn ledger_drawdown(l: &Ledger) -> (Vec<(PositionKey, DrawdownTrack)>, NodeWindows) {
    (l.books().map(|(k, _, b)| (k, b.dd)).collect(), l.node_windows().clone())
}

/// The account booked day by day from 11-05 to the start of 11-25, every calendar day rolled with
/// the closes of the end of day and, `with_ranges`, the day's price ranges. Checks the adverse
/// point of 601899 before every close that has one, and that the weekends move nothing. Returns
/// the ledger and the closes of 11-24.
fn dev_ledger(with_ranges: bool) -> (Ledger, Closes) {
    let lines = eod_lines();
    let ranges = ranges();
    let mut l = Ledger::new(LedgerSettings::default());
    let mut seq = 0;
    let mut closes = Closes::new();
    for day in 20261105..20261125 {
        for (d, symbol, side, qty, price, fee) in FILLS.iter().filter(|f| f.0 == day) {
            seq += 1;
            l.apply_fill(&dev_fill(seq, *d, symbol, *side, *qty, price, fee))
                .unwrap();
        }
        closes = lines
            .iter()
            .filter(|x| x["d"] == day && x["s"] != "ACCT")
            .map(|x| (cna(x["s"].as_str().unwrap()), px(x["m"].as_str().unwrap())))
            .collect();
        let extremes = if with_ranges {
            ranges.get(&day).cloned().unwrap_or_default()
        } else {
            Extremes::new()
        };
        // The P&L to date of 601899 at the close and at the low of the day, as the end of day has
        // it.
        if let (Some((_, _, _, s_adv)), Some(book)) =
            (ZIJIN_ADVERSE.iter().find(|z| z.0 == day), l.book(&key(A4, "601899")))
        {
            let want = with_ranges.then(|| a(s_adv));
            assert_eq!(drawdown::adverse_s(book, &cna("601899"), &extremes), want, "{day}");
        }
        let before = ledger_drawdown(&l);
        l.roll(Market::CnA, day + 1, &closes, &extremes).unwrap();
        if [20261107, 20261108, 20261114, 20261115, 20261121, 20261122].contains(&day) {
            assert_eq!(ledger_drawdown(&l), before, "a weekend moves nothing: {day}");
        }
        assert!(
            l.verify(&AtCloses(&closes)).is_clean(),
            "{day}: {:?}",
            l.verify(&AtCloses(&closes))
        );
    }
    (l, closes)
}

#[test]
fn the_ledger_takes_the_low_of_every_day_before_its_close() {
    let (l, closes) = dev_ledger(true);
    assert_eq!(l.day(Market::CnA), Some(20261125));
    // The tracks and the account, its fund, and the total: the values of the end-of-day history.
    for (symbol, since, base, peak, mdd) in WITH_EXTREMES {
        assert_eq!(
            l.track_drawdown(&key(A4, symbol)),
            Some(&DrawdownTrack {
                window: Some(w(since, base, peak, mdd)),
                ended: None
            }),
            "{symbol}"
        );
    }
    assert_eq!(
        l.track_drawdown(&key(A4, "300433")),
        Some(&DrawdownTrack::default()),
        "back at zero on 11-11"
    );
    for node in nodes_of_a4() {
        assert_eq!(
            l.node_window(node, Market::CnA, Ccy::CNY),
            Some(&account_with_extremes()),
            "{node:?}"
        );
    }
    // The kept days hold their ranges; the windows before the close of 11-24 already have the low
    // of 11-20.
    assert_eq!(l.kept_days(Market::CnA), vec![20261123, 20261124]);
    assert_eq!(l.kept_extremes(Market::CnA, 20261124), ranges()[&20261124]);
    assert_eq!(
        l.kept_day(Market::CnA, 20261124).unwrap().extremes,
        Some(ranges()[&20261124].clone())
    );
    let opening = l
        .kept_day(Market::CnA, 20261124)
        .unwrap()
        .book(&key(A4, "601899"))
        .unwrap()
        .dd_open
        .window;
    assert_eq!(opening, Some(w(20261112, "0", "1566.58", "427801.62")));
    assert!(l.verify(&AtCloses(&closes)).is_clean());

    // The state survives a snapshot: the kept days' ranges as decimal strings.
    let state = l.state();
    let json = serde_json::to_value(LedgerDto::from(&state)).unwrap();
    let kept = json["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["day"] == 20261124)
        .unwrap();
    assert_eq!(
        kept["extremes"][0],
        json!({ "symbol": "600111", "low": "31.51", "high": "32.99" })
    );
    let back = LedgerState::try_from(serde_json::from_value::<LedgerDto>(json.clone()).unwrap()).unwrap();
    assert_eq!(back, state);
    let restored = Ledger::restore(LedgerSettings::default(), back);
    assert_eq!(restored.state(), state);
    // A range that is not one is refused.
    let mut bad = json;
    for h in bad["history"].as_array_mut().unwrap() {
        if let Some(e) = h.get_mut("extremes") {
            e[0]["low"] = Value::from("40");
        }
    }
    assert!(LedgerState::try_from(serde_json::from_value::<LedgerDto>(bad).unwrap())
        .unwrap_err()
        .contains("range"));

    // Without ranges every close takes its point alone: the values of the closes.
    let (plain, _) = dev_ledger(false);
    for ((symbol, since, base, peak, _), mdd) in WITH_EXTREMES.iter().zip(CLOSES_ONLY) {
        assert_eq!(
            plain.track_drawdown(&key(A4, symbol)).unwrap().window,
            Some(w(*since, base, peak, mdd)),
            "{symbol}"
        );
    }
    assert_eq!(
        plain.account_window(&fa(A4), Market::CnA, Ccy::CNY),
        Some(&account_closes_only())
    );
    assert_eq!(plain.kept_day(Market::CnA, 20261124).unwrap().extremes, None);
    let json = serde_json::to_value(LedgerDto::from(&plain.state())).unwrap();
    assert!(
        json["history"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h.get("extremes").is_none()),
        "no ranges, nothing written"
    );
}

// ========== The engine ==========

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
        // Every daily WAL from the first day is kept, so the WAL alone can rebuild the state.
        cfg.position.keep_wal_days = 10;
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

    fn data_dir(&self) -> &std::path::Path {
        &self.cfg.position.data_dir
    }

    /// Remove every snapshot, so the next start replays the WAL alone.
    fn remove_snapshots(&self) {
        for d in store::day_dirs(self.data_dir()) {
            let _ = std::fs::remove_file(snapshot::path(&store::day_dir(self.data_dir(), d)));
        }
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

const FRI: u32 = 20261030;
const MON: u32 = 20261102;

fn x() -> SymbolKey {
    cna("600519")
}

fn bar(day: u32, end_us: i64, low: &str, high: &str) -> DayBar {
    DayBar {
        sym: x(),
        trading_day: day,
        end_us,
        high: px(high),
        low: px(low),
    }
}

/// The engine's drawdown of every track and the windows of every node.
fn drawdown_state(e: &Engine) -> (Vec<(PositionKey, DrawdownTrack)>, NodeWindows) {
    ledger_drawdown(e.ledger())
}

/// The client answers of `account`: positions with their drawdowns (body kind 12) and account PnL
/// with its windows (body kind 13).
fn answers(e: &Engine, account: &str) -> (Vec<PositionDrawdown>, Vec<PnlDrawdown>) {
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

/// The window of an admin or end-of-day row; `None` for `null`.
fn row_window(row: &Value) -> Option<DrawdownWindow> {
    let amt = |k: &str| row[k].as_str().map(|s| s.parse::<Amount>().unwrap());
    row["dd_since_day"].as_u64().map(|d| DrawdownWindow {
        since_day: d as u32,
        base: amt("dd_base").unwrap(),
        peak: amt("dd_peak").unwrap(),
        mdd: amt("mdd").unwrap(),
    })
}

/// The `/admin/pnl` rows of every level but `order`, by node key.
fn admin_rows(e: &Engine) -> BTreeMap<String, Value> {
    [PnlLevel::Total, PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol]
        .iter()
        .flat_map(|l| {
            views::pnl(e, *l, &PnlFilter::default())["rows"]
                .as_array()
                .unwrap()
                .clone()
        })
        .map(|r| (r["node_key"].as_str().unwrap().to_string(), r))
        .collect()
}

/// The windows of the live K17 records of every level but `order`, by node key.
fn k17_windows(e: &Engine) -> BTreeMap<String, Option<DrawdownWindow>> {
    use kunlun_position::export::batch::level_records;
    let now = e.now_us();
    let view = e.mark_view();
    let mark_of = |s: &SymbolKey| -> Option<MarkPrice> { e.marks().mark(s, now) };
    let scale_of = |s: &SymbolKey| e.settings().price_scale(s);
    let ranges = e.today_ranges();
    let session_of = |m: Market, d: u32| e.session_of(m, d);
    let ctx = ViewCtx {
        ledger: e.ledger(),
        marks: &view,
        mark_of: &mark_of,
        scale_of: &scale_of,
        funding: e.funding(),
        ranges: &ranges,
        at_close: false,
        session_of: &session_of,
        later_flows: &views::NO_LATER_FLOWS,
    };
    [PnlLevel::Total, PnlLevel::Fund, PnlLevel::Account, PnlLevel::Symbol]
        .iter()
        .flat_map(|l| level_records(&ctx, *l, 1))
        .map(|r| (r.node_key.clone(), r.drawdown.and_then(|d| d.window())))
        .collect()
}

/// Every PnL line of the end of day of `day` but the order lines, by node key.
fn eod_lines_of(e: &Engine, day: u32) -> BTreeMap<String, Value> {
    eod::read_day(&e.settings().data_dir, Market::CnA, day)
        .unwrap()
        .unwrap()
        .rows
        .into_iter()
        .filter(|r| r["kind"] == "pnl" && r["level"] != "order")
        .map(|r| (r["node_key"].as_str().unwrap().to_string(), r))
        .collect()
}

/// Every end-of-day line carries the drawdown the rollover left in the state.
fn assert_eod_is_the_state(e: &Engine, day: u32) {
    let lines = eod_lines_of(e, day);
    assert_eq!(lines.len(), 9, "three symbols, three accounts, two funds, the total");
    for (node_key, line) in &lines {
        let want = match line["level"].as_str().unwrap() {
            "symbol" => {
                e.ledger()
                    .track_drawdown(&key(line["full_account"].as_str().unwrap(), "600519"))
                    .unwrap()
                    .window
            }
            "account" => e
                .ledger()
                .account_window(&fa(line["full_account"].as_str().unwrap()), Market::CnA, Ccy::CNY)
                .copied(),
            "fund" => {
                let f: [u8; 4] = line["fund"].as_str().unwrap().as_bytes().try_into().unwrap();
                e.ledger().fund_window(&f, Market::CnA, Ccy::CNY).copied()
            }
            _ => e.ledger().total_window(Market::CnA, Ccy::CNY).copied(),
        };
        assert_eq!(row_window(line), want, "{node_key}");
    }
}

/// The extremes of the Rollover records from `day`.
fn rollover_extremes(data_dir: &std::path::Path, day: u32) -> Vec<Value> {
    wal_records(data_dir)
        .into_iter()
        .find_map(|r| match r {
            WalRecord::Rollover(r) if r.from_day == Some(day) => {
                Some(serde_json::to_value(&r.extremes).unwrap().as_array().unwrap().clone())
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn the_bars_of_a_day_reach_the_reads_the_rollover_and_the_end_of_day_and_replay_alike() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    let (a1, a2, b3) = ("A0010000001", "A0010000002", "B0020000003");

    // Friday's bars of 600519: from 98.00 to 112.00. A bar of a day the market already rolled,
    // and one that is not a range, change nothing; the same bar again moves nothing.
    assert_eq!(
        e.apply_bars(&[bar(FRI, 1, "100.00", "112.00"), bar(FRI, 2, "98.00", "104.00")]),
        BTreeSet::from([x()])
    );
    assert!(e
        .apply_bars(&[
            bar(FRI, 2, "98.00", "104.00"),
            bar(20261029, 1, "1.00", "500.00"),
            bar(FRI, 3, "99.00", "97.00")
        ])
        .is_empty());
    assert_eq!(e.marks().day_range(&x(), FRI), DayRange::new(px("98.00"), px("112.00")));
    assert_eq!(e.marks().day_range(&x(), 20261029), None);
    assert_eq!(
        e.today_ranges(),
        Extremes::from([(x(), DayRange::new(px("98.00"), px("112.00")).unwrap())])
    );
    assert!(
        e.marks()
            .mark(&x(), e.now_us())
            .is_some_and(|m| m.price == px("109.00")),
        "a bar is never the mark"
    );

    // The reads of the day fold the range in: A0010000001 holds 2,000 at a cost of 206,206 with
    // 9,790 realized (S = -416 at 98, 21,584 at 109); A0010000002 1,000 at 107,107 (S = -9,107 at
    // 98); B0020000003 is short 500 from 109 with a fee of 54.50 (S = -1,554.50 at 112). Their
    // windows started at S = 0 today; the accounts have none before their first close.
    let (p1, pnl1) = answers(&e, a1);
    assert_eq!(
        p1[0].drawdown.window,
        Some(w(FRI, "0", "0", "416")),
        "the answer: the extreme, not the point of the moment"
    );
    assert_eq!(pnl1[0].drawdown, None);
    let rows = admin_rows(&e);
    let sym_row = |a: &str| format!("S|{a}|600519|0");
    assert_eq!(row_window(&rows[&sym_row(a1)]), Some(w(FRI, "0", "21584", "416")));
    assert_eq!(row_window(&rows[&sym_row(a2)]), Some(w(FRI, "0", "1893", "9107")));
    assert_eq!(
        row_window(&rows[&sym_row(b3)]),
        Some(w(FRI, "0", "0", "1554.5")),
        "a short position at the high"
    );
    assert_eq!(row_window(&rows["T"]), None);
    // The live K17 records and the K27 rows are the admin rows.
    let k17 = k17_windows(&e);
    for (node_key, row) in &rows {
        assert_eq!(k17[node_key], row_window(row), "{node_key}");
    }
    let k27 = {
        use kunlun_common::position::admin::{PnlQuery, PositionFilter};
        use kunlun_common::position::{FundScope, PositionAdminQuery};
        kunlun_position::query::system::answer(
            &e,
            &PositionAdminQuery::Pnl(PnlQuery {
                request_id: 1,
                level: PnlLevel::Symbol,
                funds: FundScope::All,
                filter: PositionFilter::default(),
            }),
        )
        .rows
    };
    for r in &k27 {
        assert_eq!(r.drawdown_window(), row_window(&rows[&r.node_key]), "{}", r.node_key);
    }
    // `/admin/marks` shows the range of the day.
    let marks = views::marks(&e);
    let m = marks["marks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["symbol"] == "600519")
        .unwrap();
    assert_eq!(m["day_range"], json!({ "low": "98.00", "high": "112.00", "bars": 2 }));

    // Friday's rollover at 109: the record and the end of day carry the range; every window took
    // the adverse point, then the close.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    let range_json = |low: &str, high: &str| vec![json!({ "symbol": "600519", "low": low, "high": high })];
    assert_eq!(rollover_extremes(rig.data_dir(), FRI), range_json("98.00", "112.00"));
    let summary = eod::read_summary(rig.data_dir(), Market::CnA, FRI).unwrap().unwrap().1;
    assert_eq!(summary["extremes"], json!(range_json("98.00", "112.00")));
    let track = |e: &Engine, a: &str| e.ledger().track_drawdown(&key(a, "600519")).unwrap().window;
    assert_eq!(
        (track(&e, a1), track(&e, a2), track(&e, b3)),
        (
            Some(w(FRI, "0", "21584", "416")),
            Some(w(FRI, "0", "1893", "9107")),
            Some(w(FRI, "0", "0", "1554.5"))
        )
    );
    let node = |e: &Engine, n: DrawdownNode| e.ledger().node_window(n, Market::CnA, Ccy::CNY).copied();
    assert_eq!(
        node(&e, DrawdownNode::Total),
        Some(DrawdownWindow::start(FRI, a("23422.5"))),
        "a window starting at the close takes no extreme"
    );
    assert_eq!(
        e.ledger().kept_extremes(Market::CnA, FRI),
        Extremes::from([(x(), DayRange::new(px("98.00"), px("112.00")).unwrap())])
    );
    assert_eq!(
        e.marks().day_range(&x(), FRI),
        None,
        "the bars of the day are forgotten"
    );
    assert_eod_is_the_state(&e, FRI);

    // The weekend has no bars: its rollovers move nothing and carry no range.
    let friday = drawdown_state(&e);
    rig.clock.set("2026-10-31T16:10:00Z");
    e.check_days();
    rig.clock.set("2026-11-01T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(MON));
    assert_eq!(drawdown_state(&e), friday);
    assert!(
        rollover_extremes(rig.data_dir(), 20261031).is_empty()
            && rollover_extremes(rig.data_dir(), 20261101).is_empty()
    );
    assert_eq!(
        eod::read_summary(rig.data_dir(), Market::CnA, 20261031)
            .unwrap()
            .unwrap()
            .1["extremes"],
        json!([])
    );

    // Monday's bars: from 96.00 to 111.00. A snapshot keeps them.
    e.apply_bars(&[bar(MON, 1, "96.00", "103.00"), bar(MON, 2, "100.00", "111.00")]);
    assert!(e.write_snapshot("test"));
    let monday = (e.ledger().state(), e.marks().state().clone());
    drop(e);
    let (mut e, report) = rig.open();
    assert_eq!(
        (report.replay_errors, (e.ledger().state(), e.marks().state().clone())),
        (0, monday)
    );

    // The reads of Monday fold its range into the windows of the last close. At 96 A0010000001 is
    // at -4,416 (26,000 below its peak of 21,584), A0010000002 at -11,107; B0020000003 at -1,054.50
    // at 111. The total: -16,577.50, 40,000 below its base of 23,422.50; the fund A001 39,000
    // below 23,477; B002 1,000 below -54.50.
    let (p1, pnl1) = answers(&e, a1);
    assert_eq!(p1[0].drawdown.window, Some(w(FRI, "0", "21584", "26000")));
    assert_eq!(pnl1[0].drawdown, Some(w(FRI, "21584", "21584", "26000")));
    assert_eq!(
        answers(&e, b3).0[0].drawdown.window,
        Some(w(FRI, "0", "0", "1554.5")),
        "an extreme above the drawdown so far"
    );
    let rows = admin_rows(&e);
    let want = [
        ("T", w(FRI, "23422.5", "23422.5", "40000")),
        ("F|A001", w(FRI, "23477", "23477", "39000")),
        ("F|B002", w(FRI, "-54.5", "-54.5", "1000")),
        ("A|A0010000001", w(FRI, "21584", "21584", "26000")),
        ("A|A0010000002", w(FRI, "1893", "1893", "13000")),
        ("A|B0020000003", w(FRI, "-54.5", "-54.5", "1000")),
    ];
    for (node_key, window) in want {
        assert_eq!(row_window(&rows[node_key]), Some(window), "{node_key}");
    }
    assert_eq!(row_window(&rows[&sym_row(a2)]), Some(w(FRI, "0", "1893", "13000")));
    let k17 = k17_windows(&e);
    for (node_key, row) in &rows {
        assert_eq!(k17[node_key], row_window(row), "{node_key}");
    }

    // Monday's rollover at 109 leaves those windows; the end of day carries them.
    rig.clock.set("2026-11-02T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261103));
    for (node_key, window) in want {
        let n = match node_key {
            "T" => DrawdownNode::Total,
            k if k.starts_with("F|") => DrawdownNode::Fund(k.as_bytes()[2..].try_into().unwrap()),
            k => DrawdownNode::Account(fa(&k[2..])),
        };
        assert_eq!(node(&e, n), Some(window), "{node_key}");
    }
    assert_eq!(
        (track(&e, a1), track(&e, a2), track(&e, b3)),
        (
            Some(w(FRI, "0", "21584", "26000")),
            Some(w(FRI, "0", "1893", "13000")),
            Some(w(FRI, "0", "0", "1554.5"))
        )
    );
    assert_eq!(rollover_extremes(rig.data_dir(), MON), range_json("96.00", "111.00"));
    assert_eod_is_the_state(&e, MON);
    assert!(e.verify());

    // The WAL alone, every snapshot removed, replays the rollovers into the same state.
    let live = e.ledger().state();
    drop(e);
    rig.remove_snapshots();
    let (e, report) = rig.open();
    assert_eq!((report.snapshot_day, report.replay_errors), (None, 0));
    assert_eq!(e.ledger().state(), live);
    assert!(e.verify());
}

#[test]
fn without_bars_the_answers_carry_the_state_of_the_last_close() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, _) = rig.open();
    for (i, out) in example_4_reports().iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    // A trade at 100.00 on Saturday moves the mark below Friday's close of 109: A0010000001 is at
    // 3,584, 18,000 below its peak of 21,584. Without a bar of the day the answers carry the
    // windows of the last close as they are, only the rows take the point of the moment.
    let sale = Order::new("A0010000002", 9030, "600519", Side::Sell, 100, 20261031);
    assert_eq!(
        send(&mut e, &sale.fill(11, 100, "100.00", 100), 11),
        IngestOutcome::Filled
    );
    assert!(e.today_ranges().is_empty());
    let (p1, pnl1) = answers(&e, "A0010000001");
    assert_eq!(
        p1[0].drawdown.window,
        e.ledger().track_drawdown(&key("A0010000001", "600519")).unwrap().window
    );
    assert_eq!(p1[0].drawdown.window, Some(w(FRI, "0", "21584", "0")));
    assert_eq!(pnl1[0].drawdown, Some(DrawdownWindow::start(FRI, a("21584"))));
    let rows = admin_rows(&e);
    assert_eq!(
        row_window(&rows["A|A0010000001"]),
        Some(w(FRI, "21584", "21584", "18000"))
    );
    assert_eq!(
        row_window(&rows["S|A0010000001|600519|0"]),
        Some(w(FRI, "0", "21584", "18000"))
    );
}

/// The state without the FIFO revisions (they count rebuilds).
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

/// The official close of 600519 of `day` reported by a quote.
fn quote_close(e: &mut Engine, day: u32, close: &str) {
    let q = QuoteSnapshot {
        market: 2,
        symbol: "600519".into(),
        trading_day: day,
        close: Some(close.into()),
        ts_us: 1,
        status: QuoteStatus::Normal,
        ..QuoteSnapshot::default()
    };
    e.apply_quotes(QuoteUpdate {
        quotes: vec![q],
        ..QuoteUpdate::default()
    });
}

/// Example 4 with Friday's bars (98.00 to 112.00), the weekend, and Monday's bars (96.00 to
/// 111.00); `on_time` books the buy of 100 at 108 of A0010000002 on Monday and reports the
/// official close of 105 before Monday's rollover. Ends on 11-03.
fn monday_run(rig: &Rig, on_time: bool) -> Engine {
    let (mut e, _) = rig.open();
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        send(&mut e, out, i as u64 + 1);
    }
    e.apply_bars(&[bar(FRI, 1, "98.00", "112.00")]);
    for at in ["2026-10-30T16:10:00Z", "2026-10-31T16:10:00Z", "2026-11-01T16:10:00Z"] {
        rig.clock.set(at);
        e.check_days();
    }
    e.apply_bars(&[bar(MON, 1, "96.00", "111.00")]);
    if on_time {
        let buy = Order::new("A0010000002", 9020, "600519", Side::Buy, 100, MON);
        assert_eq!(
            send(&mut e, &buy.fill(11, 100, "108.00", 100), 11),
            IngestOutcome::Filled
        );
        quote_close(&mut e, MON, "105.00");
    }
    rig.clock.set("2026-11-02T16:10:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261103));
    e
}

#[test]
fn a_late_fill_and_a_corrected_close_keep_the_adverse_points_of_their_days() {
    let (x_dir, y_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (rig_a, rig_b) = (Rig::new(x_dir.path()), Rig::new(y_dir.path()));
    let reference = monday_run(&rig_a, true);
    let mut b = monday_run(&rig_b, false);
    let (a1, a2) = ("A0010000001", "A0010000002");
    let account = |e: &Engine, acc: &str| e.ledger().account_window(&fa(acc), Market::CnA, Ccy::CNY).copied();
    let track = |e: &Engine, acc: &str| e.ledger().track_drawdown(&key(acc, "600519")).unwrap().window;
    assert_eq!(account(&b, a1), Some(w(FRI, "21584", "21584", "26000")));
    assert_eq!(track(&b, a2), Some(w(FRI, "0", "1893", "13000")));

    // The buy of Monday arrives on Tuesday: Monday is rebuilt with 1,100 shares at a cost of
    // 117,917.80, -12,317.80 at its low of 96 (14,210.80 below the peak of 1,893), then 1,982.20
    // at the close of 109, above that peak.
    let buy = Order::new(a2, 9020, "600519", Side::Buy, 100, MON);
    assert_eq!(
        send(&mut b, &buy.fill(11, 100, "108.00", 100), 11),
        IngestOutcome::Recomputed
    );
    assert_eq!(track(&b, a2), Some(w(FRI, "0", "1982.2", "14210.8")));
    // The official close of Monday, 105, corrects the 109 frozen at its rollover; the closes are
    // taken again after Monday's extremes, which stay: A0010000002's -2,417.80 at 105 raises no
    // peak, and A0010000001's 13,584 at 105 is not its worst point, -4,416 at 96 is.
    quote_close(&mut b, MON, "105.00");
    assert_eq!(PositionMetrics::get(&rig_b.metrics.remarks), 1);
    assert_eq!(track(&b, a2), Some(w(FRI, "0", "1893", "14210.8")));
    assert_eq!(account(&b, a1), Some(w(FRI, "21584", "21584", "26000")));
    assert!(b.ledger().kept_day(Market::CnA, MON).unwrap().closes.as_ref().unwrap()[&x()].eq_value(&px("105")));
    // Everything as the run that booked the fill and froze the close on time.
    assert_eq!(
        without_revs(b.ledger().state()),
        without_revs(reference.ledger().state())
    );
    assert!(b.verify() && reference.verify());

    // A replay of the WAL alone gives the same state.
    let live = b.ledger().state();
    drop(b);
    rig_b.remove_snapshots();
    let (b, report) = rig_b.open();
    assert_eq!(report.replay_errors, 0);
    assert_eq!(b.ledger().state(), live);
}
