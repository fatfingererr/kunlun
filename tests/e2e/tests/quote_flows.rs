//! Bar-driven A-share matching across the cluster: order runs `fill_mode = "quote_bar"` and
//! subscribes at a stand-in quote service on loopback ([`kunlun_e2e::fake_quote`]); orders go in
//! over DMA and the reports come back through reply, dispatch and account.
//!
//! (1) a resting limit order fills when a complete bar that started after its acceptance touches
//!     it, at the bar's open when that is better than the limit, bar by bar up to the bar's volume
//!     (39=1, then 39=2), and the symbol is unsubscribed once nothing rests;
//! (2) a cancel removes the symbol from order-cna's subscriptions;
//! (3) after the quote service and then order restart, the subscription and the resting order
//!     are back, the catch-up's bars fill nothing twice, and the next bar fills the rest;
//! (4) position subscribes its poll list (subscriber `position`, K18 with two slots): a position
//!     opening adds the symbol, a pushed bar becomes the mark (with the deadline the service
//!     gives), and after a position restart the first `sync` names the recovered poll list and its
//!     answer brings the price the service has meanwhile;
//! (5) the gateway subscribes market data for its connections (subscriber `gateway`): an SDK
//!     subscription brings the current value and the pushes, switching symbols unsubscribes the
//!     old one, a symbol stays subscribed while any connection has it, and after a gateway
//!     restart the SDK subscribes again on its own; DMA connections get 4004;
//! (6) bar pages through the gateway (K23 to kunlun-data, `[bars] source = "sqlite_file"`): the
//!     real kunlun-quote fetches its watchlist from bar files and stores the bars, and the SDK
//!     reads them page by page (keyset cursor, `has_more`) exactly as kunlun-quote holds them,
//!     with the range rules, every result kind, and `unavailable` while kunlun-data is down.
//!
//! In (1) to (5) bars are made relative to the acceptance time (the services run on the real
//! clock), so the scenarios skip themselves within 30 minutes of the Shanghai midnight, where
//! their bars would belong to the next trading day; (6) skips itself there too, as kunlun-quote
//! trims its memory at the midnight.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use chrono::{Timelike, Utc};
use kunlun_client::{
    format_market_time, BarsEnd, BarsRequest, BarsResult, Event, MarketItem, ReconnectPolicy, DEFAULT_MAX_BAR_PAGES,
};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::market::{Market, Price};
use kunlun_common::quote::sub::ControlOp;
use kunlun_common::wire::client::{MarketSubscribe, Upstream};
use kunlun_e2e::cluster::{free_port, quote_bar_engines};
use kunlun_e2e::fake_quote::{bar, cna, cna_until, first_bar_start, FakeQuote, BAR_US};
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, QuoteFiles, Svc};
use serde_json::Value;

const T: Duration = Duration::from_secs(30);
const SUBSCRIBER: &str = "order-cna";

fn px(mantissa: i64, scale: u8) -> Price {
    Price::new(mantissa, scale).expect("price")
}

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec().is_some_and(|er| {
        er.exec_type == et && (er.client_order_id == cl || er.orig_client_order_id.as_deref() == Some(cl))
    })
}

/// Whether the Shanghai wall clock (UTC+8) is in the last 30 minutes of the day.
fn near_shanghai_midnight() -> bool {
    let local = (Utc::now() + chrono::Duration::hours(8)).time();
    local.hour() == 23 && local.minute() >= 30
}

/// Acceptance time order sent for `symbol` (the catch-up start of its latest `add` or `sync`).
fn accepted_us(quote: &FakeQuote, symbol: &str) -> Option<i64> {
    quote
        .controls()
        .into_iter()
        .rev()
        .filter(|c| c.subscriber == SUBSCRIBER && matches!(c.op, ControlOp::Add | ControlOp::Sync))
        .find_map(|c| {
            c.items
                .into_iter()
                .find(|i| i.symbol == symbol)
                .and_then(|i| i.since_us)
        })
}

/// Fills of order `cl` as (LastQty, LastPx, CumQty, 39, TransactTime), each ExecID once (a
/// restarted order service may resend reports with 43=Y).
fn fills_of(views: &[ExecView], cl: &str) -> Vec<(u64, String, u64, OrdStatus, i64)> {
    let mut seen = std::collections::BTreeSet::new();
    views
        .iter()
        .filter(|e| is_exec(e, cl, ExecType::Trade))
        .filter_map(|e| e.exec())
        .filter(|er| seen.insert(er.exec_id.clone()))
        .map(|er| {
            (
                er.last_qty,
                er.last_px.map(|p| p.to_string()).unwrap_or_default(),
                er.cum_qty,
                er.ord_status,
                er.transact_time_us,
            )
        })
        .collect()
}

/// Wait for a `sync` of order-cna after the first `after` ones that names `symbols`; returns its
/// items as (symbol, catch-up start).
async fn wait_sync(quote: &FakeQuote, after: usize, symbols: &[&str]) -> Result<Vec<(String, Option<i64>)>> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let found = quote
            .controls()
            .into_iter()
            .filter(|c| c.op == ControlOp::Sync && c.subscriber == SUBSCRIBER)
            .skip(after)
            .map(|c| c.items.into_iter().map(|i| (i.symbol, i.since_us)).collect::<Vec<_>>())
            .find(|items| items.iter().map(|(s, _)| s.as_str()).eq(symbols.iter().copied()));
        if let Some(items) = found {
            return Ok(items);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "no sync of {symbols:?} from order-cna"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn syncs(quote: &FakeQuote) -> usize {
    quote
        .controls()
        .iter()
        .filter(|c| c.op == ControlOp::Sync && c.subscriber == SUBSCRIBER)
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quote_bar_orders_fill_on_bars_unsubscribe_and_survive_restarts() {
    let _serial = serial().await;
    if near_shanghai_midnight() {
        eprintln!("quote_flows: skipped within 30 minutes of the Shanghai midnight (the bars would belong to the next trading day)");
        return;
    }
    let mut quote = FakeQuote::start(free_port()).await.expect("fake quote");
    let opts = ClusterOptions {
        order_engines: quote_bar_engines(),
        quote_link: Some(quote.port()),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;

        // (1) Touch fill bar by bar up to the volume; both bars opened (at their close) below the
        // limit, so each fill takes the bar's open.
        let r1 = dma.new_limit("600519", None, Side::Buy, 300, px(170_000, 2));
        let cl1 = dma.clordid_of(r1, T).await?;
        dma.wait_exec("600519 150=0", T, |e| is_exec(e, &cl1, ExecType::New)).await?;
        quote.wait_set(SUBSCRIBER, &["600519"], T).await?;
        let acc1 = accepted_us(&quote, "600519").context("catch-up start of 600519")?;
        // The bar the order arrived in never counts, even when it touches.
        let start = first_bar_start(acc1);
        quote.push(vec![cna("600519", vec![bar(start, "1701.00", "1690.00", "1695.00", 900)])]).await?;
        let b1 = bar(start + BAR_US, "1701.50", "1696.00", "1697.20", 200);
        let b2 = bar(start + 2 * BAR_US, "1699.80", "1694.00", "1699.50", 500);
        quote.push(vec![cna("600519", vec![b1.clone()])]).await?;
        dma.wait_exec("600519 first fill", T, |e| is_exec(e, &cl1, ExecType::Trade)).await?;
        quote.push(vec![cna("600519", vec![b2.clone()])]).await?;
        dma.wait_exec("600519 filled", T, |e| is_exec(e, &cl1, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)).await?;
        let fills = fills_of(&dma.execs(), &cl1);
        ensure!(
            fills ==
                vec![
                    (200, "1697.20".to_string(), 200, OrdStatus::PartiallyFilled, b1.bar_end_us),
                    (100, "1699.50".to_string(), 300, OrdStatus::Filled, b2.bar_end_us)
                ],
            "fills at each bar's open below the limit, bounded by each bar's volume, TransactTime = bar end: {fills:?}"
        );
        quote.wait_set(SUBSCRIBER, &[], T).await.context("nothing rests: the symbol is removed")?;

        // (2) A cancel removes the symbol at once.
        let r2 = dma.new_limit("000001", None, Side::Buy, 100, px(1_000, 2));
        let cl2 = dma.clordid_of(r2, T).await?;
        let new2 = dma.wait_exec("000001 150=0", T, |e| is_exec(e, &cl2, ExecType::New)).await?;
        quote.wait_set(SUBSCRIBER, &["000001"], T).await?;
        dma.cancel(new2.exec().map(|er| er.order_id).context("order id")?);
        dma.wait_exec("000001 150=4", T, |e| is_exec(e, &cl2, ExecType::Canceled)).await?;
        quote.wait_set(SUBSCRIBER, &[], T).await.context("the canceled order's symbol is removed")?;

        // (3) A partly filled order survives a quote restart and an order restart.
        let r3 = dma.new_limit("300750", None, Side::Buy, 400, px(21_000, 2));
        let cl3 = dma.clordid_of(r3, T).await?;
        dma.wait_exec("300750 150=0", T, |e| is_exec(e, &cl3, ExecType::New)).await?;
        quote.wait_set(SUBSCRIBER, &["300750"], T).await?;
        let acc3 = accepted_us(&quote, "300750").context("catch-up start of 300750")?;
        let s3 = first_bar_start(acc3);
        let c1 = bar(s3 + BAR_US, "210.50", "209.80", "210.20", 100);
        let c2 = bar(s3 + 2 * BAR_US, "210.10", "209.50", "209.90", 1_000);
        quote.store("300750", c1.clone());
        quote.push(vec![cna("300750", vec![c1.clone()])]).await?;
        dma.wait_exec("300750 first fill", T, |e| is_exec(e, &cl3, ExecType::Trade)).await?;

        // The quote service restarts: order reconnects and declares its set again.
        let before = syncs(&quote);
        quote.restart().await?;
        wait_sync(&quote, before, &["300750"]).await.context("sync after the quote restart")?;
        // Order restarts: the journal rebuilds the resting order and its first sync names exactly
        // that symbol, with the acceptance time as the catch-up start.
        let before = syncs(&quote);
        cluster.restart(Svc::Order).await?;
        let items = wait_sync(&quote, before, &["300750"]).await.context("sync after the order restart")?;
        ensure!(items == vec![("300750".to_string(), Some(acc3))], "sync after the order restart: {items:?}");
        quote.wait_set(SUBSCRIBER, &["300750"], T).await?;
        // The catch-up sent c1 again; give it time to (not) fill, then the next bar fills the rest.
        tokio::time::sleep(Duration::from_millis(800)).await;
        quote.push(vec![cna("300750", vec![c2.clone()])]).await?;
        dma.wait_exec("300750 filled", T, |e| is_exec(e, &cl3, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)).await?;
        let fills = fills_of(&dma.execs(), &cl3);
        ensure!(
            fills ==
                vec![
                    (100, "210.00".to_string(), 100, OrdStatus::PartiallyFilled, c1.bar_end_us),
                    (300, "209.90".to_string(), 400, OrdStatus::Filled, c2.bar_end_us)
                ],
            "no fill twice across the restarts; c1 opened above the limit (fill at the limit), c2 below it (fill at its open): {fills:?}"
        );
        quote.wait_set(SUBSCRIBER, &[], T).await?;
        Ok(())
    }.await;
    finish(cluster, result);
}

/// The `/admin/marks` row of `symbol` in position.
async fn position_mark(cluster: &Cluster, symbol: &str) -> Result<Value> {
    let marks = cluster.position_get("/admin/marks").await?;
    Ok(marks["marks"]
        .as_array()
        .and_then(|ms| ms.iter().find(|m| m["symbol"] == symbol))
        .cloned()
        .unwrap_or(Value::Null))
}

/// Wait until position marks `symbol` at `price` from `kind`; returns the row.
async fn wait_position_mark(cluster: &Cluster, symbol: &str, kind: &str, price: &str) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let row = position_mark(cluster, symbol).await?;
        if row["mark_kind"] == kind && row["mark"] == price {
            return Ok(row);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "position never marked {symbol} at {kind} {price}: {row}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Control requests of position so far.
fn position_controls(quote: &FakeQuote) -> Vec<kunlun_common::quote::sub::QuoteControl> {
    quote
        .controls()
        .into_iter()
        .filter(|c| c.subscriber == "position")
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn position_marks_come_from_the_bars_the_quote_service_pushes() {
    let _serial = serial().await;
    if near_shanghai_midnight() {
        eprintln!("quote_flows: skipped within 30 minutes of the Shanghai midnight (the bars would belong to the next trading day)");
        return;
    }
    let quote = FakeQuote::start(free_port()).await.expect("fake quote");
    let opts = ClusterOptions {
        position_quote_link: Some(quote.port()),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        // Nothing is held yet: the first request is a sync of the empty poll list.
        let deadline = tokio::time::Instant::now() + T;
        while position_controls(&quote).is_empty() {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "position never declared its poll list"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let first = position_controls(&quote)[0].clone();
        ensure!(
            first.op == ControlOp::Sync && first.items.is_empty(),
            "first request: {first:?}"
        );

        // A position opens (instant fill at 1700.00): 600519 joins the poll list and is added; the
        // last trade is the mark until a bar arrives.
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let r = dma.new_limit("600519", None, Side::Buy, 300, px(170_000, 2));
        let cl = dma.clordid_of(r, T).await?;
        dma.wait_exec("600519 filled", T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
        quote.wait_set("position", &["600519"], T).await?;
        ensure!(
            position_controls(&quote)
                .iter()
                .any(|c| c.op == ControlOp::Add && c.items.iter().map(|i| i.symbol.as_str()).eq(["600519"])),
            "600519 is added"
        );
        wait_position_mark(&cluster, "600519", "last_trade", "1700.00").await?;

        // A pushed bar is the mark, fresh until the deadline it carries.
        let now = chrono::Utc::now().timestamp_micros();
        let end = first_bar_start(now) - BAR_US;
        let until = now + 3_600_000_000;
        quote
            .push_to(
                "position",
                vec![cna_until(
                    "600519",
                    vec![bar(end, "1712.00", "1705.00", "1710.00", 5_000)],
                    until,
                )],
            )
            .await?;
        let m = wait_position_mark(&cluster, "600519", "quote", "1710.00").await?;
        ensure!(
            m["quote"]["fresh_until_us"].as_i64() == Some(until) && m["mark_ts_us"].as_i64() == Some(end),
            "{m}"
        );
        let w = cluster.position_get("/admin/quote/watchlist").await?;
        let sub = &w["quote"]["subscription"];
        ensure!(
            w["quote"]["source"] == "subscribe" && sub["subscriber"] == "position" && sub["link_up"] == true,
            "{w}"
        );
        let row = w["symbols"]
            .as_array()
            .and_then(|r| r.iter().find(|r| r["symbol"] == "600519"))
            .cloned()
            .context("600519 on the poll list")?;
        ensure!(row["subscription"]["state"] == "active", "{row}");

        // Position restarts; its subscription stays at the quote service, which has a newer bar
        // meanwhile. The first request of the new instance is a sync of the recovered poll list,
        // and its answer brings that bar.
        quote.store("600519", bar(end + BAR_US, "1716.00", "1709.00", "1715.00", 4_000));
        quote.set_snapshot("600519", Some("1690.00"), until);
        let before = position_controls(&quote).len();
        cluster.restart(Svc::Position).await?;
        ensure!(quote.set_of("position").contains("600519"), "a stop is not a removal");
        let deadline = tokio::time::Instant::now() + T;
        let sync = loop {
            if let Some(c) = position_controls(&quote).into_iter().nth(before) {
                break c;
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "the restarted position never synced"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        ensure!(
            sync.op == ControlOp::Sync && sync.instance != first.instance,
            "{sync:?}"
        );
        ensure!(
            sync.items
                .iter()
                .map(|i| (i.symbol.as_str(), i.since_us))
                .eq([("600519", None)]),
            "{sync:?}"
        );
        let m = wait_position_mark(&cluster, "600519", "quote", "1715.00").await?;
        ensure!(m["prev_close"] == "1690.00", "the answer's previous close: {m}");
        Ok(())
    }
    .await;
    finish(cluster, result);
}

fn cna_item(symbol: &str) -> MarketItem {
    MarketItem::new(Market::CnA, symbol)
}

/// Whether `e` is a value of `symbol` closing at `close`.
fn is_value(e: &Event, symbol: &str, close: &str) -> bool {
    matches!(e, Event::MarketData(d) if d.symbol == symbol && d.close.to_string() == close)
}

/// Wait for the answer to market-data request `request_id` of `c` (after event `from`) and
/// return its active symbols.
async fn md_answer(c: &kunlun_e2e::TestClient, from: usize, request_id: Option<u32>) -> Result<Vec<String>> {
    let (_, ev) = c
        .wait_event(
            "the answer to a market-data request",
            T,
            from,
            |e| matches!(e, Event::SubscribeResult(r) if request_id.is_none_or(|id| r.request_id == id)),
        )
        .await?;
    let Event::SubscribeResult(r) = ev else {
        unreachable!();
    };
    ensure!(r.status == 0, "market-data request refused: {r:?}");
    Ok(r.active.iter().map(|i| i.symbol.clone()).collect())
}

/// (5) Market data through the gateway (subscriber `gateway`): an SDK subscription gets the
/// current value and the pushes; switching symbols unsubscribes the old one; a symbol stays
/// subscribed while any connection has it; after a gateway restart the SDK subscribes again on
/// its own and gets the current value; DMA connections get no market data.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn market_data_through_the_gateway_follows_the_connections() {
    let _serial = serial().await;
    let quote = FakeQuote::start(free_port()).await.expect("fake quote");
    let opts = ClusterOptions {
        gateway: true,
        gateway_market: Some(quote.port()),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let gateway_controls = || {
            quote
                .controls()
                .into_iter()
                .filter(|c| c.subscriber == "gateway")
                .collect::<Vec<_>>()
        };
        let deadline = tokio::time::Instant::now() + T;
        while gateway_controls().is_empty() {
            ensure!(tokio::time::Instant::now() < deadline, "the gateway never synced");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let first = gateway_controls()[0].clone();
        ensure!(
            first.op == ControlOp::Sync && first.items.is_empty(),
            "the gateway's first request is a sync of nothing: {first:?}"
        );

        let end = first_bar_start(Utc::now().timestamp_micros()) - BAR_US;
        quote.store("600519", bar(end, "1712.00", "1705.00", "1710.00", 5_000));
        quote.store("000001", bar(end, "11.60", "11.40", "11.50", 90_000));
        let fast = ReconnectPolicy {
            initial_delay: Duration::from_millis(200),
            max_delay: Duration::from_secs(1),
            jitter: 0.1,
            closed_before_login_delay: Duration::from_millis(500),
            ..ReconnectPolicy::default()
        };
        let c1 = cluster
            .internet_client_with(|b| b.reconnect(fast.clone()))
            .await
            .context("login c1")?;
        let sdk1 = c1.sdk().context("SDK client")?.clone();

        // Subscribe: the answer, the current value, then a push.
        let id = sdk1.subscribe_market(&[cna_item("600519")])?;
        ensure!(md_answer(&c1, 0, Some(id)).await? == ["600519"]);
        c1.wait_event("the current value of 600519", T, 0, |e| {
            is_value(e, "600519", "1710.00")
        })
        .await?;
        quote.wait_set("gateway", &["600519"], T).await?;
        quote
            .push_to(
                "gateway",
                vec![cna(
                    "600519",
                    vec![bar(end + BAR_US, "1716.00", "1709.00", "1715.00", 4_000)],
                )],
            )
            .await?;
        c1.wait_event("a pushed value of 600519", T, 0, |e| is_value(e, "600519", "1715.00"))
            .await?;

        // Switch symbols: the old one is unsubscribed at the quote service.
        let from = c1.events().len();
        let id = sdk1.replace_market_subscriptions(&[cna_item("000001")])?;
        ensure!(md_answer(&c1, from, Some(id)).await? == ["000001"]);
        c1.wait_event("the current value of 000001", T, from, |e| {
            is_value(e, "000001", "11.50")
        })
        .await?;
        quote
            .wait_set("gateway", &["000001"], T)
            .await
            .context("switching symbols unsubscribes the old one")?;

        // A second connection on the same symbol; closing it keeps the subscription.
        let c2 = cluster.internet_client().await.context("login c2")?;
        let sdk2 = c2.sdk().context("SDK client")?.clone();
        let id = sdk2.subscribe_market(&[cna_item("000001")])?;
        ensure!(md_answer(&c2, 0, Some(id)).await? == ["000001"]);
        c2.wait_event("the current value for c2", T, 0, |e| is_value(e, "000001", "11.50"))
            .await?;
        sdk2.close().await;
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        ensure!(
            quote.set_of("gateway").iter().map(String::as_str).eq(["000001"]),
            "c1 still has 000001: {:?}",
            quote.set_of("gateway")
        );

        // Gateway restart: c1 reconnects and the SDK subscribes again on its own.
        let from = c1.events().len();
        cluster.restart(Svc::Gateway).await?;
        c1.wait_event("re-login", T, from, |e| {
            matches!(e, Event::LoggedIn { reconnect: true, .. })
        })
        .await?;
        ensure!(md_answer(&c1, from, None).await? == ["000001"]);
        c1.wait_event("the current value after the reconnect", T, from, |e| {
            is_value(e, "000001", "11.50")
        })
        .await?;
        quote.wait_set("gateway", &["000001"], T).await?;
        let restarted_syncs = gateway_controls()
            .iter()
            .filter(|c| c.op == ControlOp::Sync && c.instance != first.instance)
            .count();
        ensure!(restarted_syncs > 0, "the restarted gateway synced");

        // The last connection closes: nothing stays subscribed.
        sdk1.close().await;
        quote
            .wait_set("gateway", &[], T)
            .await
            .context("the last connection's symbols are removed")?;

        // DMA connections have no market data: dispatch rejects the request (4004).
        let dma = cluster.dma_client().await.context("DMA login")?;
        dma.send_dma_message(Upstream::MarketSubscribe(MarketSubscribe {
            full_account: dma.account,
            request_id: 77,
            replace: false,
            items: vec![cna_item("600519")],
        }));
        let rej = dma.wait_reject(77, T).await?;
        ensure!(rej.code == 4004 && rej.ref_msg_type == 0x20, "{rej:?}");
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Bars of two trading days of 600519 (2026-10-29 and 2026-10-30) in the K-line endpoint's
/// format: 09:35 ... 11:30 and 13:05 ... 15:00 Shanghai, prices with three decimals as Sina sends
/// them. Returns the file and the bars' Shanghai end times.
fn two_days_of_bars() -> (String, Vec<String>) {
    let mut rows = Vec::new();
    let mut ends = Vec::new();
    for day in ["2026-10-29", "2026-10-30"] {
        let times = (0..24)
            .map(|i| (9 * 60 + 35 + 5 * i, i))
            .chain((0..24).map(|i| (13 * 60 + 5 + 5 * i, 24 + i)));
        for (minute, i) in times {
            let end = format!("{day} {:02}:{:02}:00", minute / 60, minute % 60);
            let base = 1_700_000 + 10 * i64::from(i);
            let p = |m: i64| format!("{}.{:03}", m / 1_000, m % 1_000);
            rows.push(format!(
                "{{\"day\":\"{end}\",\"open\":\"{}\",\"high\":\"{}\",\"low\":\"{}\",\"close\":\"{}\",\"volume\":\"{}\"}}",
                p(base),
                p(base + 1_500),
                p(base - 1_200),
                p(base + 300),
                10_000 + 100 * i
            ));
            ends.push(end);
        }
    }
    (format!("[{}]", rows.join(",")), ends)
}

/// UTC microseconds of a Shanghai `YYYY-MM-DD HH:MM`.
fn sh(text: &str) -> i64 {
    kunlun_client::parse_market_time(Market::CnA, text).expect("a Shanghai time")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bars_through_the_gateway_come_from_the_quote_store() {
    let _serial = serial().await;
    if near_shanghai_midnight() {
        eprintln!("skipped: kunlun-quote trims its memory to the trading day at the Shanghai midnight");
        return;
    }
    let (file, ends) = two_days_of_bars();
    let quote = QuoteFiles {
        files: vec![("600519".into(), file)],
        watchlist: vec!["600519".into()],
        initial_bars: 96,
    };
    let opts = ClusterOptions {
        gateway: true,
        gateway_bars: true,
        quote: Some(quote),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        // kunlun-quote fetched its watchlist at once and stored the bars of both days.
        let deadline = tokio::time::Instant::now() + T;
        let stored = loop {
            if let Ok(v) = cluster.quote_get("/admin/bars?symbol=600519").await {
                let bars = v["bars"].as_array().cloned().unwrap_or_default();
                if bars.len() == 96 {
                    break bars;
                }
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "kunlun-quote never held the 96 bars"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let c = cluster.internet_client().await.context("login")?;
        let sdk = c.sdk().context("SDK client")?.clone();

        // The whole two days, page by page: kunlun-data reads kunlun-quote's SQLite file.
        let whole = BarsRequest::cna_5m_local("600519", "2026-10-29 09:30", "2026-10-30 15:00")
            .map_err(anyhow::Error::msg)?
            .with_limit(30);
        let deadline = tokio::time::Instant::now() + T;
        let (all, sizes) = loop {
            let mut sizes = Vec::new();
            let all = sdk
                .bars_all(&whole, DEFAULT_MAX_BAR_PAGES, None, |p| {
                    sizes.push((p.bars.len(), p.has_more))
                })
                .await?;
            if all.end == BarsEnd::Complete && all.bars.len() == 96 {
                break (all, sizes);
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "the bars never reached kunlun-data: {:?} {} bars",
                all.end,
                all.bars.len()
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
        ensure!(sizes == [(30, true), (30, true), (30, true), (6, false)], "{sizes:?}");
        // The same bars as kunlun-quote's memory: ends, prices, volume, complete.
        for (b, s) in all.bars.iter().zip(&stored) {
            let price = |k: &str| -> Result<Price> {
                s[k].as_str()
                    .context("a price")?
                    .parse()
                    .map_err(|e| anyhow::anyhow!("{e:?}"))
            };
            ensure!(
                b.bar_end_us == s["bar_end_us"].as_i64().unwrap_or_default(),
                "{b:?} {s}"
            );
            ensure!(
                (b.open, b.high, b.low, b.close) == (price("open")?, price("high")?, price("low")?, price("close")?),
                "{b:?} {s}"
            );
            ensure!(
                b.volume == s["volume"].as_u64().unwrap_or_default() && b.is_final && s["final"] == true,
                "{b:?} {s}"
            );
        }
        let shanghai: Vec<String> = all
            .bars
            .iter()
            .map(|b| format!("{}:00", format_market_time(Market::CnA, b.bar_end_us)))
            .collect();
        ensure!(shanghai == ends, "the bars are the fixture's, in order");
        ensure!(
            all.bars[0].close == px(170_030, 2),
            "prices at the instrument's scale: {:?}",
            all.bars[0].close
        );

        // Only bars wholly inside the range: 09:30-10:00 holds 09:35 ... 10:00.
        let page = sdk
            .bars(
                &BarsRequest::cna_5m_local("600519", "2026-10-30 09:30", "2026-10-30 10:00")
                    .map_err(anyhow::Error::msg)?,
            )
            .await?;
        let got: Vec<String> = page
            .bars
            .iter()
            .map(|b| format_market_time(Market::CnA, b.bar_end_us))
            .collect();
        ensure!(
            page.is_ok()
                && !page.has_more
                && got
                    == [
                        "2026-10-30 09:35",
                        "2026-10-30 09:40",
                        "2026-10-30 09:45",
                        "2026-10-30 09:50",
                        "2026-10-30 09:55",
                        "2026-10-30 10:00"
                    ],
            "{got:?}"
        );

        // Every way of not getting bars, each with its own result.
        let range = (sh("2026-10-30 09:30"), sh("2026-10-30 15:00"));
        let cases = [
            (
                BarsRequest::cna_5m("000002", range.0, range.1),
                BarsResult::UnknownSymbol,
            ),
            (
                BarsRequest::cna_5m("600519", range.0, range.1).with_period(60),
                BarsResult::UnsupportedPeriod,
            ),
            (
                BarsRequest::cna_5m("600519", range.1, range.0),
                BarsResult::InvalidRange,
            ),
            (
                BarsRequest::cna_5m("600519", range.0 + 1_000_000, range.1),
                BarsResult::InvalidRange,
            ),
            (
                BarsRequest::cna_5m("600519", sh("2026-10-31 09:30"), sh("2026-10-31 15:00")),
                BarsResult::Ok,
            ),
        ];
        for (req, want) in cases {
            let page = sdk.bars(&req).await?;
            ensure!(
                page.bars_result() == Some(want) && page.bars.is_empty() && !page.has_more,
                "{req:?}: {page:?}"
            );
        }

        // kunlun-data down: unavailable; back: the bars again.
        cluster.kill(Svc::Data);
        let page = sdk.bars(&whole).await?;
        ensure!(page.bars_result() == Some(BarsResult::Unavailable), "{page:?}");
        cluster.start_svc(Svc::Data).await?;
        let deadline = tokio::time::Instant::now() + T;
        loop {
            let page = sdk.bars(&whole).await?;
            if page.is_ok() {
                ensure!(page.bars.len() == 30 && page.has_more, "{page:?}");
                break;
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "bar pages never came back: {page:?}"
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        Ok(())
    }
    .await;
    finish(cluster, result);
}
