//! The whole service: K14 listener, engine, admin HTTP, K15 client queries.
//!
//! A mock reply sends the reports of the design's example 4 over a `reply_position` channel; the
//! manual-mark file fixes the mark at 108, then 110. `/admin/pnl` must give the hand-computed
//! figures at all five levels, the same figures after a restart, and `/metrics` must show no
//! rollup mismatch. A payload from a source outside the allow-list is dead-lettered and still
//! acknowledged. A mock dispatch sends client queries (kinds 5–7) over a `position_query` channel:
//! the answers carry the admin interface's figures for the query's account only, follow the mark
//! when it moves, and errors come back as statuses. With `[targets]` enabled it also sends target
//! changes (`0x19`): each is answered with one row, a resend is a replay, an old version a
//! conflict with the current row, and the targets survive a restart; query kinds 8 and 9 answer
//! the rows and the cash. Query kind 5 with argument 2 answers each track with its round and
//! liquidation cost, as `/admin/positions` shows them; argument 3 adds the drawdown of each track,
//! and kind 6 with argument 1 the account's windows, which with the row's mark as their point are
//! the drawdown fields of the admin rows, before and after the day's close.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::wire::decode_answer;
use kunlun_common::position::{
    Amount, Ccy, DrawdownTrack, DrawdownWindow, MarkKind, OrderPnlSnapshot, PnlAmounts, PnlDrawdown, PositionCosts,
    PositionDrawdown, PositionQuery, PositionTarget, RoundCosts, TargetSnapshot, TargetSource,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_common::wire::client::{Query, QueryBody, QueryKind, QueryResponse, TargetAction, TargetSet};
use kunlun_position::app::{run_with_clock, PositionError, ShutdownReport};
use kunlun_position::config::PositionConfig;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use common::*;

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

    async fn stop(mut self) -> ShutdownReport {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(10), self.join)
            .await
            .expect("shutdown timed out")
            .unwrap()
            .unwrap()
    }
}

fn config(dir: &Path, intake: u16, admin: u16, allowed: &str) -> PositionConfig {
    config_with(dir, intake, admin, allowed, "")
}

/// [`config`] with `extra` sections.
fn config_with(dir: &Path, intake: u16, admin: u16, allowed: &str, extra: &str) -> PositionConfig {
    let text = format!(
        "[position]\ndata_dir = '{data}'\nwal_initial_mb = 1\nsnapshot_interval_ms = 60000\nverify_interval_ms = 100\nmetrics_interval_ms = 0\n\n\
         [intake]\nbind = \"127.0.0.1:{intake}\"\nallowed_peers = [{allowed}]\n\n\
         [admin]\nbind = \"127.0.0.1:{admin}\"\n\n\
         [marks]\nmanual_file = 'marks.toml'\nmanual_reload_ms = 50\n\n\
         [rollover]\nday_check_interval_ms = 50\ngrace_ms = 0\n\n\
         [bars]\nenabled = false\n\n\
         [shutdown]\ngrace_ms = 2000\n\n\
         [redundant_channel.overrides.position_intake]\nack_batch_size = 1\nack_batch_interval_ms = 5\n\n{extra}",
        data = dir.join("data").display().to_string().replace('\\', "/")
    );
    let path = dir.join("position.toml");
    std::fs::write(&path, text).unwrap();
    kunlun_position::app::bootstrap::load_config(&path).unwrap()
}

fn write_marks(dir: &Path, px: &str) {
    // A distinct modification time for every write, so the reload notices it.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(
        dir.join("marks.toml"),
        format!("[[mark]]\nmarket = \"cna\"\nsymbol = \"600519\"\nprice = \"{px}\"\n"),
    )
    .unwrap();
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
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

async fn wait_ready(port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(Ok(mut s)) =
            tokio::time::timeout(Duration::from_millis(200), TcpStream::connect(("127.0.0.1", port))).await
        {
            let _ = s.shutdown().await;
            if http_get(port, "/ready").await.0 == 200 {
                return;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "position never became ready");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn pnl(port: u16, query: &str) -> Value {
    let (status, body) = http_get(port, &format!("/admin/pnl?{query}")).await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["as_of_us"].as_i64().unwrap() > 0);
    v
}

fn amt(v: &Value) -> Amount {
    v.as_str()
        .unwrap_or_else(|| panic!("not an amount: {v}"))
        .parse()
        .unwrap()
}

/// (day_pnl, fee, day_net, realized, unrealized) of a row.
fn five(row: &Value) -> [Amount; 5] {
    [
        amt(&row["day_pnl"]),
        amt(&row["fee"]),
        amt(&row["day_net"]),
        amt(&row["realized"]),
        amt(&row["unrealized"]),
    ]
}

fn a(s: &str) -> Amount {
    s.parse().unwrap()
}

fn find<'a>(rows: &'a Value, key: &str) -> &'a Value {
    rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["node_key"] == key)
        .unwrap_or_else(|| panic!("no row {key} in {rows}"))
}

/// Figures of example 4 at M = 108 at every level.
async fn check_example_4_at_108(port: u16) {
    let total = pnl(port, "level=total").await;
    let rows = total["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "one market and currency: {total}");
    let t = &rows[0];
    assert_eq!((t["market"].as_str(), t["ccy"].as_str()), (Some("cna"), Some("CNY")));
    assert_eq!(five(t), [a("21500"), a("577.5"), a("20922.5"), a("9790"), a("11132.5")]);
    assert_eq!((t["funds"].as_u64(), t["accounts"].as_u64()), (Some(2), Some(3)));
    assert_eq!(t["mark_kinds"]["manual"], 1);

    let fund = pnl(port, "level=fund").await;
    assert_eq!(
        five(find(&fund, "F|A001")),
        [a("21000"), a("523"), a("20477"), a("9790"), a("10687")]
    );
    assert_eq!(find(&fund, "F|A001")["accounts"], 2);
    assert_eq!(
        five(find(&fund, "F|B002")),
        [a("500"), a("54.5"), a("445.5"), a("0"), a("445.5")]
    );

    let account = pnl(port, "level=account").await;
    assert_eq!(
        five(find(&account, "A|A0010000001")),
        [a("20000"), a("416"), a("19584"), a("9790"), a("9794")]
    );
    assert_eq!(
        five(find(&account, "A|A0010000002")),
        [a("1000"), a("107"), a("893"), a("0"), a("893")]
    );
    assert_eq!(
        five(find(&account, "A|B0020000003")),
        [a("500"), a("54.5"), a("445.5"), a("0"), a("445.5")]
    );
    let only_a001 = pnl(port, "level=account&fund=A001").await;
    assert_eq!(only_a001["rows"].as_array().unwrap().len(), 2);

    let symbol = pnl(port, "level=symbol&account=A0010000001").await;
    let s = find(&symbol, "S|A0010000001|600519|0");
    assert_eq!(five(s), [a("20000"), a("416"), a("19584"), a("9790"), a("9794")]);
    assert_eq!((s["qty"].as_i64(), s["q_open"].as_i64()), (Some(2000), Some(0)));
    assert_eq!(amt(&s["cost"]), a("206206"));
    assert_eq!(
        (s["avg_cost"].as_str(), s["avg_px"].as_str()),
        (Some("103.103000"), Some("103.000000"))
    );
    assert_eq!(
        (s["mark"].as_str(), s["mark_kind"].as_str()),
        (Some("108.00"), Some("manual"))
    );

    let orders = pnl(port, "level=order&account=A0010000001").await;
    assert_eq!(five(find(&orders, "C|A0010000001|600519|0")), [Amount::ZERO; 5]);
    assert_eq!(
        five(find(&orders, "O|9001")),
        [a("16000"), a("200"), a("15800"), a("0"), a("7900")]
    );
    assert_eq!(
        five(find(&orders, "O|9002")),
        [a("2000"), a("106"), a("1894"), a("0"), a("1894")]
    );
    assert_eq!(
        five(find(&orders, "O|9003")),
        [a("2000"), a("110"), a("1890"), a("9790"), a("0")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn example_4_at_every_level_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    write_marks(dir.path(), "108.00");
    let cfg = config(dir.path(), intake, admin, "\"127.0.0.1\"");
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;

    let reply = reply_channel(intake).await;
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    // A resend with 43=Y keeps Tag 34: a duplicate.
    reply.send(payload(&reports[5], 2000, 6, true)).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reply.last_acked() < reports.len() as u64 + 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "position acknowledged {} of {}",
            reply.last_acked(),
            reports.len() + 1
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    check_example_4_at_108(admin).await;

    // M from 108 to 110: every level moves by its quantity × 2; fees do not.
    write_marks(dir.path(), "110.00");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let t = pnl(admin, "level=total").await;
        let row = &t["rows"][0];
        if amt(&row["day_pnl"]) == a("26500") {
            assert_eq!(amt(&row["day_net"]), a("25922.5"));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the manual mark of 110 never applied: {t}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let fund = pnl(admin, "level=fund").await;
    assert_eq!(amt(&find(&fund, "F|A001")["day_pnl"]), a("27000"));
    assert_eq!(amt(&find(&fund, "F|B002")["day_net"]), a("-554.5"));

    let (status, metrics) = http_get(admin, "/metrics").await;
    assert_eq!(status, 200);
    assert!(metrics.contains("kunlun_position_fills_applied_total 5"), "{metrics}");
    assert!(
        metrics.contains("kunlun_position_reports_duplicate_total 1"),
        "{metrics}"
    );
    assert!(metrics.contains("kunlun_position_rollup_mismatch_total 0"), "{metrics}");
    assert!(
        metrics.contains("kunlun_position_invariant_violations_total 0"),
        "{metrics}"
    );

    let (status, lots) = http_get(admin, "/admin/lots?account=A0010000001").await;
    assert_eq!(status, 200);
    let lots: Value = serde_json::from_str(&lots).unwrap();
    let lots = lots["lots"].as_array().unwrap();
    assert_eq!(lots.len(), 2);
    assert_eq!(
        (
            lots[0]["qty"].as_i64(),
            lots[0]["open_px"].as_str(),
            amt(&lots[0]["open_fee"])
        ),
        (Some(1000), Some("100.00"), a("100"))
    );
    // A lot carries the mark of its symbol and the time of the mark's source price.
    let symbol = pnl(admin, "level=symbol&account=A0010000001").await;
    let s = find(&symbol, "S|A0010000001|600519|0");
    assert!(s["mark_ts_us"].as_i64().is_some(), "{s}");
    assert_eq!(
        (&lots[0]["mark"], &lots[0]["mark_ts_us"]),
        (&s["mark"], &s["mark_ts_us"])
    );
    let (status, orders) = http_get(admin, "/admin/orders?account=A0010000001").await;
    assert_eq!(status, 200);
    let orders: Value = serde_json::from_str(&orders).unwrap();
    assert_eq!(orders["orders"].as_array().unwrap().len(), 3);
    let (status, marks) = http_get(admin, "/admin/marks").await;
    assert_eq!(status, 200);
    let marks: Value = serde_json::from_str(&marks).unwrap();
    let m = &marks["marks"][0];
    assert_eq!(
        (
            m["mark"].as_str(),
            m["mark_kind"].as_str(),
            m["last_trade"]["price"].as_str()
        ),
        (Some("110.00"), Some("manual"), Some("109.00"))
    );
    let (status, positions) = http_get(admin, "/admin/positions?account=B0020000003").await;
    assert_eq!(status, 200);
    let positions: Value = serde_json::from_str(&positions).unwrap();
    assert_eq!(positions["positions"][0]["qty"], -500);

    // Restart: the same figures from the snapshot and the WAL.
    drop(reply);
    let before: Vec<Value> = all_rows(admin).await;
    let report = svc.stop().await;
    assert!(report.engine_stopped && report.admin_stopped);
    write_marks(dir.path(), "108.00");
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while amt(&pnl(admin, "level=total").await["rows"][0]["day_pnl"]) != a("21500") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the manual mark of 108 never applied after the restart"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    check_example_4_at_108(admin).await;
    write_marks(dir.path(), "110.00");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let after = all_rows(admin).await;
        if after == before {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "figures differ after the restart:\n{before:?}\n{after:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    svc.stop().await;
}

/// Every PnL row of every level, without the read time.
async fn all_rows(port: u16) -> Vec<Value> {
    let mut out = Vec::new();
    for level in ["total", "fund", "account", "symbol", "order"] {
        let v = pnl(port, &format!("level={level}")).await;
        for r in v["rows"].as_array().unwrap() {
            let mut r = r.clone();
            if let Value::Object(m) = &mut r {
                m.remove("mark_ts_us");
                m.remove("oldest_mark_ts_us");
            }
            out.push(r);
        }
    }
    out
}

/// Ask position a client query over K15, as dispatch does; returns the answer parts.
async fn ask(
    ch: &Arc<RedundantChannel<TcpTransport>>,
    account: &str,
    request_id: u32,
    kind: QueryKind,
) -> Vec<QueryResponse> {
    let req = PositionQuery {
        session_id: 77,
        query: Query {
            full_account: account.parse::<FullAccount>().unwrap(),
            request_id,
            kind,
        },
    };
    let reply = ch
        .send_request(bytes::Bytes::from(req.encode()), Duration::from_secs(10))
        .await
        .expect("position answers");
    let parts = decode_answer(&reply).unwrap();
    assert!(parts.iter().all(|p| p.request_id == request_id), "{parts:?}");
    assert!(parts.last().unwrap().is_last);
    parts
}

fn fig(row: &Value) -> PnlAmounts {
    PnlAmounts {
        carry: amt(&row["carry"]),
        trading: amt(&row["trading"]),
        day_pnl: amt(&row["day_pnl"]),
        fee: amt(&row["fee"]),
        tax: amt(&row["tax"]),
        day_net: amt(&row["day_net"]),
        realized: amt(&row["realized"]),
        unrealized: amt(&row["unrealized"]),
        market_value: amt(&row["market_value"]),
        cum_realized: amt(&row["cum_realized"]),
        cum_fee: amt(&row["cum_fee"]),
        cum_tax: amt(&row["cum_tax"]),
    }
}

fn price_text(p: Option<kunlun_common::market::Price>) -> Option<String> {
    p.map(|p| p.to_string())
}

fn order_rows(parts: &[QueryResponse]) -> Vec<OrderPnlSnapshot> {
    parts
        .iter()
        .flat_map(|p| match &p.body {
            QueryBody::OrderPnls(v) => v.clone(),
            other => panic!("not order rows: {other:?}"),
        })
        .collect()
}

/// Positions, account PnL, and order rows of one account equal the admin interface's, at the
/// time of the query.
async fn check_queries_against_admin(ch: &Arc<RedundantChannel<TcpTransport>>, admin: u16, account: &str) {
    let parts = ask(ch, account, 11, QueryKind::Positions).await;
    let QueryBody::Positions(positions) = &parts[0].body else {
        panic!("{parts:?}");
    };
    let (_, body) = http_get(admin, &format!("/admin/positions?account={account}")).await;
    let want: Value = serde_json::from_str(&body).unwrap();
    let want = want["positions"].as_array().unwrap();
    assert_eq!(positions.len(), want.len(), "{account}");
    for (p, w) in positions.iter().zip(want) {
        assert_eq!(
            (p.symbol.as_str(), p.market.as_str(), p.ccy.as_str()),
            (
                w["symbol"].as_str().unwrap(),
                w["market"].as_str().unwrap(),
                w["ccy"].as_str().unwrap()
            )
        );
        assert_eq!(
            (Some(p.qty), Some(p.q_open), Some(u64::from(p.lots))),
            (w["qty"].as_i64(), w["q_open"].as_i64(), w["lots"].as_u64())
        );
        assert_eq!(
            (p.cost, Some(u64::from(p.fifo_rev)), Some(u64::from(p.trading_day))),
            (amt(&w["cost"]), w["fifo_rev"].as_u64(), w["trading_day"].as_u64())
        );
        assert_eq!(
            (price_text(p.avg_cost), price_text(p.avg_px)),
            (
                w["avg_cost"].as_str().map(str::to_string),
                w["avg_px"].as_str().map(str::to_string)
            )
        );
        assert_eq!(
            (price_text(p.mark), p.mark_kind.as_str()),
            (w["mark"].as_str().map(str::to_string), w["mark_kind"].as_str().unwrap())
        );
        assert_eq!(price_text(p.prev_close), w["prev_close"].as_str().map(str::to_string));
        assert_eq!(p.figures, fig(w), "{account} {}", p.symbol);
    }

    let parts = ask(ch, account, 12, QueryKind::AccountPnl).await;
    let QueryBody::Pnl(rows) = &parts[0].body else {
        panic!("{parts:?}");
    };
    let want = pnl(admin, &format!("level=account&account={account}")).await;
    let want = want["rows"].as_array().unwrap();
    assert_eq!(rows.len(), want.len());
    for (r, w) in rows.iter().zip(want) {
        assert_eq!(
            (r.market.as_str(), r.ccy.as_str(), Some(u64::from(r.trading_day))),
            (
                w["market"].as_str().unwrap(),
                w["ccy"].as_str().unwrap(),
                w["trading_day"].as_u64()
            )
        );
        assert_eq!(r.figures, fig(w));
        assert_eq!(r.positions, 1);
    }

    let rows = order_rows(&ask(ch, account, 13, QueryKind::OrderPnls(0)).await);
    let want = pnl(admin, &format!("level=order&account={account}")).await;
    let want = want["rows"].as_array().unwrap();
    assert_eq!(rows.len(), want.len());
    for (r, w) in rows.iter().zip(want) {
        assert_eq!(r.figures, fig(w), "{w}");
        if w["row"] == "carry" {
            assert!(r.is_carry_row() && r.side.is_none() && r.ord_status.is_none());
            assert_eq!((Some(r.open_qty), r.open_cost), (w["qty"].as_i64(), amt(&w["cost"])));
        } else {
            assert_eq!(Some(r.order_id), w["order_id"].as_u64());
            assert_eq!(
                (Some(r.open_qty), r.open_cost, Some(r.fill_qty), r.fill_amt),
                (
                    w["open_qty"].as_i64(),
                    amt(&w["open_cost"]),
                    w["fill_qty"].as_i64(),
                    amt(&w["fill_amt"])
                )
            );
            assert_eq!(
                (Some(r.order_qty), Some(r.cum_qty)),
                (w["order_qty"].as_u64(), w["cum_qty"].as_u64())
            );
        }
        assert_eq!(
            (price_text(r.mark), r.mark_kind.as_str()),
            (w["mark"].as_str().map(str::to_string), w["mark_kind"].as_str().unwrap())
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_queries_are_answered_from_the_engine_for_their_account() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    write_marks(dir.path(), "108.00");
    let cfg = config(dir.path(), intake, admin, "\"127.0.0.1\"");
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;
    let dispatch = channel(intake, "position_query", "dispatch").await;

    // Before any report: empty answers, not errors.
    for kind in [QueryKind::Positions, QueryKind::AccountPnl, QueryKind::OrderPnls(0)] {
        let parts = ask(&dispatch, "A0010000001", 1, kind).await;
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].status, 0);
    }

    let reply = reply_channel(intake).await;
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reply.last_acked() < reports.len() as u64 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "position acknowledged {} of {}",
            reply.last_acked(),
            reports.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for account in ["A0010000001", "A0010000002", "B0020000003"] {
        check_queries_against_admin(&dispatch, admin, account).await;
    }

    // Example 4 at M = 108 for A0010000001: one position of 2,000 at a cost of 206,206.
    let parts = ask(&dispatch, "A0010000001", 2, QueryKind::Positions).await;
    let QueryBody::Positions(p) = &parts[0].body else {
        panic!("{parts:?}");
    };
    assert_eq!(p.len(), 1, "only the account's own positions");
    assert_eq!(
        (p[0].symbol.as_str(), p[0].qty, p[0].cost, p[0].mark_kind),
        ("600519", 2000, a("206206"), MarkKind::Manual)
    );
    assert_eq!(
        (p[0].figures.day_pnl, p[0].figures.fee, p[0].figures.day_net),
        (a("20000"), a("416"), a("19584"))
    );
    assert_eq!((p[0].figures.realized, p[0].figures.unrealized), (a("9790"), a("9794")));
    let rows = order_rows(&ask(&dispatch, "A0010000001", 3, QueryKind::OrderPnls(0)).await);
    assert_eq!(
        rows.iter().map(|r| r.order_id).collect::<Vec<_>>(),
        vec![0, 9001, 9002, 9003],
        "the carry row first"
    );
    // One order of the account; an order of another account, or none, is not found.
    let one = order_rows(&ask(&dispatch, "A0010000001", 4, QueryKind::OrderPnls(9003)).await);
    assert_eq!(
        (one.len(), one[0].order_id, one[0].figures.realized),
        (1, 9003, a("9790"))
    );
    for id in [9007, 4242] {
        let parts = ask(&dispatch, "A0010000001", 5, QueryKind::OrderPnls(id)).await;
        assert_eq!(
            (parts.len(), parts[0].status, &parts[0].body),
            (1, 5006, &QueryBody::Empty),
            "order {id}"
        );
    }
    let mine = order_rows(&ask(&dispatch, "A0010000002", 6, QueryKind::OrderPnls(9007)).await);
    assert_eq!(mine.len(), 1);
    // An account without positions gets empty answers.
    let parts = ask(&dispatch, "C0030000004", 7, QueryKind::AccountPnl).await;
    assert_eq!((parts[0].status, &parts[0].body), (0, &QueryBody::Pnl(vec![])));
    // Kinds account answers are not position's.
    let parts = ask(&dispatch, "A0010000001", 8, QueryKind::Orders).await;
    assert_eq!((parts[0].status, &parts[0].body), (4004, &QueryBody::Empty));

    // Nothing is cached: the next query sees the mark move to 110 (+2 × 2,000 for the account).
    write_marks(dir.path(), "110.00");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let parts = ask(&dispatch, "A0010000001", 9, QueryKind::AccountPnl).await;
        let QueryBody::Pnl(rows) = &parts[0].body else {
            panic!("{parts:?}");
        };
        if rows[0].figures.day_pnl == a("24000") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the answer never followed the mark: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    check_queries_against_admin(&dispatch, admin, "A0010000001").await;

    // A payload that is not a K15 request is refused with the reason.
    let err = dispatch
        .send_request(bytes::Bytes::from_static(b"\x12\x00"), Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not a position query"), "{err}");
    let (_, metrics) = http_get(admin, "/metrics").await;
    assert!(
        metrics.contains("kunlun_position_client_query_errors_total 4"),
        "{metrics}"
    );
    assert!(metrics.contains("kunlun_position_rollup_mismatch_total 0"), "{metrics}");
    drop(reply);
    drop(dispatch);
    svc.stop().await;
}

fn cost_rows(parts: &[QueryResponse]) -> Vec<PositionCosts> {
    parts
        .iter()
        .flat_map(|p| match &p.body {
            QueryBody::PositionsCosts(v) => v.clone(),
            other => panic!("not positions with their rounds: {other:?}"),
        })
        .collect()
}

fn px(s: &str) -> Price {
    s.parse().unwrap()
}

/// The round fields of an `/admin/positions` row.
fn admin_round(row: &Value) -> Value {
    let keys = [
        "lc",
        "lc_qty",
        "lc_amt",
        "lc_fee",
        "lc_tax",
        "round_since_day",
        "ended_lc",
        "ended_qty",
    ];
    Value::Object(keys.iter().map(|k| (k.to_string(), row[*k].clone())).collect())
}

/// Query kind 5 with argument 2 answers every track with its round: the liquidation cost of a
/// partial close, the round that ended on the day of a track closed to zero, and a round without
/// closes; the position and intraday parts are those of argument 1, and `/admin/positions` shows
/// the same rounds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn positions_with_costs_carry_the_round_of_each_track() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    write_marks(dir.path(), "108.00");
    let svc = Service::start(config(dir.path(), intake, admin, "\"127.0.0.1\""), &clock);
    wait_ready(admin).await;
    let dispatch = channel(intake, "position_query", "dispatch").await;

    // Before any report: an empty answer of body kind 11.
    let parts = ask(&dispatch, "A0010000001", 30, QueryKind::PositionsCosts).await;
    assert_eq!(
        (parts.len(), parts[0].status, &parts[0].body),
        (1, 0, &QueryBody::PositionsCosts(vec![]))
    );

    // Example 4, then A0010000002 sells its 1,000 at 111: back to zero on the day.
    let reply = reply_channel(intake).await;
    let o9 = Order::new("A0010000002", 9009, "600519", Side::Sell, 1000, 20261030);
    let mut reports = example_4_reports();
    reports.extend([o9.new_ack(11), o9.fill(12, 1000, "111.00", 1000)]);
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reply.last_acked() < reports.len() as u64 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "position acknowledged {} of {}",
            reply.last_acked(),
            reports.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A0010000001 bought 2,000 and sold 1,000 at 110 with a fee of 110: LC = (110,000 − 110) ÷ 1,000.
    let rows = cost_rows(&ask(&dispatch, "A0010000001", 31, QueryKind::PositionsCosts).await);
    assert_eq!(rows.len(), 1, "only the account's own tracks");
    let round = rows[0].round.expect("a running round");
    assert_eq!(
        (round.since_day, round.lc, round.lc_qty),
        (20261030, Some(px("109.890000")), 1000)
    );
    assert_eq!(
        (
            round.lc_amt,
            round.lc_fee,
            round.lc_tax,
            round.ended_lc,
            round.ended_qty
        ),
        (a("110000"), a("110"), a("0"), None, 0)
    );
    assert_eq!(
        (rows[0].position.qty, rows[0].position.avg_cost),
        (2000, Some(px("103.103000"))),
        "the established cost is the average cost"
    );
    assert_eq!(round.lc_avg_px(6), Some(px("110.000000")));
    // The rest of the row is the answer of argument 1.
    let parts = ask(&dispatch, "A0010000001", 32, QueryKind::PositionsIntraday).await;
    let QueryBody::PositionsIntraday(intraday) = &parts[0].body else {
        panic!("{parts:?}");
    };
    assert_eq!(
        (&rows[0].position, rows[0].intraday),
        (&intraday[0].position, intraday[0].intraday)
    );

    // A0010000002 is flat: no running round, the round that ended on the day at
    // (111,000 − 111) ÷ 1,000.
    let rows = cost_rows(&ask(&dispatch, "A0010000002", 33, QueryKind::PositionsCosts).await);
    let round = rows[0].round.expect("the round that ended on the day");
    assert_eq!(
        (rows[0].position.qty, round.since_day, round.lc, round.lc_qty),
        (0, 0, None, 0)
    );
    assert_eq!((round.ended_lc, round.ended_qty), (Some(px("110.889000")), 1000));
    // B0020000003 is short 500 without a close yet.
    let rows = cost_rows(&ask(&dispatch, "B0020000003", 34, QueryKind::PositionsCosts).await);
    assert_eq!(
        rows[0].round,
        Some(RoundCosts {
            since_day: 20261030,
            ..RoundCosts::default()
        })
    );

    // The admin interface shows the same rounds.
    let (_, body) = http_get(admin, "/admin/positions").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    let row = |account: &str| {
        v["positions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["full_account"] == account)
            .cloned()
            .unwrap_or_else(|| panic!("no row of {account}: {v}"))
    };
    let want = serde_json::json!({ "lc": "109.890000", "lc_qty": 1000, "lc_amt": "110000", "lc_fee": "110", "lc_tax": "0",
        "round_since_day": 20261030, "ended_lc": null, "ended_qty": 0 });
    assert_eq!(admin_round(&row("A0010000001")), want);
    let r2 = row("A0010000002");
    let want = serde_json::json!({ "lc": null, "lc_qty": 0, "lc_amt": "0", "lc_fee": "0", "lc_tax": "0",
        "round_since_day": null, "ended_lc": "110.889000", "ended_qty": 1000 });
    assert_eq!(admin_round(&r2), want);
    assert!(
        r2.get("round_since_day").is_some_and(Value::is_null) && r2.get("lc").is_some_and(Value::is_null),
        "written as null: {r2}"
    );
    let want = serde_json::json!({ "lc": null, "lc_qty": 0, "lc_amt": "0", "lc_fee": "0", "lc_tax": "0",
        "round_since_day": 20261030, "ended_lc": null, "ended_qty": 0 });
    assert_eq!(admin_round(&row("B0020000003")), want);
    drop(reply);
    drop(dispatch);
    svc.stop().await;
}

/// `(dd_since_day, dd_base, dd_peak, mdd)` of an admin row; `None` while it has no window.
fn admin_window(row: &Value) -> Option<DrawdownWindow> {
    Some(DrawdownWindow {
        since_day: row["dd_since_day"].as_u64()? as u32,
        base: amt(&row["dd_base"]),
        peak: amt(&row["dd_peak"]),
        mdd: amt(&row["mdd"]),
    })
}

/// The P&L to date of an admin row.
fn to_date(row: &Value) -> Amount {
    amt(&row["cum_realized"]) + amt(&row["unrealized"])
}

/// Query kind 5 with argument 3 answers every track with its drawdown and kind 6 with argument 1
/// the account's windows (body kinds 12 and 13), as of the last close: with the row's mark as
/// their point they are the drawdown fields of `/admin/positions` and `/admin/pnl`. The other
/// arguments answer as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn positions_and_account_pnl_with_their_drawdowns() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    write_marks(dir.path(), "108.00");
    let svc = Service::start(config(dir.path(), intake, admin, "\"127.0.0.1\""), &clock);
    wait_ready(admin).await;
    let dispatch = channel(intake, "position_query", "dispatch").await;
    let drawdowns = |parts: &[QueryResponse]| -> Vec<PositionDrawdown> {
        parts
            .iter()
            .flat_map(|p| match &p.body {
                QueryBody::PositionsDrawdown(v) => v.clone(),
                other => panic!("not body kind 12: {other:?}"),
            })
            .collect()
    };
    let windows = |parts: &[QueryResponse]| -> Vec<PnlDrawdown> {
        parts
            .iter()
            .flat_map(|p| match &p.body {
                QueryBody::PnlDrawdown(v) => v.clone(),
                other => panic!("not body kind 13: {other:?}"),
            })
            .collect()
    };
    // Before any report: empty answers of body kinds 12 and 13.
    assert_eq!(
        drawdowns(&ask(&dispatch, "A0010000001", 40, QueryKind::PositionsDrawdown).await).len(),
        0
    );
    assert_eq!(
        windows(&ask(&dispatch, "A0010000001", 41, QueryKind::AccountPnlDrawdown).await).len(),
        0
    );

    let reply = reply_channel(intake).await;
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reply.last_acked() < reports.len() as u64 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "position acknowledged {} of {}",
            reply.last_acked(),
            reports.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // The same tracks and rounds as argument 2; the rounds opened today have their windows from
    // S = 0, the account none before its first close.
    let check = |admin_rows: &Value, rows: &[PositionDrawdown]| {
        let want = admin_rows["positions"].as_array().unwrap();
        assert_eq!(rows.len(), want.len());
        for (p, w) in rows.iter().zip(want) {
            assert_eq!(p.position.symbol, w["symbol"].as_str().unwrap());
            let at_mark = p.drawdown.window.map(|x| x.with_point(to_date(w)));
            assert_eq!(at_mark, admin_window(w), "{w}");
            assert_eq!(p.drawdown.ended.map(|x| x.mdd), w["ended_mdd"].as_str().map(a));
        }
    };
    let rows = drawdowns(&ask(&dispatch, "A0010000001", 42, QueryKind::PositionsDrawdown).await);
    assert_eq!(
        rows[0].drawdown,
        DrawdownTrack {
            window: Some(DrawdownWindow::start(20261030, Amount::ZERO)),
            ended: None
        }
    );
    let costs = cost_rows(&ask(&dispatch, "A0010000001", 43, QueryKind::PositionsCosts).await);
    assert_eq!(rows.iter().map(|r| r.clone().into_parts().0).collect::<Vec<_>>(), costs);
    let (_, body) = http_get(admin, "/admin/positions?account=A0010000001").await;
    check(&serde_json::from_str(&body).unwrap(), &rows);
    // At 108 the round's P&L is 9,790 + 216,000 − 206,206 = 19,584, its high.
    let w = admin_window(&serde_json::from_str::<Value>(&body).unwrap()["positions"][0]).unwrap();
    assert_eq!((w.peak, w.mdd), (a("19584"), Amount::ZERO));
    let acct = windows(&ask(&dispatch, "A0010000001", 44, QueryKind::AccountPnlDrawdown).await);
    assert_eq!((acct.len(), acct[0].drawdown), (1, None));
    let parts = ask(&dispatch, "A0010000001", 45, QueryKind::AccountPnl).await;
    assert_eq!(
        parts[0].body,
        QueryBody::Pnl(vec![acct[0].pnl.clone()]),
        "argument 0 answers the rows alone"
    );

    // 00:01 Shanghai: the day ends at the manual mark of 108.
    clock.set("2026-10-30T16:01:00Z");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while pnl(admin, "level=account&account=A0010000001").await["rows"][0]["trading_day"] != 20261031 {
        assert!(tokio::time::Instant::now() < deadline, "the day never rolled");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let acct = windows(&ask(&dispatch, "A0010000001", 46, QueryKind::AccountPnlDrawdown).await);
    assert_eq!(acct[0].drawdown, Some(DrawdownWindow::start(20261030, a("19584"))));
    let row = pnl(admin, "level=account&account=A0010000001").await;
    assert_eq!(
        acct[0].drawdown.map(|x| x.with_point(to_date(&row["rows"][0]))),
        admin_window(&row["rows"][0])
    );
    for account in ["A0010000001", "A0010000002", "B0020000003"] {
        let rows = drawdowns(&ask(&dispatch, account, 47, QueryKind::PositionsDrawdown).await);
        let (_, body) = http_get(admin, &format!("/admin/positions?account={account}")).await;
        check(&serde_json::from_str(&body).unwrap(), &rows);
        assert!(
            rows.iter()
                .all(|r| r.drawdown.window.is_some_and(|x| x.since_day == 20261030)),
            "{account}: {rows:?}"
        );
    }
    drop(reply);
    drop(dispatch);
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disallowed_peer_is_dead_lettered_and_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    // Only a documentation address may send: loopback is refused.
    let cfg = config(dir.path(), intake, admin, "\"192.0.2.1\"");
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;
    let reply = reply_channel(intake).await;
    let reports = example_4_reports();
    reply.send(payload(&reports[1], 1, 1, false)).await.unwrap();
    reply.send(bytes::Bytes::from_static(b"\x10{}")).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reply.last_acked() < 2 {
        assert!(tokio::time::Instant::now() < deadline, "payloads were not acknowledged");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let total = pnl(admin, "level=total").await;
    assert!(total["rows"].as_array().unwrap().is_empty(), "{total}");
    // A client query from such a source is refused, not dead-lettered.
    let dispatch = channel(intake, "position_query", "dispatch").await;
    let req = PositionQuery {
        session_id: 1,
        query: Query {
            full_account: "A0010000001".parse().unwrap(),
            request_id: 1,
            kind: QueryKind::Positions,
        },
    };
    let err = dispatch
        .send_request(bytes::Bytes::from(req.encode()), Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("allowed_peers"), "{err}");
    let (_, metrics) = http_get(admin, "/metrics").await;
    assert!(metrics.contains("kunlun_position_rejected_peer_total 3"), "{metrics}");
    assert!(
        metrics.contains("kunlun_position_dead_letter_reason_total{reason=\"peer_not_allowed\"} 2"),
        "{metrics}"
    );
    drop(dispatch);
    svc.stop().await;
}

/// A client target change of `A0010000001` as dispatch forwards it.
fn target(symbol: &str, side: Side, amount_minor: u64, base_rev: u32, request_id: u32) -> PositionTarget {
    PositionTarget {
        session_id: 77,
        set: TargetSet {
            full_account: "A0010000001".parse().unwrap(),
            request_id,
            market: Market::CnA,
            symbol: symbol.into(),
            action: TargetAction::Set,
            side: Some(side),
            amount_minor,
            base_rev,
            note: "分三天建仓".into(),
        },
    }
}

/// Send a target change over K15 as dispatch does; returns the one answer.
async fn change(ch: &Arc<RedundantChannel<TcpTransport>>, t: &PositionTarget) -> QueryResponse {
    let reply = ch
        .send_request(bytes::Bytes::from(t.encode().unwrap()), Duration::from_secs(10))
        .await
        .expect("position answers");
    let mut parts = decode_answer(&reply).unwrap();
    assert_eq!(parts.len(), 1, "{parts:?}");
    let p = parts.remove(0);
    assert!(p.is_last && p.request_id == t.set.request_id, "{p:?}");
    p
}

fn rows_of(p: &QueryResponse) -> Vec<TargetSnapshot> {
    match &p.body {
        QueryBody::Targets(rows) => rows.clone(),
        other => panic!("not target rows: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_targets_are_kept_answered_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    write_marks(dir.path(), "108.00");
    // Monday 2026-11-02 is a holiday of the target calendar.
    std::fs::write(dir.path().join("holidays.txt"), "2026-11-02\n").unwrap();
    let cfg = config_with(
        dir.path(),
        intake,
        admin,
        "\"127.0.0.1\"",
        "[targets]\nenabled = true\nholidays_file = 'holidays.txt'\n",
    );
    let svc = Service::start(cfg.clone(), &clock);
    wait_ready(admin).await;
    let reply = reply_channel(intake).await;
    let reports = example_4_reports();
    for (i, out) in reports.iter().enumerate() {
        let seq = i as u64 + 1;
        reply.send(payload(out, 1000 + seq, seq, false)).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while reply.last_acked() < reports.len() as u64 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "position acknowledged {} of {}",
            reply.last_acked(),
            reports.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let dispatch = channel(intake, "position_query", "dispatch").await;

    // A new symbol with base_rev 0: applied, one row with the day's totals.
    let set = target("600519", Side::Buy, 300_000_000, 0, 21);
    let first = change(&dispatch, &set).await;
    assert_eq!(first.status, 0);
    let row = rows_of(&first).remove(0);
    assert_eq!(
        (
            row.symbol.as_str(),
            row.ccy,
            row.trading_day,
            row.side,
            row.amount,
            row.rev
        ),
        ("600519", Ccy::CNY, 20261030, Some(Side::Buy), a("3000000"), 1)
    );
    assert_eq!(
        (row.set_session_id, row.source, row.note.as_str()),
        (77, TargetSource::Client, "分三天建仓")
    );
    assert_eq!(
        (
            row.legs_day,
            row.day_buy_qty,
            row.day_buy_amt,
            row.day_sell_qty,
            row.day_sell_amt
        ),
        (20261030, 3000, a("306000"), 1000, a("110000"))
    );
    // Sent again (a K15 resend): the same answer, the version unchanged.
    let again = change(&dispatch, &set).await;
    assert_eq!((again.status, rows_of(&again)), (0, vec![row.clone()]));
    // Based on an old version: 5013 with the current row.
    let old = change(&dispatch, &target("600519", Side::Sell, 1, 0, 22)).await;
    assert_eq!((old.status, rows_of(&old)), (5013, vec![row.clone()]));
    // Not an A-share market: 5014 without a row.
    let mut fx = target("USDJPY", Side::Buy, 1, 0, 23);
    fx.set.market = Market::Fx;
    let refused = change(&dispatch, &fx).await;
    assert_eq!((refused.status, &refused.body), (5014, &QueryBody::Empty));
    // A payload that is not a target change is refused with the reason.
    let err = dispatch
        .send_request(bytes::Bytes::from_static(b"\x19\x00"), Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not a position target"), "{err}");

    // Query kind 8 answers the same row; kind 9 the account's cash.
    let parts = ask(&dispatch, "A0010000001", 24, QueryKind::Targets).await;
    assert_eq!((parts[0].status, rows_of(&parts[0])), (0, vec![row.clone()]));
    let parts = ask(&dispatch, "A0010000001", 25, QueryKind::AccountCash).await;
    let QueryBody::Cash(cash) = &parts[0].body else {
        panic!("{parts:?}");
    };
    // −200,200 − 106,106 + 109,890 (example 4 with the 0.1% fee).
    assert_eq!(
        cash.iter().map(|c| (c.ccy, c.cash, c.flows)).collect::<Vec<_>>(),
        [(Ccy::CNY, a("-196416"), a("-196416"))]
    );
    let parts = ask(&dispatch, "B0020000003", 26, QueryKind::Targets).await;
    assert_eq!(
        rows_of(&parts[0])
            .iter()
            .map(|r| (r.symbol.as_str(), r.side, r.day_sell_qty))
            .collect::<Vec<_>>(),
        [("600519", None, 500)]
    );

    // After the close the target day skips the weekend and the holiday of the calendar file.
    clock.set("2026-10-30T07:30:00Z");
    let later = change(&dispatch, &target("000001", Side::Sell, 100, 0, 27)).await;
    let r = rows_of(&later).remove(0);
    assert_eq!((later.status, r.trading_day, r.legs_day), (0, 20261103, 0));

    let (status, body) = http_get(admin, "/admin/targets?account=A0010000001").await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (
            v["enabled"].as_bool(),
            v["calendar"]["origin"].as_str(),
            v["calendar"]["holidays"].as_u64()
        ),
        (Some(true), Some("file"), Some(1))
    );
    assert_eq!(
        (
            v["target_day"]["cna"].as_u64(),
            v["active"].as_u64(),
            v["keys"].as_array().unwrap().len()
        ),
        (Some(20261103), Some(2), 2)
    );
    assert_eq!(
        (
            v["keys"][1]["symbol"].as_str(),
            v["keys"][1]["rev"].as_u64(),
            v["keys"][1]["active"]["side"].as_str()
        ),
        (Some("600519"), Some(1), Some("buy"))
    );
    let (_, metrics) = http_get(admin, "/metrics").await;
    for line in [
        "target_writes_total 2",
        "target_replays_total 1",
        "target_conflicts_total 1",
        "target_rejects_total 1",
        "targets_active 2",
        "client_query_errors_total 1",
    ] {
        assert!(
            metrics.contains(&format!("kunlun_position_{line}\n")),
            "{line}: {metrics}"
        );
    }

    // Restart: the targets come back from the snapshot and the WAL.
    drop(reply);
    drop(dispatch);
    svc.stop().await;
    let svc = Service::start(cfg, &clock);
    wait_ready(admin).await;
    let dispatch = channel(intake, "position_query", "dispatch").await;
    let parts = ask(&dispatch, "A0010000001", 28, QueryKind::Targets).await;
    let rows = rows_of(&parts[0]);
    assert_eq!(
        rows.iter()
            .map(|r| (r.symbol.as_str(), r.rev, r.trading_day))
            .collect::<Vec<_>>(),
        [("000001", 1, 20261103), ("600519", 1, 20261030)]
    );
    assert_eq!(rows[1], row);
    // The change resent after the restart is still a replay.
    let again = change(&dispatch, &set).await;
    assert_eq!((again.status, rows_of(&again)), (0, vec![row]));
    drop(dispatch);
    svc.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn targets_are_not_served_unless_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let (intake, admin) = (free_port(), free_port());
    let clock = TestClock::at(T0);
    let svc = Service::start(config(dir.path(), intake, admin, "\"127.0.0.1\""), &clock);
    wait_ready(admin).await;
    let dispatch = channel(intake, "position_query", "dispatch").await;
    let refused = change(&dispatch, &target("600519", Side::Buy, 100, 0, 1)).await;
    assert_eq!((refused.status, &refused.body), (4004, &QueryBody::Empty));
    let parts = ask(&dispatch, "A0010000001", 2, QueryKind::Targets).await;
    assert_eq!((parts[0].status, &parts[0].body), (4004, &QueryBody::Empty));
    let parts = ask(&dispatch, "A0010000001", 3, QueryKind::AccountCash).await;
    assert_eq!((parts[0].status, &parts[0].body), (0, &QueryBody::Cash(vec![])));
    let (status, body) = http_get(admin, "/admin/targets").await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (
            v["enabled"].as_bool(),
            v["calendar"]["origin"].as_str(),
            v["keys"].as_array().map(Vec::len)
        ),
        (Some(false), Some("weekdays"), Some(0))
    );
    drop(dispatch);
    svc.stop().await;
}
