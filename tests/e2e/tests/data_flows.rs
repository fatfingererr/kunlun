//! End-to-end scenarios for kunlun-data: account and dispatch report their audit records to it,
//! and order flow keeps working while it is down.
//!
//! The cluster runs data on a SQLite file in its temporary directory, and the tests read the
//! stored rows from that file. Tests run one at a time; on failure the temporary directory is
//! kept and its path is printed.

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use kunlun_common::audit::kind;
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::market::{Market, Price};
use kunlun_e2e::cluster::{http_get, wait_until_async, StoredAudit, ACCOUNT, DMA_USER};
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

/// Submit an FX limit buy, await its fill, and return its order_id.
async fn fx_buy_filled(client: &mut TestClient, qty: u64) -> Result<u64> {
    let client_ref = client.new_limit("EURUSD", Some(Market::Fx), Side::Buy, qty, px(108_345, 5));
    let cl = client.clordid_of(client_ref, T).await?;
    let new = client
        .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
        .await?;
    client
        .wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
    Ok(new.exec().unwrap().order_id)
}

/// Number of account `order_accepted` rows for `order_id`.
fn accepted(rows: &[StoredAudit], order_id: u64) -> usize {
    rows.iter()
        .filter(|r| r.service == "account" && r.kind == kind::ORDER_ACCEPTED && r.order_id == Some(order_id as i64))
        .count()
}

/// dispatch `login` rows of [`ACCOUNT`].
fn logins(rows: &[StoredAudit]) -> Vec<&StoredAudit> {
    rows.iter()
        .filter(|r| r.service == "dispatch" && r.kind == kind::LOGIN && r.full_account.as_deref() == Some(ACCOUNT))
        .collect()
}

fn summary(rows: &[StoredAudit]) -> Vec<String> {
    rows.iter()
        .map(|r| format!("{}/{}/{:?}", r.service, r.kind, r.order_id))
        .collect()
}

/// Poll kunlun-data's database until `done` holds for the stored audit rows.
async fn wait_audit(c: &Cluster, what: &str, done: impl Fn(&[StoredAudit]) -> bool) -> Result<Vec<StoredAudit>> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let last = match c.data_audit_events().await {
            Ok(rows) if done(&rows) => {
                return Ok(rows);
            }
            Ok(rows) => format!("{:?}", summary(&rows)),
            Err(e) => format!("{e:#}"),
        };
        if tokio::time::Instant::now() >= deadline {
            bail!("kunlun-data never stored {what} (last: {last})");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Audit events in account's JSON Lines files.
fn file_events(dir: &Path) -> Vec<Value> {
    let Ok(days) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for day in days.flatten() {
        let text = std::fs::read_to_string(day.path().join("audit-account.jsonl")).unwrap_or_default();
        out.extend(text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()));
    }
    out
}

async fn ready(port: u16) -> bool {
    matches!(http_get(port, "/ready").await, Ok((200, _)))
}

/// After a DMA order, kunlun-data holds account's `order_accepted` and dispatch's `login`; the
/// account audit file has the same event (audit goes to both). With kunlun-data stopped, orders
/// are still accepted and filled and account and dispatch stay ready; once kunlun-data is back on
/// the same database, the record kept by account's reporter is stored, exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn audit_records_reach_kunlun_data_and_survive_its_restart() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;

        let first = fx_buy_filled(&mut dma, 100_000).await?;
        let rows = wait_audit(&cluster, "order_accepted and the DMA login", |rows| {
            accepted(rows, first) == 1 && !logins(rows).is_empty()
        })
        .await?;
        let order = rows
            .iter()
            .find(|r| r.kind == kind::ORDER_ACCEPTED && r.order_id == Some(first as i64))
            .unwrap();
        ensure!(
            order.full_account.as_deref() == Some(ACCOUNT),
            "order_accepted row: {order:?}"
        );
        let login = logins(&rows)[0];
        ensure!(
            login.session_id.is_some_and(|s| s != 0),
            "login row has no session: {login:?}"
        );
        let detail = login.detail.as_ref().context("login row has no detail")?;
        ensure!(
            detail.get("origin").and_then(Value::as_str) == Some("dma"),
            "login detail: {detail}"
        );
        ensure!(
            detail.get("user_id").and_then(Value::as_str) == Some(DMA_USER),
            "login detail: {detail}"
        );

        let dir = cluster.account_audit_dir();
        wait_until_async("order_accepted in account's audit file", T, || {
            let found = file_events(&dir).iter().any(|e| {
                e.get("kind").and_then(Value::as_str) == Some(kind::ORDER_ACCEPTED)
                    && e.get("order_id").and_then(Value::as_u64) == Some(first)
            });
            async move { found }
        })
        .await?;

        cluster.kill(Svc::Data);
        let second = fx_buy_filled(&mut dma, 50_000)
            .await
            .context("order while kunlun-data is down")?;
        ensure!(
            ready(cluster.ports.account_http).await,
            "account /ready must stay 200 while kunlun-data is down"
        );
        ensure!(
            ready(cluster.ports.dispatch_http).await,
            "dispatch /ready must stay 200 while kunlun-data is down"
        );
        let rows = cluster.data_audit_events().await?;
        ensure!(
            accepted(&rows, second) == 0,
            "nothing can be stored while kunlun-data is down: {:?}",
            summary(&rows)
        );

        cluster.start_svc(Svc::Data).await?;
        let rows = wait_audit(
            &cluster,
            "order_accepted of the order placed while it was down",
            |rows| accepted(rows, second) >= 1,
        )
        .await?;
        ensure!(
            accepted(&rows, first) == 1 && accepted(&rows, second) == 1,
            "each order_accepted is stored once: {:?}",
            summary(&rows)
        );
        Ok(())
    }
    .await;
    finish(cluster, result);
}
