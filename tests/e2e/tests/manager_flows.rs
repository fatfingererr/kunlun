//! End-to-end scenario of the manager protocol: `kunlun-manager-client` logs in through the
//! gateway (TLS, first frame `0x02`) to kunlun-system's manager listener, whose writes kunlun-data
//! stores in its system store (SQLite in the cluster's temporary directory); trading logins keep
//! going to dispatch through the same gateway.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use kunlun_common::manager::model::StoreMode;
use kunlun_common::manager::ops::{AccountCreate, AccountList, AuditList, FirstManager, FundCreate};
use kunlun_e2e::cluster::{wait_until_async, ADMIN_USER};
use kunlun_e2e::{serial, Cluster, ClusterOptions};
use kunlun_manager_client::ManagerEvent;

const T: Duration = Duration::from_secs(30);

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manager_login_and_writes_through_gateway_system_and_data() {
    let _serial = serial().await;
    let cluster = Cluster::start(ClusterOptions {
        gateway: true,
        manager: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let (client, mut events) = cluster.manager_client().await?;
        let session = client.session().context("a session")?;
        ensure!(
            session.user.username == ADMIN_USER && session.store_mode == StoreMode::Normal,
            "{session:?}"
        );
        match tokio::time::timeout(T, events.recv()).await? {
            Some(ManagerEvent::LoggedIn { resumed: false, .. }) => {}
            other => anyhow::bail!("expected the login first, got {other:?}"),
        }

        // The wizard and an account, through gateway -> system -> data.
        let fund = client
            .fund_create(FundCreate {
                code: "B001".into(),
                name: "E2E fund".into(),
                first_manager: Some(FirstManager::New {
                    username: "mgr01".into(),
                    display_name: "Manager one".into(),
                    password: None,
                }),
                initial_bank: Vec::new(),
            })
            .await?;
        ensure!(fund.fund.code == "B001" && fund.temp_password.is_some(), "{fund:?}");
        let created = client
            .account_create(AccountCreate {
                fund_code: "B001".into(),
                name: "E2E client".into(),
                markets: vec![],
                password: None,
            })
            .await?;
        ensure!(created.account.full_account.to_string() == "B0010000001", "{created:?}");
        let page = client
            .account_list(AccountList {
                fund: Some("B001".into()),
                ..AccountList::default()
            })
            .await?;
        ensure!(page.items.len() == 1, "{page:?}");
        let audit = client.audit_list(AuditList::default()).await?;
        ensure!(
            audit
                .items
                .iter()
                .any(|r| r.op == "account.create" && r.peer_ip.as_deref() == Some("127.0.0.1")),
            "{:?}",
            audit.items
        );

        // kunlun-data holds the rows.
        wait_until_async("the account in the system store", T, || async {
            cluster
                .system_rows("SELECT full_account FROM sys_account")
                .await
                .is_ok_and(|rows| rows.iter().any(|r| r["full_account"] == "B0010000001"))
        })
        .await?;
        let users = cluster.system_rows("SELECT username FROM sys_user ORDER BY id").await?;
        let names: Vec<&str> = users.iter().filter_map(|r| r["username"].as_str()).collect();
        ensure!(names == [ADMIN_USER, "mgr01"], "{names:?}");
        let ops = cluster.system_rows("SELECT op FROM audit_log").await?;
        ensure!(ops.iter().any(|r| r["op"] == "fund.create"), "{ops:?}");

        // Trading logins still reach dispatch through the same gateway.
        let trader = cluster
            .internet_client()
            .await
            .context("trading login through the gateway")?;
        ensure!(trader.sdk().is_some(), "an SDK session");
        drop(trader);
        client.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}
