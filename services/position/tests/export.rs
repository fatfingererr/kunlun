//! Export to kunlun-data.
//!
//! Engine level (no network): the records carry the figures `/admin/pnl` shows at every level
//! and pass the receiver's record rules; fill-driven and mark-driven flushes follow their
//! intervals per level; manual marks loaded while running are exported, and so is their removal;
//! versions and mark stamps only increase, across restarts too; history
//! samples cover the configured levels; a rollover writes final figures, end-of-day lots, and
//! closes; the export cursor is written to the WAL only when fills were acknowledged; WAL
//! directories stay until the cursor passed them; the WAL reader yields every fill once, across
//! daily directories, and every target change (set, clear, expiry, revision) in WAL order with
//! the fills.
//!
//! Whole service against a stand-in kunlun-data: the fill cursor moves only on acknowledgment,
//! a restart resumes at it (acknowledged fills are not sent again, unacknowledged ones are), a
//! rollover sends the final figures, and a reconnect sends every node again; target changes are
//! sent again until acknowledged, with the same natural keys, and once acknowledged they move the
//! cursor on their own.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::engine::EngineOutput;
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::wire::decode_answer;
use kunlun_common::position::{
    Amount, Ccy, DrawdownEnded, DrawdownRecord, DrawdownWindow, PnlLevel, PnlRecord, PositionBatch, PositionTarget,
    RoundCosts, TargetEventRecord,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::client::{TargetAction, TargetSet};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings};
use kunlun_position::engine::FillSource;
use kunlun_position::export::batch::eod_records;
use kunlun_position::export::cursor::{ExportCursorRec, FillReader, WalPos};
use kunlun_position::export::{Acked, ExportLink, ExportMsg, ExportSettings, ExportShared};
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::query::views::{self, PnlFilter};
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::wal::{self, WalRecord};
use kunlun_position::store::{self, eod};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use common::*;

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

fn amt(v: &Value) -> Amount {
    v.as_str()
        .unwrap_or_else(|| panic!("not an amount: {v}"))
        .parse()
        .unwrap()
}

// ========== Engine level ==========

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
}

impl Rig {
    fn new(dir: &Path) -> Self {
        let mut cfg = PositionConfig::default();
        cfg.position.data_dir = dir.join("position");
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        cfg.data_export.enabled = true;
        Self {
            cfg,
            clock: TestClock::at(T0),
        }
    }

    fn open(&self) -> (Engine, mpsc::Receiver<ExportMsg>, Arc<ExportShared>) {
        let settings = EngineSettings::from_config(&self.cfg);
        let dl = Arc::new(DeadLetterWriter::new(&self.cfg.position.data_dir));
        let (mut e, _) = Engine::recover(
            settings,
            self.cfg.ledger_settings().unwrap(),
            self.cfg.charges.model().unwrap(),
            dl,
            Arc::new(PositionMetrics::default()),
            self.clock.clock(),
        )
        .unwrap();
        e.check_days();
        let (mut link, rx, shared) = ExportLink::detached(ExportSettings::from_config(&self.cfg.data_export));
        // The flush intervals follow the test clock.
        let clock = self.clock.clock();
        link.monotonic = Arc::new(move || clock().timestamp_micros());
        e.attach_export(link);
        (e, rx, shared)
    }
}

fn send(e: &mut Engine, out: &EngineOutput, seq: u64) {
    let report = decode::decode(
        frame(out, 1000 + seq, seq, false),
        &DecodeCtx::default(),
        FillSource::Live,
    )
    .unwrap();
    e.ingest(report);
}

fn send_all(e: &mut Engine, outs: &[EngineOutput], first_seq: u64) {
    for (i, o) in outs.iter().enumerate() {
        send(e, o, first_seq + i as u64);
    }
}

fn take_pnl(rx: &mut mpsc::Receiver<ExportMsg>) -> (Vec<PnlRecord>, Vec<kunlun_common::position::MarkRecord>) {
    match rx.try_recv() {
        Ok(ExportMsg::Pnl { pnl, marks }) => (pnl, marks),
        Ok(other) => panic!("expected PnL, got {other:?}"),
        Err(e) => panic!("nothing handed to the exporter: {e}"),
    }
}

fn keys(rows: &[PnlRecord]) -> Vec<String> {
    let mut k: Vec<String> = rows.iter().map(|r| r.node_key.clone()).collect();
    k.sort();
    k
}

const FIGURES: [&str; 11] = [
    "carry",
    "trading",
    "day_pnl",
    "fee",
    "tax",
    "day_net",
    "realized",
    "unrealized",
    "cum_realized",
    "cum_fee",
    "cum_tax",
];

fn figures(r: &PnlRecord) -> [Amount; 11] {
    [
        r.carry,
        r.trading,
        r.day_pnl,
        r.fee,
        r.tax,
        r.day_net,
        r.realized,
        r.unrealized,
        r.cum_realized,
        r.cum_fee,
        r.cum_tax,
    ]
}

/// Every record of `rows` matches its `/admin/pnl` row at every level, and nothing is missing.
fn assert_matches_admin(e: &Engine, rows: &[PnlRecord]) {
    for level in PnlLevel::ALL {
        let admin = views::pnl(e, level, &PnlFilter::default());
        let admin_rows = admin["rows"].as_array().unwrap();
        let mine: Vec<&PnlRecord> = rows.iter().filter(|r| r.level == level.as_u8()).collect();
        assert_eq!(mine.len(), admin_rows.len(), "{level:?}: {:?} vs {admin}", keys(rows));
        for ar in admin_rows {
            let key = ar["node_key"].as_str().unwrap();
            let r = mine
                .iter()
                .find(|r| r.node_key == key && r.ccy == ar["ccy"].as_str().unwrap())
                .unwrap_or_else(|| panic!("no record for {key}"));
            let want: Vec<Amount> = FIGURES.iter().map(|f| amt(&ar[*f])).collect();
            assert_eq!(figures(r).to_vec(), want, "{key}");
            assert_eq!(r.market, Market::parse(ar["market"].as_str().unwrap()).unwrap().as_u8());
            assert_eq!(
                Some(r.trading_day),
                ar["trading_day"].as_u64().map(|d| d as u32),
                "{key}"
            );
            match level {
                PnlLevel::Symbol => {
                    assert_eq!((r.qty, r.q_open), (ar["qty"].as_i64(), ar["q_open"].as_i64()), "{key}");
                    assert_eq!(r.cost, Some(amt(&ar["cost"])), "{key}");
                    assert_eq!(r.avg_cost, ar["avg_cost"].as_str().map(a), "{key}");
                    assert_eq!(r.mark, ar["mark"].as_str().map(a), "{key}");
                    assert_eq!(r.mark_kind, ar["mark_kind"].as_str().unwrap(), "{key}");
                    assert_eq!(Some(u64::from(r.fifo_rev)), ar["fifo_rev"].as_u64(), "{key}");
                    // The round: present exactly when the track has a running round or one that
                    // ended on the day, with the row's round fields.
                    assert_eq!(
                        r.round.is_some(),
                        !ar["round_since_day"].is_null() || ar["ended_qty"].as_i64() != Some(0),
                        "{key}"
                    );
                    let c = r.round.unwrap_or_default();
                    let lc = (
                        c.lc.map(|p| p.to_string()),
                        Some(c.lc_qty),
                        c.lc_amt,
                        c.lc_fee,
                        c.lc_tax,
                    );
                    assert_eq!(
                        lc,
                        (
                            ar["lc"].as_str().map(str::to_string),
                            ar["lc_qty"].as_i64(),
                            amt(&ar["lc_amt"]),
                            amt(&ar["lc_fee"]),
                            amt(&ar["lc_tax"])
                        ),
                        "{key}"
                    );
                    let ended = (
                        u64::from(c.since_day),
                        c.ended_lc.map(|p| p.to_string()),
                        Some(c.ended_qty),
                    );
                    assert_eq!(
                        ended,
                        (
                            ar["round_since_day"].as_u64().unwrap_or(0),
                            ar["ended_lc"].as_str().map(str::to_string),
                            ar["ended_qty"].as_i64()
                        ),
                        "{key}"
                    );
                }
                PnlLevel::Total | PnlLevel::Fund => {
                    assert_eq!(r.accounts.map(u64::from), ar["accounts"].as_u64(), "{key}")
                }
                _ => {}
            }
            if level != PnlLevel::Symbol {
                assert_eq!(r.round, None, "{key}: only symbol rows carry a round");
            }
            // The drawdown: the row's drawdown fields; none on order rows.
            let want = if level == PnlLevel::Order {
                None
            } else {
                row_drawdown(ar)
            };
            assert_eq!(r.drawdown, want, "{key}");
            r.validate()
                .unwrap_or_else(|err| panic!("{key} breaks the record rules: {err}"));
        }
    }
}

/// The K17 drawdown object of an admin or end-of-day row's drawdown fields.
fn row_drawdown(row: &Value) -> Option<DrawdownRecord> {
    let opt = |k: &str| row[k].as_str().map(a);
    let window = row["dd_since_day"].as_u64().map(|d| DrawdownWindow {
        since_day: d as u32,
        base: a(row["dd_base"].as_str().unwrap()),
        peak: a(row["dd_peak"].as_str().unwrap()),
        mdd: a(row["mdd"].as_str().unwrap()),
    });
    let ended = opt("ended_mdd").map(|mdd| DrawdownEnded {
        mdd,
        pnl: a(row["ended_round_pnl"].as_str().unwrap()),
    });
    DrawdownRecord::of(window.as_ref(), opt("mdd_capital"), ended.as_ref())
}

#[test]
fn records_match_the_admin_view_at_every_level() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx, _) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    e.export_tick();
    let (pnl, marks) = take_pnl(&mut rx);
    assert_matches_admin(&e, &pnl);
    // 1 total, 2 funds, 3 accounts, 3 symbol rows, 3 carry rows and 5 orders.
    assert_eq!(pnl.len(), 17, "{:?}", keys(&pnl));
    let t = pnl.iter().find(|r| r.node_key == "T").unwrap();
    assert_eq!((t.accounts, t.mark_kind.as_str(), t.mark), (Some(3), "none", None));
    let o = pnl.iter().find(|r| r.node_key == "O|9003").unwrap();
    assert_eq!((o.order_id, o.qty, o.realized), (Some(9003), Some(0), a("9790")));
    assert_eq!(marks.len(), 1);
    assert_eq!(
        (marks[0].symbol.as_str(), marks[0].mark, marks[0].kind.as_str()),
        ("600519", a("109"), "last_trade")
    );
    marks[0].validate().unwrap();
    // Nothing changed: nothing more is handed over.
    e.export_tick();
    assert!(rx.try_recv().is_err());
}

#[test]
fn fill_and_mark_changes_follow_their_intervals_per_level() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx, _) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    e.export_tick();
    let _ = take_pnl(&mut rx);

    // 1.5 s later another account buys 600519 at 108: its track and its parents are due with
    // the fill; the move of the last trade makes every holder's account, fund, and total due
    // (1 s), but not the other holders' symbol (5 s) and order (60 s) rows yet.
    rig.clock.set("2026-10-30T03:00:01.500Z");
    let o = Order::new("A0010000002", 9010, "600519", Side::Buy, 100, 20261030);
    send(&mut e, &o.new_ack(11), 11);
    send(&mut e, &o.fill(12, 100, "108.00", 100), 12);
    e.export_tick();
    let (pnl, marks) = take_pnl(&mut rx);
    let k = keys(&pnl);
    for want in [
        "T",
        "F|A001",
        "F|B002",
        "A|A0010000001",
        "A|A0010000002",
        "A|B0020000003",
        "S|A0010000002|600519|0",
        "O|9010",
        "O|9007",
        "C|A0010000002|600519|0",
    ] {
        assert!(k.contains(&want.to_string()), "{want} in {k:?}");
    }
    for not_yet in ["S|A0010000001|600519|0", "S|B0020000003|600519|0", "O|9001", "O|9008"] {
        assert!(!k.contains(&not_yet.to_string()), "{not_yet} too early in {k:?}");
    }
    let mut dedup = k.clone();
    dedup.dedup();
    assert_eq!(dedup, k, "one record per node");
    assert_eq!(
        (marks.len(), marks[0].mark),
        (1, a("108")),
        "the moved mark goes with the fills"
    );

    // At 5 s the other holders' symbol rows follow; their order rows wait for 60 s.
    rig.clock.set("2026-10-30T03:00:05.100Z");
    e.export_tick();
    let k = keys(&take_pnl(&mut rx).0);
    assert_eq!(
        k,
        [
            "S|A0010000001|600519|0",
            "S|A0010000002|600519|0",
            "S|B0020000003|600519|0"
        ]
    );
    rig.clock.set("2026-10-30T03:00:30Z");
    e.export_tick();
    assert!(rx.try_recv().is_err(), "nothing due between the intervals");
    rig.clock.set("2026-10-30T03:01:00.100Z");
    e.export_tick();
    let (pnl, _) = take_pnl(&mut rx);
    assert!(
        pnl.iter().all(|r| r.level == PnlLevel::Order.as_u8()),
        "{:?}",
        keys(&pnl)
    );
    assert_eq!(
        pnl.len(),
        9,
        "every order and carry row of the three tracks: {:?}",
        keys(&pnl)
    );
}

#[test]
fn manual_marks_loaded_while_running_are_exported() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx, _) = rig.open();
    let file = dir.path().join("marks.toml");
    e.watch_manual_marks(file.clone());
    send_all(&mut e, &example_4_reports(), 1);
    e.export_tick();
    let _ = take_pnl(&mut rx);
    let total = |e: &Engine| amt(&views::pnl(e, PnlLevel::Total, &PnlFilter::default())["rows"][0]["day_pnl"]);
    let before = total(&e);

    // The file appears: the manual mark replaces the last trade, and the total follows within
    // its interval together with the mark itself.
    std::fs::write(
        &file,
        "[[mark]]\nmarket = \"cna\"\nsymbol = \"600519\"\nprice = \"110.00\"\n",
    )
    .unwrap();
    e.reload_manual_marks();
    rig.clock.set("2026-10-30T03:00:01.500Z");
    e.export_tick();
    let (pnl, marks) = take_pnl(&mut rx);
    assert_eq!(
        (marks.len(), marks[0].mark, marks[0].kind.as_str()),
        (1, a("110"), "manual")
    );
    let t = pnl
        .iter()
        .find(|r| r.node_key == "T")
        .unwrap_or_else(|| panic!("no total in {:?}", keys(&pnl)));
    assert_ne!(t.day_pnl, before);
    assert_eq!(t.day_pnl, total(&e));

    // The file goes away: the mark falls back to the last trade, stamped after the manual one so
    // that it replaces the stored row, and the total is sent again.
    std::fs::remove_file(&file).unwrap();
    e.reload_manual_marks();
    rig.clock.set("2026-10-30T03:00:03Z");
    e.export_tick();
    let (pnl, back) = take_pnl(&mut rx);
    assert_eq!(
        (back.len(), back[0].mark, back[0].kind.as_str()),
        (1, a("109"), "last_trade")
    );
    assert!(
        back[0].ts_us > marks[0].ts_us,
        "{} after {}",
        back[0].ts_us,
        marks[0].ts_us
    );
    let t = pnl
        .iter()
        .find(|r| r.node_key == "T")
        .unwrap_or_else(|| panic!("no total in {:?}", keys(&pnl)));
    assert_eq!(t.day_pnl, before);
}

#[test]
fn mark_stamps_keep_increasing_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let first = {
        let (mut e, mut rx, _) = rig.open();
        send_all(&mut e, &example_4_reports(), 1);
        e.export_tick();
        let marks = take_pnl(&mut rx).1;
        assert_eq!(marks.len(), 1);
        e.write_snapshot("test");
        marks[0].ts_us
    };
    // After the restart the same mark is sent again (every node and mark at the first flush),
    // stamped after the one kunlun-data already holds, so it still replaces it.
    let (mut e, mut rx, _) = rig.open();
    e.export_tick();
    let again = take_pnl(&mut rx).1;
    assert_eq!(again.len(), 1);
    assert!(again[0].ts_us > first, "{} after {first}", again[0].ts_us);
    // With records after the snapshot (an unclean stop), marks are stamped at least at the
    // restart time.
    send_all(&mut e, &example_4_reports()[..2], 50);
    e.wal().fsync_if_dirty();
    drop(e);
    rig.clock.set("2026-10-30T05:00:00Z");
    let (mut e, mut rx, _) = rig.open();
    e.export_tick();
    let after = take_pnl(&mut rx).1;
    let restart_us = rig.clock.clock()().timestamp_micros();
    assert!(
        after[0].ts_us >= restart_us,
        "{} before the restart at {restart_us}",
        after[0].ts_us
    );
}

#[test]
fn versions_only_increase_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let first = {
        let (mut e, mut rx, _) = rig.open();
        send_all(&mut e, &example_4_reports(), 1);
        e.export_tick();
        let v1 = take_pnl(&mut rx).0[0].version;
        assert!(v1 >= u64::try_from(rig.clock.clock()().timestamp_micros()).unwrap());
        // Two flushes within the same microsecond still get two versions.
        let (link, mut rx2, _) = ExportLink::detached(ExportSettings::from_config(&rig.cfg.data_export));
        e.attach_export(link);
        e.export_tick();
        let v2 = take_pnl(&mut rx2).0[0].version;
        assert_eq!(v2, v1 + 1);
        e.write_snapshot("test");
        v2
    };
    // The clock went back an hour; a restarted engine still hands out greater versions.
    rig.clock.set("2026-10-30T02:00:00Z");
    let (mut e, mut rx, _) = rig.open();
    e.export_tick();
    let v3 = take_pnl(&mut rx).0[0].version;
    assert!(v3 > first, "{v3} after {first}");
}

#[test]
fn history_samples_cover_the_configured_levels() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.cfg.data_export.history_levels = vec![PnlLevel::Total, PnlLevel::Account];
    let (mut e, mut rx, _) = rig.open();
    e.history_tick();
    assert!(rx.try_recv().is_err(), "no positions, no sample");
    send_all(&mut e, &example_4_reports(), 1);
    e.history_tick();
    let Ok(ExportMsg::History(rows)) = rx.try_recv() else {
        panic!("expected a history sample");
    };
    assert_eq!(rows.len(), 4, "the total and three accounts");
    let now = rig.clock.clock()().timestamp_micros();
    assert!(rows.iter().all(|h| h.as_of_us == now && matches!(h.pnl.level, 0 | 2)));
    for h in &rows {
        h.validate().unwrap();
    }
}

#[test]
fn a_rollover_exports_final_figures_lots_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx, _) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    e.export_tick();
    let live = take_pnl(&mut rx).0;
    let last_live = live.iter().map(|r| r.version).max().unwrap();

    // 00:01 in Shanghai: the A-share day ends.
    rig.clock.set("2026-10-30T16:01:00Z");
    e.check_days();
    let day = eod::read_day(&rig.cfg.position.data_dir, Market::CnA, 20261030)
        .unwrap()
        .expect("end-of-day export");
    let recs = eod_records(Market::CnA, 20261030, &day).unwrap();
    assert_eq!(recs.pnl.len(), 17);
    assert!(recs
        .pnl
        .iter()
        .all(|r| r.is_final && r.version > last_live && r.trading_day == 20261030));
    for r in &recs.pnl {
        r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
        // The final figures are the day's figures at the close (the last trade, 109).
        let live_row = live.iter().find(|l| l.node_key == r.node_key).unwrap();
        assert_eq!(
            (r.realized, r.fee, r.qty),
            (live_row.realized, live_row.fee, live_row.qty),
            "{}",
            r.node_key
        );
    }
    let t = recs.pnl.iter().find(|r| r.node_key == "T").unwrap();
    assert_eq!(t.accounts, Some(3));
    let s = recs
        .pnl
        .iter()
        .find(|r| r.node_key == "S|A0010000001|600519|0")
        .unwrap();
    assert_eq!((s.mark, s.mark_kind.as_str()), (Some(a("109")), "close"));
    // Open lots: the rest of 9001, 9002, 9007, and the short lot of 9008.
    assert_eq!(recs.lots.len(), 4);
    let short = recs.lots.iter().find(|l| l.full_account == "B0020000003").unwrap();
    assert_eq!(
        (short.qty, short.open_order_id, short.close_mark),
        (-500, 9008, Some(a("109")))
    );
    assert!(recs
        .lots
        .iter()
        .all(|l| l.validate().is_ok() && l.trading_day == 20261030));
    assert_eq!(recs.marks.len(), 1);
    assert_eq!(
        (recs.marks[0].close, recs.marks[0].kind.as_str()),
        (Some(a("109")), "close")
    );

    // The new day is sent in full: the orders of the day are kept apart, the carry rows hold the
    // positions.
    e.export_tick();
    let next = take_pnl(&mut rx).0;
    assert_eq!(next.len(), 12, "{:?}", keys(&next));
    assert!(next.iter().all(|r| r.trading_day == 20261031 && !r.is_final));
    let s = next.iter().find(|r| r.node_key == "S|A0010000001|600519|0").unwrap();
    assert_eq!(
        (s.q_open, s.day_pnl, s.realized),
        (Some(2000), a("0"), a("0")),
        "the position carried into the new day"
    );
}

/// The round of the record of `key`, when there is such a record.
fn round_of(rows: &[PnlRecord], key: &str) -> Option<RoundCosts> {
    rows.iter().find(|r| r.node_key == key).and_then(|r| r.round)
}

#[test]
fn symbol_records_carry_the_round_live_in_samples_and_final() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.cfg.data_export.history_levels = vec![PnlLevel::Total, PnlLevel::Symbol];
    let (mut e, mut rx, _) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    // A0010000002 sells its 1,000 at 111: back to zero on the day.
    let o9 = Order::new("A0010000002", 9009, "600519", Side::Sell, 1000, 20261030);
    send_all(&mut e, &[o9.new_ack(11), o9.fill(12, 1000, "111.00", 1000)], 11);
    e.export_tick();
    let live = take_pnl(&mut rx).0;
    assert_matches_admin(&e, &live);
    // A0010000001 sold 1,000 of 2,000 at 110 with a fee of 110; A0010000002 ended its round at
    // (111,000 − 111) ÷ 1,000; the short of B0020000003 has no close yet.
    let running = RoundCosts {
        since_day: 20261030,
        lc: Some("109.890000".parse().unwrap()),
        lc_qty: 1000,
        lc_amt: a("110000"),
        lc_fee: a("110"),
        lc_tax: a("0"),
        ended_lc: None,
        ended_qty: 0,
    };
    let ended = RoundCosts {
        ended_lc: Some("110.889000".parse().unwrap()),
        ended_qty: 1000,
        ..RoundCosts::default()
    };
    let short = RoundCosts {
        since_day: 20261030,
        ..RoundCosts::default()
    };
    assert_eq!(round_of(&live, "S|A0010000001|600519|0"), Some(running));
    assert_eq!(round_of(&live, "S|A0010000002|600519|0"), Some(ended));
    assert_eq!(round_of(&live, "S|B0020000003|600519|0"), Some(short));
    assert!(live
        .iter()
        .all(|r| r.level == PnlLevel::Symbol.as_u8() || r.round.is_none()));
    // History samples of the symbol level carry them too, the total none.
    e.history_tick();
    let Ok(ExportMsg::History(samples)) = rx.try_recv() else {
        panic!("expected a history sample");
    };
    let sampled: Vec<PnlRecord> = samples.into_iter().map(|h| h.pnl).collect();
    assert_eq!(round_of(&sampled, "S|A0010000002|600519|0"), Some(ended));
    assert_eq!(round_of(&sampled, "T"), None);
    let json = serde_json::to_value(&sampled).unwrap();
    let total = json.as_array().unwrap().iter().find(|r| r["node_key"] == "T").unwrap();
    assert!(total.get("round").is_none(), "{total}");

    // The end of the day: the final records carry the rounds as they stood at the close, read
    // from the symbol lines of the export.
    rig.clock.set("2026-10-30T16:01:00Z");
    e.check_days();
    let day = eod::read_day(&rig.cfg.position.data_dir, Market::CnA, 20261030)
        .unwrap()
        .expect("end-of-day export");
    let line = day
        .rows
        .iter()
        .find(|r| r["node_key"] == "S|A0010000002|600519|0")
        .unwrap();
    assert_eq!(
        (
            line["ended_lc"].as_str(),
            line["ended_qty"].as_i64(),
            line["lc_qty"].as_i64()
        ),
        (Some("110.889000"), Some(1000), Some(0))
    );
    assert!(line["round_since_day"].is_null() && line["lc"].is_null(), "{line}");
    let recs = eod_records(Market::CnA, 20261030, &day).unwrap();
    for r in &recs.pnl {
        r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
        assert_eq!(r.round, round_of(&live, &r.node_key), "{}", r.node_key);
    }
    assert_eq!(recs.pnl.iter().filter(|r| r.round.is_some()).count(), 3);

    // The next day: the ended round is gone, the running ones carry on.
    e.export_tick();
    let next = take_pnl(&mut rx).0;
    assert_eq!(round_of(&next, "S|A0010000001|600519|0"), Some(running));
    assert_eq!(round_of(&next, "S|B0020000003|600519|0"), Some(short));
    assert_eq!(round_of(&next, "S|A0010000002|600519|0"), None);
}

/// The drawdown of the record of `key`, when there is such a record.
fn drawdown_of(rows: &[PnlRecord], key: &str) -> Option<DrawdownRecord> {
    rows.iter().find(|r| r.node_key == key).and_then(|r| r.drawdown)
}

/// The window of a drawdown object.
fn window_of(d: Option<DrawdownRecord>) -> Option<DrawdownWindow> {
    d.and_then(|d| d.window())
}

#[test]
fn drawdown_records_follow_the_closes_and_a_corrected_close_sends_them_again() {
    use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
    use kunlun_position::quote::QuoteUpdate;

    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.cfg.data_export.history_levels = vec![PnlLevel::Account, PnlLevel::Symbol];
    let (mut e, mut rx, _) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    // A0010000002 sells its 1,000 at 111: its round ends on the day at 111,000 − 111 − 107,107.
    let o9 = Order::new("A0010000002", 9009, "600519", Side::Sell, 1000, 20261030);
    send_all(&mut e, &[o9.new_ack(11), o9.fill(12, 1000, "111.00", 1000)], 11);
    e.export_tick();
    let live = take_pnl(&mut rx).0;
    assert_matches_admin(&e, &live);
    let day = 20261030;
    let w = |base: &str, peak: &str, mdd: &str| {
        Some(DrawdownWindow {
            since_day: day,
            base: a(base),
            peak: a(peak),
            mdd: a(mdd),
        })
    };
    // The rounds started at 0 today, with the last trade (111) as the row's point; no deposits.
    assert_eq!(
        window_of(drawdown_of(&live, "S|A0010000001|600519|0")),
        w("0", "25584", "0")
    );
    assert_eq!(
        drawdown_of(&live, "S|A0010000002|600519|0"),
        Some(DrawdownRecord {
            capital: Some(Amount::ZERO),
            ended_mdd: Some(Amount::ZERO),
            ended_pnl: Some(a("3782")),
            ..DrawdownRecord::default()
        })
    );
    assert_eq!(
        drawdown_of(&live, "A|A0010000001"),
        None,
        "no window before the first close"
    );
    // History samples carry them too.
    e.history_tick();
    let Ok(ExportMsg::History(samples)) = rx.try_recv() else {
        panic!("expected a history sample");
    };
    let sampled: Vec<PnlRecord> = samples.into_iter().map(|h| h.pnl).collect();
    assert_eq!(
        drawdown_of(&sampled, "S|A0010000002|600519|0"),
        drawdown_of(&live, "S|A0010000002|600519|0")
    );
    assert_eq!(
        drawdown_of(&sampled, "S|B0020000003|600519|0"),
        drawdown_of(&live, "S|B0020000003|600519|0")
    );

    // The end of the day at 111: every window takes the close, the nodes start theirs there.
    rig.clock.set("2026-10-30T16:01:00Z");
    e.check_days();
    let eod_recs = |revision: u32| {
        let d = eod::read_revision(&rig.cfg.position.data_dir, Market::CnA, day, revision)
            .unwrap()
            .expect("end-of-day export");
        let recs = eod_records(Market::CnA, day, &d).unwrap();
        for r in &recs.pnl {
            r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
            let line = d
                .rows
                .iter()
                .find(|l| l["kind"] == "pnl" && l["node_key"] == r.node_key)
                .unwrap();
            assert_eq!(
                r.drawdown,
                if r.level == PnlLevel::Order.as_u8() {
                    None
                } else {
                    row_drawdown(line)
                },
                "{}",
                r.node_key
            );
        }
        recs.pnl
    };
    let finals = eod_recs(0);
    let start = |s: &str| Some(DrawdownWindow::start(day, a(s)));
    assert_eq!(
        window_of(drawdown_of(&finals, "S|A0010000001|600519|0")),
        w("0", "25584", "0")
    );
    assert_eq!(
        window_of(drawdown_of(&finals, "S|B0020000003|600519|0")),
        w("0", "0", "1054.5")
    );
    assert_eq!(
        drawdown_of(&finals, "S|A0010000002|600519|0").and_then(|d| d.ended()),
        Some(DrawdownEnded {
            mdd: Amount::ZERO,
            pnl: a("3782")
        })
    );
    assert_eq!(window_of(drawdown_of(&finals, "A|A0010000001")), start("25584"));
    assert_eq!(window_of(drawdown_of(&finals, "F|A001")), start("29366"));
    assert_eq!(window_of(drawdown_of(&finals, "T")), start("28311.5"));
    // They are the state the rollover left.
    let state_of = |e: &Engine| {
        (
            e.ledger()
                .account_window(&fa("A0010000001"), Market::CnA, Ccy::CNY)
                .copied(),
            e.ledger().total_window(Market::CnA, Ccy::CNY).copied(),
        )
    };
    assert_eq!(state_of(&e), (start("25584"), start("28311.5")));
    // The new day in full: the windows carried, the ended round gone.
    e.export_tick();
    let next = take_pnl(&mut rx).0;
    assert_matches_admin(&e, &next);
    assert_eq!(window_of(drawdown_of(&next, "A|A0010000001")), start("25584"));
    assert_eq!(
        drawdown_of(&next, "S|A0010000002|600519|0"),
        None,
        "flat, no round that ended today"
    );

    // The official close of Friday was 105: the drawdowns are taken again from that close. At
    // 105 A0010000001 is at 9,790 + 210,000 − 206,206 = 13,584, B0020000003 at
    // 54,445.50 − 52,500 = 1,945.50, the total at 13,584 + 3,782 + 1,945.50.
    let close = QuoteSnapshot {
        market: 2,
        symbol: "600519".into(),
        trading_day: day,
        close: Some("105.00".into()),
        ts_us: 1,
        status: QuoteStatus::Normal,
        ..QuoteSnapshot::default()
    };
    e.apply_quotes(QuoteUpdate {
        quotes: vec![close],
        ..QuoteUpdate::default()
    });
    let revised = eod_recs(1);
    assert_eq!(
        window_of(drawdown_of(&revised, "S|A0010000001|600519|0")),
        w("0", "13584", "0")
    );
    assert_eq!(
        window_of(drawdown_of(&revised, "S|B0020000003|600519|0")),
        w("0", "1945.5", "0")
    );
    assert_eq!(window_of(drawdown_of(&revised, "A|A0010000001")), start("13584"));
    assert_eq!(window_of(drawdown_of(&revised, "T")), start("19311.5"));
    assert_eq!(
        state_of(&e),
        (start("13584"), start("19311.5")),
        "the current state follows the corrected close"
    );
    // The holders' rows of the current day go out again with the new windows.
    rig.clock.set("2026-10-30T16:01:10Z");
    e.export_tick();
    let again = take_pnl(&mut rx).0;
    assert_matches_admin_rows(&e, &again);
    for (key, want) in [
        ("A|A0010000001", start("13584")),
        ("F|A001", start("17366")),
        ("T", start("19311.5")),
        ("S|A0010000001|600519|0", w("0", "13584", "0")),
    ] {
        assert_eq!(window_of(drawdown_of(&again, key)), want, "{key}");
    }
}

/// Every record of `rows` matches its `/admin/pnl` row (a partial send).
fn assert_matches_admin_rows(e: &Engine, rows: &[PnlRecord]) {
    for r in rows {
        let level = PnlLevel::ALL.into_iter().find(|l| l.as_u8() == r.level).unwrap();
        let admin = views::pnl(e, level, &PnlFilter::default());
        let ar = admin["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["node_key"] == r.node_key.as_str())
            .unwrap_or_else(|| panic!("no admin row {}", r.node_key));
        let want = if level == PnlLevel::Order {
            None
        } else {
            row_drawdown(ar)
        };
        assert_eq!(
            (r.trading_day as u64, r.drawdown),
            (ar["trading_day"].as_u64().unwrap(), want),
            "{}",
            r.node_key
        );
    }
}

fn cursor_records(data_dir: &Path) -> Vec<ExportCursorRec> {
    let mut out = Vec::new();
    for d in store::day_dirs(data_dir) {
        for (_, r) in wal::read_file(&store::day_dir(data_dir, d), d).unwrap().records {
            if let WalRecord::ExportCursor(c) = r {
                out.push(c);
            }
        }
    }
    out
}

#[test]
fn the_cursor_is_written_only_when_fills_were_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let data_dir = rig.cfg.position.data_dir.clone();
    let pos = |offset| ExportCursorRec {
        fills: Some(WalPos { day: 20261030, offset }),
        eod: Vec::new(),
    };
    {
        let (mut e, _rx, shared) = rig.open();
        send_all(&mut e, &example_4_reports(), 1);
        e.export_tick();
        assert!(cursor_records(&data_dir).is_empty(), "nothing acknowledged");
        shared.publish(&Acked {
            cursor: pos(300),
            fills: 2,
        });
        e.export_tick();
        assert_eq!(e.export_cursor(), &pos(300));
        // Moving past records that are not fills (for example the cursor records themselves)
        // writes nothing.
        shared.publish(&Acked {
            cursor: pos(400),
            fills: 2,
        });
        e.export_tick();
        assert_eq!(cursor_records(&data_dir), vec![pos(300)]);
        shared.publish(&Acked {
            cursor: pos(900),
            fills: 5,
        });
        e.export_tick();
        assert_eq!(cursor_records(&data_dir), vec![pos(300), pos(900)]);
        e.wal().fsync_if_dirty();
    }
    // A restart resumes at the last cursor written.
    let (e, _rx, _) = rig.open();
    assert_eq!(e.export_cursor(), &pos(900));
}

#[test]
fn wal_directories_stay_until_the_cursor_passed_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.cfg.position.keep_wal_days = 1;
    let data_dir = rig.cfg.position.data_dir.clone();
    let (mut e, _rx, shared) = rig.open();
    let o = Order::new("A0010000001", 1, "EURUSD", Side::Buy, 1000, 20261030);
    send(&mut e, &o.new_ack(1), 1);
    send(&mut e, &o.fill(2, 1000, "1.08000", 1000), 2);
    // Two FX days later nothing was acknowledged: every daily directory stays.
    for at in ["2026-10-30T21:01:00Z", "2026-10-31T21:01:00Z"] {
        rig.clock.set(at);
        e.check_days();
    }
    assert_eq!(store::day_dirs(&data_dir), vec![20261030, 20261031, 20261101]);
    // kunlun-data acknowledged everything up to 20261101.
    shared.publish(&Acked {
        cursor: ExportCursorRec {
            fills: Some(WalPos {
                day: 20261101,
                offset: 0,
            }),
            eod: Vec::new(),
        },
        fills: 1,
    });
    e.export_tick();
    // New York leaves daylight saving time on 2026-11-01: the FX day ends at 22:00 UTC.
    rig.clock.set("2026-11-01T22:01:00Z");
    e.check_days();
    assert_eq!(
        store::day_dirs(&data_dir),
        vec![20261101, 20261102],
        "older directories go, the cursor's stays"
    );

    // Without the export only keep_wal_days decides.
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.cfg.position.keep_wal_days = 1;
    rig.cfg.data_export.enabled = false;
    let (mut e, _rx, _) = rig.open();
    for at in ["2026-10-30T21:01:00Z", "2026-10-31T21:01:00Z"] {
        rig.clock.set(at);
        e.check_days();
    }
    assert_eq!(store::day_dirs(&rig.cfg.position.data_dir), vec![20261101]);
}

#[test]
fn the_wal_reader_yields_every_fill_once_across_days() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let data_dir = rig.cfg.position.data_dir.clone();
    let (mut e, _rx, _) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    rig.clock.set("2026-10-30T21:01:00Z");
    e.check_days();
    let o = Order::new("A0010000001", 7, "EURUSD", Side::Buy, 1000, 20261031);
    send(&mut e, &o.new_ack(20), 20);
    send(&mut e, &o.fill(21, 600, "1.08000", 600), 21);
    send(&mut e, &o.fill(22, 400, "1.08100", 1000), 22);
    e.wal().fsync_if_dirty();
    assert_eq!(store::day_dirs(&data_dir), vec![20261030, 20261031]);

    let start = FillReader::start_of(&data_dir, None, 20261031);
    assert_eq!(
        start,
        WalPos::start(20261030),
        "nothing acknowledged: from the oldest directory"
    );
    let mut reader = FillReader::new(&data_dir, start);
    let mut fills = Vec::new();
    let mut matches = 0;
    let mut chunks = 0;
    while let Some(chunk) = reader.next_chunk(2, 1 << 20).unwrap() {
        chunks += 1;
        assert!(chunk.rows() <= 2, "{} rows", chunk.rows());
        matches += chunk.matches.len();
        for f in &chunk.fills {
            f.validate().unwrap();
        }
        for m in &chunk.matches {
            m.validate().unwrap();
            assert_eq!(m.close_exec_id, "A202610300000000006", "9003 closes part of 9001's lot");
        }
        fills.extend(chunk.fills.into_iter().map(|f| (f.exec_id, f.trading_day)));
    }
    assert!(chunks >= 4);
    assert_eq!(fills.len(), 7);
    assert_eq!(matches, 1);
    assert_eq!(fills.iter().filter(|(_, d)| *d == 20261031).count(), 2);
    assert_eq!(reader.position().day, 20261031);
    // Resuming at the position reached finds nothing new; the next fill is found.
    let o2 = Order::new("A0010000001", 8, "EURUSD", Side::Sell, 1000, 20261031);
    send(&mut e, &o2.new_ack(23), 23);
    send(&mut e, &o2.fill(24, 1000, "1.08200", 1000), 24);
    let mut again = FillReader::new(&data_dir, reader.position());
    let chunk = again.next_chunk(100, 1 << 20).unwrap().unwrap();
    assert_eq!(
        (chunk.fills.len(), chunk.matches.len()),
        (1, 2),
        "closes both EURUSD lots"
    );
    assert!(again.next_chunk(100, 1 << 20).unwrap().is_none());
}

/// A client's change of the target of `symbol` of `A0010000001`, as dispatch forwards it.
fn target(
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

#[test]
fn target_changes_are_read_from_the_wal_in_order_with_the_fills() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new(dir.path());
    rig.cfg.targets.enabled = true;
    rig.cfg.position.keep_wal_days = 1;
    let data_dir = rig.cfg.position.data_dir.clone();
    let (mut e, _rx, shared) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    // Friday 11:00 in Shanghai: a target of 600519, and one of 000001 set and cleared.
    assert_eq!(
        e.apply_target(&target("600519", TargetAction::Set, Some(Side::Buy), 300_000_000, 0, 1))
            .status,
        0
    );
    assert_eq!(
        e.apply_target(&target("000001", TargetAction::Set, Some(Side::Sell), 5_000_000, 0, 2))
            .status,
        0
    );
    assert_eq!(
        e.apply_target(&target("000001", TargetAction::Clear, None, 0, 1, 3))
            .status,
        0
    );
    // Saturday 00:10: Friday's target ends with Friday's totals; a late fill of Friday revises them.
    rig.clock.set("2026-10-30T16:10:00Z");
    e.check_days();
    let late = Order::new("A0010000001", 9020, "600519", Side::Buy, 100, 20261030);
    send(&mut e, &late.fill(11, 100, "107.00", 100), 11);
    e.wal().fsync_if_dirty();

    // One WAL record at a time: fills and target events come in the order of the WAL.
    let mut reader = FillReader::new(&data_dir, FillReader::start_of(&data_dir, None, 20261031));
    let (mut order, mut events) = (Vec::new(), Vec::new());
    while let Some(chunk) = reader.next_chunk(1, 1 << 20).unwrap() {
        assert!(
            chunk.fills.len() + chunk.target_events.len() <= 1,
            "one WAL record per chunk"
        );
        order.extend(chunk.fills.iter().map(|f| format!("fill {}", f.exec_id)));
        order.extend(
            chunk
                .target_events
                .iter()
                .map(|t| format!("target {} {} {}", t.action, t.rev, t.revision)),
        );
        events.extend(chunk.target_events);
    }
    let in_wal: Vec<String> = common::wal_records(&data_dir)
        .into_iter()
        .filter_map(|r| match r {
            WalRecord::Fill(f) => Some(format!("fill {}", f.fill.exec_id)),
            WalRecord::Target(t) => Some(format!("target {} {} {}", t.action.as_str(), t.rev, t.revision)),
            _ => None,
        })
        .collect();
    assert_eq!(order, in_wal);
    let summary: Vec<(&str, &str, u32, u32, u32)> = events
        .iter()
        .map(|t| (t.symbol.as_str(), t.action.as_str(), t.rev, t.revision, t.base_rev))
        .collect();
    assert_eq!(
        summary,
        [
            ("600519", "set", 1, 0, 0),
            ("000001", "set", 1, 0, 0),
            ("000001", "clear", 2, 0, 1),
            ("600519", "expire", 2, 0, 1),
            ("600519", "revise", 2, 1, 1),
        ]
    );
    for t in &events {
        t.validate()
            .unwrap_or_else(|err| panic!("{t:?} breaks the record rules: {err}"));
        assert_eq!(
            (
                t.full_account.as_str(),
                t.fund.as_str(),
                t.market,
                t.ccy.as_str(),
                t.trading_day
            ),
            ("A0010000001", "A001", 2, "CNY", 20261030)
        );
    }
    let [set, _, clear, expire, revise] = &events[..] else {
        panic!("five target events: {events:?}");
    };
    assert_eq!(
        (set.side, set.amount, set.prev_side, set.source.as_str()),
        (Some(1), Some(a("3000000")), None, "client")
    );
    assert_eq!(
        (set.session_id, set.request_id, set.note.as_deref(), set.day_buy_qty),
        (Some(7_340_032_000_001), Some(1), None, None)
    );
    assert_eq!(
        (
            clear.side,
            clear.amount,
            clear.prev_side,
            clear.prev_amount,
            clear.request_id
        ),
        (None, None, Some(2), Some(a("50000")), Some(3))
    );
    // Example 4 for A0010000001 on Friday: bought 2,000 at 100 and 1,000 at 106, sold 1,000 at 110.
    assert_eq!(
        (
            expire.source.as_str(),
            expire.session_id,
            expire.request_id,
            expire.side,
            expire.prev_side,
            expire.prev_amount
        ),
        ("rollover", None, None, None, Some(1), Some(a("3000000")))
    );
    assert_eq!(
        (
            expire.day_buy_qty,
            expire.day_buy_amt,
            expire.day_sell_qty,
            expire.day_sell_amt
        ),
        (Some(3000), Some(a("306000")), Some(1000), Some(a("110000")))
    );
    // The late fill: 100 more bought at 107.
    assert_eq!(
        (
            revise.day_buy_qty,
            revise.day_buy_amt,
            revise.day_sell_qty,
            revise.day_sell_amt
        ),
        (Some(3100), Some(a("316700")), Some(1000), Some(a("110000")))
    );

    // Two days later nothing was acknowledged: every daily directory stays, Friday's with its
    // target records included.
    for at in ["2026-10-31T16:10:00Z", "2026-11-01T16:10:00Z"] {
        rig.clock.set(at);
        e.check_days();
    }
    assert_eq!(store::day_dirs(&data_dir).first(), Some(&20261030));
    // kunlun-data acknowledged everything: the directories before the cursor's go.
    let mut reader = FillReader::new(&data_dir, reader.position());
    while reader.next_chunk(100, 1 << 20).unwrap().is_some() {}
    let end = reader.position();
    assert!(end.day > 20261030, "{end:?}");
    shared.publish(&Acked {
        cursor: ExportCursorRec {
            fills: Some(end),
            eod: Vec::new(),
        },
        fills: 6,
    });
    e.export_tick();
    let dirs = store::day_dirs(&data_dir);
    assert!(
        !dirs.contains(&20261030) && dirs.contains(&end.day),
        "{dirs:?} with the cursor at {end:?}"
    );
}

// ========== Whole service ==========

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Service {
    stop: Option<oneshot::Sender<()>>,
    join: JoinHandle<Result<ShutdownReport, PositionError>>,
}

impl Service {
    fn start(cfg: PositionConfig, clock: &TestClock) -> Self {
        let (tx, rx) = oneshot::channel::<()>();
        let join = tokio::spawn(run_with_clock(
            cfg,
            async move {
                let _ = rx.await;
            },
            clock.clock(),
        ));
        Self { stop: Some(tx), join }
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(15), self.join)
            .await
            .expect("shutdown timed out")
            .unwrap()
            .unwrap();
    }
}

fn service_config(dir: &Path, intake: u16, admin: u16, data: u16) -> PositionConfig {
    let text = format!(
        "[position]\ndata_dir = '{dir}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nverify_interval_ms = 1000\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [\"127.0.0.1\"]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = ''\n\n\
         [rollover]\nday_check_interval_ms = 50\ngrace_ms = 0\n\n\
         [data_export]\nenabled = true\naddr = \"127.0.0.1:{data}\"\npnl_flush_ms = 50\n\
         mark_refresh_ms = {{ total = 50, fund = 50, account = 50, symbol = 50, order = 50 }}\nhistory_interval_ms = 0\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 3000\ndrain_ms = 200\n\n\
         [redundant_channel.overrides.position_intake]\nack_batch_size = 1\nack_batch_interval_ms = 5\n\n\
         [redundant_channel.overrides.position_data]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n",
        dir = dir.join("data").display().to_string().replace('\\', "/")
    );
    let path = dir.join("position.toml");
    std::fs::write(&path, text).unwrap();
    kunlun_position::app::bootstrap::load_config(&path).unwrap()
}

/// Stand-in for kunlun-data: decodes every payload and acknowledges it, or holds it.
struct FakeData {
    server: RedundantTcpServer,
    rx: mpsc::Receiver<InboundPayload>,
    held: Vec<InboundPayload>,
    got: Vec<PositionBatch>,
}

impl FakeData {
    async fn bind(port: u16) -> Self {
        let (tx, rx) = mpsc::channel(4096);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "data    ")
            .await
            .unwrap();
        Self {
            server,
            rx,
            held: Vec::new(),
            got: Vec::new(),
        }
    }

    /// Receive for `d`; with `ack`, acknowledge everything (held payloads first, in order).
    async fn serve(&mut self, ack: bool, d: Duration) {
        if ack {
            for p in self.held.drain(..) {
                let _ = p.committer.commit(p.seq).await;
            }
        }
        let deadline = tokio::time::Instant::now() + d;
        while let Ok(Some(p)) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            self.got
                .push(PositionBatch::decode(&p.payload).expect("a PositionBatch"));
            if ack {
                let _ = p.committer.commit(p.seq).await;
            } else {
                self.held.push(p);
            }
        }
    }

    async fn until(&mut self, ack: bool, what: &str, cond: impl Fn(&FakeData) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !cond(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "kunlun-data stand-in never saw {what}: {} payloads, {} held, {} fills, {} target events, nodes {:?}",
                self.got.len(),
                self.held.len(),
                self.fills(),
                self.targets().count(),
                self.pnl()
                    .map(|r| (r.trading_day, r.node_key.clone()))
                    .collect::<std::collections::BTreeSet<_>>()
            );
            self.serve(ack, Duration::from_millis(50)).await;
        }
    }

    fn fills(&self) -> usize {
        self.got.iter().map(|b| b.fills.len()).sum()
    }

    fn pnl(&self) -> impl Iterator<Item = &PnlRecord> {
        self.got.iter().flat_map(|b| b.pnl.iter())
    }

    fn targets(&self) -> impl Iterator<Item = &TargetEventRecord> {
        self.got.iter().flat_map(|b| b.target_events.iter())
    }

    fn reset(&mut self) {
        self.got.clear();
    }
}

async fn reply_channel(port: u16) -> Arc<RedundantChannel<TcpTransport>> {
    channel(port, "reply_position", "reply   ").await
}

async fn channel(port: u16, label: &str, role: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: label.into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: role.into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(format!("127.0.0.1:{port}"))),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "could not connect to position");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ch
}

async fn http_get(port: u16, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        body.to_string(),
    )
}

async fn wait_ready(port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Ok(_)) =
            tokio::time::timeout(Duration::from_millis(200), TcpStream::connect(("127.0.0.1", port))).await
        {
            if http_get(port, "/ready").await.0 == 200 {
                return;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "position never became ready");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn export_status(port: u16) -> Value {
    let (status, body) = http_get(port, "/admin/export").await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn send_reports(ch: &RedundantChannel<TcpTransport>, outs: &[EngineOutput], first: u64) {
    for (i, o) in outs.iter().enumerate() {
        let seq = first + i as u64;
        ch.send(payload(o, 1000 + seq, seq, false)).await.unwrap();
    }
}

fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_position_{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {name} in {text}"))
}

/// Acknowledge until every payload sent so far is acknowledged.
async fn until_all_acked(fake: &mut FakeData, admin: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        fake.serve(true, Duration::from_millis(50)).await;
        let (_, m) = http_get(admin, "/metrics").await;
        if metric(&m, "export_in_flight") == 0
            && metric(&m, "export_payloads_sent_total") == metric(&m, "export_payloads_acked_total")
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "payloads stay unacknowledged: {m}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fill_cursor_moves_only_on_acknowledgment_and_a_restart_resumes_there() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin, data) = (free_port(), free_port(), free_port());
    let clock = TestClock::at(T0);
    let cfg = service_config(dir.path(), intake, admin, data);
    let mut fake = FakeData::bind(data).await;
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    let reply = reply_channel(intake).await;
    send_reports(&reply, &example_4_reports(), 1).await;

    // The fills reach kunlun-data, but nothing is acknowledged: the cursor may move over the
    // records before the first fill (they need no acknowledgment), never past that fill.
    fake.until(false, "the five fills", |f| f.fills() == 5).await;
    let matches: usize = fake.got.iter().map(|b| b.matches.len()).sum();
    assert_eq!(matches, 1);
    fake.serve(false, Duration::from_millis(300)).await;
    let held = export_status(admin).await;
    assert!(held["running"].as_bool().unwrap(), "{held}");
    let data_dir = cfg.position.data_dir.clone();
    let first_fill = {
        // Byte offset where the first fill record starts.
        let path = store::day_dir(&data_dir, 20261030).join(wal::WAL_FILE);
        let read = kunlun_common::cache_wal::read_from(&path, wal::WAL_MAGIC, Some(20261030), 0, usize::MAX).unwrap();
        let mut start = kunlun_common::cache_wal::WAL_HEADER_LEN as u64;
        let mut found = None;
        for r in read.records {
            if r.record.cache_id == wal::kind::FILL {
                found = Some(WalPos {
                    day: 20261030,
                    offset: start,
                });
                break;
            }
            start = r.end;
        }
        found.expect("a fill in the WAL")
    };
    let held_at = held["cursor"]["fills"]["offset"].as_u64().unwrap_or(0);
    assert!(
        held_at <= first_fill.offset,
        "the cursor passed an unacknowledged fill: {held} vs {first_fill:?}"
    );
    fake.serve(false, Duration::from_millis(300)).await;
    assert_eq!(
        export_status(admin).await["cursor"],
        held["cursor"],
        "nothing acknowledged, nothing moves"
    );
    // Once acknowledged, the cursor moves past the fills and is written.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        fake.serve(true, Duration::from_millis(50)).await;
        let st = export_status(admin).await;
        if st["cursor"]["fills"]["offset"].as_u64().unwrap_or(0) > first_fill.offset {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the cursor never moved past the fills: {st}"
        );
    }
    fake.until(true, "every node", |f| {
        f.pnl()
            .filter(|r| r.trading_day == 20261030)
            .map(|r| &r.node_key)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            >= 17
    })
    .await;
    svc.stop().await;
    assert!(
        cursor_records(&data_dir)
            .iter()
            .any(|c| c.fills.is_some_and(|p| p.offset > first_fill.offset)),
        "the cursor is in the WAL"
    );

    // Restarted, the acknowledged fills are not sent again; every node is.
    fake.reset();
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    fake.until(true, "the full resend", |f| f.pnl().count() >= 17).await;
    fake.serve(true, Duration::from_millis(500)).await;
    assert_eq!(fake.fills(), 0, "acknowledged fills stay acknowledged");

    // Two fills that are not acknowledged before a stop are sent again after the restart.
    let reply = reply_channel(intake).await;
    let o = Order::new("A0010000001", 9020, "600519", Side::Buy, 200, 20261030);
    send_reports(
        &reply,
        &[
            o.new_ack(30),
            o.fill(31, 100, "108.00", 100),
            o.fill(32, 100, "108.00", 200),
        ],
        30,
    )
    .await;
    fake.until(false, "two new fills", |f| f.fills() == 2).await;
    svc.stop().await;
    fake.server.shutdown().await;
    drop(fake.rx);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut fake = FakeData::bind(data).await;
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    fake.until(true, "the two fills again", |f| f.fills() >= 2).await;
    let exec_ids: Vec<&str> = fake
        .got
        .iter()
        .flat_map(|b| b.fills.iter().map(|f| f.exec_id.as_str()))
        .collect();
    assert!(
        exec_ids.contains(&"A202610300000000031") && exec_ids.contains(&"A202610300000000032"),
        "{exec_ids:?}"
    );
    assert!(
        !exec_ids.contains(&"A202610300000000002"),
        "fills acknowledged before stay acknowledged: {exec_ids:?}"
    );

    // A rollover sends the final figures, the lots, and the close of the day.
    clock.set("2026-10-30T16:01:00Z");
    fake.until(true, "the end of the day", |f| {
        f.pnl().any(|r| r.is_final) && f.got.iter().any(|b| !b.lots.is_empty())
    })
    .await;
    let finals: Vec<&PnlRecord> = fake.pnl().filter(|r| r.is_final).collect();
    assert!(finals.iter().all(|r| r.trading_day == 20261030));
    assert!(finals.iter().any(|r| r.node_key == "T") && finals.iter().any(|r| r.level == 4));
    assert!(fake
        .got
        .iter()
        .flat_map(|b| b.marks.iter())
        .any(|m| m.close.is_some() && m.trading_day == 20261030));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        fake.serve(true, Duration::from_millis(50)).await;
        let st = export_status(admin).await;
        if st["cursor"]["eod"]
            .as_array()
            .is_some_and(|e| e.iter().any(|c| c["market"] == "cna" && c["day"] == 20261030))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the end-of-day cursor never moved: {st}"
        );
    }
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconnect_sends_every_node_again() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin, data) = (free_port(), free_port(), free_port());
    let clock = TestClock::at(T0);
    let cfg = service_config(dir.path(), intake, admin, data);
    let mut fake = FakeData::bind(data).await;
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    let reply = reply_channel(intake).await;
    send_reports(&reply, &example_4_reports(), 1).await;
    fake.until(true, "the fills", |f| f.fills() == 5).await;
    until_all_acked(&mut fake, admin).await;

    // kunlun-data goes away and comes back.
    fake.server.shutdown().await;
    drop(fake.rx);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut fake = FakeData::bind(data).await;
    fake.until(true, "every node again", |f| {
        f.pnl()
            .map(|r| &r.node_key)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            >= 17
    })
    .await;
    assert_eq!(fake.fills(), 0, "acknowledged fills are not sent again");
    let (_, metrics) = http_get(admin, "/metrics").await;
    assert!(metric(&metrics, "export_resyncs_total") >= 1, "{metrics}");
    let total = fake.pnl().find(|r| r.node_key == "T").unwrap();
    // 20,922.50 at 108 plus the net 2,500 held times 1.
    assert_eq!(
        (total.day_net, total.accounts),
        (a("23422.5"), Some(3)),
        "the figures at the last trade, 109"
    );
    svc.stop().await;
}

/// Send a target change over K15 as dispatch does; returns the status of its one answer.
async fn change(ch: &Arc<RedundantChannel<TcpTransport>>, t: &PositionTarget) -> u16 {
    let reply = ch
        .send_request(bytes::Bytes::from(t.encode().unwrap()), Duration::from_secs(10))
        .await
        .expect("position answers");
    let parts = decode_answer(&reply).unwrap();
    assert_eq!(parts.len(), 1, "{parts:?}");
    parts[0].status
}

/// Byte ranges of the target records in the WAL of `day`.
fn target_ranges(data_dir: &Path, day: u32) -> Vec<(u64, u64)> {
    let path = store::day_dir(data_dir, day).join(wal::WAL_FILE);
    let read = kunlun_common::cache_wal::read_from(&path, wal::WAL_MAGIC, Some(u64::from(day)), 0, usize::MAX).unwrap();
    let mut start = kunlun_common::cache_wal::WAL_HEADER_LEN as u64;
    let mut out = Vec::new();
    for r in read.records {
        if r.record.cache_id == wal::kind::TARGET {
            out.push((start, r.end));
        }
        start = r.end;
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn target_changes_are_sent_again_until_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin, data) = (free_port(), free_port(), free_port());
    let clock = TestClock::at(T0);
    let mut cfg = service_config(dir.path(), intake, admin, data);
    cfg.targets.enabled = true;
    let data_dir = cfg.position.data_dir.clone();
    let mut fake = FakeData::bind(data).await;
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    let dispatch = channel(intake, "position_query", "dispatch").await;

    // A target set, cleared, and set again; kunlun-data receives the three changes and holds them.
    assert_eq!(
        change(
            &dispatch,
            &target("600519", TargetAction::Set, Some(Side::Buy), 300_000_000, 0, 21)
        )
        .await,
        0
    );
    assert_eq!(
        change(&dispatch, &target("600519", TargetAction::Clear, None, 0, 1, 22)).await,
        0
    );
    assert_eq!(
        change(
            &dispatch,
            &target("600519", TargetAction::Set, Some(Side::Sell), 100_000_000, 2, 23)
        )
        .await,
        0
    );
    fake.until(false, "the three target events", |f| f.targets().count() == 3)
        .await;
    let first: Vec<TargetEventRecord> = fake.targets().cloned().collect();
    assert_eq!(
        first
            .iter()
            .map(|t| (t.action.as_str(), t.rev, t.request_id))
            .collect::<Vec<_>>(),
        [("set", 1, Some(21)), ("clear", 2, Some(22)), ("set", 3, Some(23)),]
    );
    assert!(
        first
            .iter()
            .all(|t| t.session_id == Some(7_340_032_000_001) && t.validate().is_ok()),
        "{first:?}"
    );
    assert_eq!(fake.fills(), 0);
    let ranges = target_ranges(&data_dir, 20261030);
    assert_eq!(ranges.len(), 3);
    fake.serve(false, Duration::from_millis(300)).await;
    let held = export_status(admin).await;
    assert!(
        held["cursor"]["fills"]["offset"].as_u64().unwrap_or(0) <= ranges[0].0,
        "the cursor passed an unacknowledged target change: {held}"
    );

    // Stopped before kunlun-data acknowledged them: after the restart they are sent again with
    // the same natural keys, so kunlun-data stores each of them once.
    svc.stop().await;
    fake.server.shutdown().await;
    drop(fake.rx);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut fake = FakeData::bind(data).await;
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    fake.until(true, "the target events again", |f| f.targets().count() >= 3)
        .await;
    assert_eq!(
        fake.targets().take(3).cloned().collect::<Vec<_>>(),
        first,
        "the same records"
    );
    // Acknowledged, they move the cursor on their own (there is no fill), and it is written.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        fake.serve(true, Duration::from_millis(50)).await;
        let st = export_status(admin).await;
        if st["cursor"]["fills"]["day"] == 20261030
            && st["cursor"]["fills"]["offset"].as_u64().unwrap_or(0) >= ranges[2].1
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the cursor never moved past the target changes: {st}"
        );
    }
    svc.stop().await;
    assert!(
        cursor_records(&data_dir)
            .iter()
            .any(|c| c.fills.is_some_and(|p| p.offset >= ranges[2].1)),
        "the cursor is in the WAL"
    );

    // Restarted, the acknowledged changes are not sent again; the expiry at the rollover is.
    fake.reset();
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    fake.serve(true, Duration::from_millis(1_000)).await;
    assert_eq!(
        fake.targets().count(),
        0,
        "acknowledged target changes stay acknowledged"
    );
    clock.set("2026-10-30T16:01:00Z");
    fake.until(true, "the expiry", |f| f.targets().any(|t| t.action == "expire"))
        .await;
    let expired: Vec<&TargetEventRecord> = fake.targets().collect();
    assert_eq!(expired.len(), 1, "{expired:?}");
    let x = expired[0];
    assert_eq!(
        (x.rev, x.base_rev, x.trading_day, x.source.as_str(), x.session_id),
        (4, 3, 20261030, "rollover", None)
    );
    assert_eq!((x.prev_side, x.prev_amount), (Some(2), Some(a("1000000"))));
    assert_eq!(
        (x.day_buy_qty, x.day_buy_amt, x.day_sell_qty, x.day_sell_amt),
        (Some(0), Some(a("0")), Some(0), Some(a("0"))),
        "nothing traded"
    );
    let (_, metrics) = http_get(admin, "/metrics").await;
    assert!(metric(&metrics, "export_targets_sent_total") >= 1, "{metrics}");
    svc.stop().await;
}

#[test]
fn the_end_of_day_export_of_an_earlier_release_still_converts() {
    // A summary without a version (and closes without previous closes) uses its creation time.
    let day = eod::EodDay {
        revision: 0,
        summary: serde_json::json!({ "market": "cna", "trading_day": 20261030, "revision": 0, "created_us": 1_793_390_460_000_000_i64,
            "closes": [{ "symbol": "600519", "close": "109.00" }] }),
        rows: vec![
            serde_json::json!({ "kind": "pnl", "level": "total", "node_key": "T", "market": "cna", "ccy": "CNY",
            "trading_day": 20261030, "accounts": 3, "carry": "0", "trading": "1", "day_pnl": "1", "fee": "0", "tax": "0",
            "day_net": "1", "realized": "0", "unrealized": "1", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0" }),
        ],
    };
    let recs = eod_records(Market::CnA, 20261030, &day).unwrap();
    assert_eq!(recs.pnl[0].version, 1_793_390_460_000_000);
    assert!(recs.pnl[0].is_final);
    assert_eq!(recs.marks[0].prev_close, None);
    recs.pnl[0].validate().unwrap();
    // A symbol line without the round fields has no round.
    let mut day = day;
    day.rows = vec![
        serde_json::json!({ "kind": "pnl", "level": "symbol", "node_key": "S|A0010000001|600519|0", "market": "cna",
        "ccy": "CNY", "fund": "A001", "full_account": "A0010000001", "symbol": "600519", "trade_class": 0, "trading_day": 20261030,
        "qty": 2000, "q_open": 0, "cost": "206206", "avg_cost": "103.103000", "fifo_rev": 0, "mark": "109.00", "mark_kind": "close",
        "carry": "0", "trading": "1", "day_pnl": "1", "fee": "0", "tax": "0", "day_net": "1", "realized": "0", "unrealized": "1",
        "cum_realized": "0", "cum_fee": "0", "cum_tax": "0" }),
    ];
    let recs = eod_records(Market::CnA, 20261030, &day).unwrap();
    assert_eq!((recs.pnl[0].level, recs.pnl[0].round), (PnlLevel::Symbol.as_u8(), None));
    recs.pnl[0].validate().unwrap();
}
