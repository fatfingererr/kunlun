//! End-to-end scenarios start real system, account, dispatch, reply, and order binaries (plus
//! gateway when needed), submit orders through the client protocol, and check reports and account state.
//!
//! Each test has its own cluster, temporary directory, and dynamic ports. Tests run sequentially;
//! failures retain the directory and include service-log locations in the panic message.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use chrono::{Timelike, Utc};
use kunlun_common::clordid::{kind_of, ClOrdIdKind};
use kunlun_common::engine::{CxlRejResponseTo, ExecType, OrdStatus, Side};
use kunlun_common::fix_protocol::dialect::DecodedReport;
use kunlun_common::market::{Market, Price};
use kunlun_common::wire::client::NotificationKind;
use kunlun_e2e::cluster::{find_order, system_markets, wait_until_async, ACCOUNT};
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

fn json_u64(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(u64::MAX)
}

fn json_str<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Find a numeric field recursively in JSON.
fn find_number(v: &Value, key: &str) -> Option<u64> {
    match v {
        Value::Object(m) => m
            .get(key)
            .and_then(Value::as_u64)
            .or_else(|| m.values().find_map(|x| find_number(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_number(x, key)),
        _ => None,
    }
}

/// Wait for order `cl` in account's list to satisfy a condition.
async fn wait_account_order(c: &Cluster, cl: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let orders = c.account_orders(ACCOUNT).await?;
        if let Some(o) = find_order(&orders, cl) {
            if pred(o) {
                return Ok(o.clone());
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("account order {cl} did not reach {what}: {o}");
            }
        } else if tokio::time::Instant::now() >= deadline {
            bail!("account could not find order {cl}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Report counts by order_id in account's report cache.
async fn replies_per_order(c: &Cluster) -> Result<BTreeMap<u64, usize>> {
    let mut out = BTreeMap::new();
    for r in c.account_replies(ACCOUNT).await? {
        *out.entry(json_u64(&r, "order_id")).or_insert(0) += 1;
    }
    Ok(out)
}

/// Submit an FX limit buy and await its FIX fill; return the `client_ref`, the server-assigned
/// ClOrdID, and the new-order and fill reports.
async fn fx_buy_filled(client: &mut TestClient, qty: u64) -> Result<(u32, String, ExecView, ExecView)> {
    let client_ref = client.new_limit("EURUSD", Some(Market::Fx), Side::Buy, qty, px(108_345, 5));
    let cl = client.clordid_of(client_ref, T).await?;
    let new = client
        .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
        .await?;
    let fill = client
        .wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
    Ok((client_ref, cl, new, fill))
}

/// Scenarios 1, 3, 4, and 5: DMA order flow, unknown market, Internet order through gateway,
/// and report fanout to DMA and Internet sessions for one account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dma_internet_unknown_market_and_fanout() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let mut web = cluster.internet_client().await.context("login through gateway")?;

        // 1. DMA FX limit buy receives OrderStatus New, FIX New, and Fill. The ClOrdID is the
        //    server's: 12 characters with the N prefix, the same in the status and in tag 11.
        let (client_ref, cl, new, fill) = fx_buy_filled(&mut dma, 100_000).await?;
        let st = dma
            .wait_status(client_ref, T, |s| s.ord_status == OrdStatus::New)
            .await?;
        ensure!(
            st.reject_code == 0,
            "New acknowledgment should have no rejection code: {st:?}"
        );
        let order_id = new.exec().unwrap().order_id;
        ensure!(
            st.order_id == order_id,
            "OrderStatus differs from FIX 37: {} vs {order_id}",
            st.order_id
        );
        ensure!(
            cl.len() == 12 && kind_of(&cl) == Some(ClOrdIdKind::New),
            "server ClOrdID: {cl}"
        );
        ensure!(
            st.client_order_id == cl && new.cl_ord_id() == cl && fill.cl_ord_id() == cl,
            "tag 11 must be the server ClOrdID: {}",
            fill.fix
        );
        for e in [&new, &fill] {
            ensure!(
                e.full_account.to_string() == ACCOUNT,
                "frame header account: {}",
                e.full_account
            );
            ensure!(e.v.full_account.to_string() == ACCOUNT, "invalid 57/1: {}", e.fix);
            ensure!(
                e.fix.contains("|57=A001|") && e.fix.contains("|1=0000001|"),
                "57/1：{}",
                e.fix
            );
            ensure!(
                e.v.sender_comp_id == "KUNLUN-FX" && e.v.target_comp_id == "KUNLUN-ORD",
                "49/56：{}",
                e.fix
            );
        }
        ensure!(
            fill.reply_seq == new.reply_seq + 1,
            "reply_seq must increase: {} -> {}",
            new.reply_seq,
            fill.reply_seq
        );
        let er = fill.exec().unwrap();
        ensure!(
            (er.order_qty, er.cum_qty, er.leaves_qty) == (100_000, 100_000, 0),
            "38/14/151：{}",
            fill.fix
        );

        // Account state shows a fill and one of each report.
        wait_account_order(&cluster, &cl, "Filled", |o| {
            json_str(o, "ord_status") == "Filled" && json_u64(o, "cum_qty") == 100_000
        })
        .await?;

        // 5. The Internet session for the same account receives the DMA fill with the same reply_seq.
        let web_fill = web
            .wait_exec("Internet session receives DMA order fill", T, |e| {
                is_exec(e, &cl, ExecType::Trade)
            })
            .await?;
        ensure!(
            web_fill.reply_seq == fill.reply_seq,
            "both sessions must have the same reply_seq"
        );

        // 4. An Internet order through gateway TLS also reaches the DMA session.
        let web_ref = web.new_limit("USDJPY", Some(Market::Fx), Side::Sell, 50_000, px(150_123, 3));
        let web_cl = web.clordid_of(web_ref, T).await?;
        ensure!(web_cl != cl, "ClOrdIDs are unique: {web_cl}");
        let web_own = web
            .wait_exec("Internet order fills", T, |e| is_exec(e, &web_cl, ExecType::Trade))
            .await?;
        let dma_copy = dma
            .wait_exec("DMA session receives Internet order fill", T, |e| {
                is_exec(e, &web_cl, ExecType::Trade)
            })
            .await?;
        ensure!(web_own.reply_seq == dma_copy.reply_seq, "fanout reply_seq must match");
        ensure!(
            web_own.v.dedup_key == dma_copy.v.dedup_key,
            "fanout (49,56,34) must match"
        );
        wait_account_order(&cluster, &web_cl, "Filled", |o| json_str(o, "ord_status") == "Filled").await?;

        // Account applies each report once: two reports per order (New and Fill), without duplicates.
        let per_order = replies_per_order(&cluster).await?;
        ensure!(
            per_order.get(&order_id) == Some(&2),
            "account report counts: {per_order:?}"
        );
        ensure!(
            per_order.get(&web_own.exec().unwrap().order_id) == Some(&2),
            "account report counts: {per_order:?}"
        );

        // 3. A symbol with no identifiable market produces a client order rejection.
        let bad_ref = dma.new_limit("ABC123", None, Side::Buy, 100, px(100, 0));
        let rej = dma
            .wait_status(bad_ref, T, |s| s.ord_status == OrdStatus::Rejected)
            .await?;
        ensure!(
            rej.reject_code == 5002,
            "unknown-market rejection code should be 5002: {rej:?}"
        );
        ensure!(
            kind_of(&rej.client_order_id) == Some(ClOrdIdKind::New),
            "an order rejected after ID assignment has its ClOrdID: {rej:?}"
        );
        wait_account_order(&cluster, &rej.client_order_id, "Rejected", |o| {
            json_str(o, "ord_status") == "Rejected"
        })
        .await?;

        // A cancel of an unknown order is refused with a Reject echoing its client_ref.
        let cancel_ref = dma.cancel(u64::MAX >> 1);
        let r = dma.wait_reject(cancel_ref, T).await?;
        ensure!(r.code == 5006, "unknown order: {r:?}");
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Scenario 2: after a partial A-share fill, replacement receives 35=9 and cancellation receives
/// 150=4 (38 = order quantity, 14 = filled quantity, 151 = 0).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cna_partial_fill_replace_rejected_and_cancel() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        order_engines: "[engine.fx]\nenabled = true\n\n\
             [engine.cna]\nenabled = true\npartial_fill_pct = 50\ncomplete_partial = false\n\n\
             [engine.cna.reference_prices]\n\"600519\" = \"1700.00\"\n"
            .to_string(),
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await?;
        let client_ref = dma.new_limit("600519", None, Side::Buy, 200, px(170_000, 2));
        let cl = dma.clordid_of(client_ref, T).await?;
        let new = dma.wait_exec("A-share 150=0", T, |e| is_exec(e, &cl, ExecType::New)).await?;
        ensure!(new.v.sender_comp_id == "KUNLUN-CNA" && new.fix.contains("|207=XSHG|"), "49／207：{}", new.fix);
        let order_id = new.exec().unwrap().order_id;
        let part = dma.wait_exec("A-share partial fill", T, |e| is_exec(e, &cl, ExecType::Trade)).await?;
        let er = part.exec().unwrap();
        ensure!(er.ord_status == OrdStatus::PartiallyFilled, "{}", part.fix);
        ensure!((er.order_qty, er.cum_qty, er.leaves_qty, er.last_qty) == (200, 100, 100, 100), "{}", part.fix);

        // A-share replacement is unsupported and returns 35=9 (434=2, 102=99); tag 11 is the
        // replace request's own R ClOrdID, tag 41 the order's.
        dma.replace_qty(order_id, 300);
        let cr = dma.wait_for("A-share replace 35=9", T, |c| {
            c.execs().into_iter().find(|e| matches!(&e.report, DecodedReport::CancelReject(r) if r.order_id == order_id && r.response_to == CxlRejResponseTo::Replace))
        }).await?;
        let DecodedReport::CancelReject(r) = &cr.report else { unreachable!() };
        ensure!(r.response_to == CxlRejResponseTo::Replace && r.reason == 99, "{}", cr.fix);
        ensure!(cr.fix.contains("|35=9|") && cr.fix.contains("|57=A001|"), "{}", cr.fix);
        ensure!(kind_of(&r.client_order_id) == Some(ClOrdIdKind::Replace) && r.orig_client_order_id == cl, "11/41: {}", cr.fix);

        // Cancel: 150=4, with 38 = order quantity, 14 = filled quantity, and 151 = 0; tag 11 is
        // the cancel request's own C ClOrdID, tag 41 the order's.
        dma.cancel(order_id);
        let cx = dma.wait_exec("A-share cancel 150=4", T, |e| e.exec().is_some_and(|er| er.exec_type == ExecType::Canceled && er.order_id == order_id)).await?;
        let er = cx.exec().unwrap();
        ensure!(er.ord_status == OrdStatus::Canceled, "{}", cx.fix);
        ensure!((er.order_qty, er.cum_qty, er.leaves_qty) == (200, 100, 0), "FIX 4.4 quantities: {}", cx.fix);
        ensure!(kind_of(&er.client_order_id) == Some(ClOrdIdKind::Cancel), "11：{}", cx.fix);
        ensure!(er.orig_client_order_id.as_deref() == Some(cl.as_str()), "41：{}", cx.fix);
        ensure!(er.closed_qty() == 100, "canceled quantity = 38 - 14");

        // Account applies the terminal report correctly.
        let o = wait_account_order(&cluster, &cl, "Canceled", |o| json_str(o, "ord_status") == "Canceled").await?;
        ensure!((json_u64(&o, "qty"), json_u64(&o, "cum_qty"), json_u64(&o, "leaves_qty")) == (200, 100, 0), "account order: {o}");
        let summary = cluster.account_query("type=summary").await?;
        ensure!(find_number(&summary, "replies_qty_inconsistent").unwrap_or(0) == 0, "no report should have inconsistent quantities: {summary}");
        Ok(())
    }.await;
    finish(cluster, result);
}

/// Scenario 6: restart reply during report flow and restart order with unacknowledged reports.
/// Account state remains correct without loss or duplication (deduplicated by (49,56,34));
/// clients observe 43=Y resends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restarting_reply_and_order_loses_and_duplicates_nothing() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await?;
        let mut cls = Vec::new();

        // 1. Normal traffic.
        for _ in 0..5 {
            cls.push(fx_buy_filled(&mut dma, 1_000).await?.1);
        }

        // 2. Submit while reply is down. Order accepts and journals the request but cannot send
        //    reports. Restart order, resend unacknowledged reports with 43=Y, then restore reply.
        cluster.kill(Svc::Reply);
        let mut pending = Vec::new();
        for _ in 0..5 {
            let client_ref = dma.new_limit("EURUSD", Some(Market::Fx), Side::Buy, 2_000, px(108_345, 5));
            let st = dma
                .wait_status(client_ref, T, |s| s.ord_status == OrdStatus::New)
                .await?;
            pending.push(st.client_order_id);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        cluster.restart(Svc::Order).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        cluster.start_svc(Svc::Reply).await?;
        for cl in &pending {
            dma.wait_exec(&format!("{cl} filled after recovery"), T, |e| {
                is_exec(e, cl, ExecType::Trade)
            })
            .await?;
        }
        cls.extend(pending);
        dma.wait_for("43=Y resend", T, |c| c.execs().into_iter().find(|e| e.v.poss_dup))
            .await?;

        // 3. Restart reply while reports are flowing.
        let mut burst_refs = Vec::new();
        for _ in 0..20 {
            burst_refs.push(dma.new_limit("EURUSD", Some(Market::Fx), Side::Sell, 3_000, px(108_300, 5)));
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        cluster.restart(Svc::Reply).await?;
        let mut burst = Vec::new();
        for client_ref in burst_refs {
            let cl = dma.clordid_of(client_ref, T).await?;
            dma.wait_exec(&format!("{cl} filled"), T, |e| is_exec(e, &cl, ExecType::Trade))
                .await?;
            burst.push(cl);
        }
        let unique: HashSet<&String> = cls.iter().chain(&burst).collect();
        ensure!(unique.len() == cls.len() + burst.len(), "ClOrdIDs must never repeat");
        cls.extend(burst);

        // Account shows every order filled with exactly two reports (New and Fill).
        let ids: HashSet<u64> = dma
            .execs()
            .iter()
            .filter_map(|e| e.exec().map(|er| er.order_id))
            .collect();
        ensure!(
            ids.len() == cls.len(),
            "client saw {} orders but sent {}",
            ids.len(),
            cls.len()
        );
        wait_until_async("all account orders filled", T, || async {
            match cluster.account_orders(ACCOUNT).await {
                Ok(orders) => cls
                    .iter()
                    .all(|cl| find_order(&orders, cl).is_some_and(|o| json_str(o, "ord_status") == "Filled")),
                Err(_) => false,
            }
        })
        .await?;
        let orders = cluster.account_orders(ACCOUNT).await?;
        for cl in &cls {
            let o = find_order(&orders, cl).unwrap();
            ensure!(
                json_u64(o, "cum_qty") == json_u64(o, "qty") && json_u64(o, "leaves_qty") == 0,
                "account order: {o}"
            );
        }
        let per_order = replies_per_order(&cluster).await?;
        for id in &ids {
            ensure!(
                per_order.get(id) == Some(&2),
                "order_id={id} should have two reports without loss or duplicates: {per_order:?}"
            );
        }
        // Client may see duplicates from 43=Y or reply restart; (49,56,34) deduplication leaves two per order.
        let keys: HashSet<u64> = dma.execs().iter().map(|e| e.v.dedup_key).collect();
        ensure!(
            keys.len() == cls.len() * 2,
            "deduplicated report count {} differs from {}",
            keys.len(),
            cls.len() * 2
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}

fn hms(t: chrono::DateTime<Utc>) -> String {
    format!("{:02}:{:02}:{:02}", t.hour(), t.minute(), t.second())
}

async fn wait_notification_count(client: &TestClient, kind: NotificationKind, n: usize) -> Result<()> {
    client
        .wait_for(&format!("message {n} of kind {kind:?}"), T, |c| {
            let count = c
                .messages()
                .into_iter()
                .filter(|m| {
                    matches!(m, kunlun_common::wire::client::Downstream::Notification(x)
                        if x.kind == kind as u16 && x.market.is_none_or(|mk| mk == Market::Fx))
                })
                .count();
            (count >= n).then_some(())
        })
        .await
}

/// Account should reject an FX new order with trading-halt code 5009.
async fn expect_fx_halted(dma: &mut TestClient) -> Result<()> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let client_ref = dma.new_limit("EURUSD", Some(Market::Fx), Side::Buy, 1_000, px(108_345, 5));
        let st = dma
            .wait_status(client_ref, T, |s| {
                s.ord_status == OrdStatus::Rejected || s.ord_status == OrdStatus::New
            })
            .await?;
        if st.ord_status == OrdStatus::Rejected && st.reject_code == 5009 {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("FX was not halted: {st:?}");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Scenario 7: system halts FX, rejecting FX new orders while A-shares continue; FX orders resume afterward.
///
/// Verify two paths: (a) state sync on subscription, with system starting under an FX-closed
/// schedule, then restarting with FX open so account resubscribes and receives resume; and
/// (b) live schedule transitions that close and reopen FX after a few seconds, with system
/// actively pushing stop and resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fx_halt_blocks_fx_only_and_resume_restores() {
    let _serial = serial().await;
    let closed_fx = system_markets(Some(
        "[{ start = \"00:00:00\", end = \"00:00:01\", kind = \"continuous\" }]",
    ));
    let opts = ClusterOptions {
        system_markets: closed_fx,
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await?;

        // (a) Closed at startup: FX is rejected while A-shares fill.
        expect_fx_halted(&mut dma).await?;
        let cna_ref = dma.new_limit("600519", None, Side::Buy, 100, px(168_800, 2));
        let cna = dma.clordid_of(cna_ref, T).await?;
        dma.wait_exec("A-share fill during FX halt", T, |e| is_exec(e, &cna, ExecType::Trade)).await?;

        // Restart system with FX open; account resubscribes and state sync clears the halt.
        cluster.kill(Svc::System);
        cluster.write_system_config(&system_markets(None))?;
        cluster.start_svc(Svc::System).await?;
        wait_notification_count(&dma, NotificationKind::MarketResumed, 1).await?;
        fx_buy_filled(&mut dma, 1_000).await.context("FX should fill after resumption")?;

        // (b) Live schedule transition.
        let now = Utc::now();
        if now.num_seconds_from_midnight() > 86_400 - 120 {
            eprintln!("e2e: near UTC rollover; skipping schedule transition verification");
            return Ok(());
        }
        let close_at = now + chrono::Duration::seconds(8);
        let reopen_at = now + chrono::Duration::seconds(16);
        let sessions = format!(
            "[{{ start = \"00:00:00\", end = \"{}\", kind = \"continuous\" }}, {{ start = \"{}\", end = \"23:59:59\", kind = \"continuous\" }}]",
            hms(close_at),
            hms(reopen_at)
        );
        cluster.kill(Svc::System);
        cluster.write_system_config(&system_markets(Some(&sessions)))?;
        cluster.start_svc(Svc::System).await?;
        wait_notification_count(&dma, NotificationKind::MarketHalted, 1).await?;
        expect_fx_halted(&mut dma).await?;
        let cna_ref = dma.new_limit("000001", None, Side::Buy, 100, px(1_234, 2));
        let cna = dma.clordid_of(cna_ref, T).await?;
        dma.wait_exec("A-share fill during scheduled FX halt", T, |e| is_exec(e, &cna, ExecType::Trade)).await?;
        wait_notification_count(&dma, NotificationKind::MarketResumed, 2).await?;
        fx_buy_filled(&mut dma, 1_000).await.context("FX should fill after schedule resumes")?;
        Ok(())
    }.await;
    finish(cluster, result);
}
