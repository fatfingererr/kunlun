//! End-to-end scenario of a kunlun-data outage while managers work, with kunlun-system's launcher
//! running kunlun-data: kunlun-data crashes; a manager's allocation is answered E6100 and the
//! SDK's retry queue keeps it with its request id; an admin suspends an account through the
//! emergency channel (journal line, emergency publication), which dispatch and account apply at
//! once, so the account's session is closed and its next login refused; the launcher starts
//! kunlun-data again; kunlun-system writes the journaled suspension first, and then the retried
//! allocation goes through, once (the same request id again is a replay).
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use kunlun_client::Event;
use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{AckStatus, DirectoryView, PublishReason};
use kunlun_common::manager::event::{EmergencyState, EventBody};
use kunlun_common::manager::model::{
    Asset, ChildState, DirectoryStatus, LauncherChildView, Secret, StoreMode, TransferState,
};
use kunlun_common::manager::ops::{
    AccountCreate, AccountKey, DirectoryPublish, EmergencySuspend, FirstManager, FundCreate, FundItem, Op,
    TransferAllocate, TransferResult,
};
use kunlun_common::manager::Call;
use kunlun_common::market::Market;
use kunlun_common::position::Ccy;
use kunlun_e2e::cluster::wait_until_async;
use kunlun_e2e::{serial, Cluster, ClusterOptions, TestClient};
use kunlun_manager_client::{EntryState, Events, ManagerClient, ManagerEvent, QueueEntry, RetryPolicy};

const T: Duration = Duration::from_secs(30);
/// How long the launcher waits before it starts kunlun-data again: long enough for every check
/// of the outage, which take a few seconds.
const RESTART: Duration = Duration::from_secs(10);
const FUND: &str = "B001";
const ALLOCATED: &str = "B0010000001";
const SUSPENDED: &str = "B0010000002";
const CLIENT_PASSWORD: &str = "e2e-client-password-1";
const MANAGER: &str = "mgr01";
const MANAGER_PASSWORD: &str = "e2e-manager-password-1";
const MANAGER_NEW_PASSWORD: &str = "e2e-manager-password-2";
/// Idempotency key of the manager's allocation, kept by the SDK across its retries.
const REQUEST_ID: &str = "e2e-outage-r77";

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

/// Bodies of the events kunlun-system pushes to `events`' client, collected in the background.
fn collect(mut events: Events) -> Arc<Mutex<Vec<EventBody>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = seen.clone();
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            if let ManagerEvent::Server { event } = ev {
                keep.lock().unwrap().push(event.body);
            }
        }
    });
    seen
}

/// Waits until a collected event satisfies `pred`.
async fn seen_event(seen: &Arc<Mutex<Vec<EventBody>>>, what: &str, pred: impl Fn(&EventBody) -> bool) -> Result<()> {
    wait_until_async(what, T, || {
        let hit = seen.lock().unwrap().iter().any(&pred);
        async move { hit }
    })
    .await
}

/// The directory status once every consumer of `views` acknowledged `generation` as applied.
async fn applied(client: &ManagerClient, generation: u64, views: &[DirectoryView]) -> Result<DirectoryStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let st = client.directory_status().await?;
        let done = views.iter().all(|v| {
            st.consumers
                .iter()
                .any(|c| c.view == *v && c.acked_generation == Some(generation) && c.status == Some(AckStatus::Applied))
        });
        if done {
            return Ok(st);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for generation {generation} at {views:?}: {st:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The launcher's view of kunlun-data once `done` holds for it.
async fn data_when(
    cluster: &Cluster,
    what: &str,
    done: impl Fn(&LauncherChildView) -> bool,
) -> Result<LauncherChildView> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let data = cluster.launched_data().await?;
        if done(&data) {
            return Ok(data);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for kunlun-data: {what}: {data:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// kunlun-system's store mode as `/ready` reports it.
async fn store_mode(cluster: &Cluster) -> Result<String> {
    let (_, v) = cluster.system_get("/ready").await?;
    Ok(v["store"]["mode"].as_str().unwrap_or("-").to_string())
}

/// The retry queue's entry of [`REQUEST_ID`] once `done` holds for it.
async fn entry_when(client: &ManagerClient, what: &str, done: impl Fn(&QueueEntry) -> bool) -> Result<QueueEntry> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let entry = client
            .queue_snapshot()
            .entries
            .into_iter()
            .find(|e| e.request_id == REQUEST_ID);
        if let Some(e) = entry.as_ref().filter(|e| done(e)) {
            return Ok(e.clone());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the queue entry: {what}: {entry:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `SELECT COUNT(*)` of `from_where` in kunlun-data's system store.
async fn count(cluster: &Cluster, from_where: &str) -> Result<i64> {
    let rows = cluster
        .system_rows(&format!("SELECT COUNT(*) AS n FROM {from_where}"))
        .await?;
    rows.first().and_then(|r| r["n"].as_i64()).context("a count")
}

fn allocation() -> Result<Call> {
    Ok(Call::write(
        REQUEST_ID,
        Op::TransferAllocate(TransferAllocate {
            full_account: ALLOCATED.parse()?,
            asset: Asset::cash(Ccy::CNY),
            amount_minor: Some(50_000_000),
            qty: None,
            cost_basis: None,
            reason: "e2e outage".into(),
        }),
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_wait_and_suspensions_go_through_while_data_restarts() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        launcher_data: Some(RESTART),
        emergency: true,
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        // kunlun-system's launcher runs kunlun-data.
        let data = cluster.launched_data().await?;
        ensure!(data.state == ChildState::Running && data.pid.is_some() && data.restarts == 0, "{data:?}");
        let (admin, admin_events) = cluster.manager_client().await?;
        let seen = collect(admin_events);

        // Fund B001 with CNY 8,000,000.00 and its manager, two accounts, published and applied.
        admin
            .fund_create(FundCreate {
                code: FUND.into(),
                name: "Outage fund".into(),
                first_manager: Some(FirstManager::New { username: MANAGER.into(), display_name: String::new(), password: Some(Secret::new(MANAGER_PASSWORD)) }),
                initial_bank: vec![FundItem { asset: Asset::cash(Ccy::CNY), amount_minor: Some(800_000_000), qty: None, cost: None }],
            }).await?;
        for (name, want) in [("Allocated client", ALLOCATED), ("Suspended client", SUSPENDED)] {
            let created = admin
                .account_create(AccountCreate { fund_code: FUND.into(), name: name.into(), markets: vec![Market::Fx, Market::CnA], password: Some(Secret::new(CLIENT_PASSWORD)) }).await?;
            ensure!(created.account.full_account.to_string() == want, "{created:?}");
        }
        let published = admin.directory_publish(DirectoryPublish { confirm_shrink: false, reason: "e2e outage".into() }).await?;
        applied(&admin, published.generation, &[DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding]).await?;
        // The acknowledgments are stored, so no write is under way when kunlun-data stops.
        let acks = format!("directory_ack WHERE generation = {} AND status = 'applied'", published.generation);
        wait_until_async("the acknowledgments in the system store", T, || async { count(&cluster, &acks).await.is_ok_and(|n| n >= 3) }).await?;

        // The fund's manager, with a short retry schedule.
        let retry = RetryPolicy { initial_ms: 300, cap_ms: 1_500, max_ms: 120_000, queue: 20, jitter: 0.2 };
        let (mgr, _mgr_events) = cluster.manager_client_with(MANAGER, MANAGER_PASSWORD, |b| b.retry(retry.clone())).await?;
        mgr.change_password(MANAGER_PASSWORD, MANAGER_NEW_PASSWORD).await?;
        // The account that is going to be suspended is logged in through the gateway.
        let trader = cluster.internet_client_as(SUSPENDED, CLIENT_PASSWORD).await.context("the account logs in before the outage")?;

        // kunlun-data crashes; the launcher sees the exit and waits RESTART before it starts it again.
        let old_pid = cluster.crash_launched_data().await?;
        let down = data_when(&cluster, "restart scheduled", |d| d.state == ChildState::Restarting).await?;
        ensure!(down.restarts == 1 && down.next_restart_us.is_some() && down.last_exit_us.is_some(), "{down:?}");
        wait_until_async("the store leaves normal", T, || async { store_mode(&cluster).await.is_ok_and(|m| m != "normal") }).await?;

        // The manager's allocation is answered E6100; the SDK keeps it and retries with its request id.
        let pending = {
            let mgr = mgr.clone();
            let call = allocation()?;
            tokio::spawn(async move { mgr.request(call).await })
        };
        let entry = entry_when(&mgr, "retrying after E6100", |e| e.state == EntryState::Retrying && e.last_error.as_ref().is_some_and(|m| m.code == 6100)).await?;
        ensure!(
            entry.op == "transfer.allocate" && matches!(entry.reason.as_deref(), Some("data_unavailable" | "data_starting" | "in_doubt")) && entry.stoppable,
            "{entry:?}"
        );
        ensure!(count(&cluster, &format!("ledger_txn WHERE request_id = '{REQUEST_ID}'")).await? == 0, "the allocation was stored while kunlun-data was down");

        // The admin suspends the account through the emergency channel.
        let suspension = admin.account_emergency_suspend(EmergencySuspend { full_account: SUSPENDED.parse()?, reason: "e2e compromised password".into() }).await?;
        ensure!(suspension.pending_persist && suspension.generation == published.generation + 1, "{suspension:?}");
        let journal = std::fs::read_to_string(cluster.emergency_journal()).context("the emergency journal")?;
        ensure!(
            journal.lines().count() == 1 && journal.contains("\"kind\":\"suspend\"") && journal.contains(SUSPENDED) && journal.contains(&suspension.record_uid),
            "{journal}"
        );
        let (status, v) = cluster.system_get("/admin/emergency/status").await?;
        let listed = v["emergency"]["pending"].as_array().cloned().unwrap_or_default();
        ensure!(status == 200 && listed.len() == 1 && listed[0]["full_account"] == SUSPENDED, "{v}");
        seen_event(&seen, "account.emergency pending", |b| matches!(b, EventBody::AccountEmergency(e) if e.state == EmergencyState::Pending && e.record_uid == suspension.record_uid)).await?;
        let view = admin.account_get(AccountKey { full_account: SUSPENDED.parse()? }).await?;
        ensure!(view.status == AccountStatus::Suspended && view.pending_persist, "{view:?}");

        // dispatch (auth) and account (trading) apply the emergency publication; position keeps its funding view.
        let st = applied(&admin, suspension.generation, &[DirectoryView::Auth, DirectoryView::Trading]).await?;
        ensure!(st.consumers.iter().any(|c| c.view == DirectoryView::Funding && c.acked_generation == Some(published.generation)), "{st:?}");
        // dispatch closed the account's session, and its next login is refused.
        trader.wait_event("the suspended account's session is closed", T, 0, |e| matches!(e, Event::Closed { .. })).await?;
        let addr = format!("127.0.0.1:{}", cluster.ports.gateway);
        ensure!(TestClient::internet(&addr, &cluster.gateway_ca(), SUSPENDED, CLIENT_PASSWORD).await.is_err(), "the suspended account logged in again");

        // All of that happened while kunlun-data was down.
        let still = cluster.launched_data().await?;
        ensure!(still.state == ChildState::Restarting, "kunlun-data came back before the outage checks ended (raise RESTART): {still:?}");
        ensure!(!pending.is_finished(), "the allocation settled while kunlun-data was down");

        // The launcher starts kunlun-data again; kunlun-system writes the suspension first, then the allocation goes through.
        let back = data_when(&cluster, "running again", |d| d.state == ChildState::Running && d.pid.is_some_and(|p| p != old_pid)).await?;
        ensure!(back.restarts == 1, "{back:?}");
        let answer = tokio::time::timeout(T, pending).await.context("the allocation never settled")???;
        ensure!(!answer.replayed && answer.attempts >= 2 && answer.request_id.as_deref() == Some(REQUEST_ID), "{answer:?}");
        let first: TransferResult = serde_json::from_value(answer.result)?;
        ensure!(first.transfer.state.state == TransferState::Pending && first.transfer.txn.request_id == REQUEST_ID, "{first:?}");
        seen_event(&seen, "account.emergency persisted", |b| matches!(b, EventBody::AccountEmergency(e) if e.state == EmergencyState::Persisted && e.record_uid == suspension.record_uid)).await?;
        seen_event(&seen, "store.mode with the restart", |b| matches!(b, EventBody::StoreMode(m) if m.data_restarts >= 1)).await?;

        // The journal is archived once written.
        ensure!(!cluster.emergency_journal().exists(), "the journal was not archived");
        let archives: Vec<String> = std::fs
            ::read_dir(cluster.system_data_dir())?
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string()))
            .filter(|n| n.starts_with("emergency-") && n.ends_with(".persisted.jsonl"))
            .collect();
        ensure!(archives.len() == 1, "{archives:?}");

        // kunlun-data holds the suspension (written before the allocation) and the allocation once.
        let account = cluster.system_rows(&format!("SELECT status FROM sys_account WHERE full_account = '{SUSPENDED}'")).await?;
        ensure!(account.len() == 1 && account[0]["status"] == "suspended", "{account:?}");
        let publication = cluster
            .system_rows(&format!("SELECT reason, base_generation FROM directory_publication WHERE generation = {}", suspension.generation)).await?;
        ensure!(publication.len() == 1 && publication[0]["reason"] == "emergency" && publication[0]["base_generation"] == published.generation, "{publication:?}");
        ensure!(count(&cluster, &format!("directory_ack WHERE generation = {}", suspension.generation)).await? >= 2, "the acknowledgments of the emergency publication");
        let audit = cluster
            .system_rows(&format!("SELECT audit_seq, op FROM audit_log WHERE audit_uid = '{}' OR request_id = '{REQUEST_ID}' ORDER BY audit_seq", suspension.record_uid)).await?;
        let ops: Vec<&str> = audit.iter().filter_map(|r| r["op"].as_str()).collect();
        ensure!(ops == ["account.emergency_suspend", "transfer.allocate"], "the suspension is written first: {audit:?}");
        ensure!(count(&cluster, &format!("ledger_txn WHERE request_id = '{REQUEST_ID}'")).await? == 1, "one allocation");

        // The same request id again is answered from the first result.
        let again = mgr.request(allocation()?).await?;
        let replayed: TransferResult = serde_json::from_value(again.result)?;
        ensure!(again.replayed && replayed.transfer.txn.txn_uid == first.transfer.txn.txn_uid, "{replayed:?}");
        ensure!(count(&cluster, &format!("ledger_txn WHERE request_id = '{REQUEST_ID}'")).await? == 1, "still one allocation");

        // Nothing is left to write; the account stays suspended through the next publication.
        let status = admin.store_status().await?;
        ensure!(status.mode == StoreMode::Normal && status.emergency.pending_records == 0, "{status:?}");
        let next = admin.directory_publish(DirectoryPublish { confirm_shrink: false, reason: "e2e after the outage".into() }).await?;
        let st = applied(&admin, next.generation, &[DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding]).await?;
        ensure!(st.reason == Some(PublishReason::Manual) && next.generation > suspension.generation, "{st:?}");
        let view = admin.account_get(AccountKey { full_account: SUSPENDED.parse()? }).await?;
        ensure!(view.status == AccountStatus::Suspended && !view.pending_persist, "{view:?}");

        drop(trader);
        mgr.close().await;
        admin.close().await;
        Ok(())
    }.await;
    finish(cluster, result);
}
