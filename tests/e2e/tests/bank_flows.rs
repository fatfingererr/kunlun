//! End-to-end scenario of the fund banks: an admin creates a fund with an initial bank,
//! a manager-app user allocates cash to an account, an admin publishes, and kunlun-position books
//! the cash and answers; a recall of more than the account holds is applied in part, the
//! shortfall recorded in the ledger. Everything goes through the gateway (K24), kunlun-system's
//! directory (K26) and kunlun-data's system store.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use kunlun_common::manager::model::{Asset, PartialPolicy, Secret, TransferState, TransferView};
use kunlun_common::manager::ops::{
    AccountCreate, BankKey, DirectoryPublish, FirstManager, FundCreate, FundItem, LedgerList, TransferAllocate,
    TransferList, TransferRecall,
};
use kunlun_common::market::Market;
use kunlun_common::position::Ccy;
use kunlun_e2e::{serial, Cluster, ClusterOptions};
use kunlun_manager_client::ManagerClient;
use serde_json::Value;

const T: Duration = Duration::from_secs(30);
const ACCOUNT: &str = "B0010000001";

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

/// The transfer `uid` once it is in `state`.
async fn transfer_when(client: &ManagerClient, uid: &str, state: TransferState) -> Result<TransferView> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let page = client
            .transfer_list(TransferList {
                account: Some(ACCOUNT.parse()?),
                ..TransferList::default()
            })
            .await?;
        let t = page.items.into_iter().find(|t| t.txn.txn_uid == uid);
        if let Some(t) = t.as_ref().filter(|t| t.state.state == state) {
            return Ok(t.clone());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for transfer {uid} to be {state:?}: {t:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Cash of the account as kunlun-position books it (`/admin/funding`).
async fn position_cash(cluster: &Cluster) -> Result<String> {
    let v: Value = cluster
        .position_get(&format!("/admin/funding?account={ACCOUNT}"))
        .await?;
    let row = v["cash"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["ccy"] == "CNY"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(row["cash"].as_str().unwrap_or("-").to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cash_reaches_the_account_and_comes_back_in_part() {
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

        // A fund with CNY 10,000,000.00 in its bank, and an account.
        let created = client
            .fund_create(FundCreate {
                code: "B001".into(),
                name: "Bank fund".into(),
                first_manager: Some(FirstManager::New {
                    username: "mgr01".into(),
                    display_name: String::new(),
                    password: None,
                }),
                initial_bank: vec![FundItem {
                    asset: Asset::cash(Ccy::CNY),
                    amount_minor: Some(1_000_000_000),
                    qty: None,
                    cost: None,
                }],
            })
            .await?;
        ensure!(
            created.funding.len() == 1 && created.funding[0].state.state == TransferState::Effective,
            "{created:?}"
        );
        let acct = client
            .account_create(AccountCreate {
                fund_code: "B001".into(),
                name: "Bank client".into(),
                markets: vec![Market::CnA],
                password: Some(Secret::new("e2e-client-password-1")),
            })
            .await?;
        ensure!(acct.account.full_account.to_string() == ACCOUNT, "{acct:?}");

        // CNY 2,000,000.00 allocated: reserved until a publication is applied.
        let alloc = client
            .transfer_allocate(TransferAllocate {
                full_account: ACCOUNT.parse()?,
                asset: Asset::cash(Ccy::CNY),
                amount_minor: Some(200_000_000),
                qty: None,
                cost_basis: None,
                reason: "e2e".into(),
            })
            .await?;
        let alloc_uid = alloc.transfer.txn.txn_uid.clone();
        ensure!(alloc.transfer.state.state == TransferState::Pending, "{alloc:?}");
        let w = client
            .bank_get(BankKey {
                fund_code: "B001".into(),
            })
            .await?;
        ensure!(
            w.cash
                .iter()
                .any(|c| c.ccy == Ccy::CNY && c.free_minor == 800_000_000 && c.reserved_minor == 200_000_000),
            "{w:?}"
        );
        // More than the bank holds: E5100, recorded as request_rejected.
        let too_much = client
            .transfer_allocate(TransferAllocate {
                full_account: ACCOUNT.parse()?,
                asset: Asset::cash(Ccy::CNY),
                amount_minor: Some(5_000_000_000),
                qty: None,
                cost_basis: None,
                reason: "e2e".into(),
            })
            .await;
        let code = too_much.as_ref().err().and_then(|e| e.manager_error()).map(|m| m.code);
        ensure!(code == Some(5100), "{too_much:?}");

        // An admin publishes; kunlun-position books the cash and answers.
        let published = client
            .directory_publish(DirectoryPublish {
                confirm_shrink: false,
                reason: "e2e funding".into(),
            })
            .await?;
        let applied = transfer_when(&client, &alloc_uid, TransferState::Effective).await?;
        ensure!(
            applied.state.generation == Some(published.generation)
                && applied.state.applied_amount_minor == Some(200_000_000),
            "{applied:?}"
        );
        let deadline = tokio::time::Instant::now() + T;
        while position_cash(&cluster).await? != "2000000" {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "position shows {} instead of 2000000",
                position_cash(&cluster).await?
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        // A recall of CNY 3,000,000.00 takes back the 2,000,000.00 the account has.
        let recall = client
            .transfer_recall(TransferRecall {
                full_account: ACCOUNT.parse()?,
                asset: Asset::cash(Ccy::CNY),
                amount_minor: Some(300_000_000),
                qty: None,
                zeroing: false,
                partial_policy: PartialPolicy::Allow,
                cost_basis: None,
                reason: "e2e".into(),
            })
            .await?;
        let recall_uid = recall.transfer.txn.txn_uid.clone();
        client
            .directory_publish(DirectoryPublish {
                confirm_shrink: false,
                reason: "e2e recall".into(),
            })
            .await?;
        let partial = transfer_when(&client, &recall_uid, TransferState::Partial).await?;
        ensure!(
            partial.state.applied_amount_minor == Some(200_000_000)
                && partial.state.cut_amount_minor == Some(100_000_000),
            "{partial:?}"
        );
        ensure!(position_cash(&cluster).await? == "0", "the account's cash went back");
        let w = client
            .bank_get(BankKey {
                fund_code: "B001".into(),
            })
            .await?;
        ensure!(
            w.cash.iter().any(|c| c.ccy == Ccy::CNY
                && c.free_minor == 1_000_000_000
                && c.reserved_minor == 0
                && c.recalling_minor == 0),
            "{w:?}"
        );
        // The shortfall is in the ledger, with position's reason; no request was made for it.
        let events = client
            .ledger_list(LedgerList {
                account: Some(ACCOUNT.parse()?),
                state: Some(TransferState::Partial),
                ..LedgerList::default()
            })
            .await?;
        let e = events.items.first().context("the applied_partial event")?;
        ensure!(
            e.txn_uid == recall_uid
                && e.reason_code.as_deref() == Some("insufficient_recallable_cash")
                && e.cut_amount_minor == Some(100_000_000),
            "{e:?}"
        );
        let pending = client
            .transfer_list(TransferList {
                state: Some(TransferState::Pending),
                ..TransferList::default()
            })
            .await?;
        ensure!(pending.items.is_empty(), "{pending:?}");
        // kunlun-data holds the ledger rows and the position's acknowledgment of both answers.
        let rows = cluster
            .system_rows(&format!(
                "SELECT event_kind FROM ledger_event WHERE txn_uid = '{recall_uid}' ORDER BY event_seq"
            ))
            .await?;
        let kinds: Vec<&str> = rows.iter().filter_map(|r| r["event_kind"].as_str()).collect();
        ensure!(kinds == ["accepted", "published", "applied_partial"], "{rows:?}");
        client.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}
