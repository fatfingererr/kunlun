//! The store actor against a fake kunlun-data whose K28/K12 answers each test controls:
//!
//! - committed writes, idempotent replays, a 9203 refusal (not applied, not remembered);
//! - a write set in doubt: E6100 `in_doubt` (with the reference for the same request only),
//!   resent with the same uid until a `duplicate` confirms it, then replayed;
//! - 9202 blocks (E9200) until `unblock` reloads the state;
//! - a storage-check mismatch blocks;
//! - the business reconciliation: equal totals pass, a `partial` answer is skipped, a difference
//!   blocks;
//! - kunlun-data gone (E6100 `data_unavailable`), back but starting (E6100 `data_starting`);
//! - degraded until the complete state loads;
//! - the first admin, created once;
//! - answers read back from the audit trail after a restart, without one-time passwords.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use kunlun_common::manager::model::{FundStatus, Role, StoreMode};
use kunlun_common::manager::{ManagerError, ManagerErrorCode, StoreUnavailableReason};
use kunlun_common::system_store::CheckState;
use kunlun_system::metrics::SystemMetrics;
use kunlun_system::store::model::Fund;
use kunlun_system::store::{Audit, Caller, Change, PrepareFn, Prepared, Store, StoreTask, WriteOutcome};
use serde_json::json;

fn caller() -> Caller {
    Caller {
        user_id: Some(1),
        username: "admin".into(),
        role: Some(Role::Admin),
        peer_ip: Some("127.0.0.1".into()),
        session_id: Some(1),
        client_version: None,
    }
}

fn create_fund(code: &'static str) -> PrepareFn {
    Box::new(move |state, ctx| {
        if state.fund(code).is_some() {
            return Err(ManagerError::new(
                ManagerErrorCode::FundExists,
                format!("{code} exists"),
            ));
        }
        let b = Fund {
            code: code.into(),
            name: format!("Fund {code}"),
            status: FundStatus::Active,
            next_account_seq: 1,
            risk_defaults: None,
            created_us: ctx.now_us,
            created_by: Some(1),
            updated_us: ctx.now_us,
            version: 1,
        };
        let audit = Audit::new("fund.create", format!("fund:{code}")).fund(code);
        Ok(Prepared::new(
            vec![Change::Fund(b)],
            audit,
            json!({ "code": code, "temp_password": "one-time-secret" }),
        ))
    })
}

async fn write(store: &Store, rid: &str, code: &'static str) -> WriteOutcome {
    store
        .write(caller(), Some(rid.to_string()), "fund.create", create_fund(code))
        .await
}

fn start(dir: &std::path::Path, addr: &str, bootstrap: bool) -> (Store, StoreTask, Arc<SystemMetrics>) {
    let mut cfg = system_cfg(dir, addr);
    if !bootstrap {
        cfg.bootstrap.admin_password_hash.clear();
    }
    let metrics = Arc::new(SystemMetrics::default());
    let (s, t) = Store::start(&cfg, metrics.clone());
    (s, t, metrics)
}

fn reason(e: &ManagerError) -> Option<StoreUnavailableReason> {
    e.store_reason()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_commit_replay_and_refusals_are_not_applied() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::default()).await;
    let (store, task, metrics) = start(dir.path(), &addr, false);
    wait_mode(&store, StoreMode::Normal).await;

    let first = write(&store, "r-1", "B001").await.unwrap();
    assert!(!first.replayed);
    assert_eq!(first.result["temp_password"], "one-time-secret");
    assert!(store.read().fund("B001").is_some());
    assert_eq!(store.read().head_seq(), 1);
    fake.with(|s| {
        assert_eq!((s.head, s.writes, s.audit.len()), (1, 1, 1));
        assert_eq!(s.audit[0]["audit_seq"], json!(1));
        assert_eq!(s.audit[0]["request_id"], json!("r-1"));
        assert!(
            s.audit[0]["detail"]["reply"].get("temp_password").is_none(),
            "one-time passwords never reach the database"
        );
        assert_eq!(s.tables["sys_fund"].len(), 1);
    });

    // The same request again: the original answer, nothing sent.
    let again = write(&store, "r-1", "B001").await.unwrap();
    assert!(again.replayed);
    assert_eq!(again.result, first.result);
    assert_eq!(fake.with(|s| s.writes), 1);
    // The same key for another operation is refused.
    let other = store
        .write(caller(), Some("r-1".into()), "user.create", create_fund("B009"))
        .await
        .unwrap_err();
    assert_eq!(other.code, 4005);

    // An operation's own refusal sends nothing.
    let exists = write(&store, "r-2", "B001").await.unwrap_err();
    assert_eq!(exists.code, 4101);
    assert_eq!(exists.request_id.as_deref(), Some("r-2"));
    assert_eq!(fake.with(|s| s.writes), 1);

    // A 9203 refusal is not applied and not remembered: the retry goes through.
    fake.with(|s| s.reject_next = Some(9203));
    let refused = write(&store, "r-3", "B002").await.unwrap_err();
    assert_eq!(refused.code, 9203);
    assert!(store.read().fund("B002").is_none());
    assert_eq!(store.mode().mode, StoreMode::Normal);
    write(&store, "r-3", "B002").await.unwrap();
    assert_eq!(store.read().head_seq(), 2);
    assert_eq!(
        (
            metrics.writes.get("committed"),
            metrics.writes.get("replayed"),
            metrics.writes.get("rejected")
        ),
        (2, 1, 1)
    );
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_in_doubt_is_resent_until_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::default()).await;
    let (store, task, metrics) = start(dir.path(), &addr, false);
    wait_mode(&store, StoreMode::Normal).await;

    // kunlun-data commits but answers after the request timeout.
    fake.with(|s| s.late_ms = Some(4_000));
    let e = write(&store, "r-1", "B001").await.unwrap_err();
    assert_eq!((e.code, reason(&e)), (6100, Some(StoreUnavailableReason::InDoubt)));
    let mine = e.in_doubt.clone().expect("the request in doubt carries its write set");
    assert_eq!(store.mode().mode, StoreMode::InDoubt);
    assert!(
        store.read().fund("B001").is_none(),
        "not applied before it is confirmed"
    );
    assert_eq!(
        store.status_view().in_doubt.as_ref().map(|d| d.write_set_uid.clone()),
        Some(mine.write_set_uid.clone())
    );

    // Other writes are refused meanwhile, without the reference; the same request gets it.
    let other = write(&store, "r-2", "B002").await.unwrap_err();
    assert_eq!(
        (reason(&other), other.in_doubt.clone()),
        (Some(StoreUnavailableReason::InDoubt), None)
    );
    assert!(other.retriable);
    let same = write(&store, "r-1", "B001").await.unwrap_err();
    assert_eq!(same.in_doubt, Some(mine.clone()));

    // kunlun-data answers again: the resend is a duplicate and confirms the write set.
    fake.with(|s| s.late_ms = None);
    wait_mode(&store, StoreMode::Normal).await;
    assert!(store.read().fund("B001").is_some());
    assert_eq!(store.read().head_seq(), 1);
    assert!(metrics.resolved.get("duplicate") >= 1);
    assert!(fake.with(|s| s.writes) >= 2, "resent with the same uid");
    assert_eq!(fake.with(|s| s.committed.len()), 1, "committed once");

    let replay = write(&store, "r-1", "B001").await.unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result["code"], "B001");
    write(&store, "r-2", "B002").await.unwrap();
    assert_eq!(store.read().head_seq(), 2);
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sequence_gap_blocks_until_unblocked_and_reloaded() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::default()).await;
    let (store, task, metrics) = start(dir.path(), &addr, false);
    wait_mode(&store, StoreMode::Normal).await;
    write(&store, "r-1", "B001").await.unwrap();

    // Another writer moved the store.
    fake.with(|s| {
        s.head += 5;
        let row = json!({"code": "B009", "name": "Elsewhere", "status": "active", "next_account_seq": 1, "risk_defaults": null,
                         "created_us": 1, "created_by": null, "updated_us": 1, "version": 1});
        s.tables.get_mut("sys_fund").unwrap().insert("[\"B009\"]".into(), row.as_object().unwrap().clone());
    });
    let e = write(&store, "r-2", "B002").await.unwrap_err();
    assert_eq!(e.code, 9200);
    assert_eq!(store.mode().mode, StoreMode::Blocked);
    assert!(store.mode().reason.unwrap().contains("E9202"));
    assert_eq!(write(&store, "r-3", "B003").await.unwrap_err().code, 9200);
    assert!(metrics.writes.get("blocked") >= 2);

    store.unblock().await.unwrap();
    wait_mode(&store, StoreMode::Normal).await;
    assert!(store.read().fund("B009").is_some(), "the state was loaded again");
    assert_eq!(store.read().head_seq(), 6);
    write(&store, "r-4", "B004").await.unwrap();
    assert_eq!(fake.with(|s| s.head), 7);
    // Unblocking a store that is not blocked changes nothing.
    store.unblock().await.unwrap();
    assert_eq!(store.mode().mode, StoreMode::Normal);
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_storage_check_mismatch_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::default()).await;
    let (store, task, _) = start(dir.path(), &addr, false);
    wait_mode(&store, StoreMode::Normal).await;
    fake.with(|s| s.last_check = Some(CheckState::Mismatch));
    wait_mode(&store, StoreMode::Blocked).await;
    assert_eq!(write(&store, "r-1", "B001").await.unwrap_err().code, 9200);
    assert_eq!(
        store.status_view().data.and_then(|d| d.last_check),
        Some(CheckState::Mismatch)
    );
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reconciliation_passes_skips_a_partial_answer_and_blocks_on_a_difference() {
    use kunlun_common::data_query::system::{DigestAnswer, DigestBalance, SystemQueryResult};
    use kunlun_common::manager::model::{Asset, Bucket, Holder};
    use kunlun_common::position::Ccy;
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let st: Arc<Mutex<FakeState>> = Arc::default();
    let empty = DigestAnswer {
        request_id: 0,
        result: SystemQueryResult::Ok,
        max_seq: 0,
        partial: false,
        balances: vec![],
        lots: vec![],
        txn_states: vec![],
        detail: String::new(),
    };
    st.lock().unwrap().digest = Some(empty.clone());
    let fake = FakeData::start(&addr, st).await;
    let (store, task, metrics) = start(dir.path(), &addr, false);
    wait_mode(&store, StoreMode::Normal).await;
    // An empty ledger and no posting at kunlun-data agree.
    store.reconcile_now().await;
    wait_until("the first reconciliation", || metrics.reconciliations.get("ok") == 1).await;
    // kunlun-data cannot read its NAS: skipped.
    fake.with(|s| {
        s.digest = Some(DigestAnswer {
            partial: true,
            ..empty.clone()
        })
    });
    store.reconcile_now().await;
    wait_until("the partial answer", || metrics.reconciliations.get("partial") == 1).await;
    assert_eq!(store.mode().mode, StoreMode::Normal);
    // Postings memory does not know about: blocked.
    let posted = |holder: Holder, bucket: Bucket, v: i64| DigestBalance {
        holder,
        bucket,
        asset: Asset::cash(Ccy::CNY),
        sum_minor: Some(v),
        sum_qty: None,
    };
    fake.with(|s| {
        s.digest = Some(DigestAnswer {
            balances: vec![
                posted(Holder::Ext, Bucket::Ext, -100),
                posted(Holder::bank("B001").unwrap(), Bucket::Free, 100),
            ],
            ..empty.clone()
        })
    });
    store.reconcile_now().await;
    wait_mode(&store, StoreMode::Blocked).await;
    assert_eq!(metrics.reconciliations.get("mismatch"), 1);
    assert!(store
        .mode()
        .reason
        .unwrap()
        .contains("B:B001 free cash:CNY: kunlun-data 100, memory 0"));
    let e = write(&store, "r-1", "B001").await.unwrap_err();
    assert_eq!(e.code, 9200);
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_unavailable_then_starting_then_back() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::default()).await;
    let (store, task, _) = start(dir.path(), &addr, false);
    wait_mode(&store, StoreMode::Normal).await;
    write(&store, "r-1", "B001").await.unwrap();

    let st = fake.stop().await;
    wait_mode(&store, StoreMode::DataUnavailable).await;
    let e = write(&store, "r-2", "B002").await.unwrap_err();
    assert_eq!(
        (e.code, reason(&e), e.retry_after_ms, e.in_doubt.clone()),
        (6100, Some(StoreUnavailableReason::DataUnavailable), Some(1_000), None)
    );
    assert!(e.since_us.is_some());
    let writes = st.lock().unwrap().writes;

    // Back, but its system store is starting.
    st.lock().unwrap().open_not_ready = true;
    let fake = FakeData::start(&addr, st).await;
    wait_mode(&store, StoreMode::DataStarting).await;
    let e = write(&store, "r-2", "B002").await.unwrap_err();
    assert_eq!(
        (reason(&e), e.retry_after_ms),
        (Some(StoreUnavailableReason::DataStarting), Some(500))
    );
    assert_eq!(
        fake.with(|s| s.writes),
        writes,
        "nothing was sent while kunlun-data could not take it"
    );

    fake.with(|s| s.open_not_ready = false);
    wait_mode(&store, StoreMode::Normal).await;
    write(&store, "r-2", "B002").await.unwrap();
    assert_eq!(store.read().head_seq(), 2);
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn degraded_until_the_complete_state_loads() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let (store, task, metrics) = start(dir.path(), &addr, false);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(store.mode().mode, StoreMode::Degraded);
    let e = write(&store, "r-1", "B001").await.unwrap_err();
    assert_eq!(reason(&e), Some(StoreUnavailableReason::Degraded));

    // kunlun-data answers but cannot read its complete state.
    let st = Arc::new(Mutex::new(FakeState {
        incomplete: true,
        ..FakeState::default()
    }));
    let fake = FakeData::start(&addr, st).await;
    wait_until("a failed load", || metrics.loads.get("failed") >= 1).await;
    // The failure count rises before the failure's reason is stored.
    wait_until("the incomplete state as the reason", || {
        store.mode().reason.is_some_and(|r| r.contains("complete = false"))
    })
    .await;
    assert_eq!(store.mode().mode, StoreMode::Degraded);

    fake.with(|s| s.incomplete = false);
    wait_mode(&store, StoreMode::Normal).await;
    write(&store, "r-1", "B001").await.unwrap();
    task.stop().await;
    fake.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_admin_is_created_once_and_answers_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(&addr, Arc::default()).await;
    let (store, task, _) = start(dir.path(), &addr, true);
    wait_mode(&store, StoreMode::Normal).await;
    wait_until("the first admin", || store.read().has_admin()).await;
    let admin = store.read().user_by_name("admin").cloned().unwrap();
    assert_eq!(
        (admin.id, admin.role, admin.must_change_password),
        (1, Role::Admin, false)
    );
    fake.with(|s| {
        assert_eq!(s.tables["sys_user"].len(), 1);
        assert_eq!(s.audit[0]["op"], "bootstrap.admin");
        assert!(s.audit[0]["actor_user_id"].is_null());
    });
    let first = write(&store, "r-1", "B001").await.unwrap();
    assert_eq!(first.result["temp_password"], "one-time-secret");
    task.stop().await;

    // A new process: the admin exists, so none is created; the answer of r-1 comes back from
    // the audit trail, without the one-time password.
    let (store, task, _) = start(dir.path(), &addr, true);
    wait_mode(&store, StoreMode::Normal).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.with(|s| s.tables["sys_user"].len()), 1);
    assert_eq!(fake.with(|s| s.committed.len()), 2);
    let replay = write(&store, "r-1", "B001").await.unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.result, json!({ "code": "B001" }));
    task.stop().await;
    fake.stop().await;
}
