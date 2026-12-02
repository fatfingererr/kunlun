//! The drawdown windows measured again with the daily price ranges at the first start that finds
//! them measured at the closes only (drawdown basis 0), and today's ranges read from kunlun-data.
//!
//! The dev account A0010000004 as a release without the ranges left it on 11-25 (end-of-day
//! exports 11-05..11-24, kept days 11-23 and 11-24, windows of the closes alone) starts against a
//! stand-in kunlun-data that serves the 5-minute bars of its symbols (K23 `cna_bars`, a few bars a
//! page): the start measures the windows again to the values of the daily ranges (601899
//! 427,801.62, 603993 322,658.67, 600111 133,352.54, the account 882,589.15), exactly the state of
//! a ledger that took every day's range at its rollover; the kept days hold their ranges; one
//! `DrawdownRebase` record carries the inputs and the basis 1; today's bars of the held symbols
//! reach `/admin/marks`. A second start measures nothing again and keeps the state; the snapshot
//! the release left plus the WAL replays to the same state. kunlun-data that cannot be reached, or
//! that cannot read a symbol's bars, never stops startup and leaves basis 0 for the next start,
//! which then measures. With `[bars] enabled = false` nothing is read and the basis stays; a state
//! without any history starts at basis 1.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::data_query::{BarsPage, BarsQuery, BarsResult, DataQuery};
use kunlun_common::market::{Market, MarketParams, Price};
use kunlun_common::position::{Ccy, DrawdownTrack, PositionKey, SymbolKey, TradeClass};
use kunlun_common::quote::cna::CnaBar;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer};
use kunlun_common::uds_mux_protocol::{STATUS_ERR, STATUS_OK};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::bars::day_start_us;
use kunlun_position::config::PositionConfig;
use kunlun_position::engine::actor::{Engine, EngineSettings};
use kunlun_position::engine::book::{Ledger, LedgerSettings, LedgerState, SymbolPosition};
use kunlun_position::engine::drawdown::{Closes, Extremes, NodeWindows};
use kunlun_position::metrics::PositionMetrics;
use kunlun_position::store::dead_letter::DeadLetterWriter;
use kunlun_position::store::dto::LedgerDto;
use kunlun_position::store::snapshot::{self, Snapshot, SNAPSHOT_VERSION};
use kunlun_position::store::wal::{DrawdownRebaseRec, WalRecord};
use kunlun_position::store::{self, eod};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use common::dev_a4::*;
use common::*;

/// 2026-11-25 10:00 Shanghai: the A-share market on 11-25, its kept days 11-23 and 11-24.
const AT: &str = "2026-11-25T02:00:00Z";
const TODAY: u32 = 20261125;
const WAIT: Duration = Duration::from_secs(20);
const HOUR_US: i64 = 3_600_000_000;

fn key(account: &str, symbol: &str) -> PositionKey {
    PositionKey::new(fa(account), SymbolKey::new(Market::CnA, symbol), TradeClass::Cash)
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

// ========== Stand-in kunlun-data ==========

fn bar(end_us: i64, low: &str, high: &str, is_final: bool) -> CnaBar {
    CnaBar {
        bar_end_us: end_us,
        open: low.into(),
        high: high.into(),
        low: low.into(),
        close: high.into(),
        volume: 100,
        is_final,
        rev: 1,
    }
}

/// The 5-minute bars of the account's symbols: per day of [`RANGES`] a bar at its low (ending
/// 10:00 Shanghai) and one at its high (ending 14:00); for 601899 today a complete bar from 22.50
/// to 22.90 and a forming one from 22.00 to 23.00.
fn dev_bars() -> BTreeMap<String, Vec<CnaBar>> {
    let p = MarketParams::default_for(Market::CnA);
    let mut out: BTreeMap<String, Vec<CnaBar>> = BTreeMap::new();
    for (day, symbol, low, high) in RANGES {
        let start = day_start_us(&p, day).unwrap();
        out.entry(symbol.into()).or_default().extend([
            bar(start + 10 * HOUR_US, low, low, true),
            bar(start + 14 * HOUR_US, high, high, true),
        ]);
    }
    let today = day_start_us(&p, TODAY).unwrap();
    out.entry("601899".into()).or_default().extend([
        bar(today + 10 * HOUR_US, "22.50", "22.90", true),
        bar(today + 10 * HOUR_US + 1_800_000_000, "22.00", "23.00", false),
    ]);
    for v in out.values_mut() {
        v.sort_by_key(|b| b.bar_end_us);
    }
    out
}

#[derive(Default)]
struct DataState {
    bars: BTreeMap<String, Vec<CnaBar>>,
    /// A symbol whose bars the bar store cannot read.
    fail: Option<String>,
    /// Bars per page at most.
    limit: u16,
    /// Every query: symbol, `include_forming`, cursor.
    asked: Vec<(String, bool, i64)>,
}

impl DataState {
    fn page(&mut self, q: &BarsQuery) -> BarsPage {
        self.asked.push((q.symbol.clone(), q.include_forming, q.cursor_us));
        if let Err(r) = q.check() {
            return BarsPage::empty(q.request_id, r, q.cursor_us, "the query breaks a rule");
        }
        if self.fail.as_deref() == Some(q.symbol.as_str()) {
            return BarsPage::empty(q.request_id, BarsResult::Unavailable, q.cursor_us, "bar store down");
        }
        let Some(all) = self.bars.get(&q.symbol) else {
            return BarsPage::empty(q.request_id, BarsResult::UnknownSymbol, q.cursor_us, "never stored");
        };
        let limit = q.effective_limit(self.limit);
        let rows: Vec<CnaBar> = all
            .iter()
            .filter(|b| q.wants(b.bar_end_us) && (q.include_forming || b.is_final))
            .take(usize::from(limit) + 1)
            .cloned()
            .collect();
        BarsPage::from_rows(q, rows, limit)
    }
}

/// Stand-in kunlun-data answering `cna_bars` queries from its table, seven bars a page.
struct FakeData {
    _server: RedundantTcpServer,
    state: Arc<Mutex<DataState>>,
}

impl FakeData {
    async fn bind(port: u16) -> Self {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "data    ")
            .await
            .unwrap();
        let state = Arc::new(Mutex::new(DataState {
            bars: dev_bars(),
            limit: 7,
            ..DataState::default()
        }));
        let st = state.clone();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let page = match DataQuery::decode(&p.payload) {
                    Ok(DataQuery::CnaBars(q)) => st.lock().unwrap().page(&q),
                    _ => {
                        let _ = p
                            .committer
                            .commit_with_reply(p.seq, STATUS_ERR, b"not a bar query")
                            .await;
                        continue;
                    }
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &page.encode().unwrap())
                    .await;
            }
        });
        Self { _server: server, state }
    }

    fn fail(&self, symbol: Option<&str>) {
        self.state.lock().unwrap().fail = symbol.map(String::from);
    }

    /// Queries of complete bars (the history) and of the bars of the day (forming bar included).
    fn asked(&self) -> (Vec<(String, i64)>, Vec<String>) {
        let s = self.state.lock().unwrap();
        let history = s.asked.iter().filter(|a| !a.1).map(|a| (a.0.clone(), a.2)).collect();
        let today = s.asked.iter().filter(|a| a.1).map(|a| a.0.clone()).collect();
        (history, today)
    }
}

// ========== The state a release without the ranges left ==========

/// The account booked day by day from 11-05 to the start of 11-25, every calendar day rolled with
/// the closes of its end of day and, `with_ranges`, its price ranges.
fn dev_ledger(with_ranges: bool) -> Ledger {
    let lines = eod_lines();
    let ranges = ranges();
    let mut l = Ledger::new(LedgerSettings::default());
    let mut seq = 0;
    for day in 20261105..TODAY {
        for (d, symbol, side, qty, price, fee) in FILLS.iter().filter(|f| f.0 == day) {
            seq += 1;
            l.apply_fill(&dev_fill(seq, *d, symbol, *side, *qty, price, fee))
                .unwrap();
        }
        let closes: Closes = lines
            .iter()
            .filter(|x| x["d"] == day && x["s"] != "ACCT")
            .map(|x| {
                (
                    SymbolKey::new(Market::CnA, x["s"].as_str().unwrap()),
                    px(x["m"].as_str().unwrap()),
                )
            })
            .collect();
        let extremes = if with_ranges {
            ranges.get(&day).cloned().unwrap_or_default()
        } else {
            Extremes::new()
        };
        l.roll(Market::CnA, day + 1, &closes, &extremes).unwrap();
    }
    l
}

/// The end-of-day exports 11-05..11-24 and the snapshot of 11-25 (basis 0) the release left;
/// returns the snapshot file.
fn write_release_state(data_dir: &Path) -> Vec<u8> {
    let lines = eod_lines();
    for day in 20261105..TODAY {
        eod::write_day(
            data_dir,
            Market::CnA,
            day,
            &eod_rows(&lines, day),
            &json!({ "closes": [] }),
        )
        .unwrap();
    }
    let dir = store::day_dir(data_dir, TODAY);
    std::fs::create_dir_all(&dir).unwrap();
    let snap = Snapshot {
        version: SNAPSHOT_VERSION,
        wal_day: TODAY,
        created_us: 1,
        ledger: LedgerDto::from(&dev_ledger(false).state()),
        ..Snapshot::default()
    };
    snapshot::write(&dir, &snap).unwrap();
    std::fs::read(snapshot::path(&dir)).unwrap()
}

type Tracks = Vec<(String, DrawdownTrack, DrawdownTrack)>;
type KeptDay = (u32, Option<Extremes>, NodeWindows, Tracks);

fn tracks_of<'a>(positions: impl Iterator<Item = &'a SymbolPosition>) -> Tracks {
    positions
        .flat_map(|p| {
            p.classes
                .iter()
                .map(move |(c, b)| (format!("{}|{}|{c:?}", p.account, p.sym), b.dd, b.dd_open))
        })
        .collect()
}

/// The drawdown of the A-share market in `s`: every track (its drawdown now and at the start of the
/// day), every kept day (its ranges, the node windows before its close, its tracks), the node
/// windows.
fn drawdown_of(s: &LedgerState) -> (Tracks, Vec<KeptDay>, NodeWindows) {
    let kept = s
        .history
        .iter()
        .filter(|h| h.market == Market::CnA)
        .map(|h| {
            (
                h.day,
                h.extremes.clone(),
                h.node_dd.clone(),
                tracks_of(h.positions.values()),
            )
        })
        .collect();
    let nodes = s
        .node_dd
        .iter()
        .filter(|((_, m, _), _)| *m == Market::CnA)
        .map(|(k, w)| (*k, *w))
        .collect();
    (tracks_of(s.positions.iter()), kept, nodes)
}

fn rebase_records(data_dir: &Path) -> Vec<DrawdownRebaseRec> {
    wal_records(data_dir)
        .into_iter()
        .filter_map(|r| match r {
            WalRecord::DrawdownRebase(b) => Some(*b),
            _ => None,
        })
        .collect()
}

// ========== Service ==========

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

/// The service on `data_dir` with its admin interface on `admin`; bars from kunlun-data on
/// `bars` (each page and the link waited for `timeout_ms`), none without.
fn config(data_dir: &Path, admin: u16, bars: Option<u16>, timeout_ms: u64) -> PositionConfig {
    let mut cfg = PositionConfig::default();
    cfg.position.data_dir = data_dir.to_path_buf();
    cfg.position.metrics_interval_ms = 0;
    cfg.position.wal_initial_mb = 1;
    cfg.rollover.grace_ms = 0;
    cfg.admin.bind = format!("127.0.0.1:{admin}");
    cfg.intake.bind = "127.0.0.1:0".to_string();
    cfg.marks.manual_file = PathBuf::new();
    cfg.shutdown.grace_ms = 1_000;
    match bars {
        Some(port) => {
            cfg.bars.data_addr = format!("127.0.0.1:{port}");
            cfg.bars.request_timeout_ms = timeout_ms;
        }
        None => cfg.bars.enabled = false,
    }
    cfg
}

/// The engine recovered from what the service left in its data directory.
fn recover(cfg: &PositionConfig, clock: &TestClock) -> Engine {
    let dl = Arc::new(DeadLetterWriter::new(&cfg.position.data_dir));
    let settings = EngineSettings::from_config(cfg);
    let (e, report) = Engine::recover(
        settings,
        cfg.ledger_settings().unwrap(),
        cfg.charges.model().unwrap(),
        dl,
        Arc::new(PositionMetrics::default()),
        clock.clock(),
    )
    .unwrap();
    assert_eq!(report.replay_errors, 0);
    e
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
    let deadline = tokio::time::Instant::now() + WAIT;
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

/// Start the service, wait until it is ready, and stop it.
async fn start_and_stop(cfg: &PositionConfig, clock: &TestClock) {
    let admin = cfg.admin.bind.rsplit(':').next().unwrap().parse().unwrap();
    let svc = Service::start(cfg.clone(), clock);
    wait_ready(admin).await;
    svc.stop().await;
}

/// The tracks of the account and its node windows hold the values of the daily ranges.
fn assert_measured_with_the_ranges(e: &Engine) {
    for (symbol, since, base, peak, mdd) in WITH_EXTREMES {
        let window = e.ledger().track_drawdown(&key(A4, symbol)).unwrap().window.unwrap();
        assert_eq!(
            (window.since_day, window.base, window.peak, window.mdd),
            (
                since,
                base.parse().unwrap(),
                peak.parse().unwrap(),
                mdd.parse().unwrap()
            ),
            "{symbol}"
        );
    }
    for node in nodes_of_a4() {
        assert_eq!(
            e.ledger().node_window(node, Market::CnA, Ccy::CNY),
            Some(&account_with_extremes()),
            "{node:?}"
        );
    }
}

// ========== Scenarios ==========

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_start_measures_the_windows_again_with_the_bars_of_kunlun_data() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("position");
    let release = write_release_state(&data_dir);
    let (admin, data) = (free_port(), free_port());
    let fake = FakeData::bind(data).await;
    let clock = TestClock::at(AT);
    let cfg = config(&data_dir, admin, Some(data), 3_000);
    // The release's state: basis 0, the windows of the closes alone.
    let before = recover(&cfg, &clock);
    assert_eq!(before.drawdown_basis(), 0);
    assert_eq!(
        before
            .ledger()
            .track_drawdown(&key(A4, "601899"))
            .unwrap()
            .window
            .unwrap()
            .mdd,
        CLOSES_ONLY[0].parse().unwrap()
    );
    drop(before);

    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    assert_eq!(get_json(admin, "/admin/positions").await["drawdown_basis"], 1);
    assert_eq!(get_json(admin, "/admin/pnl?level=account").await["drawdown_basis"], 1);
    // Today's bars of the held symbols are read at startup, the forming bar included.
    let deadline = tokio::time::Instant::now() + WAIT;
    let want = json!({ "low": "22.00", "high": "23.00", "bars": 2 });
    loop {
        let marks = get_json(admin, "/admin/marks").await;
        let row = marks["marks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["symbol"] == "601899")
            .cloned()
            .unwrap_or(Value::Null);
        if row["day_range"] == want {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "today's range of 601899 never came: {row}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    svc.stop().await;

    // The history was read in pages of complete bars, every symbol of the exports and kept days;
    // today's bars of the three held symbols with the forming bar.
    let (history, today) = fake.asked();
    let symbols: std::collections::BTreeSet<&str> = history.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(symbols, ["300433", "600111", "601899", "603993"].into_iter().collect());
    assert!(
        history.iter().any(|(s, cursor)| s == "601899" && *cursor > 0),
        "601899's 28 bars take more than one page: {history:?}"
    );
    let mut today_syms = today.clone();
    today_syms.sort();
    assert_eq!(today_syms, ["600111", "601899", "603993"]);

    // The windows of the daily ranges, exactly as a ledger that took every day's range at its
    // rollover holds them: tracks, kept days with their ranges, node windows.
    let e = recover(&cfg, &clock);
    assert_eq!(e.drawdown_basis(), 1);
    assert_measured_with_the_ranges(&e);
    let reference = dev_ledger(true);
    assert_eq!(drawdown_of(&e.ledger().state()), drawdown_of(&reference.state()));
    assert_eq!(e.ledger().kept_extremes(Market::CnA, 20261124), ranges()[&20261124]);
    assert_eq!(e.ledger().kept_extremes(Market::CnA, 20261123), ranges()[&20261123]);
    assert!(e.verify());
    // One record with the inputs and the basis.
    let recs = rebase_records(&data_dir);
    assert_eq!(recs.len(), 1);
    let (rec, m) = (&recs[0], &recs[0].markets[0]);
    assert_eq!(
        (rec.basis, rec.markets.len(), m.market, m.from_day),
        (1, 1, Market::CnA, 20261123)
    );
    assert_eq!(
        m.extremes.iter().map(|k| k.day).collect::<Vec<_>>(),
        vec![20261123, 20261124]
    );
    assert_eq!(
        (m.tracks.len(), m.nodes.len()),
        (3, 3),
        "601899, 603993, 600111 held into 11-23; the account, its fund, the total"
    );
    let measured = e.ledger().state();
    drop(e);

    // A second start measures nothing again and keeps the state.
    start_and_stop(&cfg, &clock).await;
    let e = recover(&cfg, &clock);
    assert_eq!((e.drawdown_basis(), e.ledger().state()), (1, measured.clone()));
    assert_eq!(rebase_records(&data_dir).len(), 1);
    assert_eq!(fake.asked().0.len(), history.len(), "no history read again");
    drop(e);

    // The release's snapshot and the WAL replay to the same state.
    std::fs::write(snapshot::path(&store::day_dir(&data_dir, TODAY)), &release).unwrap();
    let e = recover(&cfg, &clock);
    assert_eq!((e.drawdown_basis(), e.ledger().state()), (1, measured));
    assert_measured_with_the_ranges(&e);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bars_that_cannot_be_read_never_stop_startup_and_the_next_start_measures() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("position");
    write_release_state(&data_dir);
    let closes_only = drawdown_of(&dev_ledger(false).state());
    let (admin, data) = (free_port(), free_port());
    let clock = TestClock::at(AT);
    let cfg = config(&data_dir, admin, Some(data), 300);

    // Nothing listens at kunlun-data's address: the start goes on, the windows keep their closes.
    start_and_stop(&cfg, &clock).await;
    let e = recover(&cfg, &clock);
    assert_eq!(e.drawdown_basis(), 0);
    assert_eq!(drawdown_of(&e.ledger().state()), closes_only);
    assert!(rebase_records(&data_dir).is_empty());
    drop(e);

    // kunlun-data answers, but cannot read the bars of one symbol: the same.
    let fake = FakeData::bind(data).await;
    fake.fail(Some("603993"));
    start_and_stop(&cfg, &clock).await;
    let e = recover(&cfg, &clock);
    assert_eq!(e.drawdown_basis(), 0);
    assert_eq!(drawdown_of(&e.ledger().state()), closes_only);
    assert!(rebase_records(&data_dir).is_empty());
    assert!(fake.asked().0.iter().any(|(s, _)| s == "603993"));
    drop(e);

    // Once the bars can be read, the next start measures.
    fake.fail(None);
    start_and_stop(&cfg, &clock).await;
    let e = recover(&cfg, &clock);
    assert_eq!(e.drawdown_basis(), 1);
    assert_measured_with_the_ranges(&e);
    assert_eq!(drawdown_of(&e.ledger().state()), drawdown_of(&dev_ledger(true).state()));
    assert_eq!(rebase_records(&data_dir).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_bars_nothing_is_read_and_a_state_without_history_starts_at_basis_one() {
    let clock = TestClock::at(AT);
    // [bars] enabled = false: the windows keep their closes and the basis stays 0.
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("position");
    write_release_state(&data_dir);
    let cfg = config(&data_dir, free_port(), None, 0);
    start_and_stop(&cfg, &clock).await;
    let e = recover(&cfg, &clock);
    assert_eq!(e.drawdown_basis(), 0);
    assert_eq!(
        drawdown_of(&e.ledger().state()),
        drawdown_of(&dev_ledger(false).state())
    );
    assert!(rebase_records(&data_dir).is_empty());
    drop(e);

    // A first start: no history, basis 1 at once, with or without bars, and nothing read.
    let data = free_port();
    let fake = FakeData::bind(data).await;
    for bars in [None, Some(data)] {
        let fresh = tempfile::tempdir().unwrap();
        let cfg = config(&fresh.path().join("position"), free_port(), bars, 1_000);
        start_and_stop(&cfg, &clock).await;
        let e = recover(&cfg, &clock);
        assert_eq!(e.drawdown_basis(), 1, "{bars:?}");
        assert!(rebase_records(&cfg.position.data_dir).is_empty());
    }
    assert_eq!(
        fake.asked(),
        (Vec::new(), Vec::new()),
        "no symbol, no history: nothing to read"
    );
}
