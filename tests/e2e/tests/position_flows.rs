//! End-to-end scenarios for kunlun-position: reply copies every report to it, its admin
//! interface reports positions and PnL at all five levels, and clients ask for their positions
//! and PnL through the gateway (query kinds 5–7, routed by dispatch).
//!
//! The cluster runs position with the default charges (fee 0.1% on both sides, rounded up to the
//! currency's minor unit; no tax) and no manual marks, so the mark of a symbol is its last trade
//! unless a test turns on quotes from a file. Every record also goes to the cluster's kunlun-data
//! (SQLite), which the tests read back. Reports position misses are read back from reply's FIX
//! log.
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use kunlun_client::{PnlAmounts, QueryKind};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::Amount;
use kunlun_e2e::cluster::{wait_until_async, ACCOUNT};
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, Svc, TestClient};
use serde_json::Value;

const T: Duration = Duration::from_secs(30);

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

/// Submit a limit order, await its complete fill, and return its order_id.
async fn filled(
    client: &mut TestClient,
    symbol: &str,
    market: Option<Market>,
    side: Side,
    qty: u64,
    price: Price,
) -> Result<u64> {
    let client_ref = client.new_limit(symbol, market, side, qty, price);
    let cl = client.clordid_of(client_ref, T).await?;
    let new = client
        .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
        .await?;
    client
        .wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
    Ok(new.exec().context("150=0 is an execution report")?.order_id)
}

fn amt(row: &Value, field: &str) -> Result<Amount> {
    let s = row
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("{field} missing in {row}"))?;
    s.parse().map_err(|e| anyhow::anyhow!("{field} = {s:?}: {e}"))
}

fn a(s: &str) -> Amount {
    s.parse().expect("amount")
}

/// The row of `market` among per-(market, currency) rows.
fn row_of<'a>(rows: &'a [Value], market: &str) -> Result<&'a Value> {
    rows.iter()
        .find(|r| r.get("market").and_then(Value::as_str) == Some(market))
        .with_context(|| format!("no {market} row in {rows:?}"))
}

/// `day_pnl`, `fee`, `day_net`, `realized`, `unrealized` of a row.
fn five(row: &Value) -> Result<[Amount; 5]> {
    Ok([
        amt(row, "day_pnl")?,
        amt(row, "fee")?,
        amt(row, "day_net")?,
        amt(row, "realized")?,
        amt(row, "unrealized")?,
    ])
}

/// Hand-computed figures of the trades below, with the last trade as the mark:
///
/// EURUSD (USD, minor unit 0.01): buy 100,000 @ 1.08345 (fee ⌈108.345⌉ = 108.35), buy 50,000 @
/// 1.08300 (fee 54.15), sell 120,000 @ 1.08500 (fee 130.20). The sale closes the first lot
/// (realized 108,500 − 108,453.35 − 108.50 = −61.85) and 20,000 of the second (21,700 − 21,660
/// − 21.66 − 21.70 = −3.36): realized −65.21. 30,000 remain at a cost of 32,490 + 32.49; at the
/// mark 1.08500 unrealized is 27.51. day_pnl = 1.085 × 30,000 + 130,200 − 162,495 = 255; fee
/// 292.70; day_net −37.70 (= realized + unrealized).
///
/// 600519 (CNY): buy 200 @ 1700.00 (fee 340.00), sell 100 @ 1710.00 (fee 171.00): realized
/// 171,000 − 170,170 − 171 = 659; 100 remain at 170,170; at 1710.00 unrealized 830; day_pnl
/// 2,000; fee 511; day_net 1,489.
const FX: [&str; 5] = ["255", "292.7", "-37.7", "-65.21", "27.51"];
const CNA: [&str; 5] = ["2000", "511", "1489", "659", "830"];

async fn trade(dma: &mut TestClient) -> Result<Vec<u64>> {
    let mut ids = Vec::new();
    ids.push(filled(dma, "EURUSD", Some(Market::Fx), Side::Buy, 100_000, px(108_345, 5)).await?);
    ids.push(filled(dma, "EURUSD", Some(Market::Fx), Side::Buy, 50_000, px(108_300, 5)).await?);
    ids.push(filled(dma, "EURUSD", Some(Market::Fx), Side::Sell, 120_000, px(108_500, 5)).await?);
    ids.push(filled(dma, "600519", None, Side::Buy, 200, px(170_000, 2)).await?);
    ids.push(filled(dma, "600519", None, Side::Sell, 100, px(171_000, 2)).await?);
    Ok(ids)
}

/// Wait until the orders position holds have `fills` fills in total.
async fn wait_fills(cluster: &Cluster, fills: u64) -> Result<()> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let orders = cluster.position_get("/admin/orders").await?;
        let booked: u64 = orders
            .get("orders")
            .and_then(Value::as_array)
            .map(|os| os.iter().filter_map(|o| o.get("fills").and_then(Value::as_u64)).sum())
            .unwrap_or(0);
        if booked >= fills {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("position booked {booked} of {fills} fills");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn check_levels(cluster: &Cluster) -> Result<()> {
    let expect = |row: &Value, want: [&str; 5], what: &str| -> Result<()> {
        let got = five(row)?;
        let want = want.map(a);
        ensure!(got == want, "{what}: got {got:?}, expected {want:?} in {row}");
        Ok(())
    };
    // Total, fund, and account: one row per market and currency, the same figures (one account).
    for (level, query) in [("total", ""), ("fund", "fund=A001"), ("account", "account=A0010000001")] {
        let rows = cluster.position_pnl(level, query).await?;
        ensure!(rows.len() == 2, "{level}: one row per market: {rows:?}");
        let fx = row_of(&rows, "fx")?;
        ensure!(
            fx.get("ccy").and_then(Value::as_str) == Some("USD"),
            "{level} fx currency: {fx}"
        );
        expect(fx, FX, &format!("{level} fx"))?;
        let cna = row_of(&rows, "cna")?;
        ensure!(
            cna.get("ccy").and_then(Value::as_str) == Some("CNY"),
            "{level} cna currency: {cna}"
        );
        expect(cna, CNA, &format!("{level} cna"))?;
        ensure!(
            fx.get("mark_kinds")
                .and_then(|k| k.get("last_trade"))
                .and_then(Value::as_u64)
                == Some(1),
            "{level} marks: {fx}"
        );
        // The summary of the day: the account's cash in the row's currency (A-share fills move it,
        // −340,340 + 170,829; FX positions only realize into it) and the day's fills matched
        // against each other (600519: 100 bought at 1700.00 sold at 1710.00, 100 left 1,000.00
        // above at 1710.00; EURUSD: 100,000 and 20,000 sold at 1.08500 above their buys, 155 + 40,
        // 30,000 left at 1.08300, 60 at 1.08500).
        ensure!(
            cna["cash"] == serde_json::json!({ "transfers": "0", "flows": "-169511", "cash": "-169511" }),
            "{level} cna cash: {cna}"
        );
        ensure!(
            cna["intraday_sum"] == serde_json::json!({ "realized": "1000", "unrealized": "1000", "partial": false }),
            "{level} cna intraday: {cna}"
        );
        ensure!(
            fx["cash"] == serde_json::json!({ "transfers": "0", "flows": "0", "cash": "-65.21" }),
            "{level} fx cash: {fx}"
        );
        ensure!(
            fx["intraday_sum"] == serde_json::json!({ "realized": "195", "unrealized": "60", "partial": false }),
            "{level} fx intraday: {fx}"
        );
        ensure!(
            cna["session"].is_boolean() && fx["session"].is_boolean(),
            "{level} sessions: {cna} {fx}"
        );
    }

    // Symbol level: positions, costs, average prices, marks.
    let symbols = cluster.position_pnl("symbol", &format!("account={ACCOUNT}")).await?;
    ensure!(symbols.len() == 2, "{symbols:?}");
    let eur = row_of(&symbols, "fx")?;
    expect(eur, FX, "EURUSD")?;
    ensure!(
        eur.get("qty").and_then(Value::as_i64) == Some(30_000),
        "EURUSD position: {eur}"
    );
    ensure!(amt(eur, "cost")? == a("32522.49"), "EURUSD cost: {eur}");
    ensure!(
        eur.get("avg_px").and_then(Value::as_str) == Some("1.083000000"),
        "EURUSD avg_px: {eur}"
    );
    ensure!(
        eur.get("mark").and_then(Value::as_str) == Some("1.08500")
            && eur.get("mark_kind").and_then(Value::as_str) == Some("last_trade"),
        "EURUSD mark: {eur}"
    );
    let sh = row_of(&symbols, "cna")?;
    expect(sh, CNA, "600519")?;
    ensure!(
        sh.get("qty").and_then(Value::as_i64) == Some(100) && amt(sh, "cost")? == a("170170"),
        "600519: {sh}"
    );
    ensure!(
        sh.get("avg_cost").and_then(Value::as_str) == Some("1701.700000"),
        "600519 avg_cost: {sh}"
    );

    // Order level: the carry row is empty on the first day; the orders add up to the symbol.
    let orders = cluster
        .position_pnl("order", &format!("account={ACCOUNT}&market=fx"))
        .await?;
    ensure!(orders.len() == 4, "carry row and three orders: {orders:?}");
    let carry = orders
        .iter()
        .find(|r| r.get("row").and_then(Value::as_str) == Some("carry"))
        .context("carry row")?;
    ensure!(five(carry)? == [Amount::ZERO; 5], "carry row: {carry}");
    let mut sum = [Amount::ZERO; 5];
    for r in &orders {
        for (s, v) in sum.iter_mut().zip(five(r)?) {
            *s += v;
        }
    }
    ensure!(sum == FX.map(a), "order rows add up to the symbol: {sum:?}");
    let sell = orders
        .iter()
        .find(|r| r.get("side").and_then(Value::as_str) == Some("Sell"))
        .context("sell order row")?;
    ensure!(
        five(sell)? == [a("0"), a("130.2"), a("-130.2"), a("-65.21"), a("0")],
        "sell order: {sell}"
    );

    // Lots: the rest of the second EURUSD lot with its unreleased fee, the rest of the A-share lot.
    let lots = cluster.position_get(&format!("/admin/lots?account={ACCOUNT}")).await?;
    let lots = lots.get("lots").and_then(Value::as_array).cloned().unwrap_or_default();
    ensure!(lots.len() == 2, "{lots:?}");
    let eur_lot = row_of(&lots, "fx")?;
    ensure!(
        eur_lot.get("qty").and_then(Value::as_i64) == Some(30_000) && amt(eur_lot, "open_fee")? == a("32.49"),
        "EURUSD lot: {eur_lot}"
    );

    let metrics = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/metrics")
        .await?
        .1;
    ensure!(metrics.contains("kunlun_position_rollup_mismatch_total 0"), "{metrics}");
    ensure!(
        metrics.contains("kunlun_position_invariant_violations_total 0"),
        "{metrics}"
    );
    Ok(())
}

/// Every PnL row of every level, without read-time fields.
async fn all_rows(cluster: &Cluster) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for level in ["total", "fund", "account", "symbol", "order"] {
        for mut r in cluster.position_pnl(level, "").await? {
            if let Value::Object(m) = &mut r {
                m.remove("mark_ts_us");
                m.remove("oldest_mark_ts_us");
            }
            out.push(r);
        }
    }
    Ok(out)
}

/// FX and A-share fills reach position through reply; `/admin/pnl` matches the hand-computed
/// figures (fees included) at all five levels; after position is killed and restarted it
/// reports the same rows from its WAL and snapshot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fills_are_booked_at_every_level_and_survive_a_restart() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        trade(&mut dma).await?;
        wait_fills(&cluster, 5).await?;
        check_levels(&cluster).await?;
        let before = all_rows(&cluster).await?;

        cluster.kill(Svc::Position);
        cluster.start_svc(Svc::Position).await?;
        let after = all_rows(&cluster).await?;
        ensure!(
            after == before,
            "rows differ after the restart:\nbefore {before:?}\nafter  {after:?}"
        );
        check_levels(&cluster).await?;
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// With position stopped, orders are still accepted and filled and every report still reaches
/// the client and account: reply's copy to position never holds the report flow back. Once
/// position is back, the fills it missed are read back from reply's FIX log and new fills are
/// booked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn order_flow_continues_while_position_is_down() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        filled(&mut dma, "EURUSD", Some(Market::Fx), Side::Buy, 10_000, px(108_345, 5)).await?;
        wait_fills(&cluster, 1).await?;

        cluster.kill(Svc::Position);
        let began = tokio::time::Instant::now();
        let mut down = Vec::new();
        for _ in 0..5 {
            down.push(
                filled(&mut dma, "EURUSD", Some(Market::Fx), Side::Buy, 1_000, px(108_345, 5))
                    .await
                    .context("order while position is down")?,
            );
        }
        let elapsed = began.elapsed();
        ensure!(
            elapsed < Duration::from_secs(15),
            "five orders took {elapsed:?} with position down"
        );
        // Account received every report: the order flow and reply's commits went on.
        wait_until_async("account sees the five fills", T, || {
            let ids = down.clone();
            let c = &cluster;
            async move {
                match c.account_orders(ACCOUNT).await {
                    Ok(orders) => ids.iter().all(|id| {
                        orders.iter().any(|o| {
                            o.get("order_id").and_then(Value::as_u64) == Some(*id)
                                && o.get("cum_qty").and_then(Value::as_u64) == Some(1_000)
                        })
                    }),
                    Err(_) => false,
                }
            }
        })
        .await?;

        cluster.start_svc(Svc::Position).await?;
        let rows = cluster
            .position_pnl("symbol", &format!("account={ACCOUNT}&symbol=EURUSD"))
            .await?;
        let qty = rows.first().and_then(|r| r.get("qty")).and_then(Value::as_i64);
        ensure!(
            qty == Some(15_000),
            "the fill booked before the stop and the five read back from the FIX log at startup: {rows:?}"
        );
        // Reply's breaker lets a probe through after its cooldown; keep trading until position books again.
        let deadline = tokio::time::Instant::now() + T;
        let mut placed = 15_000;
        loop {
            filled(&mut dma, "EURUSD", Some(Market::Fx), Side::Buy, 1_000, px(108_345, 5)).await?;
            placed += 1_000;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let rows = cluster
                .position_pnl("symbol", &format!("account={ACCOUNT}&symbol=EURUSD"))
                .await?;
            let qty = rows
                .first()
                .and_then(|r| r.get("qty"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if qty == placed {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("position never caught up after its restart ({placed} placed): {rows:?}");
            }
        }
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// An order of [`missed_reports_are_read_back_from_the_fix_log`]: symbol, market, side,
/// quantity, price.
type Spec = (&'static str, Option<Market>, Side, u64, Price);

/// Fill `o` completely and add its signed quantity to `expect`.
async fn place(
    dma: &mut TestClient,
    o: &Spec,
    expect: &mut std::collections::BTreeMap<&'static str, i64>,
) -> Result<()> {
    filled(dma, o.0, o.1, o.2, o.3, o.4).await?;
    let signed = if o.2 == Side::Buy { o.3 as i64 } else { -(o.3 as i64) };
    *expect.entry(o.0).or_default() += signed;
    Ok(())
}

/// Reports missed while position is down are read back from reply's FIX log at its start; the
/// ones reply skips behind its breaker right after the restart are read back while position runs
/// (a copy that shows the gap waits for them, the rest come with the next pass). In the end every
/// fill is booked once, positions are the sum of the orders, kunlun-data holds the figures of
/// `/admin/pnl`, and the FIFO matches of the revision each track's symbol row names
/// (`position_pnl.fifo_rev`) add up to its realized PnL.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missed_reports_are_read_back_from_the_fix_log() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let mut expect = std::collections::BTreeMap::<&'static str, i64>::new();
        let mut fills = 0u64;
        // Buys and sells that open, add, close, and flip.
        let orders: Vec<Spec> = (0..12u32)
            .map(|i| {
                let side = if i % 3 == 2 { Side::Sell } else { Side::Buy };
                if i % 2 == 0 {
                    ("EURUSD", Some(Market::Fx), side, 3_000 + u64::from(i) * 500, px(108_300 + i64::from(i) * 7, 5))
                } else {
                    ("600519", None, side, 100 + u64::from(i % 4) * 100, px(170_000 + i64::from(i) * 50, 2))
                }
            })
            .collect();
        place(&mut dma, &orders[0], &mut expect).await?;
        fills += 1;
        wait_fills(&cluster, fills).await?;

        // Position down: the reports reach only reply's FIX log.
        cluster.kill(Svc::Position);
        for o in &orders[1..8] {
            place(&mut dma, o, &mut expect).await?;
            fills += 1;
        }
        cluster.start_svc(Svc::Position).await?;
        wait_fills(&cluster, fills).await?;
        let m = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/metrics").await?.1;
        ensure!(metric(&m, "reconcile_recovered_total") >= 14, "seven orders (acknowledgment and fill each) read back at startup: {m}");

        // Right after the restart reply's breaker is still open for a moment: copies skipped then
        // are read back while position runs.
        for o in &orders[8..] {
            place(&mut dma, o, &mut expect).await?;
            fills += 1;
        }
        wait_fills(&cluster, fills).await?;
        for (symbol, qty) in &expect {
            let rows = cluster.position_pnl("symbol", &format!("account={ACCOUNT}&symbol={symbol}")).await?;
            let got = rows.first().and_then(|r| r.get("qty")).and_then(Value::as_i64);
            ensure!(got == Some(*qty), "{symbol}: position {got:?}, orders {qty}: {rows:?}");
        }
        let status = cluster.position_get("/admin/reconcile").await?;
        ensure!(status["enabled"] == true && status["passes"].as_u64().unwrap_or(0) >= 1, "{status}");
        let m = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/metrics").await?.1;
        ensure!(metric(&m, "fixlog_unrecoverable_total") == 0, "{m}");
        ensure!(metric(&m, "rollup_mismatch_total") == 0 && metric(&m, "invariant_violations_total") == 0, "{m}");

        // The database: every fill once, the figures of /admin/pnl, and per track the matches of
        // the revision its symbol row names add up to the track's realized PnL.
        wait_count(&cluster, "position_fill", "every fill", |n| n == fills as i64).await?;
        wait_db_matches_admin(&cluster).await?;
        for symbol in expect.keys() {
            let row = cluster.position_pnl("symbol", &format!("account={ACCOUNT}&symbol={symbol}")).await?;
            let row = row.first().context("symbol row")?;
            let (realized, fifo_rev) = (amt(row, "realized")?, row["fifo_rev"].as_i64().context("fifo_rev")?);
            let sql = format!(
                "SELECT p.fifo_rev, CAST(m.realized AS CHAR) AS realized FROM position_pnl p LEFT JOIN position_fifo_match m \
                 ON m.trading_day = p.trading_day AND m.market = p.market AND m.full_account = p.full_account AND m.symbol = p.symbol \
                 AND m.trade_class = p.trade_class AND m.rev = p.fifo_rev WHERE p.level = 3 AND p.symbol = '{symbol}' AND p.full_account = '{ACCOUNT}'"
            );
            let deadline = tokio::time::Instant::now() + T;
            loop {
                let rows = cluster.data_rows(&sql).await?;
                let stored_rev = rows.first().and_then(|r| r["fifo_rev"].as_i64());
                let sum: Amount = rows
                    .iter()
                    .filter(|r| !r["realized"].is_null())
                    .map(|r| amt(r, "realized"))
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .sum();
                if stored_rev == Some(fifo_rev) && sum == realized {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    bail!("{symbol}: stored revision {stored_rev:?} (admin {fifo_rev}), its matches add up to {sum}, the track realized {realized}");
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        Ok(())
    }.await;
    finish(cluster, result);
}

/// The figures of an admin row.
fn admin_figures(row: &Value) -> Result<PnlAmounts> {
    Ok(PnlAmounts {
        carry: amt(row, "carry")?,
        trading: amt(row, "trading")?,
        day_pnl: amt(row, "day_pnl")?,
        fee: amt(row, "fee")?,
        tax: amt(row, "tax")?,
        day_net: amt(row, "day_net")?,
        realized: amt(row, "realized")?,
        unrealized: amt(row, "unrealized")?,
        market_value: amt(row, "market_value")?,
        cum_realized: amt(row, "cum_realized")?,
        cum_fee: amt(row, "cum_fee")?,
        cum_tax: amt(row, "cum_tax")?,
    })
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// Positions, account PnL, and order PnL asked through the gateway with the SDK (query kinds
/// 5–7, which dispatch routes to position) carry exactly the figures of `/admin/positions`,
/// `/admin/pnl`, and `/admin/orders`; the queries clients used before keep working; while
/// position is down the answers carry status 6003 and account's queries are unaffected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sdk_queries_through_the_gateway_match_the_admin_figures() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions {
        gateway: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let ids = trade(&mut dma).await?;
        wait_fills(&cluster, 5).await?;
        let web = cluster.internet_client().await.context("SDK login")?;
        let sdk = web.sdk().context("an SDK client")?.clone();

        // Positions: one per symbol, as /admin/positions shows them.
        let r = sdk.query(QueryKind::Positions).await?;
        ensure!(r.is_ok() && r.positions.len() == 2, "{r:?}");
        let admin = cluster
            .position_get(&format!("/admin/positions?account={ACCOUNT}"))
            .await?;
        let want = admin["positions"].as_array().context("positions")?;
        ensure!(want.len() == r.positions.len(), "{admin}");
        for (p, w) in r.positions.iter().zip(want) {
            ensure!(
                Some(p.symbol.as_str()) == w["symbol"].as_str() && Some(p.ccy.as_str()) == w["ccy"].as_str(),
                "{p:?} vs {w}"
            );
            ensure!(
                (Some(p.qty), Some(p.q_open), Some(u64::from(p.lots)))
                    == (w["qty"].as_i64(), w["q_open"].as_i64(), w["lots"].as_u64()),
                "{p:?} vs {w}"
            );
            ensure!(
                p.cost == amt(w, "cost")? && Some(u64::from(p.fifo_rev)) == w["fifo_rev"].as_u64(),
                "{p:?} vs {w}"
            );
            ensure!(
                p.avg_cost.map(|x| x.to_string()) == text(&w["avg_cost"])
                    && p.avg_px.map(|x| x.to_string()) == text(&w["avg_px"]),
                "{p:?} vs {w}"
            );
            ensure!(
                p.mark.map(|x| x.to_string()) == text(&w["mark"])
                    && Some(p.mark_kind.as_str()) == w["mark_kind"].as_str(),
                "{p:?} vs {w}"
            );
            ensure!(p.figures == admin_figures(w)?, "{}: {:?} vs {w}", p.symbol, p.figures);
        }
        let eur = r.positions.iter().find(|p| p.symbol == "EURUSD").context("EURUSD")?;
        ensure!(eur.qty == 30_000, "{eur:?}");

        // Account PnL: one row per market and currency, the hand-computed figures.
        let r = sdk.query(QueryKind::AccountPnl).await?;
        ensure!(r.is_ok() && r.pnl.len() == 2, "{r:?}");
        let want = cluster.position_pnl("account", &format!("account={ACCOUNT}")).await?;
        for t in &r.pnl {
            let w = row_of(&want, t.market.as_str())?;
            ensure!(
                Some(t.ccy.as_str()) == w["ccy"].as_str() && t.figures == admin_figures(w)?,
                "{t:?} vs {w}"
            );
            let five = [
                t.figures.day_pnl,
                t.figures.fee,
                t.figures.day_net,
                t.figures.realized,
                t.figures.unrealized,
            ];
            let expected = if t.market == Market::Fx { FX } else { CNA };
            ensure!(five == expected.map(a), "{}: {five:?}", t.market.as_str());
        }

        // Order PnL: the carry row and the orders of the day, as the order level of /admin/pnl.
        let r = sdk.query(QueryKind::OrderPnls(0)).await?;
        ensure!(r.is_ok(), "{r:?}");
        let want = cluster.position_pnl("order", &format!("account={ACCOUNT}")).await?;
        ensure!(want.len() == r.order_pnls.len(), "{:?} vs {want:?}", r.order_pnls);
        for (o, w) in r.order_pnls.iter().zip(&want) {
            ensure!(o.figures == admin_figures(w)?, "{o:?} vs {w}");
            ensure!(o.is_carry_row() == (w["row"] == "carry"), "{o:?} vs {w}");
            if !o.is_carry_row() {
                ensure!(
                    Some(o.order_id) == w["order_id"].as_u64() && Some(o.open_qty) == w["open_qty"].as_i64(),
                    "{o:?} vs {w}"
                );
            }
        }
        let orders = cluster
            .position_get(&format!("/admin/orders?account={ACCOUNT}"))
            .await?;
        let mut admin_ids: Vec<u64> = orders["orders"]
            .as_array()
            .context("orders")?
            .iter()
            .filter_map(|o| o["order_id"].as_u64())
            .collect();
        let mut sdk_ids: Vec<u64> = r
            .order_pnls
            .iter()
            .filter(|o| !o.is_carry_row())
            .map(|o| o.order_id)
            .collect();
        admin_ids.sort_unstable();
        sdk_ids.sort_unstable();
        let mut placed = ids.clone();
        placed.sort_unstable();
        ensure!(
            sdk_ids == admin_ids && sdk_ids == placed,
            "orders {sdk_ids:?}, admin {admin_ids:?}, placed {placed:?}"
        );
        let one = sdk.query(QueryKind::OrderPnls(ids[2])).await?;
        ensure!(
            one.is_ok() && one.order_pnls.len() == 1 && one.order_pnls[0].order_id == ids[2],
            "{one:?}"
        );
        let sale = &one.order_pnls[0];
        ensure!(
            sale.figures.realized == a("-65.21"),
            "the sale realizes the FX loss: {sale:?}"
        );
        let missing = sdk.query(QueryKind::OrderPnls(u64::MAX)).await?;
        ensure!(missing.status == 5006 && missing.order_pnls.is_empty(), "{missing:?}");

        // The query kinds clients used before work as they did.
        let r = sdk.query(QueryKind::Orders).await?;
        ensure!(
            r.is_ok() && ids.iter().all(|id| r.orders.iter().any(|o| o.order_id == *id)),
            "{r:?}"
        );
        // Every placed order is filled, so each snapshot carries its average fill price.
        for o in r.orders.iter().filter(|o| ids.contains(&o.order_id)) {
            ensure!(
                o.ord_status == OrdStatus::Filled && o.avg_px.is_some_and(|p| p.is_positive()),
                "{o:?}"
            );
        }
        let r = sdk.query(QueryKind::RepliesSinceSeq(0)).await?;
        ensure!(r.is_ok() && r.replies.len() >= 10, "{} replies", r.replies.len());

        // Position down: a clear status at once; account's queries are not affected.
        cluster.kill(Svc::Position);
        let r = sdk.query(QueryKind::AccountPnl).await?;
        ensure!(r.status == 6003 && r.pnl.is_empty(), "{r:?}");
        let r = sdk.query(QueryKind::Orders).await?;
        ensure!(r.is_ok() && !r.orders.is_empty(), "{r:?}");
        cluster.start_svc(Svc::Position).await?;
        wait_until_async("position queries answered again", T, || {
            let c = sdk.clone();
            async move { matches!(c.query(QueryKind::AccountPnl).await, Ok(r) if r.is_ok() && r.pnl.len() == 2) }
        })
        .await?;
        Ok(())
    }
    .await;
    finish(cluster, result);
}

const FIGURE_COLUMNS: [&str; 11] = [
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

/// The drawdown amounts of a node besides `dd_since_day`, named alike in `/admin/pnl` and
/// `position_pnl`.
const DRAWDOWN_COLUMNS: [&str; 6] = [
    "dd_base",
    "dd_peak",
    "mdd",
    "mdd_capital",
    "ended_mdd",
    "ended_round_pnl",
];

/// The day summary columns of `position_pnl`: the market value of every row, and on total, fund,
/// and account rows the cash, the day's fills matched and added up, and the session.
const DAY_SUMMARY_COLUMNS: [&str; 6] = [
    "market_value",
    "cash_transfers",
    "cash_flows",
    "cash",
    "intraday_realized",
    "intraday_unrealized",
];

/// A node's market value, its cash (`transfers`, `flows`, `cash`), its matched fills (`realized`,
/// `unrealized`, `partial`), and its session; `None` where the row has none.
type Summary = (
    Option<Amount>,
    Option<[Amount; 3]>,
    Option<(Amount, Amount, bool)>,
    Option<bool>,
);

/// A node's figures, its drawdown start day, its drawdown amounts (`None` when absent), and its
/// day summary.
type Node = (Vec<Amount>, Option<u64>, Vec<Option<Amount>>, Summary);

/// (level, node_key, ccy) → node.
type Nodes = std::collections::BTreeMap<(u64, String, String), Node>;

/// The amount `field` of a row; `None` when null or absent.
fn opt_amt(r: &Value, field: &str) -> Result<Option<Amount>> {
    if r[field].is_null() {
        Ok(None)
    } else {
        amt(r, field).map(Some)
    }
}

/// The figures and the drawdown of a row of `/admin/pnl` or `position_pnl`, with its day summary.
fn node_of(r: &Value, summary: Summary) -> Result<Node> {
    let figures = FIGURE_COLUMNS.iter().map(|f| amt(r, f)).collect::<Result<Vec<_>>>()?;
    let drawdown = DRAWDOWN_COLUMNS
        .iter()
        .map(|f| opt_amt(r, f))
        .collect::<Result<Vec<_>>>()?;
    Ok((figures, r["dd_since_day"].as_u64(), drawdown, summary))
}

/// The day summary of a row of `/admin/pnl`: `market_value`, and the objects `cash` and
/// `intraday_sum` and the flag `session` of the total, fund, and account rows.
fn admin_summary(r: &Value) -> Result<Summary> {
    let cash = match &r["cash"] {
        Value::Null => None,
        c => Some([amt(c, "transfers")?, amt(c, "flows")?, amt(c, "cash")?]),
    };
    let intraday = match &r["intraday_sum"] {
        Value::Null => None,
        i => Some((
            amt(i, "realized")?,
            amt(i, "unrealized")?,
            i["partial"].as_bool().with_context(|| format!("partial in {i}"))?,
        )),
    };
    Ok((opt_amt(r, "market_value")?, cash, intraday, r["session"].as_bool()))
}

/// The day summary of a `position_pnl` row: its columns of [`DAY_SUMMARY_COLUMNS`],
/// `intraday_partial`, and `session_open`.
fn db_summary(r: &Value) -> Result<Summary> {
    let cash = match opt_amt(r, "cash")? {
        None => None,
        Some(cash) => Some([amt(r, "cash_transfers")?, amt(r, "cash_flows")?, cash]),
    };
    let intraday = match opt_amt(r, "intraday_realized")? {
        None => None,
        Some(realized) => Some((
            realized,
            amt(r, "intraday_unrealized")?,
            r["intraday_partial"]
                .as_i64()
                .with_context(|| format!("intraday_partial in {r}"))?
                != 0,
        )),
    };
    Ok((
        opt_amt(r, "market_value")?,
        cash,
        intraday,
        r["session_open"].as_i64().map(|s| s != 0),
    ))
}

fn level_code(name: &str) -> u64 {
    ["total", "fund", "account", "symbol", "order"]
        .iter()
        .position(|l| *l == name)
        .expect("level") as u64
}

/// The rows of `/admin/pnl` at every level.
async fn admin_nodes(cluster: &Cluster) -> Result<Nodes> {
    let mut out = Nodes::new();
    for level in ["total", "fund", "account", "symbol", "order"] {
        for r in cluster.position_pnl(level, "").await? {
            let key = (
                level_code(level),
                r["node_key"].as_str().context("node_key")?.to_string(),
                r["ccy"].as_str().context("ccy")?.to_string(),
            );
            out.insert(key, node_of(&r, admin_summary(&r)?)?);
        }
    }
    Ok(out)
}

/// The latest figures, drawdowns, and day summaries kunlun-data stored in `position_pnl` for the
/// current trading days.
async fn db_nodes(cluster: &Cluster) -> Result<Nodes> {
    let cols: Vec<String> = FIGURE_COLUMNS
        .iter()
        .chain(DRAWDOWN_COLUMNS.iter())
        .chain(DAY_SUMMARY_COLUMNS.iter())
        .map(|c| format!("CAST({c} AS CHAR) AS {c}"))
        .collect();
    let sql = format!(
        "SELECT level, node_key, ccy, is_final, dd_since_day, intraday_partial, session_open, {} FROM position_pnl",
        cols.join(", ")
    );
    let mut out = Nodes::new();
    for r in cluster.data_rows(&sql).await? {
        ensure!(r["is_final"] == 0, "no final figures before the end of the day: {r}");
        let key = (
            r["level"].as_u64().context("level")?,
            r["node_key"].as_str().context("node_key")?.to_string(),
            r["ccy"].as_str().context("ccy")?.to_string(),
        );
        out.insert(key, node_of(&r, db_summary(&r)?)?);
    }
    Ok(out)
}

/// Wait until kunlun-data holds exactly the figures, drawdowns, and day summaries `/admin/pnl`
/// shows, at every level.
async fn wait_db_matches_admin(cluster: &Cluster) -> Result<usize> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let admin = admin_nodes(cluster).await?;
        let db = db_nodes(cluster).await;
        if let Ok(db) = &db {
            if *db == admin {
                return Ok(admin.len());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("position_pnl never matched /admin/pnl:\nadmin {admin:?}\ndb    {db:?}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_count(cluster: &Cluster, table: &str, what: &str, done: impl Fn(i64) -> bool) -> Result<i64> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let n = cluster.data_count(table).await;
        if let Ok(n) = n {
            if done(n) {
                return Ok(n);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("{table}: never {what} (last {n:?})");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Every fill (one row per ExecID) and FIFO match reaches kunlun-data, `position_pnl` holds the
/// figures and drawdowns of `/admin/pnl` at all five levels, history samples and marks are
/// stored; with kunlun-data stopped position keeps booking, and once it is back the database
/// catches up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_record_reaches_the_database_and_catches_up_after_data_restarts() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        trade(&mut dma).await?;
        wait_fills(&cluster, 5).await?;
        wait_count(&cluster, "position_fill", "five fills", |n| n == 5).await?;
        // The EURUSD sale closes two lots, the 600519 sale one.
        wait_count(&cluster, "position_fifo_match", "three matches", |n| n == 3).await?;
        let exec_ids = cluster.data_rows("SELECT COUNT(DISTINCT exec_id) AS n FROM position_fill").await?;
        ensure!(exec_ids[0]["n"] == 5, "one row per ExecID: {exec_ids:?}");
        let nodes = wait_db_matches_admin(&cluster).await?;
        // Two totals and two funds, accounts, and symbols (one per market), two carry rows,
        // five orders.
        ensure!(nodes == 15, "{nodes} nodes");
        check_levels(&cluster).await?;
        let fee: Vec<Value> = cluster.data_rows("SELECT CAST(fee AS CHAR) AS fee, CAST(tax AS CHAR) AS tax, ch_source FROM position_fill WHERE symbol = '600519' ORDER BY id").await?;
        ensure!(fee.len() == 2 && amt(&fee[0], "fee")? == a("340") && amt(&fee[1], "fee")? == a("171"), "fees: {fee:?}");
        ensure!(fee.iter().all(|f| f["ch_source"] == "config" && f["tax"] == "0"), "{fee:?}");
        let marks = cluster.data_rows("SELECT symbol, CAST(mark AS CHAR) AS mark, kind FROM position_mark ORDER BY symbol").await?;
        ensure!(marks.len() == 2, "{marks:?}");
        ensure!(amt(&marks[0], "mark")? == a("1710") && amt(&marks[1], "mark")? == a("1.085") && marks.iter().all(|m| m["kind"] == 1), "last trades: {marks:?}");
        wait_count(&cluster, "position_pnl_history", "history samples", |n| n > 0).await?;

        // kunlun-data goes away: orders still fill and position still books them.
        cluster.kill(Svc::Data);
        filled(&mut dma, "EURUSD", Some(Market::Fx), Side::Buy, 10_000, px(108_500, 5)).await?;
        filled(&mut dma, "600519", None, Side::Buy, 100, px(171_000, 2)).await?;
        wait_fills(&cluster, 7).await?;
        let (status, _) = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/ready").await?;
        ensure!(status == 200, "position stays ready while kunlun-data is down");
        ensure!(cluster.data_count("position_fill").await? == 5, "nothing reaches the database while kunlun-data is down");

        // Back on the same database: the fills and the latest figures catch up.
        cluster.start_svc(Svc::Data).await?;
        wait_count(&cluster, "position_fill", "seven fills", |n| n == 7).await?;
        let nodes = wait_db_matches_admin(&cluster).await?;
        ensure!(nodes == 17, "two more orders: {nodes} nodes");
        let distinct = cluster.data_rows("SELECT COUNT(DISTINCT exec_id) AS n FROM position_fill").await?;
        ensure!(distinct[0]["n"] == 7, "every ExecID once: {distinct:?}");
        let export = cluster.position_get("/admin/export").await?;
        ensure!(!export["cursor"]["fills"].is_null(), "the cursor is written: {export}");
        Ok(())
    }.await;
    finish(cluster, result);
}

/// The poll list of `/admin/quote/watchlist`: (symbol, sources, unknown).
async fn poll_list(cluster: &Cluster) -> Result<Vec<(String, Vec<String>, bool)>> {
    let w = cluster.position_get("/admin/quote/watchlist").await?;
    let rows = w.get("symbols").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(rows
        .iter()
        .map(|r| {
            let sources = r["sources"]
                .as_array()
                .map(|s| s.iter().filter_map(Value::as_str).map(String::from).collect())
                .unwrap_or_default();
            (
                r["symbol"].as_str().unwrap_or_default().to_string(),
                sources,
                r["unknown"] == true,
            )
        })
        .collect())
}

/// The 600519 symbol row of `/admin/pnl`.
async fn moutai(cluster: &Cluster) -> Result<Value> {
    let rows = cluster
        .position_pnl("symbol", &format!("account={ACCOUNT}&symbol=600519"))
        .await?;
    rows.into_iter().next().context("no 600519 row")
}

/// Wait until the 600519 row of `/admin/pnl` has `unrealized` with a mark from `kind`.
async fn wait_admin(cluster: &Cluster, unrealized: &str, kind: &str) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let row = moutai(cluster).await?;
        if amt(&row, "unrealized")? == a(unrealized) && row.get("mark_kind").and_then(Value::as_str) == Some(kind) {
            return Ok(row);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("600519 never reached unrealized {unrealized} with a {kind} mark: {row}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Wait until kunlun-data holds the 600519 symbol node with `unrealized` and mark source `kind`
/// (a `MarkKind` code), and the `position_mark` row of 600519 with `mark` and `kind`; returns how
/// long it took.
async fn wait_db(cluster: &Cluster, unrealized: &str, mark: &str, kind: i64) -> Result<Duration> {
    let began = tokio::time::Instant::now();
    loop {
        let pnl = cluster.data_rows("SELECT CAST(unrealized AS CHAR) AS unrealized, mark_kind FROM position_pnl WHERE level = 3 AND symbol = '600519'").await;
        let marks = cluster
            .data_rows("SELECT CAST(mark AS CHAR) AS mark, kind FROM position_mark WHERE symbol = '600519'")
            .await;
        if let (Ok(pnl), Ok(marks)) = (&pnl, &marks) {
            let node = pnl.len() == 1 && amt(&pnl[0], "unrealized")? == a(unrealized) && pnl[0]["mark_kind"] == kind;
            let row = marks.len() == 1 && amt(&marks[0], "mark")? == a(mark) && marks[0]["kind"] == kind;
            if node && row {
                return Ok(began.elapsed());
            }
        }
        if began.elapsed() >= T {
            bail!(
                "the database never showed 600519 at {mark} (unrealized {unrealized}, kind {kind}): {pnl:?} {marks:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn metric(text: &str, name: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_position_{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

fn quote_file(last: &str) -> String {
    format!("[[quote]]\nmarket = \"cna\"\nsymbol = \"600519\"\nlast = \"{last}\"\n")
}

/// With quotes from a file: the poll list follows the positions; a price written to the file
/// moves `/admin/pnl` and reaches `position_pnl` and `position_mark` in the database within one
/// poll plus the flush interval (and some slack for the machine); when the file goes away the
/// mark falls back to the last trade once the quote is stale, fills are booked as before, and a
/// symbol closed out leaves the poll list after the linger time.
///
/// 600519: buy 200 @ 1700.00 (fee 340): cost 340,340. At 1720.00 unrealized 3,660; at 1730.00
/// 5,660; at the last trade 1700.00 −340. Sold 200 @ 1700.00 (fee 340): realized −680.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quotes_from_a_file_move_the_marks_and_reach_the_database() {
    let _serial = serial().await;
    let cluster = Cluster::start(ClusterOptions {
        position_quotes: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        filled(&mut dma, "600519", None, Side::Buy, 200, px(170_000, 2)).await?;
        filled(&mut dma, "EURUSD", Some(Market::Fx), Side::Buy, 100_000, px(108_345, 5)).await?;
        wait_fills(&cluster, 2).await?;
        let row = wait_admin(&cluster, "-340", "last_trade").await?;
        ensure!(row.get("mark").and_then(Value::as_str) == Some("1700.00"), "{row}");

        // Both positions are on the poll list; the empty quotes file knows neither.
        wait_until_async("both symbols polled and unknown", T, || {
            let c = &cluster;
            async move {
                poll_list(c).await.is_ok_and(|l| {
                    l.len() == 2
                        && l.iter()
                            .all(|(_, sources, unknown)| *unknown && sources.iter().any(|s| s == "held"))
                })
            }
        })
        .await?;

        // A price in the file: /admin/pnl, then the database.
        cluster.write_position_quotes(&quote_file("1720.00"))?;
        let began = tokio::time::Instant::now();
        let row = wait_admin(&cluster, "3660", "quote").await?;
        ensure!(
            row.get("mark").and_then(Value::as_str) == Some("1720.00") && amt(&row, "day_net")? == a("3660"),
            "{row}"
        );
        let to_db = wait_db(&cluster, "3660", "1720", 5).await?;
        let total = began.elapsed();
        // One poll (200 ms) plus the flush interval (200 ms) and kunlun-data's writer (50 ms),
        // with slack for a loaded machine.
        ensure!(
            total < Duration::from_secs(5),
            "the quote reached the database after {total:?} ({to_db:?} after /admin/pnl)"
        );
        wait_db_matches_admin(&cluster).await?;
        let marks = cluster.position_get("/admin/marks").await?;
        ensure!(
            marks["quote"]["source"] == "file" && marks["quote"]["enabled"] == true,
            "{marks}"
        );
        let list = poll_list(&cluster).await?;
        ensure!(list.iter().any(|(s, _, unknown)| s == "600519" && !unknown), "{list:?}");
        ensure!(list.iter().any(|(s, _, unknown)| s == "EURUSD" && *unknown), "{list:?}");

        cluster.write_position_quotes(&quote_file("1730.00"))?;
        wait_admin(&cluster, "5660", "quote").await?;
        wait_db(&cluster, "5660", "1730", 5).await?;

        // The source goes away: once the quote is stale (1.5 s) the last trade is the mark again,
        // in /admin/pnl and in the database.
        std::fs::remove_file(cluster.position_quotes_path())?;
        wait_admin(&cluster, "-340", "last_trade").await?;
        wait_db(&cluster, "-340", "1700", 1).await?;
        let marks = cluster.position_get("/admin/marks").await?;
        let m = marks["marks"]
            .as_array()
            .and_then(|ms| ms.iter().find(|m| m["symbol"] == "600519"))
            .cloned()
            .context("600519 mark")?;
        ensure!(m["quote"]["stale"] == true && m["quote"]["price"] == "1730.00", "{m}");

        // Fills go on: the position is closed out; once the linger time has passed, 600519 leaves
        // the poll list while EURUSD stays.
        filled(&mut dma, "600519", None, Side::Sell, 200, px(170_000, 2)).await?;
        wait_fills(&cluster, 3).await?;
        let row = moutai(&cluster).await?;
        ensure!(
            row.get("qty").and_then(Value::as_i64) == Some(0) && amt(&row, "realized")? == a("-680"),
            "{row}"
        );
        wait_until_async("600519 leaves the poll list", T, || {
            let c = &cluster;
            async move {
                poll_list(c)
                    .await
                    .is_ok_and(|l| l.len() == 1 && l[0].0 == "EURUSD" && l[0].1 == ["held"])
            }
        })
        .await?;

        let metrics = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/metrics")
            .await?
            .1;
        ensure!(metric(&metrics, "quote_failures_total") > 0, "{metrics}");
        ensure!(metric(&metrics, "quote_stale_total") >= 1, "{metrics}");
        ensure!(metrics.contains("kunlun_position_rollup_mismatch_total 0"), "{metrics}");
        wait_db_matches_admin(&cluster).await?;
        Ok(())
    }
    .await;
    finish(cluster, result);
}
