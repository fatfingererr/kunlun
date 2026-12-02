//! The summary of the day of the total, fund, and account rows, and the active tracks.
//!
//! Fund `A001` (accounts `A0010000001` with CNY 1,000,000.00 and `A0010000002` with 500,000.00)
//! and fund `B002` (`B0020000003`, no transfer) trade without fee or tax on Friday 2026-11-06:
//!
//! | Account | Fills | Day's fills matched (at the mark) |
//! |---|---|---|
//! | A0010000001 | 600519: buy 1,000 @ 100, buy 1,000 @ 106, sell 1,000 @ 110 | round trip 1,000 (100,000 → 110,000): 10,000; 1,000 @ 106 left: 1,000 × 109 − 106,000 = 3,000 |
//! | A0010000001 | 000001: buy 100 @ 10, sell 100 @ 10.50 | round trip 100 (1,000 → 1,050): 50; nothing left |
//! | A0010000002 | 600519: buy 1,000 @ 107 | 1,000 @ 107 left: 109,000 − 107,000 = 2,000 |
//! | B0020000003 | 600519: sell 500 @ 109 | 500 sold left: −500 × 109 + 54,500 = 0 |
//!
//! The last trade, 109, is the mark (and the close) of 600519; 10.50 that of 000001. Fund `A001`:
//! round trips 10,050, the rest 5,000; cash: transfers 1,500,000, flows −95,950 − 107,000 =
//! −202,950, cash 1,297,050. The rows add up their accounts' cash rows and their tracks' matched
//! fills, live (`/admin/pnl`, K27, K17) and at the end of the day (the end-of-day lines and their
//! final K17 records). The trading calendar lists Monday 2026-11-09 as a holiday: `session` is
//! true on Friday and Tuesday, false on the weekend and on Monday. With `active_only` the symbol
//! level leaves out the flat track of 000001 once its day is over.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use kunlun_common::directory::{DirectoryPush, FundingTransfer, PublicationHeader, PublishReason, ViewData};
use kunlun_common::engine::EngineOutput;
use kunlun_common::manager::model::{Asset, PartialPolicy, TransferKind};
use kunlun_common::market::{HolidayCalendar, Market};
use kunlun_common::order_types::Side;
use kunlun_common::position::admin::{PnlQuery, PnlRow, PositionFilter};
use kunlun_common::position::{
    Amount, CashSums, Ccy, FundScope, IntradayFigures, IntradaySum, PnlLevel, PnlRecord, PositionAdminQuery, SymbolKey,
};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome};
use kunlun_position::engine::FillSource;
use kunlun_position::export::batch::{eod_records, level_records};
use kunlun_position::export::{ExportLink, ExportMsg, ExportSettings};
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::query::system::{answer, cash_rows};
use kunlun_position::query::views::{self, PnlFilter, ViewCtx};
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::eod;
use kunlun_position::targets::TargetCalendar;
use serde_json::Value;

use common::*;

const A1: &str = "A0010000001";
const A2: &str = "A0010000002";
const B3: &str = "B0020000003";
const FRI: u32 = 20261106;
/// Friday 2026-11-06 10:00 Shanghai.
const FRI_1000: &str = "2026-11-06T02:00:00Z";
/// Saturday 00:30 Shanghai: the A-shares roll from Friday.
const SAT_0030: &str = "2026-11-06T16:30:00Z";
/// Monday 00:30 Shanghai: from Saturday.
const MON_0030: &str = "2026-11-08T16:30:00Z";
/// Tuesday 00:30 Shanghai: from Monday.
const TUE_0030: &str = "2026-11-09T16:30:00Z";

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
    holidays: std::path::PathBuf,
}

impl Rig {
    fn new(dir: &Path) -> Self {
        let mut cfg: PositionConfig = kunlun_common::config::parse_toml(
            "[charges.markets.cna]\nfee = { rate = \"0\" }\ntax = { rate = \"0\" }\n",
        )
        .unwrap();
        cfg.position.data_dir = dir.join("position");
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        Self {
            cfg,
            clock: TestClock::at(FRI_1000),
            holidays: dir.join("cna_holidays.txt"),
        }
    }

    fn open(&self) -> Engine {
        let mut settings = EngineSettings::from_config(&self.cfg);
        let mut holidays = HolidayCalendar::new();
        holidays.add_holiday(Market::CnA, chrono::NaiveDate::from_ymd_opt(2026, 11, 9).unwrap());
        settings.target_calendar = TargetCalendar::from_file(&self.holidays, holidays);
        let dl = Arc::new(DeadLetterWriter::new(&self.cfg.position.data_dir));
        let (mut e, r) = Engine::recover(
            settings,
            self.cfg.ledger_settings().unwrap(),
            self.cfg.charges.model().unwrap(),
            dl,
            Arc::new(PositionMetrics::default()),
            self.clock.clock(),
        )
        .unwrap();
        assert_eq!(r.replay_errors, 0, "{r:?}");
        e.check_days();
        e
    }

    fn roll(&self, e: &mut Engine, at: &str) {
        self.clock.set(at);
        e.check_days();
    }
}

fn send(e: &mut Engine, out: &EngineOutput, seq: u64) {
    let report = decode::decode(
        frame(out, 1000 + seq, seq, false),
        &DecodeCtx::default(),
        FillSource::Live,
    )
    .unwrap();
    assert_eq!(e.ingest(report), IngestOutcome::Filled, "fill {seq}");
}

fn cash_to(uid: &str, seq: u64, account: &str, yuan: i64) -> FundingTransfer {
    FundingTransfer {
        txn_uid: uid.into(),
        txn_seq: seq,
        kind: TransferKind::Allocate,
        full_account: fa(account),
        asset: Asset::cash(Ccy::CNY),
        amount_minor: Some(yuan * 100),
        qty: None,
        zeroing: false,
        partial_policy: PartialPolicy::Allow,
        lots: vec![],
        requested_us: 1,
        first_generation: 7,
        cost_basis: None,
    }
}

/// Friday's transfers and fills (see the module documentation).
fn friday(e: &mut Engine) {
    let header = PublicationHeader {
        generation: 7,
        published_us: 1,
        reason: PublishReason::Scheduled,
        base_generation: None,
        ledger_hwm: 0,
        effective_days: BTreeMap::new(),
    };
    let transfers = vec![
        cash_to("01JD000000000000000000DS01", 1, A1, 1_000_000),
        cash_to("01JD000000000000000000DS02", 2, A2, 500_000),
    ];
    e.apply_funding(&DirectoryPush::build(header, ViewData::Funding(transfers)).unwrap())
        .unwrap();
    let fills = [
        (A1, 1, "600519", Side::Buy, 1_000, "100"),
        (A1, 2, "600519", Side::Buy, 1_000, "106"),
        (A1, 3, "600519", Side::Sell, 1_000, "110"),
        (A1, 4, "000001", Side::Buy, 100, "10"),
        (A1, 5, "000001", Side::Sell, 100, "10.50"),
        (A2, 6, "600519", Side::Buy, 1_000, "107"),
        (B3, 7, "600519", Side::Sell, 500, "109"),
    ];
    for (account, id, symbol, side, qty, px) in fills {
        let o = Order::new(account, 9000 + id, symbol, side, qty, FRI);
        send(e, &o.fill(id, qty, px, qty), id);
    }
}

fn pnl_query(level: PnlLevel, funds: FundScope, active_only: bool) -> PositionAdminQuery {
    PositionAdminQuery::Pnl(PnlQuery {
        request_id: 1,
        level,
        funds,
        filter: PositionFilter {
            market: Some(Market::CnA),
            active_only,
            ..PositionFilter::default()
        },
    })
}

fn k27(e: &Engine, level: PnlLevel, funds: FundScope) -> Vec<PnlRow> {
    answer(e, &pnl_query(level, funds, false)).rows
}

fn row<'a>(rows: &'a [PnlRow], node_key: &str) -> &'a PnlRow {
    rows.iter()
        .find(|r| r.node_key == node_key)
        .unwrap_or_else(|| panic!("no row {node_key}: {rows:?}"))
}

fn only(fund: &str) -> FundScope {
    FundScope::Only(vec![fund.into()])
}

/// The cash rows of the accounts of `funds` in CNY, added up.
fn cash_of(e: &Engine, funds: FundScope) -> CashSums {
    let filter = kunlun_position::query::system::filter_of(&funds, &PositionFilter::default()).unwrap();
    cash_rows(e, &filter, Some(Ccy::CNY))
        .iter()
        .fold(CashSums::default(), |s, c| CashSums {
            transfers: s.transfers + c.transfers,
            flows: s.flows + c.flows,
            cash: s.cash + c.cash,
        })
}

/// The `intraday` of the symbol rows of `funds` added up, each at its row's mark.
fn intraday_of(rows: &[PnlRow]) -> IntradaySum {
    let mut s = IntradaySum::default();
    for r in rows {
        let f: Option<IntradayFigures> = r
            .extra
            .get("intraday")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok());
        let mark: Amount = r.extra["mark"].as_str().unwrap().parse().unwrap();
        s.add(f.as_ref(), mark);
    }
    s
}

#[test]
fn aggregate_rows_add_up_their_accounts_cash_and_their_tracks_matched_fills() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let mut e = rig.open();
    assert_eq!(e.ledger().day(Market::CnA), Some(FRI));
    friday(&mut e);

    // Fund A001: its accounts' cash rows, its tracks' matched fills, a trading day.
    let fund = row(&k27(&e, PnlLevel::Fund, only("A001")), "F|A001").clone();
    assert_eq!(
        fund.cash,
        Some(CashSums {
            transfers: a("1500000"),
            flows: a("-202950"),
            cash: a("1297050")
        })
    );
    assert_eq!(fund.cash, Some(cash_of(&e, only("A001"))), "the sum of the cash rows");
    assert_eq!(
        fund.intraday_sum,
        Some(IntradaySum {
            realized: a("10050"),
            unrealized: a("5000"),
            partial: false
        })
    );
    let symbols = k27(&e, PnlLevel::Symbol, only("A001"));
    assert_eq!(symbols.len(), 3);
    assert_eq!(
        fund.intraday_sum,
        Some(intraday_of(&symbols)),
        "the sum of the symbol rows"
    );
    assert_eq!(fund.session, Some(true));
    let market_value: Amount = symbols.iter().map(|r| r.figures.market_value).sum();
    assert_eq!((fund.figures.market_value, market_value), (a("218000"), a("218000")));

    // An account: its own cash and tracks.
    let account = row(&k27(&e, PnlLevel::Account, only("A001")), &format!("A|{A1}")).clone();
    assert_eq!(
        account.cash,
        Some(CashSums {
            transfers: a("1000000"),
            flows: a("-95950"),
            cash: a("904050")
        })
    );
    assert_eq!(
        account.intraday_sum,
        Some(IntradaySum {
            realized: a("10050"),
            unrealized: a("3000"),
            partial: false
        })
    );
    // The total of every fund, and of a limited scope: the accounts of its funds.
    let total = row(&k27(&e, PnlLevel::Total, FundScope::All), "T").clone();
    assert_eq!(
        total.cash,
        Some(CashSums {
            transfers: a("1500000"),
            flows: a("-148450"),
            cash: a("1351550")
        })
    );
    assert_eq!(total.cash, Some(cash_of(&e, FundScope::All)));
    assert_eq!(
        total.intraday_sum,
        Some(intraday_of(&k27(&e, PnlLevel::Symbol, FundScope::All)))
    );
    let b002 = row(&k27(&e, PnlLevel::Total, only("B002")), "T").clone();
    assert_eq!(
        b002.cash,
        Some(CashSums {
            transfers: a("0"),
            flows: a("54500"),
            cash: a("54500")
        })
    );
    assert_eq!(
        (b002.intraday_sum, b002.session),
        (Some(IntradaySum::default()), Some(true))
    );
    // Symbol and order rows have no summary.
    assert!(symbols
        .iter()
        .chain(&k27(&e, PnlLevel::Order, only("A001")))
        .all(|r| r.cash.is_none() && r.intraday_sum.is_none() && r.session.is_none()));

    // `/admin/pnl` shows the same fields as K27 (null where K27 leaves them out).
    let admin = views::pnl(
        &e,
        PnlLevel::Fund,
        &PnlFilter {
            fund: Some(*b"A001"),
            ..PnlFilter::default()
        },
    );
    let line = &admin["rows"][0];
    assert_eq!(
        line["cash"],
        serde_json::json!({ "transfers": "1500000", "flows": "-202950", "cash": "1297050" })
    );
    assert_eq!(
        line["intraday_sum"],
        serde_json::json!({ "realized": "10050", "unrealized": "5000", "partial": false })
    );
    assert_eq!(line["session"], true);
    let fund_b = views::pnl(
        &e,
        PnlLevel::Fund,
        &PnlFilter {
            fund: Some(*b"B002"),
            ..PnlFilter::default()
        },
    );
    assert_eq!(
        fund_b["rows"][0]["cash"]["transfers"], "0",
        "fills alone make a cash record"
    );

    // The live K17 records carry them, and every record its market value.
    let now = e.now_us();
    let view = e.mark_view();
    let mark_of = |s: &SymbolKey| e.marks().mark(s, now);
    let scale_of = |s: &SymbolKey| e.settings().price_scale(s);
    let session_of = |m: Market, d: u32| e.session_of(m, d);
    let ranges = e.today_ranges();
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
    let records = level_records(&ctx, PnlLevel::Fund, 1);
    let rec = records.iter().find(|r| r.node_key == "F|A001").unwrap();
    assert_eq!(
        (rec.cash, rec.intraday_sum, rec.session, rec.market_value),
        (fund.cash, fund.intraday_sum, Some(true), Some(a("218000")))
    );
    rec.validate().unwrap();
    for r in level_records(&ctx, PnlLevel::Symbol, 1)
        .iter()
        .chain(&level_records(&ctx, PnlLevel::Order, 1))
    {
        assert!(
            r.market_value.is_some() && r.cash.is_none() && r.intraday_sum.is_none() && r.session.is_none(),
            "{r:?}"
        );
        r.validate().unwrap();
    }
}

/// The final record of node `key` among `records`.
fn record<'a>(records: &'a [PnlRecord], key: &str) -> &'a PnlRecord {
    records
        .iter()
        .find(|r| r.node_key == key)
        .unwrap_or_else(|| panic!("no record {key}"))
}

/// The PnL line of node `key` of the end of day of `day`, with its summary.
fn eod_line(e: &Engine, day: u32, key: &str) -> (Value, Value) {
    let d = eod::read_day(&e.settings().data_dir, Market::CnA, day)
        .unwrap()
        .unwrap_or_else(|| panic!("no end of day {day}"));
    let line = d
        .rows
        .iter()
        .find(|r| r["kind"] == "pnl" && r["node_key"] == key)
        .cloned()
        .unwrap_or(Value::Null);
    (line, d.summary)
}

#[test]
fn the_session_follows_the_calendar_and_the_end_of_day_keeps_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let mut e = rig.open();
    friday(&mut e);
    let live = row(&k27(&e, PnlLevel::Fund, only("A001")), "F|A001").clone();
    let (mut link, mut rx, _) = ExportLink::detached(ExportSettings::from_config(&rig.cfg.data_export));
    let clock = rig.clock.clock();
    link.monotonic = Arc::new(move || clock().timestamp_micros());
    e.attach_export(link);
    e.export_tick();
    let Ok(ExportMsg::Pnl { pnl, .. }) = rx.try_recv() else {
        panic!("the first send of everything");
    };
    let sent = record(&pnl, "F|A001");
    assert_eq!(
        (sent.cash, sent.intraday_sum, sent.session, sent.is_final),
        (live.cash, live.intraday_sum, Some(true), false)
    );

    // Friday ends: its lines and final records carry the day's summary at the closes.
    rig.roll(&mut e, SAT_0030);
    assert_eq!(e.ledger().day(Market::CnA), Some(20261107));
    let (line, summary) = eod_line(&e, FRI, "F|A001");
    assert_eq!(summary["session"], true);
    assert_eq!(
        line["cash"],
        serde_json::json!({ "transfers": "1500000", "flows": "-202950", "cash": "1297050" })
    );
    assert_eq!(
        line["intraday_sum"],
        serde_json::json!({ "realized": "10050", "unrealized": "5000", "partial": false })
    );
    assert_eq!(
        (line["session"].as_bool(), line["market_value"].as_str()),
        (Some(true), Some("218000"))
    );
    let d = eod::read_day(&e.settings().data_dir, Market::CnA, FRI)
        .unwrap()
        .unwrap();
    let finals = eod_records(Market::CnA, FRI, &d).unwrap().pnl;
    let f = record(&finals, "F|A001");
    assert_eq!(
        (f.cash, f.intraday_sum, f.session, f.market_value, f.is_final),
        (live.cash, live.intraday_sum, Some(true), Some(a("218000")), true)
    );
    let t = record(&finals, "T");
    assert_eq!((t.cash.map(|c| c.cash), t.session), (Some(a("1351550")), Some(true)));
    assert_eq!(
        record(&finals, &format!("A|{A2}")).intraday_sum,
        Some(IntradaySum {
            realized: a("0"),
            unrealized: a("2000"),
            partial: false
        })
    );
    for r in &finals {
        r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
        assert!(r.market_value.is_some(), "{}", r.node_key);
        assert_eq!(
            r.session.is_some(),
            r.level <= PnlLevel::Account.as_u8(),
            "{}",
            r.node_key
        );
    }
    // A line of an earlier release, without the summary, gives a record without it.
    let mut older = d.clone();
    for r in older.rows.iter_mut() {
        if let Value::Object(m) = r {
            for k in ["cash", "intraday_sum", "session", "market_value"] {
                m.remove(k);
            }
        }
    }
    let old = eod_records(Market::CnA, FRI, &older).unwrap().pnl;
    assert!(old
        .iter()
        .all(|r| r.cash.is_none() && r.intraday_sum.is_none() && r.session.is_none() && r.market_value.is_none()));

    // Saturday: no session, nothing traded yet; the cash carries over.
    let sat = row(&k27(&e, PnlLevel::Fund, only("A001")), "F|A001").clone();
    assert_eq!(
        (sat.session, sat.intraday_sum, sat.cash),
        (Some(false), Some(IntradaySum::default()), live.cash)
    );
    // Monday is a holiday: Saturday's end of day and Monday's rows have no session.
    rig.roll(&mut e, MON_0030);
    assert_eq!(e.ledger().day(Market::CnA), Some(20261109));
    assert_eq!(eod_line(&e, 20261107, "F|A001").1["session"], false);
    assert_eq!(eod_line(&e, 20261107, "F|A001").0["session"], false);
    assert_eq!(
        row(&k27(&e, PnlLevel::Account, only("A001")), &format!("A|{A1}")).session,
        Some(false)
    );
    // Tuesday trades again.
    rig.roll(&mut e, TUE_0030);
    assert_eq!(eod_line(&e, 20261109, "T").0["session"], false);
    assert_eq!(row(&k27(&e, PnlLevel::Total, FundScope::All), "T").session, Some(true));
}

#[test]
fn active_only_answers_the_tracks_that_hold_traded_or_ended_a_round_on_their_day() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let mut e = rig.open();
    friday(&mut e);
    let keys = |e: &Engine, active_only: bool| -> Vec<String> {
        answer(e, &pnl_query(PnlLevel::Symbol, FundScope::All, active_only))
            .rows
            .iter()
            .map(|r| r.node_key.clone())
            .collect()
    };
    let all = keys(&e, false);
    assert_eq!(all.len(), 4);
    // On Friday the flat track of 000001 traded and ended its round: every track is active.
    assert_eq!(keys(&e, true), all);

    // On Saturday the flat track is not active; the held ones are, whatever traded.
    rig.roll(&mut e, SAT_0030);
    let flat = format!("S|{A1}|000001|0");
    assert_eq!(keys(&e, false), all, "the ledger keeps every track");
    let active = keys(&e, true);
    assert_eq!(active, all.iter().filter(|k| **k != flat).cloned().collect::<Vec<_>>());
    // The other levels are not affected: the fund row still adds up every track.
    let q = answer(&e, &pnl_query(PnlLevel::Fund, only("A001"), true));
    assert_eq!(q.rows.len(), 1);
    assert_eq!(
        q.rows[0].figures,
        row(&k27(&e, PnlLevel::Fund, only("A001")), "F|A001").figures
    );
    // `/admin/pnl` and `/admin/positions` take the same filter.
    let admin = views::pnl(
        &e,
        PnlLevel::Symbol,
        &PnlFilter {
            active_only: true,
            ..PnlFilter::default()
        },
    );
    assert_eq!(admin["rows"].as_array().unwrap().len(), 3);
    assert_eq!(
        views::positions(
            &e,
            &PnlFilter {
                active_only: true,
                ..PnlFilter::default()
            }
        )["positions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // Tuesday: A0010000001 sells all of its 600519 and is flat, yet active for the day.
    rig.roll(&mut e, TUE_0030);
    let sell = Order::new(A1, 9100, "600519", Side::Sell, 1_000, 20261110);
    send(&mut e, &sell.fill(8, 1_000, "111", 1_000), 8);
    let active = keys(&e, true);
    assert!(
        active.contains(&format!("S|{A1}|600519|0")) && !active.contains(&flat),
        "{active:?}"
    );
    assert_eq!(active.len(), 3);
}
