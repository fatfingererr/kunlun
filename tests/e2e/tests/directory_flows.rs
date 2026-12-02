//! End-to-end scenario of kunlun-system's daily directory: system imports the cluster's
//! `clients.toml` and publishes it at start; a manager creates a fund and an account through
//! the gateway (K24); the account reaches dispatch (`auth`) and account (`trading`) only with the
//! next publication, then logs in through the gateway and places an order that order accepts.
//! position (`funding`) acknowledges every publication too.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use kunlun_common::directory::{AckStatus, DirectoryView, PublishReason};
use kunlun_common::engine::{ExecType, Side};
use kunlun_common::manager::model::{DirectoryStatus, Secret};
use kunlun_common::manager::ops::{AccountCreate, DirectoryPublish, FirstManager, FundCreate};
use kunlun_common::market::{Market, Price};
use kunlun_e2e::cluster::wait_until_async;
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, TestClient};
use kunlun_manager_client::ManagerClient;

const T: Duration = Duration::from_secs(30);
const NEW_ACCOUNT: &str = "B0010000001";
const NEW_PASSWORD: &str = "e2e-client-password-1";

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

/// The directory status once `done` holds for it.
async fn status_when(
    client: &ManagerClient,
    what: &str,
    done: impl Fn(&DirectoryStatus) -> bool,
) -> Result<DirectoryStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let st = client.directory_status().await?;
        if done(&st) {
            return Ok(st);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}: {st:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Whether every consumer acknowledged `generation` as applied.
fn all_applied(st: &DirectoryStatus, generation: u64) -> bool {
    [DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding]
        .iter()
        .all(|v| {
            st.consumers
                .iter()
                .any(|c| c.view == *v && c.acked_generation == Some(generation) && c.status == Some(AckStatus::Applied))
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_account_trades_after_the_next_publication() {
    let _serial = serial().await;
    let cluster = Cluster::start(ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let (client, _events) = cluster.manager_client().await?;

        // The start-up publication carries the imported clients.toml, and every consumer applied
        // it. It is a catch-up, or a scheduled one when the cluster starts within a minute of the
        // 00:00 slot.
        let st = status_when(&client, "the first publication", |s| s.generation.is_some()).await?;
        let first = st.generation.context("a generation")?;
        ensure!(
            matches!(st.reason, Some(PublishReason::CatchUp | PublishReason::Scheduled)) && st.account_count == 1,
            "{st:?}"
        );
        status_when(&client, "every consumer on the first publication", |s| {
            all_applied(s, first)
        })
        .await?;
        let imported = cluster
            .internet_client()
            .await
            .context("the imported account logs in")?;
        drop(imported);

        // A fund and an account with a typed password.
        client
            .fund_create(FundCreate {
                code: "B001".into(),
                name: "Directory fund".into(),
                first_manager: Some(FirstManager::New {
                    username: "mgr01".into(),
                    display_name: "Manager one".into(),
                    password: None,
                }),
                initial_bank: Vec::new(),
            })
            .await?;
        let created = client
            .account_create(AccountCreate {
                fund_code: "B001".into(),
                name: "Directory client".into(),
                markets: vec![Market::Fx, Market::CnA],
                password: Some(Secret::new(NEW_PASSWORD)),
            })
            .await?;
        ensure!(
            created.account.full_account.to_string() == NEW_ACCOUNT && created.account.pending_publish,
            "{created:?}"
        );

        // Not published yet: dispatch does not know the account.
        let addr = format!("127.0.0.1:{}", cluster.ports.gateway);
        ensure!(
            TestClient::internet(&addr, &cluster.gateway_ca(), NEW_ACCOUNT, NEW_PASSWORD)
                .await
                .is_err(),
            "the account logged in before any publication carried it"
        );

        // An admin publishes at once; the consumers apply it.
        let published = client
            .directory_publish(DirectoryPublish {
                confirm_shrink: false,
                reason: "e2e".into(),
            })
            .await?;
        ensure!(
            published.generation > first && published.account_count == 2,
            "{published:?}"
        );
        let st = status_when(&client, "every consumer on the manual publication", |s| {
            all_applied(s, published.generation)
        })
        .await?;
        ensure!(
            st.reason == Some(PublishReason::Manual) && st.pending_changes == 0,
            "{st:?}"
        );

        // The account logs in through the gateway and order accepts its order.
        let mut trader = cluster
            .internet_client_as(NEW_ACCOUNT, NEW_PASSWORD)
            .await
            .context("the published account logs in")?;
        let client_ref = trader.new_limit(
            "EURUSD",
            Some(Market::Fx),
            Side::Buy,
            1_000,
            Price::new(108_345, 5).expect("price"),
        );
        let cl = trader.clordid_of(client_ref, T).await?;
        trader
            .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
            .await?;

        // kunlun-data holds the publications and the acknowledgments.
        wait_until_async("the acknowledgments in the system store", T, || async {
            cluster
                .system_rows(&format!(
                    "SELECT consumer FROM directory_ack WHERE generation = {} AND status = 'applied'",
                    published.generation
                ))
                .await
                .is_ok_and(|rows| rows.len() >= 3)
        })
        .await?;
        let rows = cluster
            .system_rows("SELECT generation, reason FROM directory_publication ORDER BY generation")
            .await?;
        let reasons: Vec<&str> = rows.iter().filter_map(|r| r["reason"].as_str()).collect();
        ensure!(
            matches!(reasons.as_slice(), ["catch_up" | "scheduled", "manual"]),
            "{rows:?}"
        );
        drop(trader);
        client.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}
