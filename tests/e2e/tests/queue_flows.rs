//! Off-hours queue end to end: account's queue reads its time from a clock file the test moves,
//! every other service keeps the system clock (order accepts and fills A shares at any time with
//! its instant engine). A-share day limit orders sent while the queue clock reads a Wednesday
//! evening in Shanghai wait in account, one of them is canceled in the queue, account restarts
//! with the other still waiting, and at Thursday 09:29 the release sends it through the risk
//! shard to order: both sessions of the account see it accepted and filled.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use kunlun_client::{QueryKind, QueueRefusal, QueueStatus, QueuedInfo};
use kunlun_common::clordid::{decode, ClOrdIdKey, ClOrdIdKind};
use kunlun_common::engine::{ExecType, OrdStatus, OrdType, Side, TimeInForce};
use kunlun_common::market::{Market, Price};
use kunlun_common::wire::client::{Downstream, NewOrder, OrderStatus, Upstream};
use kunlun_e2e::cluster::{find_order, StoredAudit, ACCOUNT, TEST_CLORDID_KEY};
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, QueueOptions, Svc, TestClient};
use serde_json::Value;

const T: Duration = Duration::from_secs(30);

/// A Wednesday evening in Shanghai: outside the A-share direct interval.
const WEDNESDAY_EVENING: &str = "2026-11-04T20:00:00+08:00";
/// The release of Thursday's A-share window (09:30 open, 60 s lead).
const THURSDAY_RELEASE: &str = "2026-11-05T09:29:00+08:00";
/// Trading day of Thursday's window, and the ClOrdID day of the orders queued for it.
const THURSDAY: u32 = 20_261_105;
/// `text` of the status of an order queued for Thursday's release.
const QUEUED_TEXT: &str = "queued release_at=2026-11-05T09:29:00+08:00 day=20261105";
/// `client_ref` of the IOC order sent by hand over DMA, apart from the client's own counter.
const IOC_REF: u32 = 900;

fn px(mantissa: i64, scale: u8) -> Price {
    Price::new(mantissa, scale).expect("price")
}

fn key() -> ClOrdIdKey {
    ClOrdIdKey::from_hex(TEST_CLORDID_KEY).expect("ClOrdID key")
}

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec()
        .is_some_and(|er| er.exec_type == et && er.client_order_id == cl)
}

fn json_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Every OrderStatus of `order_id` the client received.
fn statuses_of(client: &TestClient, order_id: u64) -> Vec<OrderStatus> {
    client
        .messages()
        .into_iter()
        .filter_map(|m| match m {
            Downstream::OrderStatus(s) if s.order_id == order_id => Some(s),
            _ => None,
        })
        .collect()
}

/// Wait for an OrderStatus of `order_id` with `status`, whichever request it answers.
async fn order_status(client: &TestClient, order_id: u64, status: OrdStatus) -> Result<OrderStatus> {
    client
        .wait_for(&format!("OrderStatus {status:?} of order {order_id}"), T, |c| {
            statuses_of(c, order_id).into_iter().find(|s| s.ord_status == status)
        })
        .await
}

/// Wait until account's summary satisfies `pred`; return it.
async fn wait_summary(c: &Cluster, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let summary = c.account_query("type=summary").await;
        let late = tokio::time::Instant::now() >= deadline;
        match summary {
            Ok(v) if pred(&v) => {
                return Ok(v);
            }
            Ok(v) if late => bail!("account summary did not reach {what}: {v}"),
            Err(e) if late => {
                return Err(e);
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait for order `cl` in account's list to satisfy a condition.
async fn wait_account_order(c: &Cluster, cl: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let orders = c.account_orders(ACCOUNT).await?;
        match find_order(&orders, cl) {
            Some(o) if pred(o) => {
                return Ok(o.clone());
            }
            Some(o) if tokio::time::Instant::now() >= deadline => bail!("account order {cl} did not reach {what}: {o}"),
            None if tokio::time::Instant::now() >= deadline => bail!("account could not find order {cl}"),
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Whether kunlun-data holds an account audit row of `kind` for `order_id` whose detail satisfies `pred`.
fn has_audit(rows: &[StoredAudit], kind: &str, order_id: Option<u64>, pred: impl Fn(&Value) -> bool) -> bool {
    rows.iter().any(|r| {
        r.service == "account"
            && r.kind == kind
            && order_id.is_none_or(|id| r.order_id == i64::try_from(id).ok())
            && pred(r.detail.as_ref().unwrap_or(&Value::Null))
    })
}

/// Wait until the audit rows stored by kunlun-data satisfy `pred`.
async fn wait_audit(c: &Cluster, what: &str, pred: impl Fn(&[StoredAudit]) -> bool) -> Result<()> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = c.data_audit_events().await?;
        if pred(&rows) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            let kinds: Vec<(&str, Option<i64>)> = rows.iter().map(|r| (r.kind.as_str(), r.order_id)).collect();
            bail!("kunlun-data did not store {what}: {kinds:?}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Queue, cancel in the queue, restart account, release, accept, fill, and query.
///
/// 1. With the queue clock on Wednesday 20:00, a day limit order through the gateway is queued:
///    its session gets `OrderStatus 'A'` with Thursday's release and day and a ClOrdID of
///    Thursday's permutation; order receives nothing. An IOC order is refused with `5009`.
/// 2. A second order, from the DMA session, is canceled in the queue: both sessions get `'4'`
///    with `client_ref` 0. Queries, `type=queue`, and the audit rows in kunlun-data show the
///    queue; `/admin/queue/release` is refused with 409 outside the direct interval.
/// 3. account is killed and started again: the store brings the waiting order back and the
///    sessions are announced again.
/// 4. The queue clock moves to Thursday 09:29: the release sends the order through risk to
///    order. Both sessions get `'0'` `accepted` with `client_ref` 0 and a ClOrdID of the current
///    service trading day, then the order's 150=0 and 150=F; the summary keeps the release.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn off_hours_orders_wait_in_account_and_go_to_order_at_the_release() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        offhours_queue: Some(QueueOptions::cna(WEDNESDAY_EVENING)),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let mut web = cluster.internet_client().await.context("login through gateway")?;
        let mut dma = cluster.dma_client().await.context("DMA login")?;

        // The queue clock reads Wednesday evening: A shares queue for Thursday 09:29.
        let summary = cluster.account_query("type=summary").await?;
        let q = &summary["offhours_queue"];
        ensure!(
            q["enabled"] == true && json_str(q, "clock").starts_with("file:"),
            "queue summary: {q}"
        );
        let cna = &q["markets"]["cna"];
        ensure!(
            cna["state"] == "queueing"
                && cna["next_release"] == THURSDAY_RELEASE
                && cna["next_release_day"] == THURSDAY,
            "cna queue: {cna}"
        );

        // 1. A day limit order through the gateway waits in account.
        let a_ref = web.new_limit("600519", Some(Market::CnA), Side::Buy, 100, px(168_800, 2));
        let queued = web
            .wait_status(a_ref, T, |s| s.ord_status == OrdStatus::PendingNew)
            .await?;
        ensure!(
            queued.reject_code == 0 && queued.text == QUEUED_TEXT,
            "queued status: {queued:?}"
        );
        let info = QueuedInfo::parse(&queued).context("the SDK reads the queued text")?;
        ensure!(
            info.release_at.to_rfc3339() == THURSDAY_RELEASE && info.day == THURSDAY && !info.replaced,
            "{info:?}"
        );
        ensure!(
            QueueStatus::parse(&queued) == Some(QueueStatus::Queued(info)),
            "{queued:?}"
        );
        let a = queued.order_id;
        ensure!(
            decode(&key(), &queued.client_order_id, THURSDAY) == Some((ClOrdIdKind::New, a)),
            "ClOrdID of the release day: {queued:?}"
        );

        // An IOC order is not queued.
        dma.send_dma_message(Upstream::NewOrder(NewOrder {
            full_account: dma.account,
            client_ref: IOC_REF,
            market: Some(Market::CnA),
            symbol: "600519".to_string(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Ioc,
            price: px(168_800, 2),
            qty: 100,
        }));
        let ioc = dma
            .wait_status(IOC_REF, T, |s| s.ord_status == OrdStatus::Rejected)
            .await?;
        ensure!(
            ioc.reject_code == 5009
                && QueueRefusal::parse(ioc.reject_code, &ioc.text) == Some(QueueRefusal::NotQueueable),
            "IOC refusal: {ioc:?}"
        );

        // 2. A second order, from the DMA session, ends in the queue: every session of the
        //    account sees the cancel, addressed to no request.
        let b_ref = dma.new_limit("000001", Some(Market::CnA), Side::Buy, 100, px(1_234, 2));
        let b = dma
            .wait_status(b_ref, T, |s| s.ord_status == OrdStatus::PendingNew)
            .await?
            .order_id;
        dma.cancel(b);
        for c in [&dma, &web] {
            let s = order_status(c, b, OrdStatus::Canceled).await?;
            ensure!(
                s.client_ref == 0 && QueueStatus::parse(&s) == Some(QueueStatus::CanceledInQueue),
                "cancel in the queue: {s:?}"
            );
        }

        // The account's order query shows the waiting order as 'A' and the canceled one as '4'.
        let r = web.sdk().context("SDK client")?.query(QueryKind::Orders).await?;
        let snapshot = |id: u64| r.orders.iter().find(|o| o.order_id == id).map(|o| o.ord_status);
        ensure!(
            r.is_ok() && snapshot(a) == Some(OrdStatus::PendingNew) && snapshot(b) == Some(OrdStatus::Canceled),
            "{r:?}"
        );

        // One entry waits for Thursday 09:29; the release cannot be started outside the direct interval.
        let list = cluster.account_query("type=queue&market=cna").await?;
        let entry = &list["entries"][0];
        ensure!(
            list["count"] == 1
                && entry["order_id"] == a
                && entry["state"] == "queued"
                && entry["release_at"] == THURSDAY_RELEASE,
            "queue: {list}"
        );
        let (status, body) = cluster.account_post("/admin/queue/release?market=cna").await?;
        ensure!(status == 409, "release outside the direct interval: {status} {body}");
        let summary = cluster.account_query("type=summary").await?;
        let counters = &summary["counters"];
        let counts = (
            counters["queue_accepted"].as_u64(),
            counters["queue_canceled"].as_u64(),
            counters["queue_type_rejected"].as_u64(),
        );
        ensure!(counts == (Some(2), Some(1), Some(1)), "counters: {counters}");
        ensure!(
            web.execs().is_empty() && dma.execs().is_empty(),
            "nothing reaches order before the release"
        );
        wait_audit(&cluster, "the queued orders and the cancel", |rows| {
            has_audit(rows, "order_queued", Some(a), |_| true)
                && has_audit(rows, "order_queued", Some(b), |_| true)
                && has_audit(rows, "order_queue_canceled", Some(b), |_| true)
        })
        .await?;

        // 3. account restarts while the order waits. The store brings it back, dispatch announces
        //    both sessions again, and K5 reconnects.
        cluster.restart(Svc::Account).await?;
        wait_summary(&cluster, "both sessions and the order link", |s| {
            s["dispatch_connected"] == true && s["order_link_up"] == true && s["sessions"].as_u64().unwrap_or(0) >= 2
        })
        .await?;
        let list = cluster.account_query("type=queue").await?;
        ensure!(
            list["count"] == 1 && list["entries"][0]["order_id"] == a && list["entries"][0]["state"] == "queued",
            "queue after the restart: {list}"
        );
        wait_account_order(&cluster, &queued.client_order_id, "PendingNew", |o| {
            json_str(o, "ord_status") == "PendingNew"
        })
        .await?;

        // 4. Thursday 09:29: the release sends the order through risk to order.
        cluster.set_queue_clock(THURSDAY_RELEASE)?;
        let (status, body) = cluster.account_post("/admin/queue/release?market=cna").await?;
        ensure!(
            status == 200 && body["market"] == "cna" && body["day"] == THURSDAY,
            "release inside the direct interval: {status} {body}"
        );
        let day = u32::try_from(
            cluster.account_query("type=summary").await?["service_day"]
                .as_u64()
                .unwrap_or(0),
        )?;
        let mut accepted = Vec::new();
        for c in [&web, &dma] {
            let s = order_status(c, a, OrdStatus::New).await?;
            ensure!(
                s.client_ref == 0 && s.text == "accepted",
                "acceptance at the release: {s:?}"
            );
            // The ClOrdID belongs to the service trading day of the release; it is assigned
            // again when that is not the day the order was queued for.
            ensure!(
                decode(&key(), &s.client_order_id, day) == Some((ClOrdIdKind::New, a)),
                "ClOrdID of day {day}: {s:?}"
            );
            ensure!(
                (s.client_order_id == queued.client_order_id) == (day == THURSDAY),
                "ClOrdID {} queued as {}",
                s.client_order_id,
                queued.client_order_id
            );
            accepted.push(s.client_order_id);
        }
        ensure!(
            accepted[0] == accepted[1],
            "both sessions see one ClOrdID: {accepted:?}"
        );
        let cl = accepted[0].clone();
        for c in [&web, &dma] {
            let new = c
                .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
                .await?;
            ensure!(new.exec().is_some_and(|er| er.order_id == a), "37: {}", new.fix);
            let fill = c
                .wait_exec(&format!("{cl} 150=F"), T, |e| is_exec(e, &cl, ExecType::Trade))
                .await?;
            let er = fill.exec().context("fill report")?;
            ensure!(
                er.ord_status == OrdStatus::Filled && (er.order_qty, er.cum_qty, er.leaves_qty) == (100, 100, 0),
                "{}",
                fill.fix
            );
        }
        // The queued status answered only the session that sent the order.
        ensure!(
            statuses_of(&dma, a)
                .iter()
                .all(|s| s.ord_status != OrdStatus::PendingNew),
            "DMA statuses: {:?}",
            statuses_of(&dma, a)
        );

        // account shows the order filled, the queue empty, and the release kept in the summary.
        wait_account_order(&cluster, &cl, "Filled", |o| json_str(o, "ord_status") == "Filled").await?;
        let r = web.sdk().context("SDK client")?.query(QueryKind::Order(a)).await?;
        ensure!(
            r.is_ok()
                && r.orders.len() == 1
                && r.orders[0].ord_status == OrdStatus::Filled
                && r.orders[0].client_order_id == cl,
            "{r:?}"
        );
        let summary = wait_summary(&cluster, "the release done", |s| {
            !s["offhours_queue"]["markets"]["cna"]["last_release"].is_null()
        })
        .await?;
        let cna = &summary["offhours_queue"]["markets"]["cna"];
        let last = &cna["last_release"];
        ensure!(
            cna["state"] == "direct"
                && cna["depth"] == 0
                && last["released"] == 1
                && last["rejected"] == 0
                && last["day"] == THURSDAY,
            "cna queue: {cna}"
        );
        ensure!(
            summary["counters"]["queue_released"] == 1,
            "counters: {}",
            summary["counters"]
        );
        ensure!(
            cluster.account_query("type=queue").await?["count"] == 0,
            "the queue is empty"
        );
        wait_audit(&cluster, "the release", |rows| {
            has_audit(rows, "order_accepted", Some(a), |d| d["stage"] == "release")
                && has_audit(rows, "queue_release", None, |d| {
                    d["market"] == "cna" && d["released"] == 1
                })
        })
        .await?;
        Ok(())
    }
    .await;
    finish(cluster, result);
}
