//! Bar-driven A-share matching through the order service (`fill_mode = "quote_bar"`, K19): a
//! stand-in quote service records the control requests of `order-cna` and pushes bars; account
//! (K5) and reply (K6a) are stand-ins as in `order_e2e.rs`; the clock is pinned to a trading day.
//!
//! Covers: resting orders subscribe their symbol (catch-up from the acceptance time) and the
//! symbol is removed when nothing rests; fills carry the bar's end as TransactTime; a cancel
//! removes the symbol; a pushed session close expires the rest; after a restart the `sync`
//! holds only symbols with resting orders, bars sent again fill nothing twice, and a closed day
//! reported by the answer expires orders only after that answer's catch-up bars.
//!
//! Trading calendar (`[calendar] source = "quote"`): the requests declare `calendar`; a calendar
//! from the answer or a push replaces the holidays at once (new orders on a closed day are
//! refused, resting orders are not affected) and is cached; a restart before the quote service
//! answers takes the holidays from the cache, and the service's calendar then wins even with a
//! lower version; without a calendar from the service the holiday file is used, and with one the
//! holiday file still covers the years the calendar does not.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, NaiveDate};
use kunlun_common::engine::{ExecReport, ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::fix_protocol::dialect::{decode_report, DecodedReport};
use kunlun_common::market::trading_calendar::cache::CalendarCache;
use kunlun_common::market::trading_calendar::{sha256_of, CalendarSnapshot};
use kunlun_common::market::Price;
use kunlun_common::payload_kind::PayloadKind;
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
use kunlun_common::quote::sub::{
    ControlOp, MarketEvent, MarketPhase, MarketSchedule, Notice, QuoteControl, QuoteControlAck, QuoteEventBatch,
    SubItem, FEATURE_CALENDAR,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::redundant_tcp_server::{
    start_redundant_tcp_server, InboundPayload, RedundantTcpServer, SessionPushHandle,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_OK};
use kunlun_common::wire::order::{OrderCancel, OrderNew, OrderRequest};
use kunlun_order::app::OrderApp;
use kunlun_order::config::OrderConfig;
use kunlun_sim_core::{Clock, EXPIRED_AT_CLOSE};
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(15);
/// 2026-11-02 (Monday) 00:00 Shanghai, UTC microseconds.
const DAY: i64 = 1_793_548_800_000_000;
const SUBSCRIBER: &str = "order-cna";

fn at(h: i64, m: i64, s: i64) -> i64 {
    DAY + ((h * 60 + m) * 60 + s) * 1_000_000
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn clock_at(us: i64) -> (Clock, Arc<AtomicI64>) {
    let cell = Arc::new(AtomicI64::new(us));
    let c = cell.clone();
    (
        Arc::new(move || DateTime::from_timestamp_micros(c.load(Ordering::SeqCst)).unwrap()),
        cell,
    )
}

/// Stand-in quote service: each subscriber's set, catch-up from stored bars, numbered pushes to
/// the session of the last control request, the A-share schedule with an optional closed day, and
/// an optional trading calendar in the answers to requests declaring it.
#[derive(Default)]
struct FakeState {
    next_seq: u64,
    controls: Vec<QuoteControl>,
    sets: BTreeMap<String, BTreeSet<String>>,
    bars: BTreeMap<String, Vec<CnaBar>>,
    push: Option<Arc<SessionPushHandle>>,
    closed_day: Option<u32>,
    calendar: Option<CalendarSnapshot>,
}

struct FakeQuote {
    addr: String,
    state: Arc<Mutex<FakeState>>,
    _server: RedundantTcpServer,
}

impl FakeQuote {
    async fn start() -> Self {
        Self::start_with("127.0.0.1:0", None).await
    }

    /// Listening on `addr`, answering with `calendar` from the first request on.
    async fn start_with(addr: &str, calendar: Option<CalendarSnapshot>) -> Self {
        let state = Arc::new(Mutex::new(FakeState {
            next_seq: 1,
            calendar,
            ..FakeState::default()
        }));
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(addr, tx, 1, 5, "quote   ").await.unwrap();
        let st = state.clone();
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let req = QuoteControl::decode(&p.payload).unwrap();
                let ack = {
                    let mut s = st.lock().unwrap();
                    s.controls.push(req.clone());
                    s.push = Some(p.push_handle.clone());
                    Self::answer(&mut s, &req)
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap())
                    .await;
            }
        });
        Self {
            addr: server.local_addr().to_string(),
            state,
            _server: server,
        }
    }

    fn answer(s: &mut FakeState, req: &QuoteControl) -> QuoteControlAck {
        let mut ack = QuoteControlAck {
            request_id: req.request_id,
            server_epoch: 1,
            next_push_seq: s.next_seq,
            ..QuoteControlAck::default()
        };
        let set = s.sets.entry(req.subscriber.clone()).or_default();
        let asked: BTreeSet<String> = req.items.iter().map(|i| i.symbol.clone()).collect();
        match req.op {
            ControlOp::Sync => *set = asked,
            ControlOp::Add => set.extend(asked),
            ControlOp::Remove => set.retain(|x| !asked.contains(x)),
            ControlOp::List => {}
        }
        ack.active = set
            .iter()
            .map(|x| {
                SubItem {
                    market: 2,
                    symbol: x.clone(),
                    since_us: None,
                }
                .symbol()
            })
            .collect();
        if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
            for it in &req.items {
                let bars: Vec<CnaBar> = s
                    .bars
                    .get(&it.symbol)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|b| it.since_us.is_none_or(|since| b.bar_end_us > since))
                    .collect();
                if !bars.is_empty() {
                    ack.catch_up.push(cna(&it.symbol, bars));
                }
            }
        }
        ack.schedules = vec![MarketSchedule {
            market: 2,
            cycle_s: 300,
            bar_period_s: 300,
            state: MarketPhase::Open,
            fresh_until_us: 0,
            session_closed_day: s.closed_day,
        }];
        if req.has_feature(FEATURE_CALENDAR) {
            ack.calendar = s.calendar.clone();
        }
        ack
    }

    fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    fn set_of(&self) -> BTreeSet<String> {
        self.with(|s| s.sets.get(SUBSCRIBER).cloned().unwrap_or_default())
    }

    fn controls(&self) -> Vec<QuoteControl> {
        self.with(|s| s.controls.clone())
    }

    /// Keep a bar for catch-up.
    fn store(&self, symbol: &str, b: CnaBar) {
        self.with(|s| s.bars.entry(symbol.into()).or_default().push(b));
    }

    async fn push(&self, events: Vec<MarketEvent>) {
        let (handle, batch) = self.with(|s| {
            let batch = QuoteEventBatch {
                server_epoch: 1,
                push_seq: s.next_seq,
                events,
            };
            s.next_seq += 1;
            (s.push.clone().expect("no session yet"), batch)
        });
        handle.push(&batch.encode().unwrap()).await.unwrap();
    }

    async fn wait_set(&self, want: &[&str]) {
        let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
        wait_until(&format!("order-cna set {want:?}"), || self.set_of() == want).await;
    }
}

async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn ohlc(end: i64, open: &str, high: &str, low: &str, close: &str, volume: u64) -> CnaBar {
    CnaBar {
        bar_end_us: end,
        open: open.into(),
        high: high.into(),
        low: low.into(),
        close: close.into(),
        volume,
        is_final: true,
        rev: 1,
    }
}

/// A bar that opens at its close.
fn bar(end: i64, high: &str, low: &str, close: &str, volume: u64) -> CnaBar {
    ohlc(end, close, high, low, close, volume)
}

/// B1-B4 of the worked example (600519); each bar opens at the previous close.
fn b(i: usize) -> CnaBar {
    [
        ohlc(at(9, 45, 0), "1700.00", "1705.00", "1698.50", "1699.00", 900),
        ohlc(at(9, 50, 0), "1699.00", "1701.50", "1696.00", "1697.20", 300),
        ohlc(at(9, 55, 0), "1697.20", "1699.80", "1694.00", "1699.50", 500),
        ohlc(at(10, 0, 0), "1699.50", "1713.00", "1699.00", "1712.50", 200),
    ][i - 1]
        .clone()
}

fn cna(symbol: &str, bars: Vec<CnaBar>) -> MarketEvent {
    MarketEvent::Cna(CnaBarUpdate {
        symbol: symbol.into(),
        period_s: 300,
        trading_day: 20261102,
        bars,
        fetched_us: 0,
        source: "file".into(),
        fresh_until_us: 0,
    })
}

fn start_reply() -> (String, mpsc::UnboundedReceiver<Vec<u8>>) {
    let addr = format!("127.0.0.1:{}", free_port());
    let (tx, mut rx) = mpsc::channel::<InboundPayload>(1024);
    tokio::spawn(start_redundant_tcp_server(addr.clone(), tx, 1, 5, "reply   "));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(inbound) = rx.recv().await {
            let (_, fix) = PayloadKind::split(&inbound.payload).expect("K6a payload has a discriminator");
            let _ = out_tx.send(fix.to_vec());
            inbound.committer.commit(inbound.seq).await.unwrap();
        }
    });
    (addr, out_rx)
}

fn config(data_dir: &Path, reply_addr: &str, quote_addr: &str) -> OrderConfig {
    config_with(data_dir, reply_addr, quote_addr, "")
}

/// [`config`] followed by the tables in `extra`.
fn config_with(data_dir: &Path, reply_addr: &str, quote_addr: &str, extra: &str) -> OrderConfig {
    let text = format!(
        r#"
[order]
bind = "127.0.0.1:0"
data_dir = '{}'
[shutdown]
drain_ms = 150
[report]
reply_addr = "{reply_addr}"
shutdown_flush_ms = 1500
[journal]
group_commit_ms = 5
fsync = true
[engine.cna]
fill_mode = "quote_bar"
day_check_interval_ms = 50
[quote_link]
enabled = true
addr = "{quote_addr}"
request_timeout_ms = 2000
[redundant_channel.defaults]
reconnect_backoff_initial_us = 20000
reconnect_backoff_max_us = 200000
[redundant_channel.overrides.reply_intake]
ack_model = "cumulative"
slot_count = 2
[redundant_channel.overrides.order_forward]
ack_model = "resend"
ack_batch_size = 1
ack_batch_interval_ms = 5
[redundant_channel.overrides.order_quote]
ack_model = "cumulative"
slot_count = 1
{extra}"#,
        data_dir.display()
    );
    OrderConfig::from_toml_str(&text).unwrap()
}

/// The holidays follow kunlun-quote's calendar, cached in `{data_dir}/calendar`.
const CALENDAR: &str = "[calendar]\nsource = \"quote\"\n";

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

/// Shanghai wall time of `day` as UTC microseconds.
fn on(day: NaiveDate, h: i64, m: i64) -> i64 {
    DAY + (day - d(2026, 11, 2)).num_days() * 86_400_000_000 + (h * 60 + m) * 60_000_000
}

/// The weekday closures of 2026's National Day week.
fn national_day_2026() -> Vec<NaiveDate> {
    vec![
        d(2026, 10, 1),
        d(2026, 10, 2),
        d(2026, 10, 5),
        d(2026, 10, 6),
        d(2026, 10, 7),
    ]
}

/// A calendar of kunlun-quote covering `years`.
fn calendar(version: u64, years: Vec<i32>, holidays: Vec<NaiveDate>) -> CalendarSnapshot {
    CalendarSnapshot {
        market: "cna".into(),
        version,
        sha256: sha256_of(&holidays, &[]),
        years,
        holidays,
        provisional: vec![],
        overrides: vec![],
        as_of_us: DAY,
    }
}

/// Wait until the order service cached `want` (it replaces the engine's holidays first).
async fn wait_cached(cache: &CalendarCache, want: &CalendarSnapshot) {
    wait_until(&format!("calendar version {} cached", want.version), || {
        cache.read().ok().flatten().as_ref() == Some(want)
    })
    .await;
}

/// A rejection of `id` for a closed market.
async fn expect_closed(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>, id: u64) {
    let rej = next_exec(rx).await;
    assert_eq!((rej.order_id, rej.exec_type), (id, ExecType::Rejected), "{rej:?}");
    assert!(
        rej.text.as_deref().is_some_and(|t| t.contains("market is closed")),
        "{rej:?}"
    );
}

/// Stand-in account (K5 RESEND client).
async fn account(order_addr: std::net::SocketAddr) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "order_forward".into(),
        slot_count: 1,
        ack_model: AckModel::Resend { retention_ms: 30_000 },
        client_role: "account".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(order_addr.to_string())),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ch.any_slot_up().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "account did not connect to order"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ch
}

async fn send(ch: &RedundantChannel<TcpTransport>, req: OrderRequest) {
    ch.send(Bytes::from(req.encode().unwrap())).await.unwrap();
}

fn buy(id: u64, symbol: &str, price: &str, qty: u64) -> OrderRequest {
    OrderRequest::New(OrderNew {
        order_id: id,
        full_account: "B0010000042".parse().unwrap(),
        client_order_id: format!("CL-{id}"),
        market: None,
        symbol: symbol.into(),
        side: Side::Buy,
        ord_type: OrdType::Limit,
        tif: TimeInForce::Day,
        price: price.parse::<Price>().unwrap(),
        qty,
    })
}

async fn next_exec(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> ExecReport {
    let fix = tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("timed out waiting for a report")
        .expect("reply closed");
    match decode_report(&fix).expect("report must decode").1 {
        DecodedReport::Exec(er) => er,
        other => panic!("expected 35=8, got {other:?}"),
    }
}

async fn quiet(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>, ms: u64) {
    if let Ok(Some(fix)) = tokio::time::timeout(Duration::from_millis(ms), rx.recv()).await {
        panic!("unexpected report: {}", String::from_utf8_lossy(&fix));
    }
}

/// (order id, LastQty, LastPx, CumQty, 39, TransactTime) of a fill.
fn fill(er: &ExecReport) -> (u64, u64, String, u64, OrdStatus, i64) {
    assert_eq!(er.exec_type, ExecType::Trade, "{er:?}");
    (
        er.order_id,
        er.last_qty,
        er.last_px.unwrap().to_string(),
        er.cum_qty,
        er.ord_status,
        er.transact_time_us,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resting_orders_subscribe_fill_on_bars_and_unsubscribe() {
    let dir = tempfile::tempdir().unwrap();
    let quote = FakeQuote::start().await;
    let (reply, mut reports) = start_reply();
    let (clock, now) = clock_at(at(9, 41, 30));
    let app = OrderApp::start_with_clock(config(dir.path(), &reply, &quote.addr), clock)
        .await
        .unwrap();
    let acct = account(app.intake_addr()).await;
    // Nothing rests at startup: the first declaration is a sync of nothing.
    wait_until("initial sync", || {
        quote
            .controls()
            .iter()
            .any(|c| c.op == ControlOp::Sync && c.subscriber == SUBSCRIBER)
    })
    .await;
    assert!(
        quote.controls().iter().all(|c| c.features.is_empty()),
        "[calendar] source = \"file\" declares no feature"
    );

    send(&acct, buy(5001, "600519", "1700.00", 1_000)).await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    quote.wait_set(&["600519"]).await;
    let add = quote.controls().into_iter().find(|c| c.op == ControlOp::Add).unwrap();
    assert_eq!(
        add.items[0].since_us,
        Some(at(9, 41, 30)),
        "catch-up from the acceptance time"
    );

    now.store(at(9, 55, 30), Ordering::SeqCst);
    quote.push(vec![cna("600519", vec![b(1), b(2), b(3)])]).await;
    // Each bar opened below the limit, so each fill takes the bar's open.
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5001,
            300,
            "1699.00".into(),
            300,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5001,
            500,
            "1697.20".into(),
            800,
            OrdStatus::PartiallyFilled,
            at(9, 55, 0)
        )
    );
    quote.push(vec![cna("600519", vec![b(4)])]).await;
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (5001, 200, "1699.50".into(), 1_000, OrdStatus::Filled, at(10, 0, 0))
    );
    quote.wait_set(&[]).await;
    assert_eq!(
        quote.controls().last().map(|c| c.op),
        Some(ControlOp::Remove),
        "nothing rests: the symbol is removed"
    );

    // A cancel removes the symbol at once.
    send(&acct, buy(5002, "000001", "10.00", 100)).await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    quote.wait_set(&["000001"]).await;
    send(
        &acct,
        OrderRequest::Cancel(OrderCancel {
            order_id: 5003,
            orig_order_id: 5002,
            full_account: "B0010000042".parse().unwrap(),
            client_order_id: "CX-5003".into(),
            orig_client_order_id: "CL-5002".into(),
        }),
    )
    .await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::Canceled);
    quote.wait_set(&[]).await;

    // A pushed session close expires what still rests.
    send(&acct, buy(5004, "600519", "1600.00", 100)).await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    quote.wait_set(&["600519"]).await;
    quote
        .push(vec![MarketEvent::notice(Notice::SessionClosed {
            market: 2,
            trading_day: 20261102,
        })])
        .await;
    let exp = next_exec(&mut reports).await;
    assert_eq!(
        (exp.order_id, exp.exec_type, exp.text.as_deref()),
        (5004, ExecType::Expired, Some(EXPIRED_AT_CLOSE))
    );
    quote.wait_set(&[]).await;
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_syncs_resting_symbols_and_fills_nothing_twice() {
    let dir = tempfile::tempdir().unwrap();
    let quote = FakeQuote::start().await;
    let (reply, mut reports) = start_reply();
    let (clock, now) = clock_at(at(9, 41, 30));
    let app = OrderApp::start_with_clock(config(dir.path(), &reply, &quote.addr), clock.clone())
        .await
        .unwrap();
    let acct = account(app.intake_addr()).await;
    send(&acct, buy(5101, "600519", "1700.00", 1_000)).await;
    send(&acct, buy(5102, "000001", "10.00", 100)).await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    quote.wait_set(&["000001", "600519"]).await;

    now.store(at(9, 50, 30), Ordering::SeqCst);
    let small = bar(at(9, 50, 0), "10.10", "9.90", "10.00", 100);
    for (s, x) in [("600519", b(1)), ("600519", b(2)), ("000001", small.clone())] {
        quote.store(s, x);
    }
    quote
        .push(vec![cna("600519", vec![b(1), b(2)]), cna("000001", vec![small])])
        .await;
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5101,
            300,
            "1699.00".into(),
            300,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (5102, 100, "10.00".into(), 100, OrdStatus::Filled, at(9, 50, 0))
    );
    quote.wait_set(&["600519"]).await;
    app.shutdown().await.unwrap();
    drop(acct);

    // Restart: the first sync holds only the symbol that still has a resting order.
    now.store(at(9, 52, 0), Ordering::SeqCst);
    let before = quote.controls().len();
    let app = OrderApp::start_with_clock(config(dir.path(), &reply, &quote.addr), clock)
        .await
        .unwrap();
    wait_until("sync after the restart", || quote.controls().len() > before).await;
    let sync = quote.controls()[before].clone();
    assert_eq!(sync.op, ControlOp::Sync);
    assert_eq!(
        sync.items
            .iter()
            .map(|i| (i.symbol.as_str(), i.since_us))
            .collect::<Vec<_>>(),
        vec![("600519", Some(at(9, 41, 30)))]
    );
    // The catch-up sends B1 and B2 again: nothing fills twice.
    quiet(&mut reports, 500).await;
    now.store(at(9, 55, 30), Ordering::SeqCst);
    quote.push(vec![cna("600519", vec![b(3)])]).await;
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5101,
            500,
            "1697.20".into(),
            800,
            OrdStatus::PartiallyFilled,
            at(9, 55, 0)
        )
    );
    quiet(&mut reports, 200).await;
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_closed_day_in_the_answer_expires_after_its_catch_up_bars() {
    let dir = tempfile::tempdir().unwrap();
    let quote = FakeQuote::start().await;
    let (reply, mut reports) = start_reply();
    let (clock, now) = clock_at(at(14, 0, 0));
    let app = OrderApp::start_with_clock(config(dir.path(), &reply, &quote.addr), clock.clone())
        .await
        .unwrap();
    let acct = account(app.intake_addr()).await;
    send(&acct, buy(5201, "600519", "1700.00", 1_000)).await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    quote.wait_set(&["600519"]).await;
    let b1405 = bar(at(14, 5, 0), "1702.00", "1690.00", "1695.00", 300);
    quote.store("600519", b1405.clone());
    now.store(at(14, 5, 30), Ordering::SeqCst);
    quote.push(vec![cna("600519", vec![b1405])]).await;
    // The 14:05 bar opened below the limit, at 1695.00.
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5201,
            300,
            "1695.00".into(),
            300,
            OrdStatus::PartiallyFilled,
            at(14, 5, 0)
        )
    );
    app.shutdown().await.unwrap();
    drop(acct);

    // While order was down the session closed; the answer to its sync reports the closed day and
    // its catch-up carries the 15:00 bar, which is matched before the expiry.
    quote.store("600519", bar(at(15, 0, 0), "1701.00", "1695.00", "1700.00", 200));
    quote.with(|s| s.closed_day = Some(20261102));
    now.store(at(15, 10, 0), Ordering::SeqCst);
    let app = OrderApp::start_with_clock(config(dir.path(), &reply, &quote.addr), clock)
        .await
        .unwrap();
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5201,
            200,
            "1700.00".into(),
            500,
            OrdStatus::PartiallyFilled,
            at(15, 0, 0)
        )
    );
    let exp = next_exec(&mut reports).await;
    assert_eq!(
        (exp.exec_type, exp.cum_qty, exp.leaves_qty, exp.text.as_deref()),
        (ExecType::Expired, 500, 0, Some(EXPIRED_AT_CLOSE))
    );
    quote.wait_set(&[]).await;

    // Entry closed since 14:55.
    let acct = account(app.intake_addr()).await;
    send(&acct, buy(5202, "600519", "1700.00", 100)).await;
    let rej = next_exec(&mut reports).await;
    assert_eq!(rej.exec_type, ExecType::Rejected);
    assert!(
        rej.text
            .as_deref()
            .is_some_and(|t| t.contains("order entry closed for the day")),
        "{rej:?}"
    );
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_calendar_of_quote_closes_a_day_at_run_time_and_is_cached() {
    let dir = tempfile::tempdir().unwrap();
    let cache = CalendarCache::new(dir.path().join("calendar"));
    let first = calendar(3, vec![2026], national_day_2026());
    let quote = FakeQuote::start_with("127.0.0.1:0", Some(first.clone())).await;
    let (reply, mut reports) = start_reply();
    let (clock, now) = clock_at(at(9, 41, 30));
    let app = OrderApp::start_with_clock(config_with(dir.path(), &reply, &quote.addr, CALENDAR), clock.clone())
        .await
        .unwrap();
    let acct = account(app.intake_addr()).await;
    // The answer to the first sync carries the calendar; order uses and caches it.
    wait_cached(&cache, &first).await;
    let controls = quote.controls();
    assert!(
        !controls.is_empty() && controls.iter().all(|c| c.features == [FEATURE_CALENDAR]),
        "{controls:?}"
    );

    send(&acct, buy(5301, "600519", "1700.00", 1_000)).await;
    assert_eq!(next_exec(&mut reports).await.exec_type, ExecType::New);
    quote.wait_set(&["600519"]).await;

    // kunlun-quote closes today: from then on a new order is refused.
    let mut closed = national_day_2026();
    closed.push(d(2026, 11, 2));
    let second = calendar(4, vec![2026], closed);
    quote.with(|s| s.calendar = Some(second.clone()));
    quote.push(vec![MarketEvent::calendar(second.clone())]).await;
    wait_cached(&cache, &second).await;
    send(&acct, buy(5302, "600519", "1700.00", 100)).await;
    expect_closed(&mut reports, 5302).await;
    // The order resting since before is not affected: the next bar fills it.
    now.store(at(9, 50, 30), Ordering::SeqCst);
    quote.push(vec![cna("600519", vec![b(2)])]).await;
    assert_eq!(
        fill(&next_exec(&mut reports).await),
        (
            5301,
            300,
            "1699.00".into(),
            300,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    let text = std::fs::read_to_string(cache.generated_path()).unwrap();
    assert!(text.contains("version: 4") && text.contains("\n2026-11-02\n"), "{text}");
    app.shutdown().await.unwrap();
    drop(acct);

    // Restart while the quote service does not answer yet: the cache closes today.
    let silent = format!("127.0.0.1:{}", free_port());
    let app = OrderApp::start_with_clock(config_with(dir.path(), &reply, &silent, CALENDAR), clock)
        .await
        .unwrap();
    let acct = account(app.intake_addr()).await;
    send(&acct, buy(5303, "600519", "1700.00", 100)).await;
    expect_closed(&mut reports, 5303).await;

    // The service answers with a lower version (its calendar was rebuilt): its calendar wins.
    let rebuilt = calendar(1, vec![2026], national_day_2026());
    let quote = FakeQuote::start_with(&silent, Some(rebuilt.clone())).await;
    wait_cached(&cache, &rebuilt).await;
    send(&acct, buy(5304, "000001", "10.00", 100)).await;
    let ack = next_exec(&mut reports).await;
    assert_eq!((ack.order_id, ack.exec_type), (5304, ExecType::New), "{ack:?}");
    assert!(quote.controls().iter().all(|c| c.features == [FEATURE_CALENDAR]));
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_holiday_file_covers_what_the_calendar_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let cache = CalendarCache::new(dir.path().join("calendar"));
    let holidays = dir.path().join("cna_holidays.txt");
    std::fs::write(&holidays, "2026-11-02\n2027-01-04\n").unwrap();
    // kunlun-quote has no calendar yet (version 0): its answers carry none.
    let quote = FakeQuote::start().await;
    let (reply, mut reports) = start_reply();
    let (clock, now) = clock_at(at(10, 0, 0));
    let extra = format!(
        "{CALENDAR}[engine.cna.quote_bar]\nholidays_file = '{}'\n",
        holidays.display()
    );
    let app = OrderApp::start_with_clock(config_with(dir.path(), &reply, &quote.addr, &extra), clock)
        .await
        .unwrap();
    let acct = account(app.intake_addr()).await;
    wait_until("initial sync", || {
        quote.controls().iter().any(|c| c.op == ControlOp::Sync)
    })
    .await;
    // The holiday file alone closes today.
    send(&acct, buy(5401, "600519", "1700.00", 100)).await;
    expect_closed(&mut reports, 5401).await;
    assert_eq!(cache.read(), Ok(None), "nothing to cache");

    // A calendar covering 2026 without today decides 2026: the holiday file no longer counts there.
    let cal = calendar(1, vec![2026], national_day_2026());
    quote.with(|s| s.calendar = Some(cal.clone()));
    quote.push(vec![MarketEvent::calendar(cal.clone())]).await;
    wait_cached(&cache, &cal).await;
    send(&acct, buy(5402, "600519", "1700.00", 100)).await;
    let ack = next_exec(&mut reports).await;
    assert_eq!((ack.order_id, ack.exec_type), (5402, ExecType::New), "{ack:?}");

    // 2027 is not covered: the holiday file still closes 2027-01-04 (a Monday).
    now.store(on(d(2027, 1, 4), 10, 0), Ordering::SeqCst);
    let exp = next_exec(&mut reports).await;
    assert_eq!(
        (exp.order_id, exp.exec_type),
        (5402, ExecType::Expired),
        "the day order of 2026-11-02 expires: {exp:?}"
    );
    send(&acct, buy(5403, "600519", "1700.00", 100)).await;
    expect_closed(&mut reports, 5403).await;
    now.store(on(d(2027, 1, 5), 10, 0), Ordering::SeqCst);
    send(&acct, buy(5404, "600519", "1700.00", 100)).await;
    let ack = next_exec(&mut reports).await;
    assert_eq!((ack.order_id, ack.exec_type), (5404, ExecType::New), "{ack:?}");
    app.shutdown().await.unwrap();
}
