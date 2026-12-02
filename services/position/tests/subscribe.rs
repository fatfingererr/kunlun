//! The poll list subscribed at the quote service (`[quote] source = "subscribe"`), against a
//! stand-in quote service on loopback that speaks the control and push protocol (`0x15` /
//! `0x16`) and keeps subscriptions the way the real one does (a disconnect is not a removal).
//!
//! - Pushed bars become the marks; the poller never sends a query; the subscribed set follows the
//!   poll list (`sync` of the recovered list, `add` when a position opens).
//! - The lunch break and the close do not make quotes stale (market-state notices extend their
//!   deadline); past the deadline the mark falls back to the last trade; a degraded data source
//!   makes the quotes stale at once; the last bar of the day is the official close.
//! - The quote service going down leaves the quotes fresh until their deadline, then the marks
//!   fall back to the last trade; when it is back the link comes up and a `sync` realigns.
//! - While position is down its subscriptions stay at the quote service; the first `sync` after
//!   the restart names exactly the recovered poll list, removes what left it meanwhile, and its
//!   answer brings the current prices at once.
//! - With `[calendar] source = "quote"` every control request declares the `calendar` feature;
//!   the calendar of the answers and the pushed ones decide the target day at once and are
//!   cached, and a restart starts from the cache. Without it no feature is declared.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDate;
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::trading_calendar::{sha256_of, CalendarSnapshot};
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::wire::decode_answer;
use kunlun_common::position::{PositionTarget, TargetSnapshot};
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
use kunlun_common::quote::sub::{
    ControlOp, MarketEvent, MarketPhase, MarketSchedule, Notice, QuoteControl, QuoteControlAck, QuoteEventBatch,
    FEATURE_CALENDAR,
};
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer, SessionPushHandle};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_ERR, STATUS_OK};
use kunlun_common::wire::client::{QueryBody, TargetAction, TargetSet};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::config::PositionConfig;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use common::*;

const WAIT: Duration = Duration::from_secs(20);
const DAY: u32 = 20261030;

/// UTC microseconds of an RFC 3339 time.
fn us(rfc3339: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .unwrap()
        .timestamp_micros()
}

fn cna(s: &str) -> QuoteSymbol {
    QuoteSymbol {
        market: 2,
        symbol: s.into(),
    }
}

fn bar(end_us: i64, close: &str, is_final: bool, rev: u32) -> CnaBar {
    CnaBar {
        bar_end_us: end_us,
        open: close.into(),
        high: close.into(),
        low: close.into(),
        close: close.into(),
        volume: 1_000,
        is_final,
        rev,
    }
}

fn update(symbol: &str, bars: Vec<CnaBar>, fresh_until_us: i64) -> MarketEvent {
    MarketEvent::Cna(CnaBarUpdate {
        symbol: symbol.into(),
        period_s: 300,
        trading_day: DAY,
        bars,
        fetched_us: 1,
        source: "fake".into(),
        fresh_until_us,
    })
}

// ========== Stand-in quote service ==========

#[derive(Default, Clone)]
struct SymbolData {
    bars: Vec<CnaBar>,
    prev_close: Option<String>,
    fresh_until_us: i64,
}

#[derive(Default)]
struct FakeState {
    epoch: u64,
    next_seq: BTreeMap<String, u64>,
    controls: Vec<QuoteControl>,
    queries: usize,
    sets: BTreeMap<String, BTreeSet<QuoteSymbol>>,
    data: BTreeMap<String, SymbolData>,
    push: BTreeMap<String, Arc<SessionPushHandle>>,
    /// The A-share market state and deadline of the last `market_state` pushed (answers report it).
    phase: MarketPhase,
    market_fresh_until_us: i64,
    /// The trading calendar: in the answers to sessions that declare it, and the last one pushed.
    calendar: Option<CalendarSnapshot>,
}

impl FakeState {
    fn seq(&mut self, subscriber: &str) -> u64 {
        *self.next_seq.entry(subscriber.to_string()).or_insert(1)
    }

    fn answer(&mut self, req: &QuoteControl) -> QuoteControlAck {
        let next_push_seq = self.seq(&req.subscriber);
        let mut ack = QuoteControlAck {
            request_id: req.request_id,
            server_epoch: self.epoch,
            next_push_seq,
            ..QuoteControlAck::default()
        };
        let set = self.sets.entry(req.subscriber.clone()).or_default();
        let asked: BTreeSet<QuoteSymbol> = req.items.iter().map(|i| i.symbol()).collect();
        match req.op {
            ControlOp::Sync => {
                ack.removed = set.difference(&asked).cloned().collect();
                *set = asked;
            }
            ControlOp::Add => set.extend(asked),
            ControlOp::Remove => set.retain(|x| !asked.contains(x)),
            ControlOp::List => {}
        }
        ack.active = set.iter().cloned().collect();
        if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
            for item in &req.items {
                let Some(d) = self.data.get(&item.symbol) else {
                    continue;
                };
                let all = CnaBarUpdate {
                    symbol: item.symbol.clone(),
                    period_s: 300,
                    trading_day: DAY,
                    bars: d.bars.clone(),
                    fetched_us: 1,
                    source: "fake".into(),
                    fresh_until_us: d.fresh_until_us,
                };
                if let Some(snap) = all.to_snapshot(d.prev_close.clone()) {
                    ack.snapshots.push(snap);
                }
                let bars: Vec<CnaBar> = match item.since_us {
                    Some(since) => d.bars.iter().filter(|b| b.bar_end_us > since).cloned().collect(),
                    None => d.bars.last().cloned().into_iter().collect(),
                };
                if !bars.is_empty() {
                    ack.catch_up.push(MarketEvent::Cna(CnaBarUpdate { bars, ..all }));
                }
            }
        }
        ack.schedules = vec![MarketSchedule {
            market: 2,
            cycle_s: 300,
            bar_period_s: 300,
            state: self.phase,
            fresh_until_us: self.market_fresh_until_us,
            session_closed_day: None,
        }];
        if req.has_feature(FEATURE_CALENDAR) {
            ack.calendar.clone_from(&self.calendar);
        }
        ack
    }
}

/// Stand-in quote service: keeps each subscriber's set across disconnects and restarts, answers
/// `sync` / `add` with snapshots and catch-up of its stored bars, pushes numbered batches to the
/// subscriber's last session, and counts `0x14` queries (answered with an error).
struct FakeQuote {
    port: u16,
    state: Arc<Mutex<FakeState>>,
    server: Option<RedundantTcpServer>,
}

impl FakeQuote {
    async fn start(port: u16) -> Self {
        let state = Arc::new(Mutex::new(FakeState {
            epoch: 1,
            phase: MarketPhase::Open,
            ..FakeState::default()
        }));
        let mut q = Self {
            port,
            state,
            server: None,
        };
        q.listen().await;
        q
    }

    async fn listen(&mut self) {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let mut server = None;
        for _ in 0..50 {
            match RedundantTcpServer::bind(&format!("127.0.0.1:{}", self.port), tx.clone(), 1, 5, "quote   ").await {
                Ok(s) => {
                    server = Some(s);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
        self.server = Some(server.expect("the stand-in quote service could not listen"));
        let st = self.state.clone();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let Ok(req) = QuoteControl::decode(&p.payload) else {
                    st.lock().unwrap().queries += 1;
                    let _ = p
                        .committer
                        .commit_with_reply(p.seq, STATUS_ERR, b"queries are not served here")
                        .await;
                    continue;
                };
                let ack = {
                    let mut s = st.lock().unwrap();
                    s.controls.push(req.clone());
                    s.push.insert(req.subscriber.clone(), p.push_handle.clone());
                    s.answer(&req)
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap())
                    .await;
            }
        });
    }

    /// Close every connection.
    async fn stop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown().await;
        }
    }

    /// Listen again with the next server epoch; subscriptions and bars survive.
    async fn restart(&mut self) {
        self.stop().await;
        {
            let mut s = self.state.lock().unwrap();
            s.epoch += 1;
            s.next_seq.clear();
            s.push.clear();
        }
        self.listen().await;
    }

    fn set_of(&self, subscriber: &str) -> BTreeSet<QuoteSymbol> {
        self.state
            .lock()
            .unwrap()
            .sets
            .get(subscriber)
            .cloned()
            .unwrap_or_default()
    }

    fn controls(&self) -> Vec<QuoteControl> {
        self.state.lock().unwrap().controls.clone()
    }

    fn queries(&self) -> usize {
        self.state.lock().unwrap().queries
    }

    /// The trading calendar the answers carry from now on.
    fn set_calendar(&self, calendar: CalendarSnapshot) {
        self.state.lock().unwrap().calendar = Some(calendar);
    }

    /// Store `bar` of `symbol` (its catch-up and snapshot) with the symbol's previous close and
    /// freshness deadline.
    fn store(&self, symbol: &str, bar: CnaBar, prev_close: &str, fresh_until_us: i64) {
        let mut s = self.state.lock().unwrap();
        let d = s.data.entry(symbol.to_string()).or_default();
        d.bars.retain(|b| b.bar_end_us != bar.bar_end_us);
        d.bars.push(bar);
        d.bars.sort_by_key(|b| b.bar_end_us);
        d.prev_close = Some(prev_close.to_string());
        d.fresh_until_us = fresh_until_us;
    }

    /// Push `events` to `subscriber`'s session.
    async fn push(&self, subscriber: &str, events: Vec<MarketEvent>) {
        let (handle, batch) = {
            let mut s = self.state.lock().unwrap();
            for ev in &events {
                match ev {
                    MarketEvent::Notice {
                        notice:
                            Notice::MarketState {
                                market: 2,
                                state,
                                fresh_until_us,
                            },
                    } => {
                        s.phase = *state;
                        s.market_fresh_until_us = *fresh_until_us;
                    }
                    MarketEvent::Calendar { calendar } => s.calendar = Some(calendar.clone()),
                    _ => {}
                }
            }
            let push_seq = s.seq(subscriber);
            s.next_seq.insert(subscriber.to_string(), push_seq + 1);
            let handle = s.push.get(subscriber).cloned().expect("no session of the subscriber");
            (
                handle,
                QuoteEventBatch {
                    server_epoch: s.epoch,
                    push_seq,
                    events,
                },
            )
        };
        handle
            .push(&batch.encode().unwrap())
            .await
            .expect("push to the subscriber");
    }

    async fn wait_set(&self, subscriber: &str, symbols: &[&str]) {
        let want: BTreeSet<QuoteSymbol> = symbols.iter().map(|s| cna(s)).collect();
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if self.set_of(subscriber) == want {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{subscriber} subscribes {:?}, expected {want:?}",
                self.set_of(subscriber)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

// ========== Position service ==========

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

#[derive(Clone, Copy)]
struct Ports {
    intake: u16,
    admin: u16,
    quote: u16,
}

fn config(dir: &Path, p: Ports) -> PositionConfig {
    config_with(dir, p, "")
}

/// The configuration with `extra` sections at the end.
fn config_with(dir: &Path, p: Ports, extra: &str) -> PositionConfig {
    let path = |name: &str| dir.join(name).display().to_string().replace('\\', "/");
    let text = format!(
        "[position]\ndata_dir = '{data_dir}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nverify_interval_ms = 500\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [\"127.0.0.1\"]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = ''\n\n\
         [rollover]\nday_check_interval_ms = 50\ngrace_ms = 0\n\n\
         [quote]\nenabled = true\nsource = \"subscribe\"\naddr = \"127.0.0.1:{quote}\"\nsubscriber = \"position\"\nresync_ms = 300\n\
         request_timeout_ms = 500\nwatchlist_file = '{watchlist}'\npoll_interval_ms = 50\nstale_ms = 1000\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 3000\ndrain_ms = 200\n\n\
         [redundant_channel.overrides.position_intake]\nack_batch_size = 1\nack_batch_interval_ms = 5\n\n\
         [redundant_channel.overrides.position_quote]\nslot_count = 2\nreconnect_backoff_initial_us = 20000\nreconnect_backoff_max_us = 200000\n\n{extra}",
        data_dir = path("data"),
        watchlist = path("quote_watchlist.toml"),
        intake = p.intake,
        admin = p.admin,
        quote = p.quote
    );
    let file = dir.join("position.toml");
    std::fs::write(&file, text).unwrap();
    kunlun_position::app::bootstrap::load_config(&file).unwrap()
}

fn write_watchlist(dir: &Path, text: &str) {
    // A distinct modification time for every write, so the file is read again.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(dir.join("quote_watchlist.toml"), text).unwrap();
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

/// Book example 4 of the design (600519 held, last trade 109.00).
async fn book_example_4(intake: u16) -> Arc<RedundantChannel<TcpTransport>> {
    let reply = reply_channel(intake).await;
    for (i, out) in example_4_reports().iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    reply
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

/// The `/admin/marks` row of `symbol`.
async fn mark_row(admin: u16, symbol: &str) -> Value {
    let v = get_json(admin, "/admin/marks").await;
    v["marks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == symbol)
        .cloned()
        .unwrap_or(Value::Null)
}

/// Wait until the mark of `symbol` is `price` from `kind`; returns its row.
async fn until_mark(admin: u16, symbol: &str, kind: &str, price: &str) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let row = mark_row(admin, symbol).await;
        if row["mark_kind"] == kind && row["mark"] == price {
            return row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the mark of {symbol} never became {kind} {price}: {row}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait until the price range of the current day of `symbol` is `want`; returns its row.
async fn until_range(admin: u16, symbol: &str, want: Value) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let row = mark_row(admin, symbol).await;
        if row["day_range"] == want {
            return row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the range of {symbol} never became {want}: {row}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The `/admin/quote/watchlist` body once `pred` holds.
async fn until_watchlist(admin: u16, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let w = get_json(admin, "/admin/quote/watchlist").await;
        if pred(&w) {
            return w;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what} never shown: {w}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn row<'a>(w: &'a Value, symbol: &str) -> &'a Value {
    w["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == symbol)
        .unwrap_or(&Value::Null)
}

fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_position_{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {name} in {text}"))
}

// ========== Scenarios ==========

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pushed_bars_are_the_marks_and_breaks_keep_them_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let p = Ports {
        intake: free_port(),
        admin: free_port(),
        quote: free_port(),
    };
    // Friday 2026-10-30 11:24 Shanghai.
    let clock = TestClock::at("2026-10-30T03:24:00Z");
    write_watchlist(dir.path(), "cna = [\"000001\"]\n");
    let quote = FakeQuote::start(p.quote).await;
    let svc = Service::start(config(dir.path(), p), &clock);
    wait_ready(p.admin).await;

    // The recovered poll list (the watchlist) is the first sync.
    quote.wait_set("position", &["000001"]).await;
    let first = quote.controls().into_iter().next().unwrap();
    assert_eq!((first.op, first.subscriber.as_str()), (ControlOp::Sync, "position"));
    assert_eq!(
        first
            .items
            .iter()
            .map(|i| (i.symbol.as_str(), i.since_us))
            .collect::<Vec<_>>(),
        vec![("000001", None)]
    );
    assert!(
        first.features.is_empty(),
        "[calendar] source = \"file\" declares no feature: {first:?}"
    );
    let w = until_watchlist(p.admin, "the subscription", |w| {
        w["quote"]["subscription"]["link_up"] == true
    })
    .await;
    assert_eq!(
        (w["quote"]["source"].as_str(), w["quote"]["poll_interval_ms"].is_null()),
        (Some("subscribe"), true),
        "{w}"
    );
    assert_eq!(w["quote"]["subscription"]["subscriber"], "position");
    assert_eq!(row(&w, "000001")["subscription"]["state"], "active");

    // A position opens: 600519 joins the list and is added; its mark is the last trade (109).
    let reply = book_example_4(p.intake).await;
    quote.wait_set("position", &["000001", "600519"]).await;
    assert!(quote
        .controls()
        .iter()
        .any(|c| c.op == ControlOp::Add && c.items.iter().map(|i| i.symbol.as_str()).eq(["600519"])));
    until_mark(p.admin, "600519", "last_trade", "109.00").await;

    // A pushed bar is the mark, fresh until the deadline it carries.
    let t1125 = us("2026-10-30T03:25:00Z");
    let t1130 = us("2026-10-30T03:30:00Z");
    quote
        .push(
            "position",
            vec![update(
                "600519",
                vec![bar(t1125, "108.00", true, 1)],
                us("2026-10-30T03:30:30Z"),
            )],
        )
        .await;
    let m = until_mark(p.admin, "600519", "quote", "108.00").await;
    assert_eq!(
        (
            m["quote"]["fresh_until_us"].as_i64(),
            m["quote"]["stale"].as_bool(),
            m["mark_ts_us"].as_i64()
        ),
        (Some(us("2026-10-30T03:30:30Z")), Some(false), Some(t1125)),
        "{m}"
    );

    // The last bar of the morning, then the lunch break: the quote stays the mark past its own
    // deadline, until the market's.
    clock.set("2026-10-30T03:30:31Z");
    quote
        .push(
            "position",
            vec![update(
                "600519",
                vec![bar(t1130, "108.50", true, 1)],
                us("2026-10-30T03:35:30Z"),
            )],
        )
        .await;
    until_mark(p.admin, "600519", "quote", "108.50").await;
    // Every pushed bar is part of the symbol's price range of the day.
    until_range(
        p.admin,
        "600519",
        serde_json::json!({ "low": "108.00", "high": "108.50", "bars": 2 }),
    )
    .await;
    let lunch_until = us("2026-10-30T05:10:30Z");
    quote
        .push(
            "position",
            vec![MarketEvent::notice(Notice::MarketState {
                market: 2,
                state: MarketPhase::Break,
                fresh_until_us: lunch_until,
            })],
        )
        .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while mark_row(p.admin, "600519").await["quote"]["fresh_until_us"].as_i64() != Some(lunch_until) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the break never extended the deadline"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    clock.set("2026-10-30T04:30:00Z");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let m = until_mark(p.admin, "600519", "quote", "108.50").await;
    assert_eq!(m["quote"]["stale"], false, "12:30 is inside the break: {m}");
    let w = get_json(p.admin, "/admin/quote/watchlist").await;
    let cna_market = w["quote"]["subscription"]["markets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["market"] == 2)
        .cloned()
        .unwrap();
    assert_eq!(
        (cna_market["state"].as_str(), cna_market["fresh_until_us"].as_i64()),
        (Some("break"), Some(lunch_until)),
        "{w}"
    );
    // Past the market's deadline without bars: the last trade again.
    clock.set("2026-10-30T05:10:31Z");
    let m = until_mark(p.admin, "600519", "last_trade", "109.00").await;
    assert_eq!(
        (m["quote"]["stale"].as_bool(), m["quote"]["price"].as_str()),
        (Some(true), Some("108.50")),
        "{m}"
    );

    // Bars again; a degraded data source makes the quote stale at once; the next bars after the
    // recovery are the mark again.
    let t1315 = us("2026-10-30T05:15:00Z");
    clock.set("2026-10-30T05:15:31Z");
    quote
        .push(
            "position",
            vec![update(
                "600519",
                vec![bar(t1315, "108.80", true, 1)],
                us("2026-10-30T05:20:30Z"),
            )],
        )
        .await;
    until_mark(p.admin, "600519", "quote", "108.80").await;
    quote
        .push(
            "position",
            vec![MarketEvent::notice(Notice::SourceDegraded {
                market: 2,
                reason: "HTTP 456".into(),
                until_us: us("2026-10-30T05:16:01Z"),
            })],
        )
        .await;
    let m = until_mark(p.admin, "600519", "last_trade", "109.00").await;
    assert_eq!(m["quote"]["status"], "stale", "{m}");
    let w = get_json(p.admin, "/admin/quote/watchlist").await;
    assert!(
        w["quote"]["subscription"]["markets"].to_string().contains("HTTP 456"),
        "{w}"
    );
    quote
        .push(
            "position",
            vec![MarketEvent::notice(Notice::SourceRecovered { market: 2 })],
        )
        .await;
    clock.set("2026-10-30T05:20:31Z");
    quote
        .push(
            "position",
            vec![update(
                "600519",
                vec![bar(t1315 + 300_000_000, "108.90", true, 1)],
                us("2026-10-30T05:25:30Z"),
            )],
        )
        .await;
    until_mark(p.admin, "600519", "quote", "108.90").await;

    // The close: the last bar of the day is the official close, and the quote stays the mark
    // through the evening (the market's deadline is the next session).
    let t1500 = us("2026-10-30T07:00:00Z");
    let next_session = us("2026-11-02T01:40:30Z");
    clock.set("2026-10-30T07:00:31Z");
    quote
        .push(
            "position",
            vec![
                update("600519", vec![bar(t1500, "109.20", true, 1)], next_session),
                MarketEvent::notice(Notice::MarketState {
                    market: 2,
                    state: MarketPhase::Closed,
                    fresh_until_us: next_session,
                }),
                MarketEvent::notice(Notice::SessionClosed {
                    market: 2,
                    trading_day: DAY,
                }),
            ],
        )
        .await;
    let m = until_mark(p.admin, "600519", "quote", "109.20").await;
    assert_eq!(
        (
            m["quote_close"]["trading_day"].as_u64(),
            m["quote_close"]["price"].as_str()
        ),
        (Some(u64::from(DAY)), Some("109.20")),
        "{m}"
    );
    clock.set("2026-10-30T15:00:00Z");
    tokio::time::sleep(Duration::from_millis(200)).await;
    until_mark(p.admin, "600519", "quote", "109.20").await;
    let w = get_json(p.admin, "/admin/quote/watchlist").await;
    let cna_market = w["quote"]["subscription"]["markets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["market"] == 2)
        .cloned()
        .unwrap();
    assert_eq!(
        (cna_market["state"].as_str(), cna_market["session_closed_day"].as_u64()),
        (Some("closed"), Some(u64::from(DAY))),
        "{w}"
    );

    // Nothing was ever polled; pushes were counted.
    assert_eq!(quote.queries(), 0, "a subscription sends no 0x14 query");
    let w = get_json(p.admin, "/admin/quote/watchlist").await;
    assert_eq!(
        (
            w["quote"]["poller"]["polls"].as_u64(),
            w["quote"]["poller"]["requests"].as_u64()
        ),
        (Some(0), Some(0)),
        "{w}"
    );
    let (_, metrics) = http_get(p.admin, "/metrics").await;
    assert!(metric(&metrics, "quote_pushes_total") >= 7, "{metrics}");
    assert_eq!(metric(&metrics, "quote_subscription_up"), 1, "{metrics}");
    assert_eq!(metric(&metrics, "quote_requests_total"), 0, "{metrics}");

    // The day's range is that of its five pushed bars; the rollover at midnight freezes it into
    // its record and the end of day.
    until_range(
        p.admin,
        "600519",
        serde_json::json!({ "low": "108.00", "high": "109.20", "bars": 5 }),
    )
    .await;
    clock.set("2026-10-30T16:00:01Z");
    let deadline = tokio::time::Instant::now() + WAIT;
    while get_json(p.admin, "/admin/marks").await["trading_days"]["cna"] != 20261031 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the A-share market never rolled"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        mark_row(p.admin, "600519").await["day_range"],
        Value::Null,
        "no bar of the new day yet"
    );
    drop(reply);
    svc.stop().await;
    // A stop is not a removal: the subscriptions stay at the quote service.
    assert_eq!(
        quote.set_of("position"),
        [cna("000001"), cna("600519")].into_iter().collect()
    );
    let data_dir = dir.path().join("data");
    let frozen = serde_json::json!([{ "symbol": "600519", "low": "108.00", "high": "109.20" }]);
    let summary = kunlun_position::store::eod::read_summary(&data_dir, kunlun_common::market::Market::CnA, DAY)
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(summary["extremes"], frozen);
    let rollover = wal_records(&data_dir)
        .into_iter()
        .find_map(|r| match r {
            kunlun_position::store::wal::WalRecord::Rollover(r) if r.from_day == Some(DAY) => Some(r),
            _ => None,
        })
        .unwrap();
    assert_eq!(serde_json::to_value(&rollover.extremes).unwrap(), frozen);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quote_outages_fall_back_and_a_restart_realigns_the_subscription() {
    let dir = tempfile::tempdir().unwrap();
    let p = Ports {
        intake: free_port(),
        admin: free_port(),
        quote: free_port(),
    };
    // Friday 2026-10-30 11:00 Shanghai.
    let clock = TestClock::at(T0);
    write_watchlist(dir.path(), "cna = [\"000001\", \"600519\"]\n");
    let mut quote = FakeQuote::start(p.quote).await;
    let t1055 = us("2026-10-30T02:55:00Z");
    let until = us("2026-10-30T03:05:30Z");
    quote.store("600519", bar(t1055, "108.00", true, 1), "105.00", until);
    let svc = Service::start(config(dir.path(), p), &clock);
    wait_ready(p.admin).await;
    let reply = book_example_4(p.intake).await;

    // The sync answer brings the current price and the previous close at once.
    quote.wait_set("position", &["000001", "600519"]).await;
    let m = until_mark(p.admin, "600519", "quote", "108.00").await;
    assert_eq!(
        (m["prev_close"].as_str(), m["quote"]["fresh_until_us"].as_i64()),
        (Some("105.00"), Some(until)),
        "{m}"
    );
    let w = until_watchlist(p.admin, "the answered set", |w| {
        row(w, "600519")["subscription"]["state"] == "active"
    })
    .await;
    assert_eq!(row(&w, "000001")["subscription"]["state"], "active", "{w}");

    // The quote service goes down: the link is reported down, the quote stays the mark until its
    // deadline, then the mark falls back to the last trade.
    quote.stop().await;
    until_watchlist(p.admin, "the link down", |w| {
        w["quote"]["subscription"]["link_up"] == false
    })
    .await;
    until_mark(p.admin, "600519", "quote", "108.00").await;
    clock.set("2026-10-30T03:05:31Z");
    until_mark(p.admin, "600519", "last_trade", "109.00").await;
    let (_, metrics) = http_get(p.admin, "/metrics").await;
    assert_eq!(metric(&metrics, "quote_subscription_up"), 0, "{metrics}");

    // It comes back (a new start, its subscriptions kept): the link comes up, a sync realigns,
    // and its answer is the mark again.
    let t1105 = us("2026-10-30T03:05:00Z");
    quote.store(
        "600519",
        bar(t1105, "110.00", true, 1),
        "105.00",
        us("2026-10-30T03:15:30Z"),
    );
    let syncs_before = quote.controls().iter().filter(|c| c.op == ControlOp::Sync).count();
    quote.restart().await;
    until_mark(p.admin, "600519", "quote", "110.00").await;
    let w = until_watchlist(p.admin, "the link up", |w| {
        w["quote"]["subscription"]["link_up"] == true
    })
    .await;
    assert_eq!(w["quote"]["subscription"]["server_epoch"], 2, "{w}");
    assert!(quote.controls().iter().filter(|c| c.op == ControlOp::Sync).count() > syncs_before);

    // Position stops. Its subscriptions stay at the quote service while it is down (the real
    // service keeps fetching them); meanwhile 000001 leaves the watchlist and 600519 moves on.
    drop(reply);
    let first_instance = quote.controls().last().unwrap().instance;
    svc.stop().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        quote.set_of("position"),
        [cna("000001"), cna("600519")].into_iter().collect(),
        "a stop is not a removal"
    );
    write_watchlist(dir.path(), "cna = [\"600519\"]\n");
    let t1110 = us("2026-10-30T03:10:00Z");
    quote.store(
        "600519",
        bar(t1110, "111.00", true, 1),
        "105.00",
        us("2026-10-30T03:20:30Z"),
    );
    let seen = quote.controls().len();

    // The restart: the first request is a sync of exactly the recovered poll list, which removes
    // 000001, and its answer brings the current price.
    clock.set("2026-10-30T03:10:31Z");
    let svc = Service::start(config(dir.path(), p), &clock);
    wait_ready(p.admin).await;
    quote.wait_set("position", &["600519"]).await;
    let first = quote
        .controls()
        .into_iter()
        .skip(seen)
        .find(|c| c.subscriber == "position")
        .unwrap();
    assert_eq!(first.op, ControlOp::Sync, "{first:?}");
    assert_ne!(first.instance, first_instance, "a new instance");
    assert_eq!(
        first.items.iter().map(|i| i.symbol.as_str()).collect::<Vec<_>>(),
        vec!["600519"]
    );
    until_mark(p.admin, "600519", "quote", "111.00").await;
    let w = get_json(p.admin, "/admin/quote/watchlist").await;
    assert_eq!(
        (w["count"].as_u64(), row(&w, "600519")["subscription"]["state"].as_str()),
        (Some(1), Some("active")),
        "{w}"
    );
    assert_eq!(quote.queries(), 0);
    svc.stop().await;
    quote.stop().await;
}

// ========== Trading calendar ==========

fn calendar(version: u64, holidays: &[&str]) -> CalendarSnapshot {
    let holidays: Vec<NaiveDate> = holidays
        .iter()
        .map(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap())
        .collect();
    CalendarSnapshot {
        market: "cna".into(),
        version,
        sha256: sha256_of(&holidays, &[]),
        years: vec![2026],
        holidays,
        provisional: vec![],
        overrides: vec![],
        as_of_us: 1_793_930_112_000_000,
    }
}

/// The K15 channel dispatch opens.
async fn dispatch_channel(port: u16) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "position_query".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "dispatch".into(),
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

/// Set a buy target of `symbol` for `A0010000001` as dispatch forwards it; returns its row.
async fn set_target(ch: &Arc<RedundantChannel<TcpTransport>>, symbol: &str, request_id: u32) -> TargetSnapshot {
    let t = PositionTarget {
        session_id: 77,
        set: TargetSet {
            full_account: "A0010000001".parse().unwrap(),
            request_id,
            market: Market::CnA,
            symbol: symbol.into(),
            action: TargetAction::Set,
            side: Some(Side::Buy),
            amount_minor: 100_000,
            base_rev: 0,
            note: String::new(),
        },
    };
    let reply = ch
        .send_request(bytes::Bytes::from(t.encode().unwrap()), Duration::from_secs(10))
        .await
        .expect("position answers");
    let mut parts = decode_answer(&reply).unwrap();
    assert_eq!((parts.len(), parts[0].status), (1, 0), "{parts:?}");
    match parts.remove(0).body {
        QueryBody::Targets(mut rows) if rows.len() == 1 => rows.remove(0),
        other => panic!("not one target row: {other:?}"),
    }
}

/// The `/admin/targets` body once the calendar in use has `version` from `origin`.
async fn until_calendar(admin: u16, origin: &str, version: u64) -> Value {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let v = get_json(admin, "/admin/targets").await;
        if v["calendar"]["origin"] == origin && v["calendar"]["version"].as_u64() == Some(version) {
            return v;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the calendar never became {origin} version {version}: {v}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_quote_service_calendar_decides_the_target_day_and_is_cached() {
    let dir = tempfile::tempdir().unwrap();
    let p = Ports {
        intake: free_port(),
        admin: free_port(),
        quote: free_port(),
    };
    // Tuesday 2026-11-10 16:00 Shanghai, after the close.
    let clock = TestClock::at("2026-11-10T08:00:00Z");
    write_watchlist(dir.path(), "cna = [\"000001\"]\n");
    let extra = "[targets]\nenabled = true\n\n[calendar]\nsource = \"quote\"\n";
    let mut quote = FakeQuote::start(p.quote).await;
    let v1 = calendar(1, &["2026-10-01"]);
    quote.set_calendar(v1.clone());
    let svc = Service::start(config_with(dir.path(), p, extra), &clock);
    wait_ready(p.admin).await;

    // Every control request declares the calendar; the answer's calendar is used and cached.
    quote.wait_set("position", &["000001"]).await;
    let v = until_calendar(p.admin, "quote", 1).await;
    assert_eq!(
        (
            v["calendar"]["source"].as_str(),
            v["calendar"]["link"].as_str(),
            v["calendar"]["years"].clone()
        ),
        (Some("quote"), Some("subscribe"), serde_json::json!([2026])),
        "{v}"
    );
    assert!(
        quote.controls().iter().all(|c| c.has_feature(FEATURE_CALENDAR)),
        "{:?}",
        quote.controls()
    );
    let cache = CalendarCache::new(dir.path().join("data").join("calendar"));
    assert_eq!(cache.read(), Ok(Some(v1)));
    // A target set in the evening belongs to Wednesday.
    let dispatch = dispatch_channel(p.intake).await;
    assert_eq!(set_target(&dispatch, "600519", 1).await.trading_day, 20261111);

    // kunlun-quote publishes Wednesday as a holiday: the next evening target belongs to Thursday;
    // the earlier one keeps its day.
    let v2 = calendar(2, &["2026-10-01", "2026-11-11"]);
    quote.push("position", vec![MarketEvent::calendar(v2.clone())]).await;
    let v = until_calendar(p.admin, "quote", 2).await;
    assert_eq!(v["target_day"]["cna"], 20261112, "{v}");
    assert_eq!(set_target(&dispatch, "000001", 2).await.trading_day, 20261112);
    let v = get_json(p.admin, "/admin/targets").await;
    let days: Vec<(String, u64)> = v["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| {
            (
                k["symbol"].as_str().unwrap().to_string(),
                k["active"]["day"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        days,
        [("000001".to_string(), 20261112), ("600519".to_string(), 20261111)]
    );
    assert_eq!(cache.read(), Ok(Some(v2)));
    let (_, metrics) = http_get(p.admin, "/metrics").await;
    assert_eq!(metric(&metrics, "calendar_version"), 2, "{metrics}");
    drop(dispatch);
    svc.stop().await;

    // A restart while kunlun-quote is down starts from the cached calendar.
    quote.stop().await;
    let svc = Service::start(config_with(dir.path(), p, extra), &clock);
    wait_ready(p.admin).await;
    let v = until_calendar(p.admin, "cache", 2).await;
    assert_eq!(v["target_day"]["cna"], 20261112, "{v}");
    svc.stop().await;
}
