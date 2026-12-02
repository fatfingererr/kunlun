//! Clients' trading targets end to end: an SDK client sets the target of an A-share through the
//! gateway, dispatch forwards the change to kunlun-position over K15, and position answers it from
//! its target book, measures the target against the day's fills, keeps it across a restart, and
//! exports every change to kunlun-data (`position_target_event`).
//!
//! position keeps targets (`[targets] enabled = true`) and, with
//! [`ClusterOptions::position_all_day_cna`], every day is an A-share trading day without sessions,
//! so a target set at any time belongs to the Shanghai date, the day its fills are booked on. The
//! scenarios that read the target day skip themselves within 30 minutes of the Shanghai midnight,
//! where the date may change between a change and its check.
//!
//! 1. A target of 3,000,000.00 is set on version 0 (rev 1, today); two buys and a sale fill; the
//!    targets query carries the day's totals and the completion `(bought − sold) ÷ target`; the
//!    cash query equals position's `/admin/funding`.
//! 2. A second connection changes the target on a stale version (5013 with the current row), then
//!    on the current one (rev 2); the same change sent again is a replay (rev 2).
//! 3. After position is killed and started again, the targets query shows the same row and the
//!    version goes on from there (rev 3).
//! 4. Set, set (with a note) and clear reach kunlun-data, one row per version with the session,
//!    request and previous target of each change; after a restart of position nothing is stored
//!    twice and the next change is version 4.
//! 5. An off-hours order one connection sends waits in account's queue; another connection of the
//!    account receives no status for it but sees it, pending, in its `Query Orders` answer.
//! 6. With `[targets] enabled = false`, a target change and the targets query answer 4004 while
//!    the cash query is answered as before.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use chrono::{Datelike, Timelike, Utc};
use kunlun_client::{Client, QueryKind, QueryResult, TargetRequest, TargetSnapshot, TargetSource};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{Amount, CashSnapshot};
use kunlun_common::wire::client::Downstream;
use kunlun_e2e::cluster::{http_get, ACCOUNT};
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, QueueOptions, Svc, TestClient};
use serde_json::Value;

const T: Duration = Duration::from_secs(30);
/// The A-share every target of these scenarios is about.
const SYMBOL: &str = "600519";
/// 3,000,000.00 yuan, in fen.
const AMOUNT_1: u64 = 300_000_000;
/// 2,000,000.00 yuan, in fen.
const AMOUNT_2: u64 = 200_000_000;
/// Note of the second target of a key.
const NOTE: &str = "分三天建仓";
/// A Wednesday evening in Shanghai: outside the A-share direct interval.
const WEDNESDAY_EVENING: &str = "2026-11-04T20:00:00+08:00";
/// `text` of the status of an order queued for Thursday's release.
const QUEUED_TEXT: &str = "queued release_at=2026-11-05T09:29:00+08:00 day=20261105";

fn px(mantissa: i64, scale: u8) -> Price {
    Price::new(mantissa, scale).expect("price")
}

fn a(s: &str) -> Amount {
    s.parse().expect("amount")
}

/// `fen` as an amount in yuan.
fn yuan(fen: u64) -> Amount {
    Amount::from_scaled(i128::from(fen), 2).expect("amount")
}

fn amt(row: &Value, field: &str) -> Result<Amount> {
    let s = row
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("{field} missing in {row}"))?;
    s.parse().map_err(|e| anyhow::anyhow!("{field} = {s:?}: {e}"))
}

/// An amount column that may be NULL.
fn opt_amt(row: &Value, field: &str) -> Result<Option<Amount>> {
    if row[field].is_null() {
        Ok(None)
    } else {
        amt(row, field).map(Some)
    }
}

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

/// Whether the Shanghai wall clock (UTC+8) is within 30 minutes of its midnight.
fn near_shanghai_midnight() -> bool {
    let local = (Utc::now() + chrono::Duration::hours(8)).time();
    (local.hour() == 23 && local.minute() >= 30) || (local.hour() == 0 && local.minute() < 30)
}

/// Whether scenario `name` skips itself near the Shanghai midnight (and says so).
fn skipped(name: &str) -> bool {
    let skip = near_shanghai_midnight();
    if skip {
        eprintln!(
            "target_flows: {name} skipped within 30 minutes of the Shanghai midnight (the target day would change)"
        );
    }
    skip
}

/// The Shanghai date (UTC+8) as `YYYYMMDD`.
fn shanghai_today() -> u32 {
    let d = (Utc::now() + chrono::Duration::hours(8)).date_naive();
    (d.year() as u32) * 10_000 + d.month() * 100 + d.day()
}

/// Cluster with the gateway, targets on, and the target day always the Shanghai date.
fn options() -> ClusterOptions {
    ClusterOptions {
        gateway: true,
        position_all_day_cna: true,
        ..ClusterOptions::default()
    }
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec()
        .is_some_and(|er| er.exec_type == et && er.client_order_id == cl)
}

/// Submit a limit order of [`SYMBOL`] and await its complete fill.
async fn filled(client: &mut TestClient, side: Side, qty: u64, price: Price) -> Result<()> {
    let client_ref = client.new_limit(SYMBOL, Some(Market::CnA), side, qty, price);
    let cl = client.clordid_of(client_ref, T).await?;
    client
        .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
        .await?;
    client
        .wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
    Ok(())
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

/// The SDK client behind an Internet login.
fn sdk(c: &TestClient) -> Result<Client> {
    Ok(c.sdk().context("an SDK client")?.clone())
}

/// Ask `kind` until position answers it with status 0 (dispatch's link to position may still be
/// connecting, or position restarting).
async fn answered(sdk: &Client, kind: QueryKind) -> Result<QueryResult> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let r = sdk.query(kind).await;
        match r {
            Ok(r) if r.is_ok() => {
                return Ok(r);
            }
            other if tokio::time::Instant::now() >= deadline => bail!("{kind:?} was never answered: {other:?}"),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The targets of the account (query kind 8), once position answers.
async fn targets(sdk: &Client) -> Result<Vec<TargetSnapshot>> {
    Ok(answered(sdk, QueryKind::Targets).await?.targets)
}

/// A buy target of `fen` for [`SYMBOL`] on version `base_rev`.
fn buy(fen: u64, base_rev: u32) -> TargetRequest {
    TargetRequest::set(Market::CnA, SYMBOL, Side::Buy, fen, base_rev)
}

/// The one row of an applied (or replayed) change.
fn applied<'r>(r: &'r QueryResult, what: &str) -> Result<&'r TargetSnapshot> {
    ensure!(
        r.kind == QueryKind::Targets && r.status == 0 && r.parts == 1 && r.targets.len() == 1,
        "{what}: {r:?}"
    );
    let row = &r.targets[0];
    ensure!(
        row.market == Market::CnA && row.symbol == SYMBOL && row.ccy.as_str() == "CNY",
        "{what}: {row:?}"
    );
    Ok(row)
}

/// Completion of a target in basis points, rounded half away from zero: the traded amount signed
/// by the target's side (bought − sold for a buy target) over the target amount.
fn progress_bp(t: &TargetSnapshot) -> Option<i128> {
    let side = t.side?;
    if !t.amount.is_positive() {
        return None;
    }
    let traded = match side {
        Side::Buy => t.day_buy_amt - t.day_sell_amt,
        Side::Sell => t.day_sell_amt - t.day_buy_amt,
    };
    let num = traded.0.checked_mul(10_000)?;
    let (q, r) = (num / t.amount.0, num % t.amount.0);
    Some(if 2 * r.abs() >= t.amount.0 { q + num.signum() } else { q })
}

/// Value of the counter or gauge `kunlun_position_{name}` (0 when absent).
async fn metric(cluster: &Cluster, name: &str) -> Result<u64> {
    let text = http_get(cluster.ports.position_admin, "/metrics").await?.1;
    Ok(text
        .lines()
        .find_map(|l| l.strip_prefix(&format!("kunlun_position_{name} ")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0))
}

/// The CNY row of the cash query equals the CNY row of position's `/admin/funding`; returns it.
async fn cash_matches_funding(cluster: &Cluster, sdk: &Client) -> Result<CashSnapshot> {
    let r = answered(sdk, QueryKind::AccountCash).await?;
    ensure!(
        r.kind == QueryKind::AccountCash && r.cash.len() == 1,
        "one currency: {r:?}"
    );
    let cash = r.cash[0].clone();
    let funding = cluster
        .position_get(&format!("/admin/funding?account={ACCOUNT}"))
        .await?;
    let rows = funding["cash"]
        .as_array()
        .with_context(|| format!("cash rows: {funding}"))?;
    let w = rows
        .iter()
        .find(|r| r["ccy"] == "CNY")
        .with_context(|| format!("no CNY row: {funding}"))?;
    ensure!(cash.ccy.as_str() == "CNY", "{cash:?}");
    let got = [
        cash.transfers,
        cash.flows,
        cash.cash,
        cash.orders,
        cash.margin,
        cash.recallable,
    ];
    let want = [
        amt(w, "transfers")?,
        amt(w, "flows")?,
        amt(w, "cash")?,
        amt(w, "orders")?,
        amt(w, "margin")?,
        amt(w, "recallable")?,
    ];
    ensure!(got == want, "kind 9 {cash:?} vs /admin/funding {w}");
    Ok(cash)
}

/// Set a target, query it, fill two buys and a sale, and measure the target against them.
///
/// Fills: buy 100 @ 1700.00 and 200 @ 1705.00 (511,000 bought), sell 100 @ 1710.00 (171,000
/// sold): 340,000 of the 3,000,000.00 target, 11.33 %. With the default fee of 0.1% on both sides
/// the cash is −170,170 − 341,341 + 170,829 = −340,682.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_target_query_trade_and_complete() {
    let _serial = serial().await;
    if skipped("set_target_query_trade_and_complete") {
        return;
    }
    let cluster = Cluster::start(options()).await.expect("start cluster");
    let result = async {
        let mut web = cluster.internet_client().await.context("SDK login")?;
        let sdk = sdk(&web)?;
        let today = shanghai_today();
        ensure!(targets(&sdk).await?.is_empty(), "no position and no target yet");
        let admin = cluster
            .position_get(&format!("/admin/targets?account={ACCOUNT}"))
            .await?;
        ensure!(
            admin["enabled"] == true
                && admin["target_day"]["cna"] == today
                && admin["calendar"]["origin"] == "weekdays",
            "{admin}"
        );

        // Buy 3,000,000.00 on version 0: version 1, today's target.
        let r = sdk.set_target(buy(AMOUNT_1, 0)).await?;
        let row = applied(&r, "the first target")?.clone();
        ensure!(
            row.rev == 1 && row.side == Some(Side::Buy) && row.amount == yuan(AMOUNT_1) && row.trading_day == today,
            "{row:?}"
        );
        ensure!(
            row.source == TargetSource::Client
                && row.set_session_id == web.session_id
                && row.set_us > 0
                && row.note.is_empty(),
            "{row:?}"
        );
        ensure!(row.prev_side.is_none() && row.prev_amount == Amount::ZERO, "{row:?}");
        ensure!(
            (row.day_buy_qty, row.day_sell_qty) == (0, 0) && progress_bp(&row) == Some(0),
            "nothing traded yet: {row:?}"
        );
        let rows = targets(&sdk).await?;
        ensure!(
            rows == [row.clone()],
            "the targets query shows the row the change answered: {rows:?}"
        );

        // Two buys and a sale fill.
        filled(&mut web, Side::Buy, 100, px(170_000, 2)).await?;
        filled(&mut web, Side::Buy, 200, px(170_500, 2)).await?;
        filled(&mut web, Side::Sell, 100, px(171_000, 2)).await?;
        wait_fills(&cluster, 3).await?;

        let rows = targets(&sdk).await?;
        ensure!(rows.len() == 1, "{rows:?}");
        let t = &rows[0];
        ensure!(
            t.rev == 1 && t.side == Some(Side::Buy) && t.amount == yuan(AMOUNT_1) && t.set_us == row.set_us,
            "the target is unchanged: {t:?}"
        );
        ensure!(
            t.trading_day == today && t.legs_day == today,
            "today's target, today's totals: {t:?}"
        );
        ensure!(
            (t.day_buy_qty, t.day_buy_amt, t.day_sell_qty, t.day_sell_amt) == (300, a("511000"), 100, a("171000")),
            "the day's totals: {t:?}"
        );
        ensure!(
            progress_bp(t) == Some(1_133),
            "(511,000 − 171,000) ÷ 3,000,000 is 11.33 %: {:?}",
            progress_bp(t)
        );

        // The cash query answers what position's own view shows.
        let cash = cash_matches_funding(&cluster, &sdk).await?;
        ensure!(
            cash.cash == a("-340682") && cash.flows == a("-340682") && cash.transfers == Amount::ZERO,
            "{cash:?}"
        );
        ensure!(
            metric(&cluster, "target_writes_total").await? == 1 && metric(&cluster, "targets_active").await? == 1,
            "one change, one active target"
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Two connections of one account change the same target: the one on a stale version is refused
/// with the current row, the one on the current version applies, and its resend is a replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflict_and_replay() {
    let _serial = serial().await;
    if skipped("conflict_and_replay") {
        return;
    }
    let cluster = Cluster::start(options()).await.expect("start cluster");
    let result = async {
        let first = cluster.internet_client().await.context("first SDK login")?;
        let second = cluster.internet_client().await.context("second SDK login")?;
        ensure!(first.session_id != second.session_id, "two sessions");
        let (sa, sb) = (sdk(&first)?, sdk(&second)?);
        ensure!(
            targets(&sb).await?.is_empty(),
            "the second connection reads no row: its version is 0"
        );

        let r = sa.set_target(buy(AMOUNT_1, 0)).await?;
        let one = applied(&r, "the first connection's target")?.clone();
        ensure!(one.rev == 1 && one.set_session_id == first.session_id, "{one:?}");

        // The second connection, still on version 0: refused with the current row.
        let stale = sb.set_target(buy(AMOUNT_2, 0)).await?;
        ensure!(
            stale.status == 5013 && stale.parts == 1 && stale.targets.len() == 1,
            "stale version: {stale:?}"
        );
        ensure!(stale.targets[0] == one, "5013 carries the current target: {stale:?}");

        // Again on the version that answer carried: applied as version 2.
        let change = buy(AMOUNT_2, stale.targets[0].rev);
        let r = sb.set_target(change.clone()).await?;
        let two = applied(&r, "the second connection's target")?.clone();
        ensure!(
            two.rev == 2 && two.amount == yuan(AMOUNT_2) && two.side == Some(Side::Buy),
            "{two:?}"
        );
        ensure!(
            two.set_session_id == second.session_id
                && two.prev_side == Some(Side::Buy)
                && two.prev_amount == yuan(AMOUNT_1),
            "{two:?}"
        );

        // The same change sent again (same version, same content): a replay, still version 2.
        let again = sb.set_target(change).await?;
        let replayed = applied(&again, "the resent change")?;
        ensure!(
            again.request_id != r.request_id && *replayed == two,
            "the replay answers the applied row: {again:?}"
        );

        // The first connection's change sent again is no longer the last one: refused.
        let late = sa.set_target(buy(AMOUNT_1, 0)).await?;
        ensure!(
            late.status == 5013 && late.targets.len() == 1 && late.targets[0] == two,
            "{late:?}"
        );
        let rows = targets(&sa).await?;
        ensure!(rows == [two.clone()], "{rows:?}");

        let counts = (
            metric(&cluster, "target_writes_total").await?,
            metric(&cluster, "target_conflicts_total").await?,
            metric(&cluster, "target_replays_total").await?,
            metric(&cluster, "targets_active").await?,
        );
        ensure!(counts == (2, 2, 1, 1), "writes, conflicts, replays, active: {counts:?}");
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Targets are kept across a restart of position (WAL and snapshot): the same row, and versions
/// go on from where they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn targets_survive_a_position_restart() {
    let _serial = serial().await;
    if skipped("targets_survive_a_position_restart") {
        return;
    }
    let mut cluster = Cluster::start(options()).await.expect("start cluster");
    let result = async {
        let web = cluster.internet_client().await.context("SDK login")?;
        let sdk = sdk(&web)?;
        ensure!(targets(&sdk).await?.is_empty(), "no target yet");
        applied(&sdk.set_target(buy(AMOUNT_1, 0)).await?, "version 1")?;
        let r = sdk.set_target(buy(AMOUNT_2, 1).with_note(NOTE)).await?;
        let two = applied(&r, "version 2")?.clone();
        ensure!(two.rev == 2 && two.note == NOTE, "{two:?}");
        let before = targets(&sdk).await?;
        ensure!(before == [two.clone()], "{before:?}");

        cluster.kill(Svc::Position);
        cluster.start_svc(Svc::Position).await?;
        let after = targets(&sdk).await?;
        ensure!(
            after == before,
            "the target after the restart:\nbefore {before:?}\nafter  {after:?}"
        );

        // The next change is version 3: the version was not reset.
        let r = sdk
            .set_target(TargetRequest::set(Market::CnA, SYMBOL, Side::Sell, AMOUNT_1, two.rev))
            .await?;
        let three = applied(&r, "version 3")?;
        ensure!(
            three.rev == 3
                && three.side == Some(Side::Sell)
                && three.prev_side == Some(Side::Buy)
                && three.prev_amount == yuan(AMOUNT_2),
            "{three:?}"
        );
        ensure!(three.note.is_empty(), "a change without a note clears it: {three:?}");
        let admin = cluster
            .position_get(&format!("/admin/targets?account={ACCOUNT}"))
            .await?;
        let key = &admin["keys"][0];
        ensure!(
            admin["active"] == 1 && key["symbol"] == SYMBOL && key["rev"] == 3 && key["in_force"] == true,
            "{admin}"
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Columns of `position_target_event` the scenario checks, one row per version.
const EVENT_SQL: &str = "SELECT full_account, fund, market, symbol, ccy, rev, revision, base_rev, trading_day, action, side, \
     CAST(amount AS CHAR) AS amount, prev_side, CAST(prev_amount AS CHAR) AS prev_amount, source, session_id, request_id, note, \
     day_buy_qty, CAST(day_buy_amt AS CHAR) AS day_buy_amt, day_sell_qty, ts_us FROM position_target_event ORDER BY rev, revision";

/// Wait until `position_target_event` holds `n` rows; return them in version order.
async fn wait_events(cluster: &Cluster, n: usize) -> Result<Vec<Value>> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster.data_rows(EVENT_SQL).await;
        if let Ok(rows) = &rows {
            if rows.len() == n {
                return Ok(rows.clone());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("position_target_event never held {n} rows: {rows:?}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Every change of a target (set, set with a note, clear) becomes one `position_target_event` row
/// with the session and request that made it and the target it replaced; a restart of position
/// stores nothing twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_change_reaches_the_database() {
    let _serial = serial().await;
    if skipped("every_change_reaches_the_database") {
        return;
    }
    let mut cluster = Cluster::start(options()).await.expect("start cluster");
    let result = async {
        let first = cluster.internet_client().await.context("first SDK login")?;
        let second = cluster.internet_client().await.context("second SDK login")?;
        let (sa, sb) = (sdk(&first)?, sdk(&second)?);
        ensure!(targets(&sa).await?.is_empty(), "no target yet");
        let today = shanghai_today();

        let r1 = sa.set_target(buy(AMOUNT_1, 0)).await?;
        applied(&r1, "set by the first connection")?;
        let r2 = sb.set_target(buy(AMOUNT_2, 1).with_note(NOTE)).await?;
        applied(&r2, "set by the second connection")?;
        let r3 = sa.set_target(TargetRequest::clear(Market::CnA, SYMBOL, 2)).await?;
        let cleared = applied(&r3, "clear by the first connection")?;
        ensure!(
            cleared.rev == 3 && cleared.side.is_none() && cleared.amount == Amount::ZERO,
            "{cleared:?}"
        );
        ensure!(
            cleared.prev_side == Some(Side::Buy)
                && cleared.prev_amount == yuan(AMOUNT_2)
                && cleared.set_session_id == first.session_id,
            "{cleared:?}"
        );
        ensure!(targets(&sa).await?.is_empty(), "no position and no target: no row");

        // (rev, action, session, request, side, amount, prev_side, prev_amount, note)
        type Want = (
            u64,
            &'static str,
            u64,
            u32,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<&'static str>,
        );
        let want: [Want; 3] = [
            (
                1,
                "set",
                first.session_id,
                r1.request_id,
                Some(1),
                Some(AMOUNT_1),
                None,
                None,
                None,
            ),
            (
                2,
                "set",
                second.session_id,
                r2.request_id,
                Some(1),
                Some(AMOUNT_2),
                Some(1),
                Some(AMOUNT_1),
                Some(NOTE),
            ),
            (
                3,
                "clear",
                first.session_id,
                r3.request_id,
                None,
                None,
                Some(1),
                Some(AMOUNT_2),
                None,
            ),
        ];
        let rows = wait_events(&cluster, 3).await?;
        let mut last_ts = 0;
        for (row, w) in rows.iter().zip(want) {
            let (rev, action, session, request, side, amount, prev_side, prev_amount, note) = w;
            ensure!(
                row["full_account"] == ACCOUNT
                    && row["fund"] == "A001"
                    && row["market"] == 2
                    && row["symbol"] == SYMBOL
                    && row["ccy"] == "CNY",
                "{row}"
            );
            ensure!(
                row["rev"].as_u64() == Some(rev) && row["revision"] == 0 && row["base_rev"].as_u64() == Some(rev - 1),
                "version {rev}: {row}"
            );
            ensure!(
                row["action"] == action
                    && row["source"] == "client"
                    && row["trading_day"].as_u64() == Some(u64::from(today)),
                "version {rev}: {row}"
            );
            ensure!(
                row["session_id"].as_u64() == Some(session) && row["request_id"].as_u64() == Some(u64::from(request)),
                "version {rev}: {row}"
            );
            ensure!(
                row["side"].as_u64() == side && opt_amt(row, "amount")? == amount.map(yuan),
                "version {rev}: {row}"
            );
            ensure!(
                row["prev_side"].as_u64() == prev_side && opt_amt(row, "prev_amount")? == prev_amount.map(yuan),
                "version {rev}: {row}"
            );
            ensure!(row["note"].as_str() == note, "version {rev}: {row}");
            ensure!(
                row["day_buy_qty"].is_null() && row["day_buy_amt"].is_null() && row["day_sell_qty"].is_null(),
                "no day totals on a client change: {row}"
            );
            let ts = row["ts_us"].as_i64().context("ts_us")?;
            ensure!(ts >= last_ts && ts > 0, "version {rev}: {row}");
            last_ts = ts;
        }

        // A restart of position stores nothing twice; the next change is version 4 (on version 0:
        // the targets query shows no row for the symbol).
        cluster.kill(Svc::Position);
        cluster.start_svc(Svc::Position).await?;
        ensure!(targets(&sa).await?.is_empty(), "still no row after the restart");
        ensure!(
            cluster.data_count("position_target_event").await? == 3,
            "nothing stored twice"
        );
        let r4 = sb.set_target(buy(AMOUNT_1, 0)).await?;
        let four = applied(&r4, "the change after the restart")?;
        ensure!(four.rev == 4 && four.prev_side.is_none(), "{four:?}");
        let rows = wait_events(&cluster, 4).await?;
        let versions: Vec<(Option<u64>, Option<&str>)> =
            rows.iter().map(|r| (r["rev"].as_u64(), r["action"].as_str())).collect();
        ensure!(
            versions
                == [
                    (Some(1), Some("set")),
                    (Some(2), Some("set")),
                    (Some(3), Some("clear")),
                    (Some(4), Some("set"))
                ],
            "{versions:?}"
        );
        ensure!(
            rows[3]["session_id"].as_u64() == Some(second.session_id)
                && rows[3]["request_id"].as_u64() == Some(u64::from(r4.request_id)),
            "{}",
            rows[3]
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// An off-hours order of one connection waits in account's queue: only that connection gets its
/// `'A'` status, and another connection of the account sees the order, pending, in the answer to
/// its `Query Orders`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_order_of_another_connection_is_seen_by_query_orders() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        offhours_queue: Some(QueueOptions::cna(WEDNESDAY_EVENING)),
        ..options()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let mut sender = cluster.internet_client().await.context("sending SDK login")?;
        let other = cluster.internet_client().await.context("other SDK login")?;
        ensure!(sender.session_id != other.session_id, "two sessions");

        let r = sender.new_limit(SYMBOL, Some(Market::CnA), Side::Buy, 100, px(168_800, 2));
        let queued = sender
            .wait_status(r, T, |s| s.ord_status == OrdStatus::PendingNew)
            .await?;
        ensure!(
            queued.reject_code == 0 && queued.text == QUEUED_TEXT,
            "queued status: {queued:?}"
        );
        let id = queued.order_id;

        let orders = sdk(&other)?.query(QueryKind::Orders).await?;
        ensure!(orders.is_ok(), "{orders:?}");
        let o = orders
            .orders
            .iter()
            .find(|o| o.order_id == id)
            .with_context(|| format!("order {id} missing: {orders:?}"))?;
        ensure!(
            o.ord_status == OrdStatus::PendingNew
                && o.symbol == SYMBOL
                && o.side == Side::Buy
                && (o.qty, o.cum_qty) == (100, 0),
            "{o:?}"
        );
        ensure!(
            o.client_order_id == queued.client_order_id && o.price == px(168_800, 2),
            "{o:?}"
        );

        // Nothing else tells the other connection about the order, and nothing reached order.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let told: Vec<Downstream> = other
            .messages()
            .into_iter()
            .filter(|m| match m {
                Downstream::OrderStatus(s) => s.order_id == id,
                Downstream::ExecReport(_) => true,
                _ => false,
            })
            .collect();
        ensure!(told.is_empty(), "the other connection received {told:?}");
        ensure!(sender.execs().is_empty(), "nothing reaches order before the release");
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// With `[targets] enabled = false` a target change and the targets query answer 4004; the cash
/// query is answered as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabled_targets_answer_4004() {
    let _serial = serial().await;
    let cluster = Cluster::start(ClusterOptions {
        position_targets: false,
        ..options()
    })
    .await
    .expect("start cluster");
    let result = async {
        let mut web = cluster.internet_client().await.context("SDK login")?;
        let sdk = sdk(&web)?;
        let empty = answered(&sdk, QueryKind::AccountCash).await?;
        ensure!(empty.cash.is_empty(), "no cash before any fill: {empty:?}");

        let r = sdk.set_target(buy(AMOUNT_1, 0)).await?;
        ensure!(
            r.kind == QueryKind::Targets && r.status == 4004 && r.parts == 1 && r.targets.is_empty(),
            "{r:?}"
        );
        let q = sdk.query(QueryKind::Targets).await?;
        ensure!(q.status == 4004 && q.targets.is_empty(), "{q:?}");
        let admin = cluster
            .position_get(&format!("/admin/targets?account={ACCOUNT}"))
            .await?;
        ensure!(admin["enabled"] == false && admin["active"] == 0, "{admin}");

        // Buy 100 @ 1700.00 (fee 170): the cash query is answered as before.
        filled(&mut web, Side::Buy, 100, px(170_000, 2)).await?;
        wait_fills(&cluster, 1).await?;
        let cash = cash_matches_funding(&cluster, &sdk).await?;
        ensure!(cash.cash == a("-170170"), "{cash:?}");
        ensure!(metric(&cluster, "target_writes_total").await? == 0, "nothing written");
        Ok(())
    }
    .await;
    finish(cluster, result);
}
