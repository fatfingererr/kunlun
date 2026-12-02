//! kunlun-system's funding transfers in the engine: the account side of the design's worked
//! example (fund `B001`, account `B0010000001`, symbol `600519`; 0.1% fee, 0.05% stamp tax on
//! sells), recalls in part with their reasons, the answer of a transfer kept across restarts and
//! repeated for every later publication, and a WAL replay that books the same lots again.
//!
//! Shares at a cost basis: lots open at the basis and the round starts; a recall closes the round
//! at the basis, realizes the difference to the lots' cost into the realized PnL of earlier days,
//! and writes one FIFO match per lot for kunlun-data; a recall of every share shows the basis as
//! the ended round's LC and ends the round's drawdown window at the realized PnL; the same after a
//! restart from the WAL or a snapshot, and after a rebuild of the recall's day. Conservation: against a transfer at the batch's cost, an allocation at a
//! basis moves exactly the bank's transfer PnL out of the account's total PnL, and a recall at a
//! basis only moves `basis × qty − cost` into its realized PnL.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use kunlun_common::directory::{
    DirectoryPush, FundingLot, FundingTransfer, PublicationHeader, PublishReason, ResultLot, TxnOutcome, TxnResult,
    ViewData,
};
use kunlun_common::engine::EngineOutput;
use kunlun_common::manager::model::{Asset, PartialPolicy, TransferKind};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{
    Amount, Ccy, DrawdownWindow, MatchRecord, PnlLevel, PositionKey, RoundCosts, SymbolKey, TradeClass,
};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings, IngestOutcome};
use kunlun_position::engine::calc::{MarkSource, PnlFigures};
use kunlun_position::engine::FillSource;
use kunlun_position::export::cursor::FillReader;
use kunlun_position::export::{ExportLink, ExportMsg, ExportSettings};
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::wal::WalRecord;

use common::*;

const ACCT: &str = "B0010000001";
const T4: &str = "01JD00000000000000000000T4";
const T5: &str = "01JD00000000000000000000T5";
const T6: &str = "01JD00000000000000000000T6";
const T7: &str = "01JD00000000000000000000T7";
/// 2026-11-03 08:00 Asia/Shanghai.
const NOV3_0800: &str = "2026-11-03T00:00:00Z";
/// 2026-11-04 08:00 Asia/Shanghai.
const NOV4_0800: &str = "2026-11-04T00:00:00Z";

struct Rig {
    cfg: PositionConfig,
    clock: TestClock,
}

impl Rig {
    fn new(dir: &std::path::Path, at: &str) -> Self {
        Self::with_charges(dir, at, "[charges.markets.cna]\nfee = { rate = \"0.001\", side = \"both\" }\ntax = { rate = \"0.0005\", side = \"sell\" }\n")
    }

    /// Fills without fee or tax.
    fn free(dir: &std::path::Path, at: &str) -> Self {
        Self::with_charges(
            dir,
            at,
            "[charges.markets.cna]\nfee = { rate = \"0\" }\ntax = { rate = \"0\" }\n",
        )
    }

    fn with_charges(dir: &std::path::Path, at: &str, charges: &str) -> Self {
        let mut cfg: PositionConfig = kunlun_common::config::parse_toml(charges).unwrap();
        cfg.position.data_dir = dir.join("position");
        cfg.position.wal_initial_mb = 1;
        cfg.rollover.grace_ms = 0;
        Self {
            cfg,
            clock: TestClock::at(at),
        }
    }

    fn open(&self) -> Engine {
        let settings = EngineSettings::from_config(&self.cfg);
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

fn push(generation: u64, transfers: Vec<FundingTransfer>) -> DirectoryPush {
    let header = PublicationHeader {
        generation,
        published_us: 1,
        reason: PublishReason::Scheduled,
        base_generation: None,
        ledger_hwm: 0,
        effective_days: BTreeMap::new(),
    };
    DirectoryPush::build(header, ViewData::Funding(transfers)).unwrap()
}

fn transfer(
    uid: &str,
    seq: u64,
    kind: TransferKind,
    asset: Asset,
    cash: Option<i64>,
    qty: Option<i64>,
) -> FundingTransfer {
    FundingTransfer {
        txn_uid: uid.into(),
        txn_seq: seq,
        kind,
        full_account: fa(ACCT),
        asset,
        amount_minor: cash,
        qty,
        zeroing: false,
        partial_policy: PartialPolicy::Allow,
        lots: vec![],
        requested_us: 1,
        first_generation: 7,
        cost_basis: None,
    }
}

fn stock_key() -> PositionKey {
    PositionKey::new(fa(ACCT), SymbolKey::new(Market::CnA, "600519"), TradeClass::Cash)
}

fn cash(e: &Engine) -> Amount {
    e.recallable_cash(&fa(ACCT), Ccy::CNY).cash
}

fn lots(e: &Engine) -> Vec<(String, i64, String, u32)> {
    e.ledger()
        .book(&stock_key())
        .map(|b| {
            b.lots
                .iter()
                .map(|l| (l.open_exec_id.to_string(), l.qty, l.px.to_string(), l.open_day))
                .collect()
        })
        .unwrap_or_default()
}

fn applied(uid: &str, cash: Option<i64>, qty: Option<i64>) -> TxnResult {
    TxnResult {
        txn_uid: uid.into(),
        outcome: TxnOutcome::Applied,
        applied_amount_minor: cash,
        applied_qty: qty,
        cut_amount_minor: None,
        cut_qty: None,
        reason_code: None,
        lots: vec![],
    }
}

#[test]
fn the_worked_example_on_the_account_side() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path(), NOV3_0800);
    let mut e = rig.open();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261103));

    // Generation 7: CNY 2,000,000.00 and 500,000 shares of the batch B-3 at 1,500.00.
    let mut stock = transfer(
        T5,
        5,
        TransferKind::Allocate,
        Asset::stock("600519"),
        None,
        Some(500_000),
    );
    stock.lots = vec![FundingLot {
        batch_id: "B-3".into(),
        n: 1,
        qty: 500_000,
        px: "1500".into(),
        fee: "0".into(),
        tax: "0".into(),
        origin_day: 20261030,
    }];
    let g7 = push(
        7,
        vec![
            transfer(
                T4,
                4,
                TransferKind::Allocate,
                Asset::cash(Ccy::CNY),
                Some(200_000_000),
                None,
            ),
            stock,
        ],
    );
    let answers = e.apply_funding(&g7).unwrap();
    assert_eq!(
        answers,
        vec![applied(T4, Some(200_000_000), None), applied(T5, None, Some(500_000))]
    );
    assert_eq!(cash(&e), Amount::from_units(2_000_000));
    assert_eq!(
        lots(&e),
        vec![(format!("XFER-{T5}-1"), 500_000, "1500".to_string(), 20261102)],
        "seed lot opened the trading day before"
    );
    // The same publication again: the same answers, nothing booked twice.
    assert_eq!(e.apply_funding(&g7).unwrap(), answers);
    assert_eq!(cash(&e), Amount::from_units(2_000_000));

    // 11-03: buy 1,000 at 1,520, sell 1,000 at 1,550.
    let buy = Order::new(ACCT, 1, "600519", Side::Buy, 1_000, 20261103);
    let sell = Order::new(ACCT, 2, "600519", Side::Sell, 1_000, 20261103);
    assert_eq!(
        send(&mut e, &buy.fill(1, 1_000, "1520", 1_000), 1),
        IngestOutcome::Filled
    );
    assert_eq!(
        send(&mut e, &sell.fill(2, 1_000, "1550", 1_000), 2),
        IngestOutcome::Filled
    );
    assert_eq!(cash(&e), Amount::from_units(2_026_155));
    let f = e.ledger().symbol_figures(&stock_key(), &e.mark_view()).unwrap();
    assert_eq!(f.cum_realized, Amount::from_units(47_675));

    // 11-04 08:00: generation 8 recalls CNY 2,000,000.00 and the 500,000 shares.
    rig.clock.set(NOV4_0800);
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261104));
    let r = e.recallable_cash(&fa(ACCT), Ccy::CNY);
    assert_eq!(
        (r.cash, r.recallable),
        (Amount::from_units(2_026_155), Amount::from_units(2_026_155))
    );
    let g8 = push(
        8,
        vec![
            transfer(
                T6,
                6,
                TransferKind::Recall,
                Asset::cash(Ccy::CNY),
                Some(200_000_000),
                None,
            ),
            transfer(T7, 7, TransferKind::Recall, Asset::stock("600519"), None, Some(500_000)),
        ],
    );
    let answers = e.apply_funding(&g8).unwrap();
    assert_eq!(answers[0], applied(T6, Some(200_000_000), None));
    let buy_exec = "A202611030000000001".to_string();
    assert_eq!(
        answers[1],
        TxnResult {
            lots: vec![
                ResultLot {
                    open_exec_id: format!("XFER-{T5}-1"),
                    batch_id: Some("B-3".into()),
                    qty: 499_000,
                    px: "1500".into(),
                    fee: "0".into(),
                    tax: "0".into(),
                    open_day: 20261102
                },
                ResultLot {
                    open_exec_id: buy_exec,
                    batch_id: None,
                    qty: 1_000,
                    px: "1520".into(),
                    fee: "1520".into(),
                    tax: "0".into(),
                    open_day: 20261103
                },
            ],
            ..applied(T7, None, Some(500_000))
        }
    );
    assert_eq!(
        cash(&e),
        Amount::from_units(26_155),
        "the account keeps its gain in cash"
    );
    assert!(lots(&e).is_empty());
    assert!(e.verify(), "the books and the rollup still agree");
    // Without a cost basis the lots leave at their own cost: nothing is realized, no match is
    // written, and the round ends at the lots' cost.
    let f = e.ledger().symbol_figures(&stock_key(), &e.mark_view()).unwrap();
    assert_eq!(f.cum_realized, Amount::from_units(47_675));
    let closes: Vec<String> = exported(&rig).into_iter().map(|m| m.close_exec_id).collect();
    assert_eq!(
        closes,
        vec!["A202611030000000002".to_string()],
        "only the sale's match, none of the recall"
    );
    assert!(e.ledger().book(&stock_key()).unwrap().basis_closes.is_empty());
    // The round ends with the sale of the 3rd and the lots taken (their fee included).
    let ended = e.ledger().book(&stock_key()).unwrap().round.ended_today.unwrap().1;
    assert_eq!(
        (ended.qty, ended.amt, ended.fee),
        (
            501_000,
            Amount::from_units(1_550_000 + 499_000 * 1_500 + 1_520_000 + 1_520),
            Amount::from_units(1_550)
        )
    );

    // A restart replays the transfers; the answers are kept.
    let before = (e.ledger().state(), e.funding().clone());
    drop(e);
    let mut e = rig.open();
    assert_eq!((e.ledger().state(), e.funding().clone()), before);
    assert_eq!(
        e.apply_funding(&g8).unwrap(),
        answers,
        "answered again, not applied again"
    );
    assert_eq!(cash(&e), Amount::from_units(26_155));
    let transfers: Vec<WalRecord> = wal_records(&rig.cfg.position.data_dir)
        .into_iter()
        .filter(|r| matches!(r, WalRecord::Transfer(_)))
        .collect();
    assert_eq!(transfers.len(), 4, "one record per transfer decided");
    assert!(transfers
        .iter()
        .all(|r| matches!(r, WalRecord::Transfer(t) if t.matches.is_empty() && t.fifo_rev == 0)));
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn units(s: &str) -> Amount {
    s.parse().unwrap()
}

fn key_of(account: &str) -> PositionKey {
    PositionKey::new(fa(account), SymbolKey::new(Market::CnA, "600519"), TradeClass::Cash)
}

/// `qty` shares of 600519 of the bank batch B-3 (price, fee, tax) allocated to `account`, at
/// `basis` when given.
fn shares_in(
    uid: &str,
    seq: u64,
    account: &str,
    qty: i64,
    batch: (&str, &str, &str),
    basis: Option<&str>,
) -> FundingTransfer {
    FundingTransfer {
        full_account: fa(account),
        lots: vec![FundingLot {
            batch_id: "B-3".into(),
            n: 1,
            qty,
            px: batch.0.into(),
            fee: batch.1.into(),
            tax: batch.2.into(),
            origin_day: 20261030,
        }],
        cost_basis: basis.map(str::to_string),
        ..transfer(
            uid,
            seq,
            TransferKind::Allocate,
            Asset::stock("600519"),
            None,
            Some(qty),
        )
    }
}

/// `qty` shares of 600519 recalled from `account`, at `basis` when given.
fn shares_out(uid: &str, seq: u64, account: &str, qty: i64, basis: Option<&str>) -> FundingTransfer {
    FundingTransfer {
        full_account: fa(account),
        cost_basis: basis.map(str::to_string),
        ..transfer(uid, seq, TransferKind::Recall, Asset::stock("600519"), None, Some(qty))
    }
}

/// Every FIFO match the WALs of `rig` export, in WAL order.
fn exported(rig: &Rig) -> Vec<MatchRecord> {
    let dir = &rig.cfg.position.data_dir;
    let mut reader = FillReader::new(dir, FillReader::start_of(dir, None, 0));
    let mut out = Vec::new();
    while let Some(chunk) = reader.next_chunk(10_000, 1 << 24).unwrap() {
        out.extend(chunk.matches);
    }
    out
}

fn figures_of(e: &Engine, account: &str) -> PnlFigures {
    e.ledger().symbol_figures(&key_of(account), &e.mark_view()).unwrap()
}

#[test]
fn shares_move_in_and_out_at_their_cost_basis() {
    // The design's third example: batch B-3 of 1,000 @ 9.00 allocated at 12.00, a buy of 1,000
    // @ 13, and the next morning 500 recalled at 14.00 (no fee or tax on the fills).
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::free(dir.path(), NOV3_0800);
    let mut e = rig.open();
    let book = |e: &Engine| e.ledger().book(&stock_key()).unwrap().clone();
    let alloc = shares_in(T5, 5, ACCT, 1_000, ("9", "0", "0"), Some("12"));
    assert_eq!(
        e.apply_funding(&push(7, vec![alloc])).unwrap(),
        vec![applied(T5, None, Some(1_000))]
    );
    assert_eq!(
        lots(&e),
        vec![(format!("XFER-{T5}-1"), 1_000, "12".to_string(), 20261102)],
        "one lot per batch at the basis"
    );
    let b = book(&e);
    assert_eq!(
        (
            b.avg_cost(2),
            b.lots.front().unwrap().ch,
            b.round.since_day,
            b.round.side
        ),
        (
            Some(px("12.000000")),
            kunlun_common::position::Charges::ZERO,
            20261103,
            1
        )
    );
    assert_eq!(
        e.mark_view().marks(&stock_key().sym).m,
        px("12.000000"),
        "the basis is the mark until the first close"
    );
    assert_eq!(cash(&e), Amount::ZERO, "shares bring no cash");

    let buy = Order::new(ACCT, 1, "600519", Side::Buy, 1_000, 20261103);
    assert_eq!(send(&mut e, &buy.fill(1, 1_000, "13", 1_000), 1), IngestOutcome::Filled);
    assert_eq!(book(&e).avg_cost(2), Some(px("12.500000")));
    let cash_before = cash(&e);
    assert_eq!(cash_before, Amount::from_units(-13_000));
    e.write_snapshot("test");

    rig.clock.set(NOV4_0800);
    e.check_days();
    let g8 = push(8, vec![shares_out(T7, 7, ACCT, 500, Some("14"))]);
    let answers = e.apply_funding(&g8).unwrap();
    // The answer names the lots at their own cost; the bank books the basis.
    assert_eq!(
        answers,
        vec![TxnResult {
            lots: vec![ResultLot {
                open_exec_id: format!("XFER-{T5}-1"),
                batch_id: Some("B-3".into()),
                qty: 500,
                px: "12".into(),
                fee: "0".into(),
                tax: "0".into(),
                open_day: 20261102
            }],
            ..applied(T7, None, Some(500))
        }]
    );
    let b = book(&e);
    assert_eq!(
        (b.round.lc(2), b.avg_cost(2), b.round.since_day),
        (Some(px("14.000000")), Some(px("12.666666")), 20261103)
    );
    let f = e.ledger().symbol_figures(&stock_key(), &e.mark_view()).unwrap();
    assert_eq!(
        (f.realized, f.cum_realized),
        (Amount::ZERO, Amount::from_units(1_000)),
        "the gain is realized with the earlier days"
    );
    assert_eq!(cash(&e), cash_before, "shares leave without cash");
    assert!(e.verify());

    // One match per lot taken, which kunlun-data takes.
    let recall = MatchRecord {
        close_exec_id: format!("RECALL-{T7}"),
        open_exec_id: format!("XFER-{T5}-1"),
        rev: 0,
        trading_day: 20261104,
        market: Market::CnA.as_u8(),
        full_account: ACCT.into(),
        symbol: "600519".into(),
        trade_class: TradeClass::Cash.as_u8(),
        close_order_id: 0,
        open_order_id: 0,
        open_day: 20261102,
        qty: 500,
        open_px: Amount::from_units(12),
        close_px: Amount::from_units(14),
        open_fee: Amount::ZERO,
        open_tax: Amount::ZERO,
        close_fee: Amount::ZERO,
        close_tax: Amount::ZERO,
        cost: Amount::from_units(6_000),
        realized: Amount::from_units(1_000),
    };
    assert_eq!(exported(&rig), vec![recall.clone()]);
    recall.validate().unwrap();

    // The figures kunlun-data stores: the symbol row and the carry row carry the gain in
    // cum_realized, the symbol row the round at the basis.
    let (mut link, mut rx, _) = ExportLink::detached(ExportSettings::from_config(&rig.cfg.data_export));
    let clock = rig.clock.clock();
    link.monotonic = Arc::new(move || clock().timestamp_micros());
    e.attach_export(link);
    e.export_tick();
    let Ok(ExportMsg::Pnl { pnl, .. }) = rx.try_recv() else {
        panic!("the figures are handed to the exporter");
    };
    let row = |prefix: &str| {
        pnl.iter()
            .find(|r| r.node_key == format!("{prefix}|{ACCT}|600519|0"))
            .unwrap()
            .clone()
    };
    let s = row("S");
    assert_eq!(
        (s.level, s.realized, s.cum_realized, s.qty),
        (
            PnlLevel::Symbol.as_u8(),
            Amount::ZERO,
            Amount::from_units(1_000),
            Some(1_500)
        )
    );
    assert_eq!(
        s.round.map(|c| (c.since_day, c.lc, c.lc_qty, c.lc_amt, c.lc_fee)),
        Some((
            20261103,
            Some(px("14.000000")),
            500,
            Amount::from_units(7_000),
            Amount::ZERO
        ))
    );
    assert_eq!(s.avg_cost, Some(units("12.666666")));
    assert_eq!(row("C").cum_realized, Amount::from_units(1_000));
    for r in &pnl {
        r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
    }

    // A restart from the snapshot of the 3rd and the WAL after it books the same, and so does
    // one from a snapshot taken after the recall.
    let before = (e.ledger().state(), e.funding().clone());
    drop(e);
    let mut e = rig.open();
    assert_eq!((e.ledger().state(), e.funding().clone()), before);
    assert_eq!(
        e.apply_funding(&g8).unwrap(),
        answers,
        "answered again, not applied again"
    );
    e.write_snapshot("test");
    drop(e);
    let mut e = rig.open();
    assert_eq!((e.ledger().state(), e.funding().clone()), before);
    assert_eq!(exported(&rig), vec![recall.clone()], "nothing is booked twice");

    // Sales of the day arriving out of ExecID order rebuild the day: its newest revision still
    // holds the recall's match.
    let s1 = Order::new(ACCT, 2, "600519", Side::Sell, 100, 20261104);
    let s2 = Order::new(ACCT, 3, "600519", Side::Sell, 100, 20261104);
    assert_eq!(send(&mut e, &s2.fill(2, 100, "15", 100), 2), IngestOutcome::Filled);
    assert_eq!(send(&mut e, &s1.fill(1, 100, "13", 100), 3), IngestOutcome::Recomputed);
    let day = exported_matches(&rig.cfg.position.data_dir)[&(ACCT.to_string(), "600519".to_string(), 20261104)].clone();
    assert_eq!(day.0, 1, "the rebuilt revision");
    assert!(
        day.1.contains(&format!("RECALL-{T7}<XFER-{T5}-1|500|6000|1000")),
        "{:?}",
        day.1
    );
    assert_eq!(day.1.len(), 3);
    let b = book(&e);
    assert_eq!(
        (b.cum.realized, b.realized, b.round.lc.qty, b.round.lc.amt),
        (
            Amount::from_units(1_000),
            Amount::from_units(400),
            700,
            Amount::from_units(9_800)
        )
    );
    assert!(e.verify());
    let state = e.ledger().state();
    drop(e);
    assert_eq!(rig.open().ledger().state(), state, "the rebuild replays the same");
}

#[test]
fn a_recall_of_every_share_shows_the_basis_as_the_ended_round() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::free(dir.path(), NOV3_0800);
    let mut e = rig.open();
    e.apply_funding(&push(
        1,
        vec![shares_in(T5, 5, ACCT, 1_000, ("9", "0", "0"), Some("12"))],
    ))
    .unwrap();
    rig.clock.set(NOV4_0800);
    e.check_days();
    let mut all = shares_out(T7, 7, ACCT, 0, Some("14"));
    (all.zeroing, all.qty) = (true, None);
    let answer = &e.apply_funding(&push(2, vec![all])).unwrap()[0];
    assert_eq!((answer.outcome, answer.applied_qty), (TxnOutcome::Applied, Some(1_000)));
    let b = e.ledger().book(&stock_key()).unwrap();
    assert_eq!(b.qty(), 0);
    assert_eq!(
        b.round.costs(2),
        Some(RoundCosts {
            ended_lc: Some(px("14.000000")),
            ended_qty: 1_000,
            ..RoundCosts::default()
        }),
        "the flat row shows the basis all day"
    );
    assert_eq!(b.cum.realized, Amount::from_units(2_000));
    // The drawdown window ends with the round, whose P&L is the 2,000 the recall realized.
    assert_eq!(
        (b.dd.window, b.dd.ended.map(|x| x.pnl)),
        (None, Some(Amount::from_units(2_000)))
    );
    assert!(e.verify());
    // A buy later that day starts the next round; the ended one stays until the rollover.
    let buy = Order::new(ACCT, 1, "600519", Side::Buy, 100, 20261104);
    assert_eq!(send(&mut e, &buy.fill(1, 100, "13", 100), 1), IngestOutcome::Filled);
    let c = e.ledger().book(&stock_key()).unwrap().round.costs(2).unwrap();
    assert_eq!(
        (c.since_day, c.ended_lc, c.ended_qty),
        (20261104, Some(px("14.000000")), 1_000)
    );
    let d = e.ledger().book(&stock_key()).unwrap().dd;
    assert_eq!(
        (d.window, d.ended.map(|x| x.pnl)),
        (
            Some(DrawdownWindow::start(20261104, Amount::from_units(2_000))),
            Some(Amount::from_units(2_000))
        )
    );
}

#[test]
fn the_drawdown_denominator_follows_the_deposits() {
    use kunlun_common::position::admin::{PnlQuery, PositionFilter};
    use kunlun_common::position::{FundScope, PositionAdminQuery};
    use kunlun_position::query::system::answer;

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path(), NOV3_0800);
    let mut e = rig.open();
    let other = "B0010000002";
    // CNY 2,000,000.00 to the account, 500,000.00 to another account of the fund (no positions).
    let mut to_other = transfer(
        "01JD000000000000000000C0B1",
        5,
        TransferKind::Allocate,
        Asset::cash(Ccy::CNY),
        Some(50_000_000),
        None,
    );
    to_other.full_account = fa(other);
    e.apply_funding(&push(
        7,
        vec![
            transfer(
                T4,
                4,
                TransferKind::Allocate,
                Asset::cash(Ccy::CNY),
                Some(200_000_000),
                None,
            ),
            to_other,
        ],
    ))
    .unwrap();
    let buy = Order::new(ACCT, 1, "600519", Side::Buy, 1_000, 20261103);
    assert_eq!(
        send(&mut e, &buy.fill(1, 1_000, "1520", 1_000), 1),
        IngestOutcome::Filled
    );
    let rows = |e: &Engine, level| {
        answer(
            e,
            &PositionAdminQuery::Pnl(PnlQuery {
                request_id: 1,
                level,
                funds: FundScope::All,
                filter: PositionFilter::default(),
            }),
        )
        .rows
    };
    let capital = |e: &Engine, level, node: &str| {
        rows(e, level)
            .into_iter()
            .find(|r| r.node_key == node)
            .unwrap_or_else(|| panic!("no row {node}"))
            .mdd_capital
    };
    // The running round has its window and the account's deposits; the account, its fund, and
    // the total have no window before their first close, so no denominator either.
    assert_eq!(
        capital(&e, PnlLevel::Symbol, &format!("S|{ACCT}|600519|0")),
        Some(Amount::from_units(2_000_000))
    );
    assert_eq!(capital(&e, PnlLevel::Account, &format!("A|{ACCT}")), None);

    // After the first close: the fund's denominator is the sum of its accounts' deposits, those of
    // an account without positions included; the total's that of every account.
    rig.clock.set(NOV4_0800);
    e.check_days();
    assert_eq!(
        capital(&e, PnlLevel::Account, &format!("A|{ACCT}")),
        Some(Amount::from_units(2_000_000))
    );
    assert_eq!(
        capital(&e, PnlLevel::Fund, "F|B001"),
        Some(Amount::from_units(2_500_000))
    );
    assert_eq!(capital(&e, PnlLevel::Total, "T"), Some(Amount::from_units(2_500_000)));
    let acct = rows(&e, PnlLevel::Account)
        .into_iter()
        .find(|r| r.node_key == format!("A|{ACCT}"))
        .unwrap();
    let shown = acct.drawdown_shown().unwrap();
    assert_eq!(
        (
            acct.drawdown_window().map(|w| w.since_day),
            shown.mdd_bp,
            shown.recovery_centi
        ),
        (Some(20261103), Some(0), 0)
    );

    // CNY 300,000.00 recalled: the rows whose denominator moved go out to kunlun-data again.
    let (mut link, mut rx, _) = ExportLink::detached(ExportSettings::from_config(&rig.cfg.data_export));
    let clock = rig.clock.clock();
    link.monotonic = Arc::new(move || clock().timestamp_micros());
    e.attach_export(link);
    e.export_tick();
    assert!(
        matches!(rx.try_recv(), Ok(ExportMsg::Pnl { .. })),
        "the first send of everything"
    );
    let back = transfer(
        "01JD000000000000000000C0A2",
        6,
        TransferKind::Recall,
        Asset::cash(Ccy::CNY),
        Some(30_000_000),
        None,
    );
    assert_eq!(
        e.apply_funding(&push(8, vec![back])).unwrap()[0].applied_amount_minor,
        Some(30_000_000)
    );
    rig.clock.set("2026-11-04T00:00:05Z");
    e.export_tick();
    let Ok(ExportMsg::Pnl { pnl, .. }) = rx.try_recv() else {
        panic!("the rows of the moved denominators are handed to the exporter");
    };
    let mut sent: Vec<(String, Option<Amount>)> = pnl
        .iter()
        .map(|r| (r.node_key.clone(), r.drawdown.and_then(|d| d.capital)))
        .collect();
    sent.sort();
    let want = |n: i64| Some(Amount::from_units(n));
    assert_eq!(
        sent,
        vec![
            (format!("A|{ACCT}"), want(1_700_000)),
            ("F|B001".to_string(), want(2_200_000)),
            (format!("S|{ACCT}|600519|0"), want(1_700_000)),
            ("T".to_string(), want(2_200_000)),
        ]
    );
    for r in &pnl {
        r.validate().unwrap_or_else(|err| panic!("{}: {err}", r.node_key));
    }
    assert_eq!(
        capital(&e, PnlLevel::Symbol, &format!("S|{ACCT}|600519|0")),
        Some(Amount::from_units(1_700_000))
    );
}

/// Total PnL of an account in 600519: realized since first booked plus unrealized.
fn total(f: &PnlFigures) -> Amount {
    f.cum_realized + f.unrealized
}

/// Cost of the lots of an answer (price × quantity, fee, tax).
fn answer_cost(r: &TxnResult) -> Amount {
    r.lots
        .iter()
        .map(|l| Amount::per_unit(&px(&l.px)).saturating_mul_qty(l.qty) + units(&l.fee) + units(&l.tax))
        .sum()
}

#[test]
fn the_fund_total_is_the_same_whatever_the_cost_basis() {
    // Three accounts take the same 1,000 shares of the batch B-3 (9.00 with 9.00 fee and 4.50 tax)
    // and trade the same: A allocated at 12.00 and recalled at 14.00, B moved at the lots' own
    // cost both ways, C allocated at 12.00 and recalled at the lots' cost.
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path(), NOV3_0800);
    let mut e = rig.open();
    let (a, b, c) = ("B0010000001", "B0010000002", "B0010000003");
    let batch = ("9", "9", "4.5");
    e.apply_funding(&push(
        1,
        vec![
            shares_in("01JD000000000000000000S0A1", 1, a, 1_000, batch, Some("12")),
            shares_in("01JD000000000000000000S0B1", 2, b, 1_000, batch, None),
            shares_in("01JD000000000000000000S0C1", 3, c, 1_000, batch, Some("12")),
        ],
    ))
    .unwrap();
    // The bank's transfer PnL of an allocation at the basis: 12,000 − (9,000 + 9 + 4.50).
    let transfer_pnl = units("2986.5");
    for (i, acct) in [a, b, c].into_iter().enumerate() {
        let id = i as u64 + 1;
        assert_eq!(
            send(
                &mut e,
                &Order::new(acct, id, "600519", Side::Buy, 1_000, 20261103).fill(id, 1_000, "13", 1_000),
                id
            ),
            IngestOutcome::Filled
        );
    }
    let (fa_, fb, fc) = (figures_of(&e, a), figures_of(&e, b), figures_of(&e, c));
    assert_eq!(
        total(&fb) - total(&fa_),
        transfer_pnl,
        "the allocation at the basis moves the bank's transfer PnL out of the account"
    );
    assert_eq!(fa_, fc);

    rig.clock.set(NOV4_0800);
    e.check_days();
    let answers = e
        .apply_funding(&push(
            2,
            vec![
                shares_out("01JD000000000000000000S0A2", 4, a, 500, Some("14")),
                shares_out("01JD000000000000000000S0B2", 5, b, 500, None),
                shares_out("01JD000000000000000000S0C2", 6, c, 500, None),
            ],
        ))
        .unwrap();
    assert!(answers.iter().all(|r| r.applied_qty == Some(500)), "{answers:?}");
    // The bank holds the recalled shares at the basis (A) or at the cost of the lots it took
    // back (B, C): 7,000.00, 4,506.75, 6,000.00.
    let bank_cost = [
        Amount::from_units(7_000),
        answer_cost(&answers[1]),
        answer_cost(&answers[2]),
    ];
    assert_eq!(
        (bank_cost[1], bank_cost[2]),
        (units("4506.75"), Amount::from_units(6_000))
    );
    let bank_pnl = [transfer_pnl, Amount::ZERO, transfer_pnl];
    let check = |e: &Engine, when: &str| {
        let (fa_, fc) = (figures_of(e, a), figures_of(e, c));
        // The recall at the basis only moves 14 × 500 − 6,000 into the realized PnL.
        assert_eq!(
            PnlFigures {
                cum_realized: fc.cum_realized + Amount::from_units(1_000),
                ..fc
            },
            fa_,
            "{when}"
        );
        let m = Amount::per_unit(&e.mark_view().marks(&stock_key().sym).m);
        let fund: Vec<Amount> = [a, b, c]
            .iter()
            .enumerate()
            .map(|(i, acct)| total(&figures_of(e, acct)) + bank_pnl[i] + m.saturating_mul_qty(500) - bank_cost[i])
            .collect();
        assert!(fund.iter().all(|x| *x == fund[0]), "{when}: fund totals {fund:?}");
    };
    check(&e, "after the recall");
    for (i, acct) in [a, b, c].into_iter().enumerate() {
        let id = i as u64 + 11;
        assert_eq!(
            send(
                &mut e,
                &Order::new(acct, id, "600519", Side::Sell, 200, 20261104).fill(id, 200, "15", 200),
                id
            ),
            IngestOutcome::Filled
        );
    }
    check(&e, "after the sales");
    assert!(e.verify());
    let recall: Vec<String> = exported(&rig)
        .iter()
        .filter(|m| m.close_exec_id.starts_with("RECALL-"))
        .map(|m| m.full_account.clone())
        .collect();
    assert_eq!(recall, vec![a.to_string()], "only the recall at a basis writes a match");
}

#[test]
fn recalls_are_cut_to_what_is_free_and_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path(), NOV3_0800);
    let mut e = rig.open();
    let mut stock = transfer(
        "01JD000000000000000000S001",
        1,
        TransferKind::Allocate,
        Asset::stock("600519"),
        None,
        Some(1_000),
    );
    stock.lots = vec![FundingLot {
        batch_id: "B-1".into(),
        n: 1,
        qty: 1_000,
        px: "100".into(),
        fee: "0".into(),
        tax: "0".into(),
        origin_day: 20261030,
    }];
    e.apply_funding(&push(
        1,
        vec![
            transfer(
                "01JD000000000000000000C001",
                2,
                TransferKind::Allocate,
                Asset::cash(Ccy::CNY),
                Some(100_000_000),
                None,
            ),
            stock,
        ],
    ))
    .unwrap();
    // An open buy of 100 at 5,000 holds 500,000.00; an open sell holds 300 shares.
    let mut ack = Order::new(ACCT, 9, "600000", Side::Buy, 100, 20261103).new_ack(1);
    if let EngineOutput::Exec(x) = &mut ack {
        x.price = Some("5000".parse().unwrap());
    }
    assert_eq!(send(&mut e, &ack, 1), IngestOutcome::OrderEvent);
    assert_eq!(
        send(
            &mut e,
            &Order::new(ACCT, 10, "600519", Side::Sell, 300, 20261103).new_ack(2),
            2
        ),
        IngestOutcome::OrderEvent
    );
    let r = e.recallable_cash(&fa(ACCT), Ccy::CNY);
    assert_eq!(
        (r.cash, r.orders, r.recallable),
        (
            Amount::from_units(1_000_000),
            Amount::from_units(500_000),
            Amount::from_units(500_000)
        )
    );
    assert_eq!(e.sellable(&stock_key()), (1_000, 700));

    let cash = |uid: &str, seq, amount, policy| FundingTransfer {
        partial_policy: policy,
        ..transfer(
            uid,
            seq,
            TransferKind::Recall,
            Asset::cash(Ccy::CNY),
            Some(amount),
            None,
        )
    };
    let shares = |uid: &str, seq, q| transfer(uid, seq, TransferKind::Recall, Asset::stock("600519"), None, Some(q));
    let answers = e
        .apply_funding(&push(
            2,
            vec![
                cash("01JD000000000000000000C002", 3, 80_000_000, PartialPolicy::Allow),
                cash("01JD000000000000000000C003", 4, 80_000_000, PartialPolicy::Deny),
                shares("01JD000000000000000000S002", 5, 1_000),
            ],
        ))
        .unwrap();
    let a = &answers[0];
    assert_eq!(
        (
            a.outcome,
            a.applied_amount_minor,
            a.cut_amount_minor,
            a.reason_code.as_deref()
        ),
        (
            TxnOutcome::AppliedPartial,
            Some(50_000_000),
            Some(30_000_000),
            Some("open_orders")
        )
    );
    let b = &answers[1];
    assert_eq!(
        (
            b.outcome,
            b.applied_amount_minor,
            b.cut_amount_minor,
            b.reason_code.as_deref()
        ),
        (
            TxnOutcome::ApplyRejected,
            None,
            Some(80_000_000),
            Some("insufficient_recallable_cash")
        ),
        "the policy takes nothing when less is free"
    );
    let c = &answers[2];
    assert_eq!(
        (c.outcome, c.applied_qty, c.cut_qty, c.reason_code.as_deref()),
        (TxnOutcome::AppliedPartial, Some(700), Some(300), Some("open_orders"))
    );
    assert_eq!(
        c.lots.iter().map(|l| (l.batch_id.clone(), l.qty)).collect::<Vec<_>>(),
        vec![(Some("B-1".to_string()), 700)]
    );
    assert_eq!(e.sellable(&stock_key()), (300, 0));
    // More than the account ever held: cut for want of cash.
    let d = &e
        .apply_funding(&push(
            3,
            vec![cash("01JD000000000000000000C004", 6, 900_000_000, PartialPolicy::Allow)],
        ))
        .unwrap()[0];
    assert_eq!(
        (d.outcome, d.reason_code.as_deref()),
        (TxnOutcome::ApplyRejected, Some("insufficient_recallable_cash"))
    );

    // A track that traded today keeps its shares until the next day.
    let s = Order::new(ACCT, 11, "600519", Side::Sell, 100, 20261103);
    assert_eq!(send(&mut e, &s.fill(3, 100, "101", 100), 3), IngestOutcome::Filled);
    let t = &e
        .apply_funding(&push(4, vec![shares("01JD000000000000000000S003", 7, 100)]))
        .unwrap()[0];
    assert_eq!(
        (t.outcome, t.reason_code.as_deref()),
        (TxnOutcome::ApplyRejected, Some("trading_day_started"))
    );

    // Zeroing takes everything recallable; with orders still holding cash it is partial.
    let mut z = transfer(
        "01JD000000000000000000C005",
        8,
        TransferKind::Recall,
        Asset::cash(Ccy::CNY),
        None,
        None,
    );
    z.zeroing = true;
    let before = e.recallable_cash(&fa(ACCT), Ccy::CNY);
    let zr = &e.apply_funding(&push(5, vec![z])).unwrap()[0];
    assert_eq!(zr.outcome, TxnOutcome::AppliedPartial);
    assert_eq!(
        zr.applied_amount_minor,
        Some(kunlun_position::funding::to_minor(before.recallable, 2))
    );
    assert!(zr.applied_amount_minor.unwrap() > 0);
    assert!(e.recallable_cash(&fa(ACCT), Ccy::CNY).recallable.is_zero());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_funding_view_applies_through_the_engine_task() {
    use kunlun_common::directory::consumer::{ConsumerSettings, ViewConsumer};
    use kunlun_common::directory::{AckStatus, DirectoryView};
    use kunlun_position::directory::{FundingView, SERVICE};
    use kunlun_position::engine::actor::{self, EngineTimers};

    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path(), NOV3_0800);
    let e = rig.open();
    let (handle, inbox) = actor::channel(16);
    let task = tokio::spawn(e.run(inbox, EngineTimers::from_config(&rig.cfg)));
    let settings = ConsumerSettings {
        service: SERVICE.into(),
        view: DirectoryView::Funding,
        last_applied: dir.path().join("directory-funding.json"),
        request_timeout: std::time::Duration::from_secs(1),
        retry_interval: std::time::Duration::from_millis(100),
    };
    let view = ViewConsumer::new(settings.clone(), Arc::new(FundingView::new(handle.clone())));
    let payload = push(
        3,
        vec![transfer(
            T4,
            4,
            TransferKind::Allocate,
            Asset::cash(Ccy::CNY),
            Some(200_000_000),
            None,
        )],
    )
    .encode()
    .unwrap();
    let v = view.clone();
    let p = payload.clone();
    let ack = tokio::task::spawn_blocking(move || v.handle(&p)).await.unwrap();
    assert_eq!((ack.status, ack.consumer.as_str()), (AckStatus::Applied, SERVICE));
    assert_eq!(ack.txn_results, vec![applied(T4, Some(200_000_000), None)]);
    // A consumer started again restores the last-applied publication through the engine, which
    // answers from what it booked.
    let again = ViewConsumer::new(settings, Arc::new(FundingView::new(handle.clone())));
    let a = again.clone();
    assert_eq!(tokio::task::spawn_blocking(move || a.restore()).await.unwrap(), Some(3));
    let ack = tokio::task::spawn_blocking(move || again.handle(&payload))
        .await
        .unwrap();
    assert_eq!(ack.txn_results, vec![applied(T4, Some(200_000_000), None)]);
    let cash = handle
        .query(|e| e.recallable_cash(&fa(ACCT), Ccy::CNY).cash)
        .await
        .unwrap();
    assert_eq!(cash, Amount::from_units(2_000_000), "booked once");
    handle.shutdown().await.unwrap();
    let _ = task.await;
}

#[test]
fn fx_cash_is_on_margin_an_unrealized_loss_holds_part_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path(), NOV3_0800);
    let mut e = rig.open();
    let fx_day = e.ledger().day(Market::Fx).unwrap();
    let usd = |uid: &str, seq, kind, amount| transfer(uid, seq, kind, Asset::cash(Ccy::USD), Some(amount), None);
    e.apply_funding(&push(
        1,
        vec![usd("01JD000000000000000000U001", 1, TransferKind::Allocate, 1_000_000)],
    ))
    .unwrap();
    // 100,000 EURUSD bought at 1.10000 (fee 110.00); another account trades at 1.09000.
    assert_eq!(
        send(
            &mut e,
            &Order::new(ACCT, 1, "EURUSD", Side::Buy, 100_000, fx_day).fill(1, 100_000, "1.10000", 100_000),
            1
        ),
        IngestOutcome::Filled
    );
    assert_eq!(
        send(
            &mut e,
            &Order::new("A0020000001", 2, "EURUSD", Side::Buy, 1, fx_day).fill(2, 1, "1.09000", 1),
            2
        ),
        IngestOutcome::Filled
    );
    let r = e.recallable_cash(&fa(ACCT), Ccy::USD);
    assert_eq!(
        (r.cash, r.margin, r.recallable),
        (
            Amount::from_units(10_000),
            Amount::from_units(1_110),
            Amount::from_units(8_890)
        ),
        "the buy settles nothing; the loss and its fee are held"
    );
    let a = &e
        .apply_funding(&push(
            2,
            vec![usd("01JD000000000000000000U002", 2, TransferKind::Recall, 900_000)],
        ))
        .unwrap()[0];
    assert_eq!(
        (
            a.outcome,
            a.applied_amount_minor,
            a.cut_amount_minor,
            a.reason_code.as_deref()
        ),
        (
            TxnOutcome::AppliedPartial,
            Some(889_000),
            Some(11_000),
            Some("insufficient_recallable_cash")
        )
    );
    assert_eq!(e.recallable_cash(&fa(ACCT), Ccy::USD).cash, Amount::from_units(1_110));
}
