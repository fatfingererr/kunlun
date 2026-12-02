//! Drawdown backfill from the end-of-day exports. The dev series of account A0010000004 gives the
//! windows of its 601899 track and of the account, from the exports alone and through two kept
//! days without closes. A state without drawdown (kept days without closes, books without
//! drawdown, no node windows) is backfilled to the state of a run that kept the drawdown from the
//! first day, with an opening, a sale to zero, a rebuy, and a fill that crosses zero on the kept
//! days; after it, the fills of the current day, a late fill, and a corrected close give the same
//! state as that run; the WAL replays the backfill; a second start backfills nothing; and an
//! end-of-day file that cannot be read leaves its market as it is and never stops startup.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::engine::EngineOutput;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{
    Amount, Ccy, ChargeSource, Charges, DrawdownTrack, DrawdownWindow, PositionKey, SymbolKey, TradeClass,
};
use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome};
use kunlun_position::engine::backfill::{self, EodPoints};
use kunlun_position::engine::book::{ClassBook, Ledger, LedgerSettings, LedgerState};
use kunlun_position::engine::drawdown::{self, AtCloses, Closes, DrawdownNode, Extremes};
use kunlun_position::engine::fifo::Lot;
use kunlun_position::engine::{Fill, FillSource};
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::quote::QuoteUpdate;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::dto::LotDto;
use kunlun_position::store::wal::{DrawdownBackfillRec, WalRecord};
use kunlun_position::store::{self, eod, snapshot};
use serde_json::{json, Value};

use common::*;

fn a(s: &str) -> Amount {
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

fn key(account: &str, symbol: &str) -> PositionKey {
    PositionKey::new(fa(account), SymbolKey::new(Market::CnA, symbol), TradeClass::Cash)
}

// ========== The dev series of A0010000004 ==========

const A4: &str = "A0010000004";

/// 紫金矿业 601899 of A0010000004 on the dev host: (trading day, `q_open`, `qty`, `S` at the
/// close).
const ZIJIN: [(u32, i64, i64, &str); 13] = [
    (20261112, 0, 12900, "-5085.62"),
    (20261113, 12900, 42300, "-8637.07"),
    (20261114, 42300, 42300, "-8637.07"),
    (20261115, 42300, 42300, "-8637.07"),
    (20261116, 42300, 53800, "-25594.49"),
    (20261117, 53800, 93100, "1566.58"),
    (20261118, 93100, 133800, "-163987.04"),
    (20261119, 133800, 133800, "-249619.04"),
    (20261120, 133800, 133800, "-269689.04"),
    (20261121, 133800, 133800, "-269689.04"),
    (20261122, 133800, 133800, "-269689.04"),
    (20261123, 133800, 133800, "-198775.04"),
    (20261124, 133800, 146100, "-342166.12"),
];

/// `S` of the account A0010000004 at the close.
const ACCOUNT: [(u32, &str); 20] = [
    (20261105, "595.86"),
    (20261106, "61.86"),
    (20261107, "61.86"),
    (20261108, "61.86"),
    (20261109, "1141.86"),
    (20261110, "1357.86"),
    (20261111, "1014.96"),
    (20261112, "-5569.04"),
    (20261113, "-31257.66"),
    (20261114, "-31257.66"),
    (20261115, "-31257.66"),
    (20261116, "-108522.49"),
    (20261117, "-109344.75"),
    (20261118, "-363024.29"),
    (20261119, "-476184.29"),
    (20261120, "-570832.29"),
    (20261121, "-570832.29"),
    (20261122, "-570832.29"),
    (20261123, "-371251.29"),
    (20261124, "-660817.28"),
];

fn zijin_row(q_open: i64, qty: i64, s: &str) -> Value {
    json!({ "kind": "pnl", "level": "symbol", "node_key": format!("S|{A4}|601899|0"), "fund": "A001", "full_account": A4,
        "market": "cna", "symbol": "601899", "trade_class": 0, "ccy": "CNY", "q_open": q_open, "qty": qty,
        "cum_realized": "0", "realized": "0", "unrealized": s })
}

/// The account, fund, and total lines of a day whose account is the fund's and the book's only one.
fn node_rows(s: &str) -> Vec<Value> {
    let line = |level: &str, node_key: String| {
        json!({ "kind": "pnl", "level": level, "node_key": node_key, "fund": "A001", "full_account": A4, "market": "cna",
            "ccy": "CNY", "cum_realized": "0", "realized": "0", "unrealized": s })
    };
    vec![
        line("total", "T".into()),
        line("fund", "F|A001".into()),
        line("account", format!("A|{A4}")),
    ]
}

/// End-of-day exports of the dev series before `until`, with a lot line that the backfill skips.
fn write_dev_history(data_dir: &Path, until: u32) {
    for (day, s) in ACCOUNT.iter().filter(|(d, _)| *d < until) {
        let mut rows = vec![json!({ "kind": "lot", "full_account": A4, "symbol": "601899", "qty": 100 })];
        rows.extend(node_rows(s));
        if let Some((_, q_open, qty, s)) = ZIJIN.iter().find(|z| z.0 == *day) {
            rows.push(zijin_row(*q_open, *qty, s));
        }
        let summary = json!({ "market": "cna", "trading_day": day, "revision": 0, "closes": [] });
        eod::write_day(data_dir, Market::CnA, *day, &rows, &summary).unwrap();
    }
}

fn eod_points(data_dir: &Path, before: u32) -> Vec<EodPoints> {
    eod::days(data_dir, Market::CnA)
        .into_iter()
        .filter(|d| *d < before)
        .map(|d| {
            EodPoints::parse(
                Market::CnA,
                d,
                &eod::read_day(data_dir, Market::CnA, d).unwrap().unwrap().rows,
            )
            .unwrap()
        })
        .collect()
}

fn nodes_of_a4() -> [DrawdownNode; 3] {
    [
        DrawdownNode::Account(fa(A4)),
        DrawdownNode::Fund(*b"A001"),
        DrawdownNode::Total,
    ]
}

#[test]
fn the_dev_series_of_a0010000004_gives_its_windows() {
    let dir = tempfile::tempdir().unwrap();
    write_dev_history(dir.path(), 20261125);
    let days = eod_points(dir.path(), 20261125);
    assert_eq!(days.len(), 20);
    let carried = backfill::carry(Market::CnA, &days);
    // Bought from flat on 11-12 at S = 0; the peak is the close of 11-17, the trough the close of
    // 11-24.
    let zijin = carried.tracks[&(key(A4, "601899"), Ccy::CNY)];
    assert_eq!(
        zijin,
        DrawdownTrack {
            window: Some(w(20261112, "0", "1566.58", "343732.70")),
            ended: None
        }
    );
    // The account from its first close on 11-05, its peak on 11-10.
    for node in nodes_of_a4() {
        assert_eq!(
            carried.nodes[&(node, Market::CnA, Ccy::CNY)],
            w(20261105, "595.86", "1357.86", "662175.14"),
            "{node:?}"
        );
    }
    assert_eq!(carried.nodes.len(), 3);
}

fn lot(id: &str, open_day: u32, qty: i64, px: &str, fee: &str) -> Lot {
    Lot::from(LotDto {
        open_exec_id: id.into(),
        open_order_day: open_day,
        open_order_id: 0,
        open_day,
        qty,
        px: px.parse().unwrap(),
        fee: a(fee),
        tax: Amount::ZERO,
    })
}

fn buy(seq: u64, day: u32, k: &PositionKey, qty: i64, px: &str, fee: &str) -> Fill {
    let px: Price = px.parse().unwrap();
    Fill {
        exec_id: Arc::from(format!("A{day}{seq:010}")),
        exec_seq: seq,
        trading_day: day,
        order_id: seq,
        key: k.clone(),
        ccy: Ccy::CNY,
        side: Side::Buy,
        qty,
        amount: Amount::of(&px, qty).unwrap(),
        px,
        ch: Charges::new(a(fee), Amount::ZERO),
        ch_source: ChargeSource::Config,
        transact_time_us: 0,
        cum_qty: qty as u64,
        order_qty: qty as u64,
        source: FillSource::Live,
    }
}

fn closes(prices: &[(&str, &str)]) -> Closes {
    prices
        .iter()
        .map(|(s, px)| (SymbolKey::new(Market::CnA, s), px.parse().unwrap()))
        .collect()
}

fn strip(b: &mut ClassBook) {
    b.dd = DrawdownTrack::default();
    b.dd_open = DrawdownTrack::default();
    b.dd_start.clear();
    b.dd_steps.clear();
}

/// `state` as a service that kept no drawdown wrote it: kept days without closes, books without
/// drawdown, no node windows.
fn without_drawdown(mut state: LedgerState) -> LedgerState {
    for p in &mut state.positions {
        p.classes.values_mut().for_each(strip);
    }
    for h in &mut state.history {
        h.closes = None;
        h.node_dd.clear();
        for p in h.positions.values_mut() {
            p.classes.values_mut().for_each(strip);
        }
    }
    state.node_dd.clear();
    state
}

#[test]
fn the_dev_series_reaches_the_current_day_through_the_kept_days() {
    let dir = tempfile::tempdir().unwrap();
    write_dev_history(dir.path(), 20261123);
    // The kept days 11-23 and 11-24 hold 601899 and, for the rest of the account, 600000, at the
    // series' S: 133,800 at a cost of 1,338,751.04 closing at 8.52, then 12,300 more bought at
    // 8.00 with a fee of 765.08, closing at 7.50; 100 at 5,000 closing at 3,275.2375, then
    // 1,813.4884.
    let settings = LedgerSettings::default();
    let mut l = Ledger::new(settings.clone());
    let (zijin, rest) = (key(A4, "601899"), key(A4, "600000"));
    l.set_day(Market::CnA, 20261123).unwrap();
    l.seed_lot(&zijin, Ccy::CNY, lot("SEED-1", 20261118, 133_800, "10.00", "751.04"))
        .unwrap();
    l.seed_lot(&rest, Ccy::CNY, lot("SEED-2", 20261118, 100, "5000.00", "0"))
        .unwrap();
    let c23 = closes(&[("601899", "8.52"), ("600000", "3275.2375")]);
    l.roll(Market::CnA, 20261124, &c23, &Extremes::new()).unwrap();
    l.apply_fill(&buy(1, 20261124, &zijin, 12_300, "8.00", "765.08"))
        .unwrap();
    let c24 = closes(&[("601899", "7.50"), ("600000", "1813.4884")]);
    l.roll(Market::CnA, 20261125, &c24, &Extremes::new()).unwrap();
    let s_at = |l: &Ledger, day: u32, k: &PositionKey, c: &Closes| {
        drawdown::close_s(l.kept_day(Market::CnA, day).unwrap().book(k).unwrap(), &k.sym, c)
    };
    assert_eq!(
        (s_at(&l, 20261123, &zijin, &c23), s_at(&l, 20261124, &zijin, &c24)),
        (a("-198775.04"), a("-342166.12"))
    );
    assert_eq!(
        s_at(&l, 20261123, &zijin, &c23) + s_at(&l, 20261123, &rest, &c23),
        a("-371251.29")
    );
    assert_eq!(
        s_at(&l, 20261124, &zijin, &c24) + s_at(&l, 20261124, &rest, &c24),
        a("-660817.28")
    );

    // As a service without drawdown left it.
    let mut l = Ledger::restore(settings, without_drawdown(l.state()));
    assert_eq!(l.days_without_closes(Market::CnA), vec![20261123, 20261124]);
    assert_eq!(l.book(&zijin).unwrap().dd, DrawdownTrack::default());
    for (day, c) in [(20261123, &c23), (20261124, &c24)] {
        let list: Vec<Value> = c
            .iter()
            .map(|(s, px)| json!({ "symbol": s.symbol.as_ref(), "close": px.to_string(), "prev_close": null }))
            .collect();
        eod::write_day(dir.path(), Market::CnA, day, &[], &json!({ "closes": list })).unwrap();
    }

    // The inputs as the engine reads them: the exports before 11-23, the closes of the kept days
    // from their summaries.
    let carried = backfill::carry(Market::CnA, &eod_points(dir.path(), 20261123));
    let kept: BTreeMap<u32, Closes> = [20261123, 20261124]
        .into_iter()
        .map(|d| {
            (
                d,
                backfill::summary_closes(
                    Market::CnA,
                    &eod::read_summary(dir.path(), Market::CnA, d).unwrap().unwrap().1,
                )
                .unwrap(),
            )
        })
        .collect();
    assert_eq!((&kept[&20261123], &kept[&20261124]), (&c23, &c24));
    let out = l.apply_drawdown_backfill(Market::CnA, 20261123, &kept, &carried.tracks, &carried.nodes);
    assert_eq!((out.closes, out.tracks), (2, 2));
    assert!(l.days_without_closes(Market::CnA).is_empty());

    // After the close of 11-24: 601899 since 11-12 from 0, peak 1,566.58, max drawdown
    // 343,732.70; the account since 11-05 from 595.86, peak 1,357.86, max drawdown 662,175.14.
    assert_eq!(
        l.book(&zijin).unwrap().dd,
        DrawdownTrack {
            window: Some(w(20261112, "0", "1566.58", "343732.70")),
            ended: None
        }
    );
    for node in nodes_of_a4() {
        assert_eq!(
            l.node_window(node, Market::CnA, Ccy::CNY),
            Some(&w(20261105, "595.86", "1357.86", "662175.14")),
            "{node:?}"
        );
    }
    // The kept days hold what they start with: 601899 after the close of 11-22 and 11-23, the
    // account before the close of 11-23 and 11-24.
    let kept_book = |day: u32| {
        l.kept_day(Market::CnA, day)
            .unwrap()
            .book(&zijin)
            .unwrap()
            .dd_open
            .window
    };
    assert_eq!(kept_book(20261123), Some(w(20261112, "0", "1566.58", "271255.62")));
    assert_eq!(kept_book(20261124), Some(w(20261112, "0", "1566.58", "271255.62")));
    let kept_account = |day: u32| {
        l.kept_day(Market::CnA, day).unwrap().node_dd[&(DrawdownNode::Account(fa(A4)), Market::CnA, Ccy::CNY)]
    };
    assert_eq!(kept_account(20261123), w(20261105, "595.86", "1357.86", "572190.15"));
    assert_eq!(kept_account(20261124), w(20261105, "595.86", "1357.86", "572190.15"));
    // The rest of the account had no line in the exports: its window starts at the first kept
    // close.
    assert_eq!(
        l.book(&rest).unwrap().dd.window,
        Some(w(20261123, "-172476.25", "-172476.25", "146174.91"))
    );
    // Neither kept day changed the position from or to zero: no steps.
    assert!(l
        .kept_day(Market::CnA, 20261124)
        .unwrap()
        .book(&zijin)
        .unwrap()
        .dd_steps
        .is_empty());
    assert!(l.verify(&AtCloses(&c24)).is_clean());
}

// ========== The engine: a run with drawdown and the same run without it, backfilled ==========

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
    metrics: Arc<PositionMetrics>,
}

impl Rig {
    fn new(data_dir: &Path, at: &str) -> Self {
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = data_dir.to_path_buf();
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        Self {
            cfg,
            clock: TestClock::at(at),
            metrics: Arc::new(PositionMetrics::default()),
        }
    }

    fn open(&self) -> Engine {
        let settings = EngineSettings::from_config(&self.cfg);
        let dl = Arc::new(DeadLetterWriter::new(&self.cfg.position.data_dir));
        let (mut e, report) = Engine::recover(
            settings,
            self.cfg.ledger_settings().unwrap(),
            self.cfg.charges.model().unwrap(),
            dl,
            self.metrics.clone(),
            self.clock.clock(),
        )
        .unwrap();
        assert_eq!(report.replay_errors, 0);
        e.check_days();
        e
    }

    fn data_dir(&self) -> &Path {
        &self.cfg.position.data_dir
    }
}

/// Sends reports with rising sequence numbers.
#[derive(Clone, Default)]
struct Feed {
    seq: u64,
}

impl Feed {
    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn send(&mut self, e: &mut Engine, out: &EngineOutput, seq: u64) -> IngestOutcome {
        let report = decode::decode(
            frame(out, 1000 + seq, seq, false),
            &DecodeCtx::default(),
            FillSource::Live,
        )
        .unwrap();
        e.ingest(report)
    }

    /// Order `o` (its ID given here) filled at once at `px`.
    fn trade(&mut self, e: &mut Engine, mut o: Order, px: &str) {
        let n = self.next();
        o.order_id = 9000 + n;
        assert_eq!(self.send(e, &o.new_ack(n), n), IngestOutcome::OrderEvent);
        let n = self.next();
        assert_eq!(self.send(e, &o.fill(n, o.qty, px, o.qty), n), IngestOutcome::Filled);
    }

    /// The fill of order `o` of a kept day at `px`.
    fn late(&mut self, e: &mut Engine, mut o: Order, px: &str) {
        let n = self.next();
        o.order_id = 9000 + n;
        assert_eq!(self.send(e, &o.fill(n, o.qty, px, o.qty), n), IngestOutcome::Recomputed);
    }
}

/// Official closes of `day` reported by quotes.
fn quote_closes(e: &mut Engine, day: u32, prices: &[(&str, &str)]) {
    let quotes = prices
        .iter()
        .map(|(s, px)| QuoteSnapshot {
            market: 2,
            symbol: (*s).into(),
            trading_day: day,
            close: Some((*px).into()),
            ts_us: 1,
            status: QuoteStatus::Normal,
            ..QuoteSnapshot::default()
        })
        .collect();
    e.apply_quotes(QuoteUpdate {
        quotes,
        ..QuoteUpdate::default()
    });
}

const A1: &str = "A0010000001";
const A2: &str = "A0010000002";
const B3: &str = "B0020000003";

/// The clock after the rollover to 20261103.
const AT_1103: &str = "2026-11-02T16:10:00Z";

/// Four trading days: 600519 bought by A1 on 10-30 and sold to zero on 11-01, when A2 buys it
/// from flat, and bought again by A1 on 11-02; 600000 bought by B3 on 10-30 and sold through zero
/// to a short position on 11-02. The market ends on 11-03 with the kept days 11-01 and 11-02.
fn four_days(rig: &Rig, e: &mut Engine, feed: &mut Feed) {
    feed.trade(e, Order::new(A1, 0, "600519", Side::Buy, 1000, 20261030), "100.00");
    feed.trade(e, Order::new(B3, 0, "600000", Side::Buy, 500, 20261030), "10.00");
    quote_closes(e, 20261030, &[("600519", "102.00"), ("600000", "10.50")]);
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    quote_closes(e, 20261031, &[("600519", "98.00"), ("600000", "11.00")]);
    rig.clock.set("2026-10-31T16:10:00Z");
    e.check_days();
    feed.trade(e, Order::new(A1, 0, "600519", Side::Sell, 1000, 20261101), "99.00");
    feed.trade(e, Order::new(A2, 0, "600519", Side::Buy, 200, 20261101), "99.00");
    quote_closes(e, 20261101, &[("600519", "97.00"), ("600000", "9.00")]);
    rig.clock.set("2026-11-01T16:10:00Z");
    e.check_days();
    feed.trade(e, Order::new(A1, 0, "600519", Side::Buy, 300, 20261102), "97.00");
    feed.trade(e, Order::new(B3, 0, "600000", Side::Sell, 800, 20261102), "9.60");
    quote_closes(e, 20261102, &[("600519", "101.00"), ("600000", "9.50")]);
    rig.clock.set(AT_1103);
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261103));
    assert_eq!(e.ledger().kept_days(Market::CnA), vec![20261101, 20261102]);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The newest snapshot under `data_dir` as a service without drawdown wrote it.
fn strip_snapshot(data_dir: &Path) {
    let day = *store::day_dirs(data_dir).last().unwrap();
    let dir = store::day_dir(data_dir, day);
    let mut v = serde_json::to_value(snapshot::read(&dir).unwrap().unwrap()).unwrap();
    let strip_books = |books: &mut Value| {
        for b in books.as_array_mut().unwrap() {
            for f in ["dd", "dd_open", "dd_start", "dd_steps"] {
                b.as_object_mut().unwrap().remove(f);
            }
        }
    };
    strip_books(&mut v["ledger"]["books"]);
    for h in v["ledger"]["history"].as_array_mut().unwrap() {
        strip_books(&mut h["books"]);
        let h = h.as_object_mut().unwrap();
        h.remove("closes");
        h.remove("node_dd");
    }
    v["ledger"].as_object_mut().unwrap().remove("node_dd");
    snapshot::write(&dir, &serde_json::from_value(v).unwrap()).unwrap();
}

/// A run with drawdown in `x` up to the start of 11-03 (with a snapshot of its state), and a copy
/// of it in `y` whose snapshot holds no drawdown. Returns the rigs and the feed after the run.
fn reference_and_copy(x: &Path, y: &Path) -> (Rig, Rig, Feed) {
    let rig_a = Rig::new(&x.join("position"), T0);
    let mut feed = Feed::default();
    let mut e = rig_a.open();
    four_days(&rig_a, &mut e, &mut feed);
    assert!(e.verify());
    assert!(e.write_snapshot("test"));
    drop(e);
    copy_dir(&x.join("position"), &y.join("position"));
    strip_snapshot(&y.join("position"));
    (rig_a, Rig::new(&y.join("position"), AT_1103), feed)
}

fn backfill_records(data_dir: &Path) -> Vec<DrawdownBackfillRec> {
    wal_records(data_dir)
        .into_iter()
        .filter_map(|r| match r {
            WalRecord::DrawdownBackfill(b) => Some(*b),
            _ => None,
        })
        .collect()
}

#[test]
fn a_state_without_drawdown_is_backfilled_to_the_state_of_a_run_with_it() {
    let (x, y) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (rig_a, rig_b, feed) = reference_and_copy(x.path(), y.path());
    let mut a = rig_a.open();
    let mut b = rig_b.open();
    // Without drawdown: the kept days have no closes, the books no drawdown.
    assert_eq!(b.ledger().days_without_closes(Market::CnA), vec![20261101, 20261102]);
    assert!(b.ledger().node_windows().is_empty());
    assert!(b.ledger().books().all(|(_, _, book)| book.dd.is_empty()));
    assert_ne!(b.ledger().state(), a.ledger().state());
    assert!(b.verify());

    // Both markets had kept days without closes (the FX days, with no position, take their empty
    // closes); the backfill gives exactly the state of the run with drawdown, every day of which
    // the daily granularity describes.
    assert_eq!(b.backfill_drawdown(), 2);
    assert_eq!(b.ledger().state(), a.ledger().state());
    assert!(b.verify());
    let recs = backfill_records(rig_b.data_dir());
    let cna = recs.iter().find(|r| r.market == Market::CnA).unwrap();
    assert_eq!(cna.from_day, 20261101);
    assert_eq!(
        cna.closes.iter().map(|c| c.day).collect::<Vec<_>>(),
        vec![20261101, 20261102]
    );
    assert_eq!(cna.tracks.len(), 2, "A1's 600519 and B3's 600000 were held on 10-31");
    assert_eq!(cna.nodes.len(), 5, "two accounts, two funds, the total");
    // The values: A1's round of 10-30 ended on 11-01 and the next started on 11-02 at the
    // realized PnL of the first; B3's short round started on 11-02 where its long round ended.
    let kept = |day: u32, k: &PositionKey| b.ledger().kept_day(Market::CnA, day).unwrap().book(k).unwrap().clone();
    let (k1, k3) = (key(A1, "600519"), key(B3, "600000"));
    let ended = kept(20261101, &k1);
    assert!(ended.dd.window.is_none() && ended.dd.ended.is_some(), "{:?}", ended.dd);
    let rebuy = b.ledger().book(&k1).unwrap();
    assert_eq!(
        rebuy.dd.window.map(|w| (w.since_day, w.base)),
        Some((20261102, ended.cum.realized + ended.realized))
    );
    let crossed = kept(20261102, &k3);
    assert_eq!(crossed.dd_steps.len(), 2, "end and open of a fill that crosses zero");
    assert_eq!(
        b.ledger().book(&k3).unwrap().dd.window.map(|w| w.since_day),
        Some(20261102)
    );

    // The fills of the current day: A1 back to zero and bought again, B3 back to zero.
    let (mut fa_, mut fb) = (feed.clone(), feed);
    for (e, f) in [(&mut a, &mut fa_), (&mut b, &mut fb)] {
        f.trade(e, Order::new(A1, 0, "600519", Side::Sell, 300, 20261103), "103.00");
        f.trade(e, Order::new(A1, 0, "600519", Side::Buy, 100, 20261103), "104.00");
        f.trade(e, Order::new(B3, 0, "600000", Side::Buy, 300, 20261103), "9.40");
    }
    assert_eq!(b.ledger().state(), a.ledger().state());
    let today = b.ledger().book(&k1).unwrap().dd;
    assert_eq!(today.window.map(|w| w.since_day), Some(20261103));
    assert!(today.ended.is_some(), "the round of 11-02 ended today: {today:?}");

    // A late fill of 11-02 rebuilds that day from its fills; a corrected close of 11-02 takes the
    // closes from that day on again. Both keep the backfilled windows: the same state as the run
    // with drawdown.
    for (e, f) in [(&mut a, &mut fa_), (&mut b, &mut fb)] {
        f.late(e, Order::new(A2, 0, "600519", Side::Buy, 100, 20261102), "100.00");
    }
    assert_eq!(b.ledger().state(), a.ledger().state());
    for e in [&mut a, &mut b] {
        quote_closes(e, 20261102, &[("600519", "100.00")]);
    }
    assert_eq!(PositionMetrics::get(&rig_b.metrics.remarks), 1);
    assert_eq!(b.ledger().state(), a.ledger().state());
    assert!(a.verify() && b.verify());
    let account = b
        .ledger()
        .account_window(&fa(A1), Market::CnA, Ccy::CNY)
        .copied()
        .unwrap();
    assert_eq!(account.since_day, 20261030);

    // A restart replays the backfill from the WAL (on top of the snapshot without drawdown) into
    // the same state, and backfills nothing again.
    let live = b.ledger().state();
    let records = wal_records(rig_b.data_dir()).len();
    drop(b);
    let mut b = rig_b.open();
    assert_eq!(b.ledger().state(), live);
    assert_eq!(b.backfill_drawdown(), 0);
    assert_eq!(wal_records(rig_b.data_dir()).len(), records);
    // From a snapshot written after the backfill, too.
    assert!(b.write_snapshot("test"));
    drop(b);
    let b = rig_b.open();
    assert_eq!(b.ledger().state(), live);
    assert!(b.verify());
}

fn app_config(data_dir: &Path) -> PositionConfig {
    let mut cfg = PositionConfig::default();
    cfg.position.data_dir = data_dir.to_path_buf();
    cfg.position.metrics_interval_ms = 0;
    cfg.position.wal_initial_mb = 1;
    cfg.rollover.grace_ms = 0;
    cfg.admin.bind = "127.0.0.1:0".to_string();
    cfg.intake.bind = "127.0.0.1:0".to_string();
    cfg.marks.manual_file = PathBuf::new();
    cfg.shutdown.grace_ms = 500;
    cfg.bars.enabled = false;
    cfg
}

async fn start_and_stop(data_dir: &Path) {
    let clock = TestClock::at(AT_1103);
    kunlun_position::app::run_with_clock(
        app_config(data_dir),
        tokio::time::sleep(Duration::from_millis(300)),
        clock.clock(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn startup_backfills_once_and_a_file_it_cannot_read_never_stops_it() {
    let (x, y) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (rig_a, rig_b, _) = reference_and_copy(x.path(), y.path());
    let reference = rig_a.open().ledger().state();
    let data_dir = rig_b.data_dir().to_path_buf();

    // An export before the oldest kept day that does not parse, and a kept day without its
    // summary: startup goes on, the A-share market stays as it was (the FX market is backfilled).
    let rows = eod::rows_path(&data_dir, Market::CnA, 20261030);
    let good_rows = std::fs::read(&rows).unwrap();
    std::fs::write(&rows, b"{\"kind\":\"pnl\",\"level\":\"symbol\"}\n").unwrap();
    start_and_stop(&data_dir).await;
    let b = rig_b.open();
    assert_eq!(b.ledger().days_without_closes(Market::CnA), vec![20261101, 20261102]);
    assert!(b.ledger().days_without_closes(Market::Fx).is_empty());
    assert!(b.ledger().node_windows().is_empty());
    assert!(b.verify());
    drop(b);
    std::fs::write(&rows, &good_rows).unwrap();
    let summary = eod::summary_path(&data_dir, Market::CnA, 20261102);
    let good_summary = std::fs::read(&summary).unwrap();
    std::fs::remove_file(&summary).unwrap();
    start_and_stop(&data_dir).await;
    assert_eq!(
        rig_b.open().ledger().days_without_closes(Market::CnA),
        vec![20261101, 20261102]
    );
    std::fs::write(&summary, &good_summary).unwrap();
    std::fs::write(&rows, b"not json\n").unwrap();
    start_and_stop(&data_dir).await;
    assert_eq!(
        rig_b.open().ledger().days_without_closes(Market::CnA),
        vec![20261101, 20261102]
    );
    assert_eq!(
        backfill_records(&data_dir).iter().map(|r| r.market).collect::<Vec<_>>(),
        vec![Market::Fx]
    );

    // With the files readable the next start backfills the market, to the state of the run with
    // drawdown; the start after it backfills nothing.
    std::fs::write(&rows, &good_rows).unwrap();
    start_and_stop(&data_dir).await;
    let b = rig_b.open();
    assert_eq!(b.ledger().state(), reference);
    assert!(b.verify());
    drop(b);
    start_and_stop(&data_dir).await;
    assert_eq!(
        backfill_records(&data_dir).iter().map(|r| r.market).collect::<Vec<_>>(),
        vec![Market::Fx, Market::CnA]
    );
    assert_eq!(rig_b.open().ledger().state(), reference);
}
