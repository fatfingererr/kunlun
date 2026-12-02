//! Bar-driven matching through the engine (`fill_mode = "quote_bar"`): the worked examples P1-P10
//! end to end (reports, transaction times, interest), restart without double fills, the cancel
//! race, expiry at the session close and at the deadline, the entry window, holidays replaced
//! while the engine runs, and the unchanged instant mode.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use kunlun_common::engine::{
    EngineOutput, ExecReport, ExecType, JournalEvent, OrdStatus, OrdType, Side, TimeInForce, TradingEngine,
};
use kunlun_common::error::RejectCode;
use kunlun_common::market::{Exchange, HolidayCalendar, Market, MarketParams, Price, SwappableCalendar};
use kunlun_common::wire::order::{OrderCancel, OrderNew};
use kunlun_sim_core::bar_match::{BarView, Rule};
use kunlun_sim_core::{BarSink, Clock, FillMode, MarketOrderMode, MarketRules, SimConfig, SimEngine, EXPIRED_AT_CLOSE};
use tokio::sync::mpsc;

/// 2026-11-02 (Monday) 00:00 Shanghai, UTC microseconds.
const DAY: i64 = 1_793_548_800_000_000;
const P: i64 = 300_000_000;
const WAIT: Duration = Duration::from_secs(3);
const SYM: &str = "600519";

struct TestRules;

impl MarketRules for TestRules {
    fn market(&self) -> Market {
        Market::CnA
    }

    fn exchange_of(&self, symbol: &str) -> Option<Exchange> {
        Exchange::from_symbol(symbol)
    }
}

/// Shanghai wall time of 2026-11-02 as UTC microseconds.
fn at(h: i64, m: i64, s: i64) -> i64 {
    DAY + ((h * 60 + m) * 60 + s) * 1_000_000
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 2).unwrap()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

fn ohlc(end: i64, open: &str, high: &str, low: &str, close: &str, volume: u64) -> BarView {
    BarView {
        end_us: end,
        period_us: P,
        open: px(open),
        high: px(high),
        low: px(low),
        close: px(close),
        volume,
        is_final: true,
    }
}

/// A bar that opens at its close.
fn bar(end: i64, high: &str, low: &str, close: &str, volume: u64) -> BarView {
    ohlc(end, close, high, low, close, volume)
}

/// B1-B6 of the worked example; each bar opens at the previous close.
fn bars() -> Vec<BarView> {
    vec![
        ohlc(at(9, 45, 0), "1700.00", "1705.00", "1698.50", "1699.00", 900),
        ohlc(at(9, 50, 0), "1699.00", "1701.50", "1696.00", "1697.20", 300),
        ohlc(at(9, 55, 0), "1697.20", "1699.80", "1694.00", "1699.50", 500),
        ohlc(at(10, 0, 0), "1699.50", "1713.00", "1699.00", "1712.50", 200),
        ohlc(at(10, 5, 0), "1712.50", "1716.00", "1712.00", "1715.00", 1_000),
        ohlc(at(10, 10, 0), "1715.00", "1715.00", "1715.00", "1715.00", 0),
    ]
}

fn quote_bar() -> SimConfig {
    SimConfig {
        fill_mode: FillMode::QuoteBar,
        day_check_interval_ms: 20,
        ..SimConfig::default()
    }
}

struct Harness {
    engine: SimEngine<TestRules>,
    sink: BarSink,
    rx: mpsc::Receiver<EngineOutput>,
    now: Arc<AtomicI64>,
}

fn new_engine(cfg: SimConfig, now_us: i64) -> (SimEngine<TestRules>, Arc<AtomicI64>) {
    let cell = Arc::new(AtomicI64::new(now_us));
    let c = cell.clone();
    let clock: Clock = Arc::new(move || DateTime::<Utc>::from_timestamp_micros(c.load(Ordering::SeqCst)).unwrap());
    (
        SimEngine::with_clock(TestRules, MarketParams::cna_default(), cfg, clock).unwrap(),
        cell,
    )
}

fn start(mut engine: SimEngine<TestRules>, now: Arc<AtomicI64>) -> Harness {
    let (tx, rx) = mpsc::channel(256);
    engine.start(tx).unwrap();
    let sink = engine.bar_sink().unwrap();
    Harness { engine, sink, rx, now }
}

fn harness(cfg: SimConfig, now_us: i64) -> Harness {
    let (engine, now) = new_engine(cfg, now_us);
    start(engine, now)
}

fn order(id: u64, side: Side, limit: Option<&str>, qty: u64, tif: TimeInForce) -> OrderNew {
    OrderNew {
        order_id: id,
        full_account: "A0010000001".parse().unwrap(),
        client_order_id: format!("CL-{id}"),
        market: None,
        symbol: SYM.into(),
        side,
        ord_type: if limit.is_some() {
            OrdType::Limit
        } else {
            OrdType::Market
        },
        tif,
        price: limit.map_or(Price::ZERO, px),
        qty,
    }
}

fn day_buy(id: u64, limit: &str, qty: u64) -> OrderNew {
    order(id, Side::Buy, Some(limit), qty, TimeInForce::Day)
}

impl Harness {
    async fn next(&mut self) -> ExecReport {
        match tokio::time::timeout(WAIT, self.rx.recv())
            .await
            .expect("timed out waiting for a report")
            .expect("engine stopped")
        {
            EngineOutput::Exec(er) => er,
            other => panic!("expected 35=8, got {other:?}"),
        }
    }

    async fn quiet(&mut self) {
        if let Ok(Some(out)) = tokio::time::timeout(Duration::from_millis(200), self.rx.recv()).await {
            panic!("unexpected report: {out:?}");
        }
    }

    /// Submit with the acceptance time `accepted_us` (the clock moves there) and expect 150=0.
    async fn accept(&mut self, o: OrderNew, accepted_us: i64) -> ExecReport {
        self.now.store(accepted_us, Ordering::SeqCst);
        self.engine.precheck(&o).expect("precheck");
        self.engine.submit_at(o, accepted_us).await.unwrap();
        let ack = self.next().await;
        assert_eq!(ack.exec_type, ExecType::New, "{ack:?}");
        ack
    }

    /// Bars arrive 30 s after the last one ended.
    async fn bars(&mut self, bars: &[BarView]) {
        if let Some(last) = bars.last() {
            self.now.store(last.end_us + 30_000_000, Ordering::SeqCst);
        }
        self.sink.bars(SYM, bars.to_vec()).await.unwrap();
    }

    fn interest(&self) -> Vec<(String, i64)> {
        self.engine.interest().borrow().clone().into_iter().collect()
    }
}

/// (order id, LastQty, LastPx, CumQty, LeavesQty, 39, TransactTime).
fn fill(er: &ExecReport) -> (u64, u64, String, u64, u64, OrdStatus, i64) {
    assert_eq!(er.exec_type, ExecType::Trade, "{er:?}");
    assert!(er.qty_consistent(), "{er:?}");
    (
        er.order_id,
        er.last_qty,
        er.last_px.unwrap().to_string(),
        er.cum_qty,
        er.leaves_qty,
        er.ord_status,
        er.transact_time_us,
    )
}

#[tokio::test]
async fn p1_day_order_fills_across_bars_never_worse_than_its_limit() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    let accepted = at(9, 41, 30);
    h.accept(day_buy(1, "1700.00", 1_000), accepted).await;
    assert_eq!(
        h.interest(),
        vec![(SYM.to_string(), accepted)],
        "the symbol is wanted from the acceptance on"
    );
    h.bars(&bars()[..4]).await;
    let f: Vec<_> = [h.next().await, h.next().await, h.next().await]
        .iter()
        .map(fill)
        .collect();
    assert_eq!(
        f,
        vec![
            (1, 300, "1699.00".into(), 300, 700, OrdStatus::PartiallyFilled, at(9, 50, 0)),
            (1, 500, "1697.20".into(), 800, 200, OrdStatus::PartiallyFilled, at(9, 55, 0)),
            (1, 200, "1699.50".into(), 1_000, 0, OrdStatus::Filled, at(10, 0, 0))
        ],
        "B1 is the bar the order arrived in; B2-B4 opened below the limit and fill at their open; TransactTime is each bar's end"
    );
    h.quiet().await;
    assert!(
        h.interest().is_empty(),
        "no resting order: the symbol is no longer wanted"
    );
}

#[tokio::test]
async fn a_limit_fills_at_the_open_when_the_bar_opened_better() {
    // 600036 on 2026-11-05, both orders released at 09:29: the first bar opened at 42.45 and
    // traded 42.24-42.55. The buy at 42.85 is above the whole bar and fills at the open; the sell
    // at 43.14 is above it too and rests.
    let mut h = harness(quote_bar(), at(9, 29, 0));
    h.accept(day_buy(1, "42.85", 300), at(9, 29, 0)).await;
    h.accept(order(2, Side::Sell, Some("43.14"), 300, TimeInForce::Day), at(9, 29, 0))
        .await;
    h.bars(&[ohlc(at(9, 35, 0), "42.45", "42.55", "42.24", "42.35", 5_081_900)])
        .await;
    assert_eq!(
        fill(&h.next().await),
        (1, 300, "42.45".into(), 300, 0, OrdStatus::Filled, at(9, 35, 0))
    );
    h.quiet().await;
    assert_eq!(
        h.interest(),
        vec![(SYM.to_string(), at(9, 29, 0))],
        "the sell still rests"
    );
    // Sell 1696 on B2, which opened above it at 1699.00; buy 1697 on B2, which opened above it and
    // traded down to it, fills at the limit.
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(
        order(3, Side::Sell, Some("1696.00"), 300, TimeInForce::Day),
        at(9, 41, 30),
    )
    .await;
    h.accept(day_buy(4, "1697.00", 300), at(9, 41, 30)).await;
    h.bars(&bars()[..2]).await;
    let f: Vec<_> = [h.next().await, h.next().await].iter().map(fill).collect();
    assert_eq!(
        f,
        vec![
            (4, 300, "1697.00".into(), 300, 0, OrdStatus::Filled, at(9, 50, 0)),
            (3, 300, "1699.00".into(), 300, 0, OrdStatus::Filled, at(9, 50, 0))
        ],
        "buys are matched before sells"
    );
    h.quiet().await;
}

#[tokio::test]
async fn p2_partial_fill_then_the_session_close_expires_the_rest() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(day_buy(1, "1695.00", 1_000), at(9, 41, 30)).await;
    h.bars(&bars()).await;
    assert_eq!(
        fill(&h.next().await),
        (
            1,
            500,
            "1695.00".into(),
            500,
            500,
            OrdStatus::PartiallyFilled,
            at(9, 55, 0)
        )
    );
    h.quiet().await;
    // The close bar and the close notice arrive in order: the bar is matched first. It opened below
    // the limit, at 1692.00.
    h.bars(&[bar(at(15, 0, 0), "1694.00", "1690.00", "1692.00", 200)]).await;
    h.sink.session_closed(day()).await.unwrap();
    assert_eq!(
        fill(&h.next().await),
        (
            1,
            200,
            "1692.00".into(),
            700,
            300,
            OrdStatus::PartiallyFilled,
            at(15, 0, 0)
        )
    );
    let exp = h.next().await;
    assert_eq!(
        (exp.exec_type, exp.ord_status, exp.cum_qty, exp.leaves_qty),
        (ExecType::Expired, OrdStatus::Expired, 700, 0)
    );
    assert_eq!(exp.text.as_deref(), Some(EXPIRED_AT_CLOSE));
    assert!(h.interest().is_empty());
    // A repeated notice changes nothing.
    h.sink.session_closed(day()).await.unwrap();
    h.quiet().await;
}

#[tokio::test]
async fn p3_to_p5_immediate_orders_share_the_latest_bar_pool() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.bars(&bars()[..4]).await;
    h.now.store(at(10, 1, 0), Ordering::SeqCst);
    let ioc = |id, side, limit: Option<&str>, qty| order(id, side, limit, qty, TimeInForce::Ioc);
    let fok = |id, limit: &str, qty| order(id, Side::Buy, Some(limit), qty, TimeInForce::Fok);

    // P5: FOK 300 against a pool of 200 expires whole.
    h.accept(fok(1, "1720.00", 300), at(10, 1, 0)).await;
    let e = h.next().await;
    assert_eq!(
        (e.exec_type, e.cum_qty, e.text.as_deref()),
        (ExecType::Expired, 0, Some("FOK order cannot be fully filled"))
    );
    // P4: FOK 200 fills completely at B4's close, below its limit.
    h.accept(fok(2, "1720.00", 200), at(10, 1, 0)).await;
    assert_eq!(
        fill(&h.next().await),
        (2, 200, "1712.50".into(), 200, 0, OrdStatus::Filled, at(10, 0, 0))
    );
    // P3 after P4: the pool is used up, the IOC expires.
    h.accept(ioc(3, Side::Buy, Some("1720.00"), 800), at(10, 1, 0)).await;
    assert_eq!(h.next().await.text.as_deref(), Some("no volume left on the latest bar"));
    // The sell side has its own pool; a market IOC takes the latest close.
    h.accept(ioc(4, Side::Sell, None, 130), at(10, 1, 0)).await;
    assert_eq!(
        fill(&h.next().await),
        (4, 130, "1712.50".into(), 130, 0, OrdStatus::Filled, at(10, 0, 0))
    );
    // An IOC partial fill: 200 of 800, the rest expires.
    let mut h2 = harness(quote_bar(), at(9, 41, 30));
    h2.bars(&bars()[..4]).await;
    h2.accept(ioc(5, Side::Buy, Some("1720.00"), 800), at(10, 1, 0)).await;
    assert_eq!(
        fill(&h2.next().await),
        (
            5,
            200,
            "1712.50".into(),
            200,
            600,
            OrdStatus::PartiallyFilled,
            at(10, 0, 0)
        )
    );
    let rest = h2.next().await;
    assert_eq!(
        (rest.exec_type, rest.cum_qty, rest.leaves_qty, rest.text.as_deref()),
        (ExecType::Expired, 200, 0, Some("IOC remainder expired"))
    );
    // Below the close, older than ten minutes, or without any bar: expired.
    h2.accept(ioc(6, Side::Buy, Some("1712.49"), 100), at(10, 1, 0)).await;
    assert_eq!(
        h2.next().await.text.as_deref(),
        Some("limit price not reached by the latest bar")
    );
    h2.accept(ioc(7, Side::Sell, Some("1700.00"), 100), at(10, 10, 1)).await;
    assert_eq!(h2.next().await.text.as_deref(), Some("no recent market data"));
    let mut other = ioc(8, Side::Buy, Some("10.00"), 100);
    other.symbol = "000001".into();
    h2.accept(other, at(10, 1, 0)).await;
    assert_eq!(h2.next().await.text.as_deref(), Some("no recent market data"));
    assert!(h2.interest().is_empty(), "immediate orders never rest");
}

#[tokio::test]
async fn p6_one_pool_per_bar_by_price_then_time() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(day_buy(1, "1700.00", 400), at(9, 41, 30)).await;
    h.accept(day_buy(2, "1701.00", 400), at(9, 41, 31)).await;
    h.bars(&bars()[..3]).await;
    let f: Vec<_> = [h.next().await, h.next().await, h.next().await]
        .iter()
        .map(fill)
        .collect();
    assert_eq!(
        f,
        vec![
            (
                2,
                300,
                "1699.00".into(),
                300,
                100,
                OrdStatus::PartiallyFilled,
                at(9, 50, 0)
            ),
            (2, 100, "1697.20".into(), 400, 0, OrdStatus::Filled, at(9, 55, 0)),
            (1, 400, "1697.20".into(), 400, 0, OrdStatus::Filled, at(9, 55, 0))
        ],
        "the better price takes B2's 300 although it arrived later; B3's 500 covers both; each at the bar's open"
    );
    h.quiet().await;
}

#[tokio::test]
async fn p7_lots_p9_zero_volume_p10_pools_per_side() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(day_buy(1, "1700.00", 500), at(9, 41, 30)).await;
    h.accept(
        order(2, Side::Sell, Some("1696.00"), 300, TimeInForce::Day),
        at(9, 41, 30),
    )
    .await;
    h.bars(&[bar(at(9, 50, 0), "1701.50", "1696.00", "1697.20", 250)]).await;
    // P7: 250 rounds down to 200 for the buy; P10: the sell has its own pool of 250. The bar opened
    // at 1697.20, better than both limits.
    assert_eq!(
        fill(&h.next().await),
        (
            1,
            200,
            "1697.20".into(),
            200,
            300,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    assert_eq!(
        fill(&h.next().await),
        (
            2,
            250,
            "1697.20".into(),
            250,
            50,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    // P7: 50 shares round to no buy lot; the sell takes them at the open 1699.50.
    h.bars(&[bar(at(9, 55, 0), "1699.80", "1694.00", "1699.50", 50)]).await;
    assert_eq!(
        fill(&h.next().await),
        (2, 50, "1699.50".into(), 300, 0, OrdStatus::Filled, at(9, 55, 0))
    );
    h.quiet().await;
    // P9: a touching bar without volume fills nothing.
    h.bars(&[bar(at(10, 0, 0), "1699.00", "1690.00", "1695.00", 0)]).await;
    h.quiet().await;
    assert_eq!(h.interest().len(), 1);
}

#[tokio::test]
async fn p8_market_day_order_fills_at_each_bars_least_favourable_price() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(order(1, Side::Buy, None, 600, TimeInForce::Day), at(9, 41, 30))
        .await;
    h.bars(&bars()[..3]).await;
    let first = h.next().await;
    let second = h.next().await;
    assert_eq!(
        fill(&first),
        (
            1,
            300,
            "1701.50".into(),
            300,
            300,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    assert_eq!(
        fill(&second),
        (1, 300, "1699.80".into(), 600, 0, OrdStatus::Filled, at(9, 55, 0))
    );
    assert!(second.avg_px.unwrap().eq_value(&px("1700.65")), "{:?}", second.avg_px);
    assert_eq!(second.price, None, "a market order has no tag 44");
}

/// Replays `reports` and the acceptances into a new engine, the way the order service does.
fn replayed(cfg: SimConfig, accepted: &[(OrderNew, i64)], reports: &[ExecReport], now_us: i64) -> Harness {
    let (mut engine, now) = new_engine(cfg, now_us);
    for (o, ts) in accepted {
        engine.replay_at(&JournalEvent::Accepted(o.clone()), *ts);
    }
    for er in reports {
        engine.replay_at(
            &JournalEvent::Report(EngineOutput::Exec(er.clone())),
            er.transact_time_us,
        );
    }
    start(engine, now)
}

#[tokio::test]
async fn a_restart_rebuilds_last_bars_and_pools_and_fills_nothing_twice() {
    let a = day_buy(1, "1701.00", 400);
    let b = day_buy(2, "1700.00", 400);
    let (ta, tb) = (at(9, 41, 30), at(9, 41, 31));
    let mut h = harness(quote_bar(), ta);
    let mut journal = vec![h.accept(a.clone(), ta).await, h.accept(b.clone(), tb).await];
    h.bars(&bars()[..2]).await;
    let first = h.next().await;
    assert_eq!(
        fill(&first),
        (
            1,
            300,
            "1699.00".into(),
            300,
            100,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );
    journal.push(first);
    h.quiet().await;
    drop(h);

    let mut h = replayed(quote_bar(), &[(a, ta), (b, tb)], &journal, at(9, 52, 0));
    assert_eq!(h.interest(), vec![(SYM.to_string(), ta)], "both orders rest again");
    // The catch-up sends B1 and B2 again: A already used B2, and B2's pool is used up for B.
    h.bars(&bars()[..2]).await;
    h.quiet().await;
    // B3 continues exactly as without the restart.
    h.bars(&bars()[2..3]).await;
    assert_eq!(
        fill(&h.next().await),
        (1, 100, "1697.20".into(), 400, 0, OrdStatus::Filled, at(9, 55, 0))
    );
    assert_eq!(
        fill(&h.next().await),
        (2, 400, "1697.20".into(), 400, 0, OrdStatus::Filled, at(9, 55, 0))
    );
    h.quiet().await;
    assert!(h.interest().is_empty());
}

#[tokio::test]
async fn an_unacknowledged_order_is_checked_at_its_acceptance_time() {
    // Accepted at 14:54:50, the service stopped before the acknowledgment; restarted at 14:56.
    let o = day_buy(1, "1700.00", 100);
    let mut h = replayed(quote_bar(), &[(o, at(14, 54, 50))], &[], at(14, 56, 0));
    let ack = h.next().await;
    assert_eq!(
        ack.exec_type,
        ExecType::New,
        "inside the entry window at its acceptance: {ack:?}"
    );
    h.bars(&[bar(at(15, 0, 0), "1701.00", "1699.00", "1700.00", 100)]).await;
    assert_eq!(
        fill(&h.next().await),
        (1, 100, "1700.00".into(), 100, 0, OrdStatus::Filled, at(15, 0, 0))
    );
}

#[tokio::test]
async fn a_cancel_wins_over_a_later_bar_of_an_earlier_time() {
    // T6: canceled at 09:52, B3 (09:50-09:55, low 1694.00) arrives at 09:55:30.
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(day_buy(1, "1695.00", 100), at(9, 41, 30)).await;
    h.bars(&bars()[..2]).await;
    h.quiet().await;
    h.now.store(at(9, 52, 0), Ordering::SeqCst);
    h.engine
        .cancel(OrderCancel {
            order_id: 2,
            orig_order_id: 1,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: "CX-2".into(),
            orig_client_order_id: "CL-1".into(),
        })
        .await
        .unwrap();
    let cx = h.next().await;
    assert_eq!(
        (cx.exec_type, cx.ord_status, cx.leaves_qty),
        (ExecType::Canceled, OrdStatus::Canceled, 0)
    );
    assert!(h.interest().is_empty(), "the canceled order no longer wants the symbol");
    h.bars(&bars()[2..3]).await;
    h.quiet().await;
}

#[tokio::test]
async fn forming_bars_revisions_and_other_days_do_not_fill() {
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(day_buy(1, "1700.00", 100), at(9, 41, 30)).await;
    let b2 = bars()[1];
    h.bars(&[BarView { is_final: false, ..b2 }]).await;
    h.quiet().await;
    h.bars(&[BarView {
        low: px("1701.00"),
        ..b2
    }])
    .await;
    h.quiet().await;
    // The touching revision of a processed bar is ignored.
    h.bars(&[b2]).await;
    h.quiet().await;
    h.bars(&bars()[2..3]).await;
    assert_eq!(fill(&h.next().await).5, OrdStatus::Filled);

    // A bar of the next trading day does not fill an order of this one.
    let mut h = harness(quote_bar(), at(9, 41, 30));
    h.accept(day_buy(1, "1700.00", 100), at(9, 41, 30)).await;
    h.sink
        .bars(
            SYM,
            vec![bar(at(9, 50, 0) + 86_400_000_000, "1701.50", "1696.00", "1697.20", 300)],
        )
        .await
        .unwrap();
    h.quiet().await;
}

#[tokio::test]
async fn the_deadline_expires_day_orders_without_a_session_close() {
    let mut h = harness(quote_bar(), at(14, 0, 0));
    h.accept(day_buy(1, "1600.00", 100), at(14, 0, 0)).await;
    h.now.store(at(15, 29, 59), Ordering::SeqCst);
    h.quiet().await;
    h.now.store(at(15, 30, 0), Ordering::SeqCst);
    let exp = h.next().await;
    assert_eq!(
        (exp.exec_type, exp.text.as_deref()),
        (ExecType::Expired, Some(EXPIRED_AT_CLOSE))
    );
    assert!(h.interest().is_empty());
}

#[tokio::test]
async fn entry_window_trading_days_and_market_orders() {
    let (mut e, now) = new_engine(quote_bar(), at(9, 15, 0));
    let o = day_buy(1, "1700.00", 100);
    let check = |t: i64, e: &SimEngine<TestRules>, o: &OrderNew| {
        now.store(t, Ordering::SeqCst);
        e.precheck(o).map_err(|r| (r.code, r.text))
    };
    assert!(check(at(9, 15, 0), &e, &o).is_ok());
    assert!(check(at(12, 10, 0), &e, &o).is_ok(), "the lunch break accepts orders");
    assert!(check(at(14, 54, 59), &e, &o).is_ok());
    assert_eq!(
        check(at(9, 14, 59), &e, &o),
        Err((RejectCode::MarketHalted, "market is closed".into()))
    );
    assert_eq!(
        check(at(14, 55, 0), &e, &o),
        Err((RejectCode::MarketHalted, "order entry closed for the day".into()))
    );
    assert_eq!(
        check(at(10, 0, 0) - 2 * 86_400_000_000, &e, &o),
        Err((RejectCode::MarketHalted, "market is closed".into())),
        "Saturday"
    );
    let market = order(2, Side::Buy, None, 100, TimeInForce::Day);
    assert!(
        check(at(10, 0, 0), &e, &market).is_ok(),
        "market orders need no reference price"
    );
    let mut holidays = HolidayCalendar::new();
    holidays.add_holiday(Market::CnA, day());
    e.set_holidays(holidays).unwrap();
    assert_eq!(
        check(at(10, 0, 0), &e, &o),
        Err((RejectCode::MarketHalted, "market is closed".into())),
        "listed holiday"
    );
    let (tx, _rx) = mpsc::channel(4);
    e.start(tx).unwrap();
    assert!(e.set_holidays(HolidayCalendar::new()).is_err(), "only before start");

    let mut cfg = quote_bar();
    cfg.quote_bar.market_order = MarketOrderMode::Reject;
    cfg.quote_bar.rule = Rule::Conservative;
    let (e, now) = new_engine(cfg, at(10, 0, 0));
    now.store(at(10, 0, 0), Ordering::SeqCst);
    assert_eq!(
        e.precheck(&market).unwrap_err().text,
        "market orders are not supported in quote_bar mode"
    );
}

#[tokio::test]
async fn the_holidays_can_be_replaced_while_the_engine_runs() {
    let (mut engine, now) = new_engine(quote_bar(), at(9, 41, 30));
    let calendar = SwappableCalendar::default();
    engine.set_calendar(calendar.clone()).unwrap();
    let mut h = start(engine, now);
    h.accept(day_buy(1, "1700.00", 1_000), at(9, 41, 30)).await;

    // Today becomes a holiday: a new order is refused at once.
    let mut closed = HolidayCalendar::new();
    closed.add_holiday(Market::CnA, day());
    calendar.replace(closed);
    let o = day_buy(2, "1700.00", 100);
    assert_eq!(
        h.engine.precheck(&o).map_err(|r| (r.code, r.text)),
        Err((RejectCode::MarketHalted, "market is closed".into()))
    );
    // The order resting since before the change is not affected: it still fills on bars.
    assert_eq!(h.interest(), vec![(SYM.to_string(), at(9, 41, 30))]);
    h.bars(&bars()[..2]).await;
    assert_eq!(
        fill(&h.next().await),
        (
            1,
            300,
            "1699.00".into(),
            300,
            700,
            OrdStatus::PartiallyFilled,
            at(9, 50, 0)
        )
    );

    // Replaced back: orders are accepted again.
    calendar.replace(HolidayCalendar::new());
    h.accept(o, at(9, 52, 0)).await;
    h.quiet().await;
    assert!(
        h.engine.set_calendar(SwappableCalendar::default()).is_err(),
        "only before start"
    );
}

#[tokio::test]
async fn instant_mode_is_unchanged_and_ignores_bars() {
    let mut h = harness(SimConfig::default(), at(9, 41, 30));
    // Outside any window and on a Saturday: instant mode does not check entry.
    h.now.store(at(20, 0, 0) - 2 * 86_400_000_000, Ordering::SeqCst);
    h.engine.submit(day_buy(1, "1700.00", 1_000)).await.unwrap();
    assert_eq!(h.next().await.exec_type, ExecType::New);
    let f = h.next().await;
    assert_eq!(
        (f.exec_type, f.ord_status, f.last_qty, f.transact_time_us),
        (
            ExecType::Trade,
            OrdStatus::Filled,
            1_000,
            at(20, 0, 0) - 2 * 86_400_000_000
        )
    );
    assert!(
        h.engine
            .precheck(&order(2, Side::Buy, None, 100, TimeInForce::Day))
            .is_err(),
        "market orders still need a reference price"
    );
    h.engine.submit(day_buy(3, "1600.00", 100)).await.unwrap();
    assert_eq!(h.next().await.exec_type, ExecType::New);
    assert_eq!(h.next().await.exec_type, ExecType::Trade);
    h.bars(&bars()).await;
    h.sink.session_closed(day()).await.unwrap();
    h.quiet().await;
    assert!(h.interest().is_empty());
}
