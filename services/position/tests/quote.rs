//! Quotes: marks from quotes, staleness, closes, and the poll list.
//!
//! Engine level (no network): a quote becomes the mark of its symbol and only the nodes holding
//! it are sent to kunlun-data again; a stale quote gives way to the last trade; the quote's
//! previous close fills in for a symbol without a frozen close; its official close becomes the
//! day's close at the rollover; the poll list follows positions opening and closing, the
//! trading day, and the watchlist file.
//!
//! Whole service with a quotes file and a stand-in kunlun-data: a price written to the file
//! reaches `/admin/pnl` and the exported `position_pnl` records within one poll plus the flush
//! interval; when the file goes away the poller counts failures, the mark falls back to the last
//! trade once the quote is stale, and fills are booked as before.
//!
//! Whole service polling a stand-in quote service (`[quote] source = "service"`) with
//! `[calendar] source = "quote"`: the first query asks for the trading calendar and the next ones
//! within 60 s do not; an answer without one leaves the holiday file in use, the first query after
//! 60 s asks again, and the calendar of its answer decides the target day.

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::engine::EngineOutput;
use kunlun_common::market::trading_calendar::{sha256_of, CalendarSnapshot};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, MarkKind, MarkRecord, PnlLevel, PnlRecord, PositionBatch, SymbolKey};
use kunlun_common::quote::{QuoteRequest, QuoteResponse, QuoteSnapshot, QuoteStatus, QuoteSymbol};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_OK};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings};
use kunlun_position::engine::FillSource;
use kunlun_position::export::{ExportLink, ExportMsg, ExportSettings};
use kunlun_position::intake::decode::{self, DecodeCtx};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::query::views::{self, PnlFilter};
use kunlun_position::quote::QuoteUpdate;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::eod;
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

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn sym(s: &str) -> SymbolKey {
    SymbolKey::new(Market::CnA, s)
}

fn quote(symbol: &str, last: Option<&str>, prev_close: Option<&str>, close: Option<&str>) -> QuoteSnapshot {
    QuoteSnapshot {
        market: 2,
        symbol: symbol.into(),
        trading_day: 20261030,
        last: last.map(String::from),
        bid: None,
        ask: None,
        prev_close: prev_close.map(String::from),
        close: close.map(String::from),
        ts_us: 1_793_334_000_500_000,
        status: QuoteStatus::Normal,
        ..QuoteSnapshot::default()
    }
}

fn update(quotes: Vec<QuoteSnapshot>, unknown: &[(u8, &str)]) -> QuoteUpdate {
    QuoteUpdate {
        quotes,
        unknown: unknown
            .iter()
            .map(|(m, s)| QuoteSymbol {
                market: *m,
                symbol: (*s).into(),
            })
            .collect(),
        bars: Vec::new(),
    }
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
        cfg.data_export.pnl_flush_ms = 10;
        cfg.data_export.mark_refresh_ms = kunlun_position::config::MarkRefreshConfig {
            total: 10,
            fund: 10,
            account: 10,
            symbol: 10,
            order: 10,
        };
        cfg.quote.stale_ms = 2_000;
        cfg.quote.poll_interval_ms = 1_000;
        cfg.quote.watchlist_file = dir.join("quote_watchlist.toml");
        Self {
            cfg,
            clock: TestClock::at(T0),
        }
    }

    fn open(&self) -> (Engine, mpsc::Receiver<ExportMsg>) {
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
        let (mut link, rx, _) = ExportLink::detached(ExportSettings::from_config(&self.cfg.data_export));
        let clock = self.clock.clock();
        link.monotonic = Arc::new(move || clock().timestamp_micros());
        e.attach_export(link);
        (e, rx)
    }
}

fn send_all(e: &mut Engine, outs: &[EngineOutput], first_seq: u64) {
    for (i, o) in outs.iter().enumerate() {
        let seq = first_seq + i as u64;
        let report = decode::decode(
            frame(o, 1000 + seq, seq, false),
            &DecodeCtx::default(),
            FillSource::Live,
        )
        .unwrap();
        e.ingest(report);
    }
}

/// The PnL and mark records of the next flush (nothing when nothing is due).
fn flush(e: &mut Engine, rx: &mut mpsc::Receiver<ExportMsg>) -> (Vec<PnlRecord>, Vec<MarkRecord>) {
    e.export_tick();
    match rx.try_recv() {
        Ok(ExportMsg::Pnl { pnl, marks }) => (pnl, marks),
        Ok(other) => panic!("expected PnL, got {other:?}"),
        Err(_) => (Vec::new(), Vec::new()),
    }
}

fn total(e: &Engine) -> Value {
    views::pnl(e, PnlLevel::Total, &PnlFilter::default())["rows"][0].clone()
}

fn mark_row(e: &Engine, symbol: &str) -> Value {
    let v = views::marks(e);
    v["marks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == symbol)
        .unwrap_or_else(|| panic!("no {symbol} in {v}"))
        .clone()
}

#[test]
fn a_quote_becomes_the_mark_and_only_its_holders_are_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    let (all, _) = flush(&mut e, &mut rx);
    assert!(!all.is_empty(), "the first flush sends everything");
    // The last trade (109) is the mark until a quote arrives.
    assert_eq!(
        e.marks().mark(&sym("600519"), e.now_us()).unwrap().kind,
        MarkKind::LastTrade
    );

    rig.clock.set("2026-10-30T03:00:01Z");
    let moved = e.apply_quotes(update(
        vec![
            quote("600519", Some("108.00"), Some("105.00"), None),
            quote("000001", Some("12.30"), None, None),
        ],
        &[(1, "GBPUSD")],
    ));
    assert_eq!(moved, BTreeSet::from([sym("600519"), sym("000001")]));
    let t = total(&e);
    assert_eq!(
        [amt(&t["day_pnl"]), amt(&t["day_net"]), amt(&t["unrealized"])],
        [a("21500"), a("20922.5"), a("11132.5")],
        "{t}"
    );
    assert_eq!(t["mark_kinds"]["quote"], 1, "{t}");
    let m = mark_row(&e, "600519");
    assert_eq!(
        (m["mark"].as_str(), m["mark_kind"].as_str(), m["prev_close"].as_str()),
        (Some("108.00"), Some("quote"), Some("105.00")),
        "{m}"
    );
    assert_eq!(
        (
            m["quote"]["status"].as_str(),
            m["quote"]["stale"].as_bool(),
            m["quote"]["received_us"].as_i64()
        ),
        (Some("normal"), Some(false), Some(e.now_us())),
        "{m}"
    );
    assert_eq!(m["quote_prev_close"]["price"], "105.00");

    // Every node holding 600519 goes out again with the quote; 000001 has no holder.
    rig.clock.set("2026-10-30T03:00:02Z");
    let (pnl, marks) = flush(&mut e, &mut rx);
    let keys: BTreeSet<&str> = pnl.iter().map(|r| r.node_key.as_str()).collect();
    for k in [
        "T",
        "F|A001",
        "F|B002",
        "A|A0010000001",
        "S|A0010000001|600519|0",
        "O|9001",
        "C|A0010000001|600519|0",
    ] {
        assert!(keys.contains(k), "{k} missing from {keys:?}");
    }
    let t = pnl.iter().find(|r| r.node_key == "T").unwrap();
    assert_eq!(t.day_pnl, a("21500"));
    let s = pnl.iter().find(|r| r.node_key == "S|A0010000001|600519|0").unwrap();
    assert_eq!((s.mark, s.mark_kind.as_str()), (Some(a("108")), "quote"));
    assert_eq!(marks.len(), 1, "only held symbols are sent: {marks:?}");
    assert_eq!(
        (
            marks[0].symbol.as_str(),
            marks[0].kind.as_str(),
            marks[0].mark,
            marks[0].prev_close
        ),
        ("600519", "quote", a("108"), Some(a("105")))
    );

    // The same price again moves nothing and sends nothing.
    rig.clock.set("2026-10-30T03:00:02.500Z");
    assert!(e
        .apply_quotes(update(vec![quote("600519", Some("108.00"), Some("105.00"), None)], &[]))
        .is_empty());
    assert_eq!(flush(&mut e, &mut rx), (Vec::new(), Vec::new()));
    let w = views::watchlist(&e);
    let row = |s: &str| {
        w["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["symbol"] == s)
            .cloned()
    };
    let held = row("600519").unwrap();
    assert_eq!(held["sources"], serde_json::json!(["held", "traded"]));
    assert_eq!(held["last_quote_us"].as_i64(), Some(e.now_us()));
    assert!(row("000001").is_none(), "quotes do not put symbols on the list");
    assert_eq!(w["quote"]["enabled"], false, "no poller attached");
}

#[test]
fn a_stale_quote_gives_way_to_the_last_trade() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    flush(&mut e, &mut rx);
    e.apply_quotes(update(vec![quote("600519", Some("108.00"), None, None)], &[]));
    e.quote_tick();
    rig.clock.set("2026-10-30T03:00:01Z");
    let (_, sent) = flush(&mut e, &mut rx);
    assert_eq!(sent.iter().map(|m| m.kind.as_str()).collect::<Vec<_>>(), ["quote"]);
    assert_eq!(amt(&total(&e)["day_pnl"]), a("21500"));

    // Not received for more than stale_ms: the last trade (109) is the mark again.
    rig.clock.set("2026-10-30T03:00:02.001Z");
    e.quote_tick();
    let t = total(&e);
    assert_eq!(
        [amt(&t["day_pnl"]), amt(&t["day_net"])],
        [a("24000"), a("23422.5")],
        "{t}"
    );
    assert_eq!(t["mark_kinds"]["last_trade"], 1);
    let m = mark_row(&e, "600519");
    assert_eq!(
        (
            m["mark_kind"].as_str(),
            m["quote"]["stale"].as_bool(),
            m["quote"]["price"].as_str()
        ),
        (Some("last_trade"), Some(true), Some("108.00")),
        "{m}"
    );
    rig.clock.set("2026-10-30T03:00:03Z");
    let (pnl, marks) = flush(&mut e, &mut rx);
    assert_eq!(
        pnl.iter().find(|r| r.node_key == "T").map(|r| r.day_pnl),
        Some(a("24000")),
        "the change is sent"
    );
    assert_eq!(
        marks.iter().map(|m| m.kind.as_str()).collect::<Vec<_>>(),
        ["last_trade"]
    );
    // The last trade is older than the quote; its record is stamped after the quote's, so the
    // database (which keeps the newest stamp) takes it.
    assert_eq!(marks[0].ts_us, sent[0].ts_us + 1);
    // A quote the source reports stale does not become the mark either.
    let stale = QuoteSnapshot {
        status: QuoteStatus::Stale,
        ..quote("600519", Some("107.00"), None, None)
    };
    e.apply_quotes(update(vec![stale], &[]));
    assert_eq!(
        e.marks().mark(&sym("600519"), e.now_us()).unwrap().kind,
        MarkKind::LastTrade
    );
    // A quote without a price for a mark clears the quote.
    e.apply_quotes(update(vec![quote("600519", None, None, None)], &[]));
    assert!(e.marks().quote_entry(&sym("600519")).is_none());
    // Fills are booked as before.
    let o = Order::new("A0010000002", 9010, "600519", Side::Sell, 1000, 20261030);
    send_all(&mut e, &[o.new_ack(11), o.fill(12, 1000, "108.50", 1000)], 20);
    assert_eq!(
        e.ledger()
            .book(&kunlun_common::position::PositionKey::new(
                fa("A0010000002"),
                sym("600519"),
                kunlun_common::position::TradeClass::Cash
            ))
            .unwrap()
            .qty(),
        0
    );
    assert_eq!(e.marks().mark(&sym("600519"), e.now_us()).unwrap().price, px("108.50"));
}

#[test]
fn quote_closes_and_previous_closes_follow_the_trading_day() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    let (mut e, mut rx) = rig.open();
    send_all(&mut e, &example_4_reports(), 1);
    flush(&mut e, &mut rx);
    // A previous close of another trading day is not this day's.
    let mut other_day = quote("600519", Some("108.00"), Some("99.00"), None);
    other_day.trading_day = 20261029;
    e.apply_quotes(update(vec![other_day], &[]));
    assert_eq!(e.marks().prev_close(&sym("600519")), None);
    // The official close of the day is the close at the rollover, whatever the mark.
    e.apply_quotes(update(
        vec![quote("600519", Some("108.00"), Some("105.00"), Some("108.50"))],
        &[],
    ));
    assert_eq!(e.marks().prev_close(&sym("600519")), Some(px("105.00")));
    // 2026-10-30 16:00 UTC = midnight in Shanghai: the A-share market rolls to 20261031.
    rig.clock.set("2026-10-30T16:00:00Z");
    e.check_days();
    assert_eq!(e.ledger().day(Market::CnA), Some(20261031));
    let m = e.marks().mark(&sym("600519"), e.now_us()).unwrap();
    assert_eq!((m.price, m.kind), (px("108.50"), MarkKind::PrevClose));
    assert_eq!(e.marks().prev_close(&sym("600519")), Some(px("108.50")));
    let eod = eod::read_day(&rig.cfg.position.data_dir, Market::CnA, 20261030)
        .unwrap()
        .unwrap();
    assert_eq!(eod.summary["closes"][0]["close"], "108.50", "{}", eod.summary);
    assert_eq!(eod.summary["closes"][0]["prev_close"], "105.00", "{}", eod.summary);
    // Quotes of the rolled day are gone; the symbol is still held, so it stays on the list.
    assert!(e.marks().state().quote.is_empty() && e.marks().state().quote_close.is_empty());
    let w = views::watchlist(&e);
    assert_eq!(w["symbols"][0]["sources"], serde_json::json!(["held"]));
    // The carry of the new day is measured from the official close.
    e.apply_quotes(QuoteUpdate {
        quotes: vec![QuoteSnapshot {
            trading_day: 20261031,
            ..quote("600519", Some("110.50"), Some("108.50"), None)
        }],
        unknown: Vec::new(),
        bars: Vec::new(),
    });
    let t = total(&e);
    assert_eq!(amt(&t["carry"]), a("5000"), "2,500 carried × (110.50 − 108.50): {t}");
}

#[test]
fn the_poll_list_follows_positions_the_day_and_the_watchlist() {
    let dir = tempfile::tempdir().unwrap();
    let rig = Rig::new(dir.path());
    std::fs::write(&rig.cfg.quote.watchlist_file, "fx = [\"EURUSD\"]\n").unwrap();
    let (mut e, _rx) = rig.open();
    let list = |e: &Engine| -> Vec<String> {
        e.poll_list()
            .entries
            .iter()
            .map(|p| format!("{}:{}", p.sym.symbol, p.sources().join("+")))
            .collect()
    };
    assert_eq!(list(&e), ["EURUSD:watchlist"], "loaded at recovery");
    let d = 20261030;
    let buy = Order::new("A0010000001", 1, "000001", Side::Buy, 100, d);
    let sell = Order::new("A0010000001", 2, "000001", Side::Sell, 100, d);
    let keep = Order::new("A0010000002", 3, "600519", Side::Buy, 100, d);
    send_all(
        &mut e,
        &[
            buy.new_ack(1),
            buy.fill(2, 100, "10.00", 100),
            keep.new_ack(3),
            keep.fill(4, 100, "100.00", 100),
        ],
        1,
    );
    assert_eq!(
        list(&e),
        ["EURUSD:watchlist", "000001:held+traded", "600519:held+traded"]
    );
    // Closed: still traded today.
    send_all(&mut e, &[sell.new_ack(5), sell.fill(6, 100, "10.50", 100)], 10);
    assert_eq!(list(&e), ["EURUSD:watchlist", "000001:traded", "600519:held+traded"]);
    let mut rx = e.subscribe_poll_list();
    rx.borrow_and_update();
    // The next trading day: the flat symbol leaves, the held one stays.
    rig.clock.set("2026-10-30T16:00:00Z");
    e.check_days();
    assert!(rx.has_changed().unwrap(), "the change is published");
    assert_eq!(rx.borrow_and_update().len(), 2);
    assert_eq!(list(&e), ["EURUSD:watchlist", "600519:held"]);
    // The watchlist file is reloaded when it changes.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&rig.cfg.quote.watchlist_file, "cna = [\"601318\"]\n").unwrap();
    e.quote_tick();
    assert_eq!(list(&e), ["600519:held", "601318:watchlist"]);
    // Unknown symbols are flagged until the source answers them.
    e.apply_quotes(update(Vec::new(), &[(2, "601318")]));
    assert!(e.quote_unknown(&sym("601318")));
    let w = views::watchlist(&e);
    assert_eq!(
        (
            w["count"].as_u64(),
            w["symbols"][1]["unknown"].as_bool(),
            w["symbols"][0]["unknown"].as_bool()
        ),
        (Some(2), Some(true), Some(false)),
        "{w}"
    );
    e.apply_quotes(update(
        vec![QuoteSnapshot {
            trading_day: 20261031,
            ..quote("601318", Some("45.00"), None, None)
        }],
        &[],
    ));
    assert!(!e.quote_unknown(&sym("601318")));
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

const POLL_MS: u64 = 100;
const REFRESH_MS: u64 = 100;

fn service_config(dir: &Path, intake: u16, admin: u16, data: u16) -> PositionConfig {
    let path = |name: &str| dir.join(name).display().to_string().replace('\\', "/");
    let text = format!(
        "[position]\ndata_dir = '{data_dir}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nverify_interval_ms = 500\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [\"127.0.0.1\"]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = ''\n\n\
         [rollover]\nday_check_interval_ms = 50\ngrace_ms = 0\n\n\
         [quote]\nenabled = true\nsource = \"file\"\nfile = '{quotes}'\nwatchlist_file = '{watchlist}'\npoll_interval_ms = {POLL_MS}\nrequest_timeout_ms = 500\nstale_ms = 1000\n\n\
         [data_export]\nenabled = true\naddr = \"127.0.0.1:{data}\"\npnl_flush_ms = {REFRESH_MS}\n\
         mark_refresh_ms = {{ total = {REFRESH_MS}, fund = {REFRESH_MS}, account = {REFRESH_MS}, symbol = {REFRESH_MS}, order = {REFRESH_MS} }}\nhistory_interval_ms = 0\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 3000\ndrain_ms = 200\n\n\
         [redundant_channel.overrides.position_intake]\nack_batch_size = 1\nack_batch_interval_ms = 5\n\n\
         [redundant_channel.overrides.position_data]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n",
        data_dir = path("data"),
        quotes = path("quotes.toml"),
        watchlist = path("quote_watchlist.toml")
    );
    let file = dir.join("position.toml");
    std::fs::write(&file, text).unwrap();
    kunlun_position::app::bootstrap::load_config(&file).unwrap()
}

fn write_quotes(dir: &Path, text: &str) {
    // A distinct modification time for every write, so the source reads it again.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(dir.join("quotes.toml"), text).unwrap();
}

fn quote_600519(last: &str) -> String {
    format!("[[quote]]\nmarket = \"cna\"\nsymbol = \"600519\"\nlast = \"{last}\"\nprev_close = \"105.00\"\n")
}

/// Stand-in for kunlun-data: decodes and acknowledges every payload.
struct FakeData {
    _server: RedundantTcpServer,
    rx: mpsc::Receiver<InboundPayload>,
    got: Vec<PositionBatch>,
}

impl FakeData {
    async fn bind(port: u16) -> Self {
        let (tx, rx) = mpsc::channel(4096);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "data    ")
            .await
            .unwrap();
        Self {
            _server: server,
            rx,
            got: Vec::new(),
        }
    }

    async fn serve(&mut self, d: Duration) {
        let deadline = tokio::time::Instant::now() + d;
        while let Ok(Some(p)) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
            self.got
                .push(PositionBatch::decode(&p.payload).expect("a PositionBatch"));
            let _ = p.committer.commit(p.seq).await;
        }
    }

    /// The latest exported figures of `node` (by version) and the last mark of 600519 received.
    fn latest(&self, node: &str) -> (Option<&PnlRecord>, Option<&MarkRecord>) {
        let pnl = self
            .got
            .iter()
            .flat_map(|b| b.pnl.iter())
            .filter(|r| r.node_key == node)
            .max_by_key(|r| r.version);
        let mark = self
            .got
            .iter()
            .flat_map(|b| b.marks.iter())
            .rfind(|m| m.symbol == "600519");
        (pnl, mark)
    }

    /// Serve until the latest exported total has `day_pnl` and the last mark of 600519 received
    /// comes from `kind`; returns how long it took.
    async fn until_total(&mut self, day_pnl: Amount, kind: &str) -> Duration {
        let began = tokio::time::Instant::now();
        loop {
            let (t, m) = self.latest("T");
            if t.is_some_and(|t| t.day_pnl == day_pnl) && m.is_some_and(|m| m.kind == kind) {
                return began.elapsed();
            }
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "kunlun-data stand-in never saw day_pnl {day_pnl} with a {kind} mark: {:?}",
                self.latest("T")
            );
            self.serve(Duration::from_millis(20)).await;
        }
    }
}

async fn reply_channel(port: u16) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "reply_position".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "reply   ".into(),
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

async fn get_json(port: u16, path: &str) -> Value {
    let (status, body) = http_get(port, path).await;
    assert_eq!(status, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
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

/// Wait until the total row of `/admin/pnl` has `day_pnl` with its symbol marked by `kind`;
/// returns how long it took.
async fn until_admin_total(admin: u16, day_pnl: Amount, kind: &str) -> Duration {
    let began = tokio::time::Instant::now();
    loop {
        let t = get_json(admin, "/admin/pnl?level=total").await;
        let row = &t["rows"][0];
        if row["day_pnl"]
            .as_str()
            .is_some_and(|v| v.parse::<Amount>().ok() == Some(day_pnl))
            && row["mark_kinds"][kind] == 1
        {
            return began.elapsed();
        }
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "/admin/pnl never reached day_pnl {day_pnl} with a {kind} mark: {t}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_position_{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {name} in {text}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quotes_from_a_file_reach_admin_and_the_database_and_an_outage_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin, data) = (free_port(), free_port(), free_port());
    let clock = TestClock::at(T0);
    std::fs::write(dir.path().join("quote_watchlist.toml"), "fx = [\"EURUSD\"]\n").unwrap();
    write_quotes(dir.path(), "");
    let cfg = service_config(dir.path(), intake, admin, data);
    let mut fake = FakeData::bind(data).await;
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;

    // Before any position the list holds the watchlist; the file does not know EURUSD.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let w = get_json(admin, "/admin/quote/watchlist").await;
        assert_eq!(
            (w["quote"]["enabled"].as_bool(), w["quote"]["source"].as_str()),
            (Some(true), Some("file")),
            "{w}"
        );
        if w["symbols"][0]["unknown"] == true {
            assert_eq!(
                (w["count"].as_u64(), w["symbols"][0]["symbol"].as_str()),
                (Some(1), Some("EURUSD"))
            );
            assert_eq!(w["symbols"][0]["sources"], serde_json::json!(["watchlist"]));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "EURUSD never reported unknown: {w}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let reply = reply_channel(intake).await;
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    // The position opened: 600519 joins the list. The mark is the last trade (109).
    until_admin_total(admin, a("24000"), "last_trade").await;
    let w = get_json(admin, "/admin/quote/watchlist").await;
    let sh = w["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == "600519")
        .cloned()
        .expect("600519 on the list");
    assert_eq!(sh["sources"], serde_json::json!(["held", "traded"]), "{w}");
    fake.until_total(a("24000"), "last_trade").await;

    // A price in the file reaches /admin/pnl and the database within one poll plus the flush.
    write_quotes(dir.path(), &quote_600519("108.00"));
    let to_admin = until_admin_total(admin, a("21500"), "quote").await;
    let to_db = fake.until_total(a("21500"), "quote").await;
    let bound = Duration::from_millis(POLL_MS + REFRESH_MS) + Duration::from_secs(2);
    assert!(
        to_db < bound,
        "the database saw the quote after {to_db:?} (admin after {to_admin:?})"
    );
    let m = fake.latest("T").1.cloned().unwrap();
    assert_eq!((m.mark, m.prev_close), (a("108"), Some(a("105"))), "{m:?}");
    let s = fake.latest("S|A0010000001|600519|0").0.cloned().unwrap();
    assert_eq!(
        (s.mark, s.mark_kind.as_str(), s.unrealized),
        (Some(a("108")), "quote", a("9794")),
        "{s:?}"
    );
    write_quotes(dir.path(), &quote_600519("110.00"));
    until_admin_total(admin, a("26500"), "quote").await;
    let to_db = fake.until_total(a("26500"), "quote").await;
    assert!(to_db < bound, "the second price reached the database after {to_db:?}");
    let marks = get_json(admin, "/admin/marks").await;
    let row = marks["marks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == "600519")
        .cloned()
        .unwrap();
    assert_eq!(
        (
            row["mark"].as_str(),
            row["quote"]["stale"].as_bool(),
            row["prev_close"].as_str()
        ),
        (Some("110.00"), Some(false), Some("105.00")),
        "{row}"
    );
    assert_eq!(marks["quote"]["source"], "file");

    // The source fails: the poller counts failures, the quote turns stale once stale_ms has
    // passed, and the mark falls back to the last trade (109).
    std::fs::remove_file(dir.path().join("quotes.toml")).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let w = get_json(admin, "/admin/quote/watchlist").await;
        if w["quote"]["poller"]["consecutive_failures"].as_u64().unwrap_or(0) > 0 {
            assert!(
                w["quote"]["poller"]["last_error"]
                    .as_str()
                    .unwrap()
                    .contains("quotes.toml"),
                "{w}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the poller never noticed the missing file: {w}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        amt(&get_json(admin, "/admin/pnl?level=total").await["rows"][0]["day_pnl"]),
        a("26500"),
        "still fresh within stale_ms"
    );
    clock.set("2026-10-30T03:00:02Z");
    until_admin_total(admin, a("24000"), "last_trade").await;
    fake.until_total(a("24000"), "last_trade").await;
    let marks = get_json(admin, "/admin/marks").await;
    let row = marks["marks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == "600519")
        .cloned()
        .unwrap();
    assert_eq!(
        (row["mark_kind"].as_str(), row["quote"]["stale"].as_bool()),
        (Some("last_trade"), Some(true)),
        "{row}"
    );

    // Fills are booked as before; the new last trade is the mark.
    let o = Order::new("A0010000002", 9011, "600519", Side::Buy, 500, 20261030);
    reply.send(payload(&o.new_ack(20), 2000, 20, false)).await.unwrap();
    reply
        .send(payload(&o.fill(21, 500, "111.00", 500), 2001, 21, false))
        .await
        .unwrap();
    // 3,000 held at 111 against 109: day_pnl 24,000 + 2,500 × 2 + 500 × 0 = 29,000.
    until_admin_total(admin, a("29000"), "last_trade").await;
    let (_, metrics) = http_get(admin, "/metrics").await;
    assert_eq!(metric(&metrics, "fills_applied_total"), 6);
    assert!(metric(&metrics, "quote_failures_total") > 0, "{metrics}");
    assert!(metric(&metrics, "quote_stale_total") >= 1, "{metrics}");
    assert!(metric(&metrics, "quote_snapshots_total") >= 2, "{metrics}");
    assert_eq!(metric(&metrics, "quote_poll_symbols"), 2, "{metrics}");
    assert_eq!(metric(&metrics, "rollup_mismatch_total"), 0);

    // The file is back: the quote is the mark again.
    write_quotes(dir.path(), &quote_600519("112.00"));
    until_admin_total(admin, a("32000"), "quote").await;
    drop(reply);
    svc.stop().await;
}

// ========== Trading calendar over 0x14 ==========

/// Stand-in quote service for `0x14` queries: every symbol unknown, the calendar (when it has
/// one) in the answer of a query that asks for it; it records whether each query asked.
struct FakeQuoteService {
    _server: RedundantTcpServer,
    asked: Arc<std::sync::Mutex<Vec<bool>>>,
    calendar: Arc<std::sync::Mutex<Option<CalendarSnapshot>>>,
}

impl FakeQuoteService {
    async fn bind(port: u16) -> Self {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ")
            .await
            .unwrap();
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let calendar: Arc<std::sync::Mutex<Option<CalendarSnapshot>>> = Arc::new(std::sync::Mutex::new(None));
        let (log, cal) = (asked.clone(), calendar.clone());
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let req = QuoteRequest::decode(&p.payload).unwrap();
                log.lock().unwrap().push(req.calendar);
                let resp = QuoteResponse {
                    request_id: req.request_id,
                    unknown: req.symbols,
                    calendar: if req.calendar {
                        cal.lock().unwrap().clone()
                    } else {
                        None
                    },
                    ..QuoteResponse::default()
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &resp.encode().unwrap())
                    .await;
            }
        });
        Self {
            _server: server,
            asked,
            calendar,
        }
    }

    /// Queries answered so far, and how many of them asked for the calendar.
    fn asked(&self) -> (usize, usize) {
        let a = self.asked.lock().unwrap();
        (a.len(), a.iter().filter(|x| **x).count())
    }

    /// Wait until `n` more queries were answered; returns the counts then.
    async fn after(&self, n: usize) -> (usize, usize) {
        let start = self.asked().0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let now = self.asked();
            if now.0 >= start + n {
                return now;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "only {} queries answered",
                now.0
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn service_queries_ask_for_the_calendar_once_a_minute() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin, quote_port) = (free_port(), free_port(), free_port());
    // Friday 2026-10-30 15:30 Shanghai, after the close.
    let clock = TestClock::at("2026-10-30T07:30:00Z");
    std::fs::write(dir.path().join("quote_watchlist.toml"), "cna = [\"000001\"]\n").unwrap();
    let path = |name: &str| dir.path().join(name).display().to_string().replace('\\', "/");
    let text = format!(
        "[position]\ndata_dir = '{data_dir}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [\"127.0.0.1\"]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = ''\n\n\
         [rollover]\nday_check_interval_ms = 50\ngrace_ms = 0\n\n\
         [quote]\nenabled = true\nsource = \"service\"\naddr = \"127.0.0.1:{quote_port}\"\nwatchlist_file = '{watchlist}'\npoll_interval_ms = {POLL_MS}\nrequest_timeout_ms = 500\nstale_ms = 1000\n\n\
         [targets]\nenabled = true\n\n\
         [calendar]\nsource = \"quote\"\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 3000\ndrain_ms = 200\n\n\
         [redundant_channel.overrides.position_quote]\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n",
        data_dir = path("data"),
        watchlist = path("quote_watchlist.toml")
    );
    std::fs::write(dir.path().join("position.toml"), text).unwrap();
    let cfg = kunlun_position::app::bootstrap::load_config(&dir.path().join("position.toml")).unwrap();
    let quote = FakeQuoteService::bind(quote_port).await;
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;

    // The first query asks for the calendar; the quote service has none, so the trading weekdays
    // still decide (Friday after the close: Monday); the queries of the next 60 s do not ask.
    let (n, asked) = quote.after(5).await;
    assert_eq!(asked, 1, "{n} queries");
    let v = get_json(admin, "/admin/targets").await;
    assert_eq!(
        (
            v["calendar"]["origin"].as_str(),
            v["calendar"]["link"].as_str(),
            v["calendar"]["version"].as_u64()
        ),
        (Some("weekdays"), Some("service"), None),
        "{v}"
    );
    assert_eq!(v["target_day"]["cna"], 20261102, "{v}");

    // 60 s later the next query asks again, and its answer's calendar (Monday a holiday) decides.
    let holidays = vec![chrono::NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()];
    let cal = CalendarSnapshot {
        market: "cna".into(),
        version: 3,
        sha256: sha256_of(&holidays, &[]),
        years: vec![2026],
        holidays,
        provisional: vec![],
        overrides: vec![],
        as_of_us: 1,
    };
    *quote.calendar.lock().unwrap() = Some(cal.clone());
    clock.set("2026-10-30T07:31:01Z");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let v = loop {
        let v = get_json(admin, "/admin/targets").await;
        if v["calendar"]["version"].as_u64() == Some(3) {
            break v;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the calendar never arrived: {v}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        (v["calendar"]["origin"].as_str(), v["target_day"]["cna"].as_u64()),
        (Some("quote"), Some(20261103)),
        "{v}"
    );
    let (n, asked) = quote.after(5).await;
    assert_eq!(asked, 2, "{n} queries");
    let cached =
        kunlun_common::market::trading_calendar::cache::CalendarCache::new(dir.path().join("data").join("calendar"))
            .read();
    assert_eq!(cached, Ok(Some(cal)));
    svc.stop().await;
}
