//! End-to-end scenarios for SDK clients behind the gateway: automatic reconnect with backfill,
//! a non-retryable login rejection that ends reconnecting, and report dedup across order and
//! reply restarts.
//!
//! Each test runs its own cluster (temporary directory, dynamic ports) with the gateway; tests
//! run one at a time. On failure the temporary directory is kept and its path is printed.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use kunlun_client::{
    ClientError, ConnState, DedupMode, Event, ExecEvent, ExecSource, NewOrderRequest, ReconnectPolicy,
};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::market::{Market, Price};
use kunlun_e2e::cluster::{wait_until_async, ACCOUNT, PASSWORD};
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, Svc, TestClient};
use serde_json::Value;

const T: Duration = Duration::from_secs(30);

fn px(mantissa: i64, scale: u8) -> Price {
    Price::new(mantissa, scale).expect("price")
}

fn with_gateway() -> ClusterOptions {
    ClusterOptions {
        gateway: true,
        ..ClusterOptions::default()
    }
}

/// Reconnect quickly so the scenarios stay short; still far below the gateway's limits.
fn fast_reconnect() -> ReconnectPolicy {
    ReconnectPolicy {
        initial_delay: Duration::from_millis(200),
        max_delay: Duration::from_secs(1),
        jitter: 0.1,
        closed_before_login_delay: Duration::from_millis(500),
        ..ReconnectPolicy::default()
    }
}

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data kept in {}", dir.display());
    }
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec().is_some_and(|er| {
        er.exec_type == et && (er.client_order_id == cl || er.orig_client_order_id.as_deref() == Some(cl))
    })
}

/// Execution reports delivered by the SDK, in order.
fn sdk_execs(c: &TestClient) -> Vec<ExecEvent> {
    c.events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Exec(x) => Some(*x),
            _ => None,
        })
        .collect()
}

/// Distinct `(trading day, dedup key)` of the reports delivered as new.
fn fresh_keys(execs: &[ExecEvent]) -> HashSet<(u32, u64)> {
    execs
        .iter()
        .filter(|e| !e.duplicate)
        .map(|e| (e.trading_day, e.meta.dedup_key))
        .collect()
}

fn fx_order() -> NewOrderRequest {
    NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Buy, px(108_345, 5), 1_000)
}

/// Sends an FX limit buy and waits for its 150=0 and its fill; returns the server-assigned
/// ClOrdID and the two reports.
async fn fx_buy_filled(client: &mut TestClient, qty: u64) -> Result<(String, ExecView, ExecView)> {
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
    Ok((cl, new, fill))
}

/// Number of cached reports per order_id in the account service.
async fn replies_per_order(c: &Cluster) -> Result<BTreeMap<u64, usize>> {
    let mut out = BTreeMap::new();
    for r in c.account_replies(ACCOUNT).await? {
        *out.entry(r.get("order_id").and_then(Value::as_u64).unwrap_or(u64::MAX))
            .or_insert(0) += 1;
    }
    Ok(out)
}

/// The gateway restarts while a DMA session keeps trading the same account. The SDK client
/// rejects sends while it is offline, reconnects on its own, backfills exactly the reports it
/// missed, and is live again afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sdk_reconnects_and_backfills_after_gateway_restart() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(with_gateway()).await.expect("start cluster");
    let result = async {
        let mut web = cluster
            .internet_client_with(|b| b.reconnect(fast_reconnect()))
            .await
            .context("SDK login")?;
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let (_, _, live_fill) = fx_buy_filled(&mut web, 1_000)
            .await
            .context("order before the restart")?;

        // Gateway down: the client notices and keeps trying; nothing is queued meanwhile
        let start = web.events().len();
        cluster.kill(Svc::Gateway);
        let (down, _) = web
            .wait_event("disconnect", T, start, |e| matches!(e, Event::Disconnected { .. }))
            .await?;
        let sdk = web.sdk().expect("SDK client");
        ensure!(
            sdk.state() != ConnState::LoggedIn,
            "still logged in after the disconnect"
        );
        ensure!(
            matches!(sdk.new_order(fx_order()), Err(ClientError::Closed)),
            "a send while offline must fail"
        );

        // The account trades through DMA while the SDK client is offline
        let mut missed = Vec::new();
        for _ in 0..3 {
            missed.push(fx_buy_filled(&mut dma, 1_000).await?);
        }
        let ids: Vec<u64> = missed
            .iter()
            .map(|(_, new, _)| new.exec().map(|er| er.order_id).unwrap_or(0))
            .collect();
        wait_until_async("account caches the missed reports", T, || async {
            replies_per_order(&cluster)
                .await
                .is_ok_and(|m| ids.iter().all(|id| m.get(id) == Some(&2)))
        })
        .await?;
        web.wait_event("a failed reconnect attempt", T, down, |e| {
            matches!(
                e,
                Event::Reconnecting {
                    last_error: Some(_),
                    ..
                }
            )
        })
        .await?;

        // Gateway back: re-login, then the backfill
        cluster.start_svc(Svc::Gateway).await?;
        let (relogin, _) = web
            .wait_event("re-login", T, down, |e| {
                matches!(e, Event::LoggedIn { reconnect: true, .. })
            })
            .await?;
        let (_, done) = web
            .wait_event("backfill done", T, relogin, |e| matches!(e, Event::BackfillDone { .. }))
            .await?;
        let Event::BackfillDone {
            since_reply_seq,
            replayed,
        } = done
        else {
            bail!("unexpected event {done:?}");
        };
        ensure!(
            since_reply_seq >= live_fill.reply_seq,
            "backfill started at {since_reply_seq}, before the last live report {}",
            live_fill.reply_seq
        );
        ensure!(
            replayed == missed.len() * 2,
            "backfill replayed {replayed} reports, expected {}",
            missed.len() * 2
        );
        let execs = sdk_execs(&web);
        for (cl, new, fill) in &missed {
            for want in [new, fill] {
                let hits: Vec<&ExecEvent> = execs
                    .iter()
                    .filter(|e| !e.duplicate && e.meta.dedup_key == want.v.dedup_key)
                    .collect();
                ensure!(
                    hits.len() == 1 && hits[0].source == ExecSource::Backfill && hits[0].reply_seq == want.reply_seq,
                    "{cl} reply_seq={}: delivered {hits:?}",
                    want.reply_seq
                );
            }
        }

        // Live again
        let (cl, _, _) = fx_buy_filled(&mut web, 1_000)
            .await
            .context("order after the reconnect")?;
        let execs = sdk_execs(&web);
        ensure!(
            execs
                .iter()
                .filter(|e| e.meta.cl_ord_id == cl)
                .all(|e| e.source == ExecSource::Live),
            "reports of {cl} must be live"
        );
        let fresh = execs.iter().filter(|e| !e.duplicate).count();
        ensure!(
            fresh_keys(&execs).len() == fresh,
            "a report was delivered as new more than once"
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// The account is suspended while dispatch restarts. The SDK client reconnects, gets `2201`
/// (not retryable), and stops for good instead of retrying; dispatch saw a single failed
/// login, so a fresh login is still answered with `2201` rather than blocked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_retryable_login_rejection_stops_reconnect() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(with_gateway()).await.expect("start cluster");
    let result = async {
        let web = cluster
            .internet_client_with(|b| b.reconnect(fast_reconnect()))
            .await
            .context("SDK login")?;
        let start = web.events().len();
        cluster.write_account_status("suspended")?;
        cluster.restart(Svc::Dispatch).await?;

        let (closed_at, closed) = web
            .wait_event("final close", T, start, |e| matches!(e, Event::Closed { .. }))
            .await?;
        let Event::Closed { error: Some(err) } = &closed else {
            bail!("expected a login rejection to end reconnecting, got {closed:?}");
        };
        ensure!(matches!(err, ClientError::LoginRejected { code: 2201, .. }), "{err:?}");
        ensure!(!err.is_retryable(), "2201 must not be retryable");
        let events = web.events();
        ensure!(
            events[start..closed_at]
                .iter()
                .any(|e| matches!(e, Event::Disconnected { .. })),
            "no disconnect before the close"
        );
        ensure!(
            events[start..closed_at]
                .iter()
                .any(|e| matches!(e, Event::Reconnecting { .. })),
            "no reconnect attempt before the close"
        );

        // Nothing follows the final event and the client stays stopped
        tokio::time::sleep(Duration::from_secs(3)).await;
        let after = web.events();
        ensure!(
            after.len() == closed_at + 1,
            "events after the final close: {:?}",
            &after[closed_at + 1..]
        );
        let sdk = web.sdk().expect("SDK client");
        ensure!(sdk.state() == ConnState::Closed, "state {:?}", sdk.state());
        ensure!(
            matches!(sdk.new_order(fx_order()), Err(ClientError::Closed)),
            "a send after the close must fail"
        );

        let addr = format!("127.0.0.1:{}", cluster.ports.gateway);
        let err = match TestClient::internet(&addr, &cluster.gateway_ca(), ACCOUNT, PASSWORD).await {
            Ok(_) => bail!("a suspended account must not log in"),
            Err(e) => e,
        };
        ensure!(
            matches!(
                err.downcast_ref::<ClientError>(),
                Some(ClientError::LoginRejected { code: 2201, .. })
            ),
            "{err:#}"
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Reports flow through order and reply restarts (including `43=Y` resends) to two SDK
/// sessions of the same account: with `Flag` every report arrives once as new and repeats are
/// marked; with `Drop` every report arrives exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sdk_dedup_holds_across_order_and_reply_restarts() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(with_gateway()).await.expect("start cluster");
    let result = async {
        let mut flag = cluster.internet_client().await.context("SDK login (flag)")?;
        let quiet = cluster
            .internet_client_with(|b| b.dedup(DedupMode::Drop))
            .await
            .context("SDK login (drop)")?;
        let mut cls = Vec::new();

        // 1. Normal traffic
        for _ in 0..3 {
            cls.push(fx_buy_filled(&mut flag, 1_000).await?.0);
        }

        // 2. Orders while reply is down; order restarts and resends unacknowledged reports with
        //    43=Y; reply comes back last
        cluster.kill(Svc::Reply);
        let mut pending = Vec::new();
        for _ in 0..5 {
            let client_ref = flag.new_limit("EURUSD", Some(Market::Fx), Side::Buy, 2_000, px(108_345, 5));
            let st = flag
                .wait_status(client_ref, T, |s| s.ord_status == OrdStatus::New)
                .await?;
            pending.push(st.client_order_id);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        cluster.restart(Svc::Order).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        cluster.start_svc(Svc::Reply).await?;
        for cl in &pending {
            flag.wait_exec(&format!("{cl} filled after the restarts"), T, |e| {
                is_exec(e, cl, ExecType::Trade)
            })
            .await?;
        }
        cls.extend(pending);
        flag.wait_for("a 43=Y resend", T, |c| c.execs().into_iter().find(|e| e.v.poss_dup))
            .await?;

        // 3. Reply restarts while reports flow
        let mut burst_refs = Vec::new();
        for _ in 0..20 {
            burst_refs.push(flag.new_limit("EURUSD", Some(Market::Fx), Side::Sell, 3_000, px(108_300, 5)));
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        cluster.restart(Svc::Reply).await?;
        for client_ref in burst_refs {
            let cl = flag.clordid_of(client_ref, T).await?;
            flag.wait_exec(&format!("{cl} filled"), T, |e| is_exec(e, &cl, ExecType::Trade))
                .await?;
            cls.push(cl);
        }

        // Flag: each report once as new, repeats only as marked duplicates of a delivered report
        let want = cls.len() * 2;
        flag.wait_for(&format!("{want} distinct reports (flag)"), T, |c| {
            (fresh_keys(&sdk_execs(c)).len() >= want).then_some(())
        })
        .await?;
        let execs = sdk_execs(&flag);
        let keys = fresh_keys(&execs);
        let fresh = execs.iter().filter(|e| !e.duplicate).count();
        ensure!(
            keys.len() == want && fresh == want,
            "flag: {fresh} delivered as new, {} distinct, expected {want}",
            keys.len()
        );
        for d in execs.iter().filter(|e| e.duplicate) {
            ensure!(
                keys.contains(&(d.trading_day, d.meta.dedup_key)),
                "duplicate of an undelivered report: {d:?}"
            );
        }

        // Drop: the same reports, each exactly once, none marked
        quiet
            .wait_for(&format!("{want} reports (drop)"), T, |c| {
                (sdk_execs(c).len() >= want).then_some(())
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let dropped = sdk_execs(&quiet);
        ensure!(
            dropped.len() == want,
            "drop: {} reports delivered, expected {want}",
            dropped.len()
        );
        ensure!(
            dropped.iter().all(|e| !e.duplicate),
            "drop mode must not deliver duplicates"
        );
        ensure!(fresh_keys(&dropped) == keys, "the two sessions saw different reports");

        // The account applied every report once
        let ids: HashSet<u64> = flag
            .execs()
            .iter()
            .filter_map(|e| e.exec().map(|er| er.order_id))
            .collect();
        ensure!(
            ids.len() == cls.len(),
            "orders seen by the client {} != sent {}",
            ids.len(),
            cls.len()
        );
        let applied = wait_until_async("account applies 2 reports per order", T, || async {
            replies_per_order(&cluster)
                .await
                .is_ok_and(|m| ids.iter().all(|id| m.get(id) == Some(&2)))
        })
        .await;
        if let Err(e) = applied {
            bail!("{e}: {:?}", replies_per_order(&cluster).await?);
        }
        Ok(())
    }
    .await;
    finish(cluster, result);
}
