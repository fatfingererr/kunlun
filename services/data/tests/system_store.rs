//! The system store on SQLite: K28 `open`/`write`/`status` with fencing, sequence checks,
//! duplicates and the table catalog; a restart; the `system_*` queries with fund scopes and the
//! digest; a NAS outage (a SQLite file behind a pool handle the test switches off and on) with
//! buffering, merged reads, replay in order, a commit of unknown outcome, a restored NAS caught
//! by the watermark; and the store end to end on the data listener of a running service.

mod client;
mod system_fixture;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use client::{free_addr, http_get, metric, wait_ready};
use kunlun_common::data_query::system::{
    AuditPage, AuditQuery, DigestAnswer, DigestQuery, LedgerEventsPage, LedgerEventsQuery, LedgerTxnAnswer,
    LedgerTxnQuery, PublicationAnswer, PublicationQuery, PublicationsPage, PublicationsQuery, SystemQueryResult,
    SystemStatePage, SystemStateQuery,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::directory::DirectoryView;
use kunlun_common::manager::model::{Asset, Bucket, Holder, TransferKind, TransferState};
use kunlun_common::position::{Ccy, FundScope};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::system_store::{
    CheckState, Committed, DataStoreMode, Durability, NasState, OpenReply, OpenRequest, StatusReply, StoreRequest,
    WriteReply,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE, STATUS_ERR};
use kunlun_data::app;
use kunlun_data::config::{DataConfig, DbBackend};
use kunlun_data::system_store::query::{self as sq, Sources};
use kunlun_data::system_store::sql;
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DbTarget, SqliteLocation};
use serde_json::{json, Value};
use system_fixture::*;
use tokio::sync::{oneshot, watch};

const WAIT: Duration = Duration::from_secs(15);

fn state(table: &str, cursor: Option<&str>, limit: u32) -> DataQuery {
    DataQuery::SystemState(SystemStateQuery {
        request_id: 1,
        table: table.into(),
        cursor: cursor.map(str::to_string),
        limit,
        as_of_seq: None,
    })
}

fn only(codes: &[&str]) -> FundScope {
    FundScope::Only(codes.iter().map(|c| c.to_string()).collect())
}

fn rejected(r: &WriteReply) -> u32 {
    match r {
        WriteReply::Rejected(r) => r.code,
        other => panic!("not rejected: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_are_fenced_numbered_deduplicated_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;

    let o = open(&store, "boot-1").await;
    assert_eq!(
        (o.epoch, o.head_seq, o.publication_head, o.mode, o.nas, o.schema_version),
        (
            1,
            0,
            0,
            DataStoreMode::Sqlite,
            NasState::None,
            kunlun_system_schema::SCHEMA_VERSION
        )
    );
    assert_eq!(o.last_write_set_uid, None);
    let wrong = StoreRequest::Open(OpenRequest {
        boot_id: "boot-x".into(),
        schema_version: kunlun_system_schema::SCHEMA_VERSION + 1,
    });
    match call::<OpenReply>(&store, &wrong).await {
        OpenReply::Rejected(r) => assert_eq!(r.code, 9203),
        other => panic!("{other:?}"),
    }

    let w1 = first(1);
    assert_eq!(
        write(&store, &w1).await,
        WriteReply::Committed(Committed {
            durable: Durability::Sqlite,
            head_seq: 10
        })
    );
    // A resend is a duplicate, whatever its epoch, and changes nothing.
    assert_eq!(
        write(&store, &w1).await,
        WriteReply::Duplicate(Committed {
            durable: Durability::Sqlite,
            head_seq: 10
        })
    );

    // A second open raises the epoch; the first writer is fenced off.
    let o = open(&store, "boot-2").await;
    assert_eq!((o.epoch, o.head_seq, o.publication_head), (2, 10, 1));
    assert_eq!(o.last_write_set_uid.as_deref(), Some(ws_uid(1).as_str()));
    assert_eq!(rejected(&write(&store, &second(1, 10)).await), 9201);
    assert_eq!(
        write(&store, &w1).await,
        WriteReply::Duplicate(Committed {
            durable: Durability::Sqlite,
            head_seq: 10
        }),
        "a stale writer's resend is still a duplicate"
    );
    // A gap or an overlap of the sequence.
    assert_eq!(rejected(&write(&store, &second(2, 9)).await), 9202);
    assert_eq!(rejected(&write(&store, &second(2, 11)).await), 9202);

    // The table catalog.
    let mut bad = second(2, 10);
    bad.inserts.insert("sys_widget".into(), vec![row(json!({"id": 1}))]);
    assert_eq!(rejected(&write(&store, &bad).await), 9203);
    let mut bad = second(2, 10);
    bad.upserts.insert("audit_log".into(), vec![audit(9, 9, None, "x")]);
    assert_eq!(
        rejected(&write(&store, &bad).await),
        9203,
        "append-only tables only take inserts"
    );
    let mut bad = third(2, 10);
    bad.inserts.get_mut("ledger_posting").unwrap()[1].insert("delta_minor".into(), json!(199_999_999));
    let r = write(&store, &bad).await;
    assert_eq!(rejected(&r), 9203);
    assert!(format!("{r:?}").contains("do not balance"), "{r:?}");
    // A row the database refuses (a transaction uid stored before) is 9203 and nothing is written.
    let mut bad = third(2, 10);
    bad.inserts.get_mut("ledger_txn").unwrap()[0].insert("txn_uid".into(), json!(txn_uid(1)));
    let r = write(&store, &bad).await;
    assert_eq!(rejected(&r), 9203);
    assert!(format!("{r:?}").contains("refused"), "{r:?}");
    // Malformed and oversized requests.
    let (code, bytes) = store.call(b"\x18{\"op\":\"truncate\"}".to_vec(), peer()).await;
    assert_eq!(code, kunlun_common::uds_mux_protocol::STATUS_OK);
    assert_eq!(rejected(&serde_json::from_slice(&bytes).unwrap()), 9203);
    let mut big = second(2, 10);
    big.inserts.get_mut("audit_log").unwrap()[0].insert("detail".into(), json!("x".repeat(1 << 20)));
    assert_eq!(rejected(&write(&store, &big).await), 9203);
    // A source outside the allow-list.
    let (code, bytes) = store
        .call(StoreRequest::Status.encode().unwrap(), "10.0.0.9:1".parse().unwrap())
        .await;
    assert_eq!((code, bytes.as_slice()), (STATUS_ERR, &b"peer not allowed"[..]));

    // Nothing of the refused write sets was stored; the next one in sequence commits.
    assert_eq!(
        write(&store, &second(2, 10)).await,
        WriteReply::Committed(Committed {
            durable: Durability::Sqlite,
            head_seq: 13
        })
    );
    let s = status(&store).await;
    assert_eq!(
        (s.mode, s.nas, s.epoch, s.head_seq, s.buffer_rows),
        (DataStoreMode::Sqlite, NasState::None, 2, 13, 0)
    );
    let page: SystemStatePage = ask(&store, state("audit_log", None, 0)).await;
    assert_eq!(
        page.rows.len(),
        4,
        "three rows of the first write set and one of the second"
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_keeps_the_head_the_epoch_and_the_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    open(&store, "a").await;
    open(&store, "b").await;
    assert!(write(&store, &first(2)).await.stored().is_some());
    assert!(write(&store, &second(2, 10)).await.stored().is_some());
    rt.close(Duration::from_secs(5)).await;

    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    let s = status(&store).await;
    assert_eq!((s.epoch, s.head_seq), (2, 13));
    let o = open(&store, "c").await;
    assert_eq!((o.epoch, o.head_seq, o.publication_head), (3, 13, 1));
    assert_eq!(o.last_write_set_uid, Some(ws_uid(2)));
    assert_eq!(
        write(&store, &first(3)).await,
        WriteReply::Duplicate(Committed {
            durable: Durability::Sqlite,
            head_seq: 13
        })
    );
    assert_eq!(
        write(&store, &third(3, 13)).await,
        WriteReply::Committed(Committed {
            durable: Durability::Sqlite,
            head_seq: 16
        })
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queries_page_by_key_and_keep_to_the_fund_scope() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    open(&store, "q").await;
    assert!(write(&store, &first(1)).await.stored().is_some());
    assert!(write(&store, &second(1, 10)).await.stored().is_some());
    assert!(write(&store, &third(1, 13)).await.stored().is_some());

    // State pages ascend by key; the cursor is the text form of the last key.
    let p: SystemStatePage = ask(&store, state("sys_fund", None, 1)).await;
    assert_eq!(
        (p.result, p.rows.len(), p.has_more, p.complete, p.as_of_seq),
        (SystemQueryResult::Ok, 1, true, true, 16)
    );
    assert_eq!(p.rows[0]["code"], B1);
    assert_eq!(
        p.rows[0]["risk_defaults"],
        json!({"max_order": 100}),
        "JSON columns come back as JSON"
    );
    assert_eq!(p.next_cursor.as_deref(), Some(r#"["B001"]"#));
    let p: SystemStatePage = ask(&store, state("sys_fund", p.next_cursor.as_deref(), 1)).await;
    assert_eq!((p.rows.len(), p.has_more), (1, false));
    assert_eq!(p.rows[0]["code"], B2);
    let p: SystemStatePage = ask(&store, state("sys_user", None, 0)).await;
    assert_eq!(
        p.rows.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
        [json!(1), json!(2)]
    );
    assert_eq!(
        p.rows[1]["must_change_password"], true,
        "booleans come back as booleans"
    );
    let p: SystemStatePage = ask(&store, state("sys_user_fund", None, 0)).await;
    assert_eq!(p.rows.len(), 1, "the revoked assignment is gone");
    assert_eq!(p.next_cursor.as_deref(), Some(r#"[2,"B001"]"#));
    let p: SystemStatePage = ask(&store, state("sys_account", None, 0)).await;
    assert_eq!(
        (p.rows[0]["version"].clone(), p.rows[0]["status"].clone()),
        (json!(3), json!("active"))
    );
    assert!(!p.rows[0].contains_key("password_hash"), "NULL columns are left out");
    let p: SystemStatePage = ask(&store, state("bank_lot", None, 0)).await;
    assert_eq!(p.rows[0]["px"], "1500", "decimals come back in their shortest form");
    for (q, why) in [
        (state("system_store_head", None, 0), "not in the system store's catalog"),
        (state("sys_fund", Some("B001"), 0), "JSON array"),
    ] {
        let p: SystemStatePage = ask(&store, q).await;
        assert_eq!(p.result, SystemQueryResult::Invalid);
        assert!(p.detail.contains(why), "{}", p.detail);
    }

    // Ledger events within the scope, newest first.
    let events = |funds: FundScope| LedgerEventsQuery::new(2, funds);
    let p: LedgerEventsPage = ask(&store, DataQuery::SystemLedgerEvents(events(only(&[B1])))).await;
    assert_eq!(p.rows.iter().map(|r| r.event_seq).collect::<Vec<_>>(), [3, 1]);
    assert!(p.rows.iter().all(|r| r.fund_code == B1 && !r.pending_replay));
    assert_eq!(p.rows[0].txn_kind, TransferKind::Allocate);
    assert_eq!(p.rows[0].to_holder, Holder::Account(ACCOUNT.parse().unwrap()));
    let p: LedgerEventsPage = ask(&store, DataQuery::SystemLedgerEvents(events(FundScope::All))).await;
    assert_eq!(p.rows.iter().map(|r| r.event_seq).collect::<Vec<_>>(), [3, 2, 1]);
    let p: LedgerEventsPage = ask(&store, DataQuery::SystemLedgerEvents(events(only(&[])))).await;
    assert!(
        p.rows.is_empty() && p.result == SystemQueryResult::Ok,
        "an empty scope sees nothing"
    );
    let p: LedgerEventsPage = ask(
        &store,
        DataQuery::SystemLedgerEvents(LedgerEventsQuery {
            limit: 2,
            ..events(FundScope::All)
        }),
    )
    .await;
    assert_eq!((p.rows.len(), p.has_more, p.next_cursor), (2, true, Some(2)));
    let p: LedgerEventsPage = ask(
        &store,
        DataQuery::SystemLedgerEvents(LedgerEventsQuery {
            cursor: Some(2),
            ..events(FundScope::All)
        }),
    )
    .await;
    assert_eq!(p.rows.iter().map(|r| r.event_seq).collect::<Vec<_>>(), [1]);
    for (q, want) in [
        (
            LedgerEventsQuery {
                account: Some(ACCOUNT.parse().unwrap()),
                ..events(FundScope::All)
            },
            vec![3],
        ),
        (
            LedgerEventsQuery {
                txn_kind: Some(TransferKind::Fund),
                ..events(FundScope::All)
            },
            vec![2, 1],
        ),
        (
            LedgerEventsQuery {
                state: Some(TransferState::Pending),
                ..events(FundScope::All)
            },
            vec![3],
        ),
        (
            LedgerEventsQuery {
                symbol: Some("600519".into()),
                ..events(FundScope::All)
            },
            vec![2],
        ),
        (
            LedgerEventsQuery {
                ccy: Some(Ccy::CNY),
                ..events(FundScope::All)
            },
            vec![3, 1],
        ),
        (
            LedgerEventsQuery {
                from_us: Some(1_002),
                to_us: Some(1_003),
                ..events(FundScope::All)
            },
            vec![3, 2],
        ),
    ] {
        let p: LedgerEventsPage = ask(&store, DataQuery::SystemLedgerEvents(q.clone())).await;
        assert_eq!(p.rows.iter().map(|r| r.event_seq).collect::<Vec<_>>(), want, "{q:?}");
    }

    // One transaction with all its rows; outside the scope it does not exist.
    let txn = |funds| {
        DataQuery::SystemLedgerTxn(LedgerTxnQuery {
            request_id: 3,
            txn_uid: txn_uid(2),
            funds,
        })
    };
    let a: LedgerTxnAnswer = ask(&store, txn(only(&[B1]))).await;
    assert_eq!((a.result, a.txn.is_none()), (SystemQueryResult::NotFound, true));
    let a: LedgerTxnAnswer = ask(&store, txn(only(&[B2]))).await;
    let d = a.txn.unwrap();
    assert_eq!(
        (d.txn.txn_seq, d.txn.asset.clone(), d.state.state),
        (2, Asset::stock("600519"), TransferState::Effective)
    );
    assert_eq!(
        (d.txn.cost_px.as_deref(), d.txn.cost_tax.as_deref()),
        (Some("1500"), Some("0.5"))
    );
    assert_eq!(
        (d.events.len(), d.postings.len(), d.lots.len(), d.pending_replay),
        (1, 2, 1, false)
    );
    assert_eq!(d.lots[0].qty, 3_000_000);

    // Audit: rows without a fund only with every fund.
    let audit_q = |funds| {
        DataQuery::SystemAudit(AuditQuery {
            request_id: 4,
            funds,
            actor: None,
            op: None,
            from_us: None,
            to_us: None,
            cursor: None,
            limit: 0,
        })
    };
    let p: AuditPage = ask(&store, audit_q(only(&[B1]))).await;
    assert_eq!(p.rows.iter().map(|r| r.audit_seq).collect::<Vec<_>>(), [5, 4, 1]);
    assert_eq!(p.rows[1].after, Some(json!({"status": "suspended", "version": 2})));
    let p: AuditPage = ask(&store, audit_q(FundScope::All)).await;
    assert_eq!(p.rows.len(), 5);

    // Publications and one publication with its stored push and acknowledgment.
    let p: PublicationsPage = ask(
        &store,
        DataQuery::SystemPublications(PublicationsQuery {
            request_id: 5,
            cursor: None,
            limit: 0,
        }),
    )
    .await;
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.rows[0].digests.auth, auth_push(1).manifest.digest);
    let a: PublicationAnswer = ask(
        &store,
        DataQuery::SystemPublication(PublicationQuery {
            request_id: 6,
            generation: 1,
            views: vec![DirectoryView::Auth],
        }),
    )
    .await;
    assert_eq!((a.result, a.pushes.len(), a.acks.len()), (SystemQueryResult::Ok, 1, 1));
    assert_eq!(a.pushes[0], auth_push(1));
    assert!(a.pushes[0].validate().is_ok());
    let a: PublicationAnswer = ask(
        &store,
        DataQuery::SystemPublication(PublicationQuery {
            request_id: 6,
            generation: 9,
            views: vec![],
        }),
    )
    .await;
    assert_eq!(a.result, SystemQueryResult::NotFound);

    // The digest recomputed from the ledger.
    let d: DigestAnswer = ask(&store, DataQuery::SystemDigest(DigestQuery { request_id: 7 })).await;
    assert_eq!((d.result, d.max_seq, d.partial), (SystemQueryResult::Ok, 16, false));
    let bal = |h: &str, b: Bucket| {
        d.balances
            .iter()
            .find(|x| x.holder.to_string() == h && x.bucket == b)
            .cloned()
    };
    assert_eq!(bal("EXT", Bucket::Ext).unwrap().sum_minor, Some(-1_000_000_000));
    assert_eq!(bal("B:B001", Bucket::Free).unwrap().sum_minor, Some(800_000_000));
    assert_eq!(bal("B:B001", Bucket::Reserved).unwrap().sum_minor, Some(200_000_000));
    assert_eq!(bal("B:B002", Bucket::Free).unwrap().sum_qty, Some(3_000_000));
    assert_eq!(d.lots.len(), 1);
    assert_eq!((d.lots[0].batch_id.as_str(), d.lots[0].qty), ("B-2", 3_000_000));
    assert_eq!(
        d.txn_states.iter().map(|s| s.state).collect::<Vec<_>>(),
        [
            TransferState::Effective,
            TransferState::Effective,
            TransferState::Pending
        ]
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_cost_basis_and_the_transfer_pnl_are_stored_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    open(&store, "basis").await;
    assert!(write(&store, &first(1)).await.stored().is_some());
    // The catalog refuses a negative cost basis and a transfer PnL that is not a decimal.
    let mut bad = fourth(1, 10);
    bad.inserts.get_mut("ledger_txn").unwrap()[0].insert("basis_px".into(), json!("-1499.9975"));
    let r = write(&store, &bad).await;
    assert_eq!(rejected(&r), 9203);
    assert!(format!("{r:?}").contains("ledger_txn.basis_px"), "{r:?}");
    let mut bad = fourth(1, 10);
    bad.inserts.get_mut("ledger_event").unwrap()[1].insert("transfer_pnl".into(), json!("-1e3"));
    assert_eq!(rejected(&write(&store, &bad).await), 9203);
    assert_eq!(
        write(&store, &fourth(1, 10)).await,
        WriteReply::Committed(Committed {
            durable: Durability::Sqlite,
            head_seq: 13
        })
    );

    // system_state: the columns in their shortest form, left out where NULL.
    let p: SystemStatePage = ask(&store, state("ledger_txn", None, 0)).await;
    let by_seq = |rows: &[kunlun_common::system_store::Row], k: &str, n: i64| {
        rows.iter().find(|r| r[k] == json!(n)).cloned().unwrap()
    };
    assert_eq!(by_seq(&p.rows, "txn_seq", 4)["basis_px"], "1499.9975");
    assert!(
        !by_seq(&p.rows, "txn_seq", 2).contains_key("basis_px"),
        "a fund of shares has none"
    );
    let p: SystemStatePage = ask(&store, state("ledger_event", None, 0)).await;
    assert_eq!(
        by_seq(&p.rows, "event_seq", 5)["transfer_pnl"],
        "-1250",
        "a negative decimal reads back short"
    );
    assert!(!by_seq(&p.rows, "event_seq", 4).contains_key("transfer_pnl"));
    let p: SystemStatePage = ask(&store, state("ledger_txn_state", None, 0)).await;
    let st = |uid: String| p.rows.iter().find(|r| r["txn_uid"] == json!(uid)).cloned().unwrap();
    assert_eq!(st(txn_uid(4))["transfer_pnl"], "-1250", "the state carries it too");
    assert!(!st(txn_uid(2)).contains_key("transfer_pnl"));

    // The ledger queries carry them typed.
    let p: LedgerEventsPage = ask(
        &store,
        DataQuery::SystemLedgerEvents(LedgerEventsQuery::new(2, only(&[B2]))),
    )
    .await;
    let pnl: Vec<(u64, Option<String>)> = p.rows.iter().map(|r| (r.event_seq, r.transfer_pnl.clone())).collect();
    assert_eq!(pnl, [(5, Some("-1250".to_string())), (4, None), (2, None)]);
    let a: LedgerTxnAnswer = ask(
        &store,
        DataQuery::SystemLedgerTxn(LedgerTxnQuery {
            request_id: 3,
            txn_uid: txn_uid(4),
            funds: only(&[B2]),
        }),
    )
    .await;
    let d = a.txn.unwrap();
    assert_eq!(
        (d.txn.basis_px.as_deref(), d.txn.req_qty, d.state.state),
        (Some("1499.9975"), Some(500_000), TransferState::Effective)
    );
    assert_eq!(d.state.transfer_pnl.as_deref(), Some("-1250"));
    assert_eq!(
        d.events.iter().map(|e| e.transfer_pnl.clone()).collect::<Vec<_>>(),
        [None, Some("-1250".to_string())]
    );
    let a: LedgerTxnAnswer = ask(
        &store,
        DataQuery::SystemLedgerTxn(LedgerTxnQuery {
            request_id: 4,
            txn_uid: txn_uid(2),
            funds: FundScope::All,
        }),
    )
    .await;
    let d = a.txn.unwrap();
    assert_eq!((d.txn.basis_px, d.events[0].transfer_pnl.clone()), (None, None));
    rt.close(Duration::from_secs(5)).await;
}

fn risk_event(
    id: i64,
    account: &str,
    version: i64,
    target: (&str, Option<&str>, Option<&str>, Option<&str>),
    op: &str,
    role: &str,
    user: Option<i64>,
) -> kunlun_common::system_store::Row {
    let (kind, ccy, market, symbol) = target;
    let key = match kind {
        "limit" => format!("limit:{}", ccy.unwrap()),
        _ => format!("level:{}:{}", market.unwrap(), symbol.unwrap()),
    };
    row(
        json!({"event_id": id, "day": "2026-11-10", "full_account": account, "fund_code": &account[..4], "version": version, "op": op,
               "target_kind": kind, "ccy": ccy, "market": market, "symbol": symbol, "target_key": key,
               "before_json": null, "after_json": {"mode": "pct", "pct_bp": 5000, "source": "manager"}, "base_json": {"base_cash": "1200000"},
               "reason": "test", "actor_user_id": user, "actor_role": role, "peer_ip": null, "request_id": format!("r-{id}"), "created_us": 3_000 + id}),
    )
}

fn risk_baseline_row(day: &str, account: &str, cash: &str) -> kunlun_common::system_store::Row {
    row(
        json!({"day": day, "full_account": account, "fund_code": &account[..4], "cash_json": [{"ccy": "CNY", "cash": cash, "margin": "0"}],
               "positions_json": [{"market": "cna", "symbol": "600519", "qty": 100, "q_open": 100}], "markets": ["cna"], "modes": {"cna": "shadow"},
               "reply_seq_hwm": 77, "generation": 41, "funding_generation": 41, "synced_us": 9_000}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn risk_queries_read_the_events_newest_first_and_the_newest_baseline() {
    use kunlun_common::data_query::system::{RiskBaselinePage, RiskBaselineQuery, RiskEventsPage, RiskEventsQuery};
    use kunlun_common::manager::model::{RiskTargetKind, Role};
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    open(&store, "r").await;
    assert!(write(&store, &first(1)).await.stored().is_some());
    let other = "B0020000001";
    let events = vec![
        risk_event(
            11,
            ACCOUNT,
            1,
            ("limit", Some("CNY"), None, None),
            "risk.set_limit",
            "manager",
            Some(2),
        ),
        risk_event(
            12,
            ACCOUNT,
            2,
            ("level", None, Some("cna"), Some("600519")),
            "risk.set_levels",
            "manager",
            Some(2),
        ),
        risk_event(
            13,
            ACCOUNT,
            2,
            ("level", None, Some("cna"), Some("000001")),
            "risk.set_levels",
            "manager",
            Some(2),
        ),
        risk_event(
            14,
            ACCOUNT,
            3,
            ("limit", Some("CNY"), None, None),
            "system.funding_adj",
            "system",
            None,
        ),
        risk_event(
            15,
            other,
            1,
            ("limit", Some("USD"), None, None),
            "risk.set_limit",
            "admin",
            Some(1),
        ),
    ];
    let ws = write_set(
        4,
        1,
        10,
        5,
        vec![("risk_setting_event", events.clone())],
        vec![(
            "risk_baseline",
            vec![
                risk_baseline_row("2026-11-09", ACCOUNT, "1000000"),
                risk_baseline_row("2026-11-10", ACCOUNT, "1200000"),
                risk_baseline_row("2026-11-10", other, "5"),
            ],
        )],
        vec![],
    );
    assert!(write(&store, &ws).await.stored().is_some());
    // The same target of one version twice is refused by the unique key.
    let dup = write_set(
        5,
        1,
        15,
        1,
        vec![(
            "risk_setting_event",
            vec![risk_event(
                16,
                ACCOUNT,
                3,
                ("limit", Some("CNY"), None, None),
                "risk.set_limit",
                "manager",
                Some(2),
            )],
        )],
        vec![],
        vec![],
    );
    assert!(
        write(&store, &dup).await.stored().is_none(),
        "the unique key of (account, version, target)"
    );

    let q = |f: fn(RiskEventsQuery) -> RiskEventsQuery| {
        DataQuery::SystemRiskEvents(f(RiskEventsQuery::new(21, FundScope::All)))
    };
    let ids = |p: &RiskEventsPage| p.rows.iter().map(|r| r.event_id).collect::<Vec<_>>();
    let p: RiskEventsPage = ask(&store, q(|q| q)).await;
    assert_eq!(ids(&p), [15, 14, 13, 12, 11]);
    let e = &p.rows[1];
    assert_eq!(
        (e.op.as_str(), e.actor_role, e.actor_user_id, e.target_kind),
        ("system.funding_adj", None, None, RiskTargetKind::Limit),
        "the role system reads as none"
    );
    assert_eq!(
        (
            e.after["pct_bp"].clone(),
            e.base.clone(),
            e.before.clone(),
            e.pending_replay
        ),
        (json!(5000), Some(json!({"base_cash": "1200000"})), None, false)
    );
    assert_eq!(
        (p.rows[0].actor_role, p.rows[0].ccy),
        (Some(Role::Admin), Some(Ccy::USD))
    );
    for (query, want) in [
        (
            q(|q| RiskEventsQuery {
                funds: FundScope::Only(vec!["B001".into()]),
                ..q
            }),
            vec![14, 13, 12, 11],
        ),
        (
            q(|q| RiskEventsQuery {
                account: Some(ACCOUNT.parse().unwrap()),
                ccy: Some(Ccy::CNY),
                ..q
            }),
            vec![14, 11],
        ),
        (
            q(|q| RiskEventsQuery {
                market: Some(kunlun_common::market::Market::CnA),
                ..q
            }),
            vec![13, 12],
        ),
        (
            q(|q| RiskEventsQuery {
                symbol: Some("600519".into()),
                ..q
            }),
            vec![12],
        ),
        (
            q(|q| RiskEventsQuery {
                ccy: Some(Ccy::USD),
                market: Some(kunlun_common::market::Market::CnA),
                ..q
            }),
            vec![15, 13, 12],
        ),
        (
            q(|q| RiskEventsQuery {
                from_us: Some(3_012),
                to_us: Some(3_013),
                ..q
            }),
            vec![13, 12],
        ),
        (q(|q| RiskEventsQuery { cursor: Some(13), ..q }), vec![12, 11]),
        (
            q(|q| RiskEventsQuery {
                funds: FundScope::Only(vec![]),
                ..q
            }),
            vec![],
        ),
    ] {
        let p: RiskEventsPage = ask(&store, query.clone()).await;
        assert_eq!(ids(&p), want, "{query:?}");
    }
    let p: RiskEventsPage = ask(&store, q(|q| RiskEventsQuery { limit: 2, ..q })).await;
    assert_eq!((ids(&p), p.has_more, p.next_cursor), (vec![15, 14], true, Some(14)));

    // The newest day without a day named; a named day; pages by account.
    let p: RiskBaselinePage = ask(
        &store,
        DataQuery::SystemRiskBaseline(RiskBaselineQuery {
            request_id: 22,
            day: None,
            cursor: None,
            limit: 0,
        }),
    )
    .await;
    assert_eq!(
        (p.result, p.day.map(|d| d.to_string()), p.rows.len(), p.complete),
        (SystemQueryResult::Ok, Some("2026-11-10".into()), 2, true)
    );
    assert_eq!(
        (
            p.rows[0]["full_account"].clone(),
            p.rows[0]["cash_json"][0]["cash"].clone(),
            p.rows[0]["markets"].clone()
        ),
        (json!(ACCOUNT), json!("1200000"), json!(["cna"]))
    );
    let p: RiskBaselinePage = ask(
        &store,
        DataQuery::SystemRiskBaseline(RiskBaselineQuery {
            request_id: 23,
            day: Some("2026-11-09".parse().unwrap()),
            cursor: None,
            limit: 0,
        }),
    )
    .await;
    assert_eq!(
        (p.rows.len(), p.rows[0]["cash_json"][0]["cash"].clone()),
        (1, json!("1000000"))
    );
    let p: RiskBaselinePage = ask(
        &store,
        DataQuery::SystemRiskBaseline(RiskBaselineQuery {
            request_id: 24,
            day: None,
            cursor: None,
            limit: 1,
        }),
    )
    .await;
    assert_eq!(
        (p.rows.len(), p.has_more, p.next_cursor.map(|a| a.to_string())),
        (1, true, Some(ACCOUNT.to_string()))
    );
    let p: RiskBaselinePage = ask(
        &store,
        DataQuery::SystemRiskBaseline(RiskBaselineQuery {
            request_id: 25,
            day: None,
            cursor: Some(ACCOUNT.parse().unwrap()),
            limit: 1,
        }),
    )
    .await;
    assert_eq!(
        (p.rows.len(), p.has_more, p.rows[0]["full_account"].clone()),
        (1, false, json!(other))
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_risk_baseline_of_an_empty_store_has_no_day() {
    use kunlun_common::data_query::system::{RiskBaselinePage, RiskBaselineQuery};
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    open(&store, "e").await;
    let p: RiskBaselinePage = ask(
        &store,
        DataQuery::SystemRiskBaseline(RiskBaselineQuery {
            request_id: 1,
            day: None,
            cursor: None,
            limit: 0,
        }),
    )
    .await;
    assert_eq!(
        (p.result, p.day, p.rows.len(), p.complete),
        (SystemQueryResult::Ok, None, 0, true)
    );
    rt.close(Duration::from_secs(5)).await;
}

/// Accounts of the task tests: three of `B001`, one of `B002`.
const T1: &str = "B0010000001";
const T2: &str = "B0010000002";
const T3: &str = "B0010000003";
const T4: &str = "B0020000001";

fn accounts(list: &[&str]) -> Vec<kunlun_common::account_id::FullAccount> {
    list.iter().map(|a| a.parse().unwrap()).collect()
}

/// A revision of task `task_id` by the manager (user 2) with `on` the accounts on the task after it.
fn task_revision(
    task_id: u64,
    rev: u32,
    created_us: i64,
    on: &[&str],
) -> kunlun_common::manager::model::TaskRevisionRow {
    let fund = on.first().map_or("B001", |a| &a[..4]);
    serde_json::from_value(
        json!({
        "task_id": task_id, "rev": rev, "fund_code": fund, "op": if rev == 1 { "create" } else { "update" },
        "changed": if rev == 1 { json!([]) } else { json!(["goals", "accounts"]) }, "substantive": rev > 1,
        "content": {"market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
                    "goals": {"qty": {"cmp": "gte", "value": 20000}, "avg_cost": {"cmp": "lte", "value": "1650.00"}},
                    "deadline": "2026-11-15", "note": "分三天建仓", "state": "open", "accounts": on},
        "reason": null, "actor_user_id": 2, "actor_role": "manager", "peer_ip": "203.0.113.13", "request_id": format!("r-{task_id}-{rev}"),
        "created_us": created_us
    })
    ).unwrap()
}

/// A judgement of `account` on task `task_id` for `day` (whose close is `close_day`).
fn task_eval(
    task_id: u64,
    account: &str,
    day: &str,
    close_day: &str,
    status_after: &str,
) -> kunlun_common::manager::model::TaskEvalRow {
    serde_json::from_value(
        json!({
        "task_id": task_id, "full_account": account, "eval_day": day, "fund_code": &account[..4], "rev": 2,
        "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "status_before": "in_progress",
        "status_after": status_after, "basis": "day_open", "close_day": close_day, "cost_exact": true, "late": false,
        "figures": {"q_open": 12000, "prev_close": "1700.00", "carry_qty": 12000, "carry_cost": "19564890", "mark_kind": "close",
                    "mark_ts_us": 1, "trading_day": 20261112, "fifo_rev": 0, "as_of_us": 2, "qty": 12000, "value": "20400000",
                    "avg_cost": "1630.407500", "goals": {"qty": {"diff": 8000, "met": false}}},
        "run_id": format!("{day}T08:00:00+08:00#1"), "created_us": 5_000
    })
    ).unwrap()
}

/// The stored form of a revision: without the username kunlun-system fills in and the replay
/// flag, the role `system` when no user acted.
fn revision_row(r: &kunlun_common::manager::model::TaskRevisionRow) -> kunlun_common::system_store::Row {
    let mut v = row(serde_json::to_value(r).unwrap());
    v.remove("actor_username");
    v.remove("pending_replay");
    if r.actor_role.is_none() {
        v.insert("actor_role".into(), json!("system"));
    }
    v
}

/// The stored form of a judgement: without the replay flag, with `final`.
fn eval_row(e: &kunlun_common::manager::model::TaskEvalRow) -> kunlun_common::system_store::Row {
    let mut v = row(serde_json::to_value(e).unwrap());
    v.remove("pending_replay");
    v.insert("final".into(), json!(e.is_final()));
    v
}

/// The revisions of the task tests, oldest first: task 12 created with T1 and T2 and changed
/// (T2 out, T3 in, T1 reopened); task 13 created for T3 with a name that reads like T2, then
/// left by T3 when kunlun-system closed it; task 20 of `B002`.
fn task_revisions() -> Vec<kunlun_common::manager::model::TaskRevisionRow> {
    use kunlun_common::task::RevisionOp;
    let mut r12_1 = task_revision(12, 1, 1_000, &[T1, T2]);
    r12_1.content.added = accounts(&[T1, T2]);
    let mut r12_2 = task_revision(12, 2, 2_000, &[T1, T3]);
    (r12_2.content.added, r12_2.content.removed, r12_2.reopened, r12_2.reason) = (
        accounts(&[T3]),
        accounts(&[T2]),
        accounts(&[T1]),
        Some("延长两天".into()),
    );
    let mut r13_1 = task_revision(13, 1, 2_000, &[T3]);
    r13_1.content.content.symbol_name = Some(T2.into());
    let mut r13_2 = task_revision(13, 2, 3_000, &[]);
    r13_2.content.removed = accounts(&[T3]);
    (
        r13_2.op,
        r13_2.actor_user_id,
        r13_2.actor_role,
        r13_2.peer_ip,
        r13_2.request_id,
        r13_2.reason,
    ) = (
        RevisionOp::System,
        None,
        None,
        None,
        None,
        Some(kunlun_common::manager::model::TASK_REASON_ACCOUNT_CLOSED.into()),
    );
    let r20_1 = task_revision(20, 1, 1_500, &[T4]);
    vec![r12_1, r20_1, r12_2, r13_1, r13_2]
}

/// The judgements of the task tests.
fn task_evals() -> Vec<kunlun_common::manager::model::TaskEvalRow> {
    vec![
        task_eval(12, T1, "2026-11-12", "2026-11-11", "in_progress"),
        task_eval(20, T4, "2026-11-12", "2026-11-11", "in_progress"),
        task_eval(12, T1, "2026-11-13", "2026-11-12", "achieved"),
        task_eval(12, T3, "2026-11-13", "2026-11-12", "in_progress"),
        task_eval(13, T3, "2026-11-13", "2026-11-12", "missed"),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_tables_are_written_and_their_history_is_read_newest_first() {
    use kunlun_common::data_query::system::{
        TaskEvalCursor, TaskEvalsPage, TaskEvalsQuery, TaskRevisionCursor, TaskRevisionsPage, TaskRevisionsQuery,
    };
    let dir = tempfile::tempdir().unwrap();
    let (store, rt) = sqlite_store(dir.path());
    wait_mode(&store, DataStoreMode::Sqlite, WAIT).await;
    open(&store, "t").await;
    assert!(write(&store, &first(1)).await.stored().is_some());

    // The projections: one task and its accounts, upserted.
    let task = row(
        json!({"task_id": 12, "fund_code": B1, "rev": 2, "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
               "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "note": null, "state": "open",
               "created_us": 1_000, "created_by": 2, "updated_us": 2_000, "updated_by": 2, "closed_us": null}),
    );
    let assignment = |account: &str, status: &str, removed: bool| {
        row(
            json!({"task_id": 12, "full_account": account, "fund_code": B1, "status": status, "final": status != "in_progress", "removed": removed,
                   "assigned_rev": 1, "status_rev": 2, "removed_rev": if removed { json!(2) } else { Value::Null }, "judged_from": "2026-11-12",
                   "baseline": {"at_us": 1, "qty": 0, "value": "0"}, "last_eval_day": "2026-11-13", "last_eval": {"day": "2026-11-13", "rev": 2},
                   "assigned_us": 1_000, "ended_us": null}),
        )
    };
    let revisions = task_revisions();
    let evals = task_evals();
    let ws = write_set(
        4,
        1,
        10,
        10,
        vec![
            ("task_revision", revisions.iter().map(revision_row).collect()),
            ("task_eval", evals.iter().map(eval_row).collect()),
        ],
        vec![
            ("task", vec![task]),
            (
                "task_account",
                vec![
                    assignment(T1, "achieved", false),
                    assignment(T2, "in_progress", true),
                    assignment(T3, "in_progress", false),
                ],
            ),
        ],
        vec![],
    );
    assert!(write(&store, &ws).await.stored().is_some());
    // An account added again takes over its row; a second judgement of the same day is refused.
    let readd = write_set(
        5,
        1,
        20,
        1,
        vec![],
        vec![("task_account", vec![assignment(T2, "in_progress", false)])],
        vec![],
    );
    assert!(write(&store, &readd).await.stored().is_some());
    let again = write_set(
        6,
        1,
        21,
        1,
        vec![(
            "task_eval",
            vec![eval_row(&task_eval(12, T1, "2026-11-13", "2026-11-12", "missed"))],
        )],
        vec![],
        vec![],
    );
    let r = write(&store, &again).await;
    assert!(
        r.stored().is_none() && format!("{r:?}").contains("UNIQUE"),
        "the key of (task, account, day): {r:?}"
    );
    let same_seq = write_set(
        7,
        1,
        21,
        1,
        vec![],
        vec![("task_account", vec![assignment(T2, "in_progress", false)])],
        vec![],
    );
    assert!(
        write(&store, &same_seq).await.stored().is_some(),
        "the sequence was free"
    );
    let p: SystemStatePage = ask(&store, state("task", None, 0)).await;
    assert_eq!(
        (
            p.rows.len(),
            p.rows[0]["goals"]["qty"]["value"].clone(),
            p.rows[0].get("note")
        ),
        (1, json!(20000), None)
    );
    let p: SystemStatePage = ask(&store, state("task_account", Some(r#"[12,"B0010000001"]"#), 0)).await;
    assert_eq!(
        p.rows
            .iter()
            .map(|r| (r["full_account"].clone(), r["removed"].clone(), r["final"].clone()))
            .collect::<Vec<_>>(),
        [
            (json!(T2), json!(false), json!(false)),
            (json!(T3), json!(false), json!(false)),
        ]
    );
    assert_eq!(
        (p.rows[0]["baseline"]["value"].clone(), p.next_cursor.as_deref()),
        (json!("0"), Some(r#"[12,"B0010000003"]"#))
    );

    // Revisions: newest first by (time, task, revision), the rows as written.
    let keys = |p: &TaskRevisionsPage| p.rows.iter().map(|r| (r.task_id, r.rev)).collect::<Vec<_>>();
    let rq = |f: fn(TaskRevisionsQuery) -> TaskRevisionsQuery| {
        DataQuery::SystemTaskRevisions(f(TaskRevisionsQuery::new(31, FundScope::All)))
    };
    let p: TaskRevisionsPage = ask(&store, rq(|q| q)).await;
    assert_eq!(
        (p.request_id, p.result, keys(&p), p.has_more),
        (
            31,
            SystemQueryResult::Ok,
            vec![(13, 2), (13, 1), (12, 2), (20, 1), (12, 1)],
            false
        )
    );
    for r in &p.rows {
        assert_eq!(
            Some(r),
            revisions.iter().find(|w| (w.task_id, w.rev) == (r.task_id, r.rev)),
            "rows read back as written"
        );
    }
    let system = &p.rows[0];
    assert_eq!(
        (
            system.actor_role,
            system.actor_user_id,
            system.request_id.as_deref(),
            system.reason.as_deref()
        ),
        (None, None, None, Some("account_closed")),
        "the role system reads as none"
    );
    assert_eq!(
        (
            p.rows[2].reopened.clone(),
            p.rows[2].content.removed.clone(),
            p.rows[2].substantive
        ),
        (accounts(&[T1]), accounts(&[T2]), true)
    );
    for (query, want) in [
        (
            rq(|q| TaskRevisionsQuery {
                funds: only(&[B1]),
                ..q
            }),
            vec![(13, 2), (13, 1), (12, 2), (12, 1)],
        ),
        (
            rq(|q| TaskRevisionsQuery {
                funds: only(&[B2]),
                ..q
            }),
            vec![(20, 1)],
        ),
        (
            rq(|q| TaskRevisionsQuery { task_id: Some(12), ..q }),
            vec![(12, 2), (12, 1)],
        ),
        (
            rq(|q| TaskRevisionsQuery {
                account: Some(T2.parse().unwrap()),
                ..q
            }),
            vec![(12, 2), (12, 1)],
        ),
        (
            rq(|q| TaskRevisionsQuery {
                account: Some(T3.parse().unwrap()),
                ..q
            }),
            vec![(13, 2), (13, 1), (12, 2)],
        ),
        (
            rq(|q| TaskRevisionsQuery {
                account: Some(T3.parse().unwrap()),
                task_id: Some(12),
                ..q
            }),
            vec![(12, 2)],
        ),
        (
            rq(|q| TaskRevisionsQuery {
                from_us: Some(2_000),
                to_us: Some(2_000),
                ..q
            }),
            vec![(13, 1), (12, 2)],
        ),
        (
            rq(|q| TaskRevisionsQuery {
                cursor: Some(TaskRevisionCursor {
                    created_us: 2_000,
                    task_id: 13,
                    rev: 1,
                }),
                ..q
            }),
            vec![(12, 2), (20, 1), (12, 1)],
        ),
        (rq(|q| TaskRevisionsQuery { funds: only(&[]), ..q }), vec![]),
    ] {
        let p: TaskRevisionsPage = ask(&store, query.clone()).await;
        assert_eq!((p.result, keys(&p)), (SystemQueryResult::Ok, want), "{query:?}");
    }
    // Pages follow their cursor; an account's page skips the rows that only mention it.
    let p: TaskRevisionsPage = ask(&store, rq(|q| TaskRevisionsQuery { limit: 2, ..q })).await;
    assert_eq!(
        (keys(&p), p.has_more, p.next_cursor.map(|c| c.to_string())),
        (vec![(13, 2), (13, 1)], true, Some("2000.13.1".into()))
    );
    let next = DataQuery::SystemTaskRevisions(TaskRevisionsQuery {
        limit: 2,
        cursor: p.next_cursor,
        ..TaskRevisionsQuery::new(32, FundScope::All)
    });
    let p: TaskRevisionsPage = ask(&store, next).await;
    assert_eq!((keys(&p), p.has_more), (vec![(12, 2), (20, 1)], true));
    let p: TaskRevisionsPage = ask(
        &store,
        rq(|q| TaskRevisionsQuery {
            account: Some(T2.parse().unwrap()),
            limit: 1,
            ..q
        }),
    )
    .await;
    assert_eq!(
        (keys(&p), p.has_more, p.next_cursor),
        (
            vec![(12, 2)],
            true,
            Some(TaskRevisionCursor {
                created_us: 2_000,
                task_id: 12,
                rev: 2
            })
        )
    );

    // Judgements: newest day first, then by task and account, descending.
    let ekeys = |p: &TaskEvalsPage| {
        p.rows
            .iter()
            .map(|r| (r.eval_day.to_string(), r.task_id, r.full_account.to_string()))
            .collect::<Vec<_>>()
    };
    let k = |day: &str, task_id: u64, account: &str| (day.to_string(), task_id, account.to_string());
    let eq = |f: fn(TaskEvalsQuery) -> TaskEvalsQuery| {
        DataQuery::SystemTaskEvals(f(TaskEvalsQuery::new(41, FundScope::All)))
    };
    let p: TaskEvalsPage = ask(&store, eq(|q| q)).await;
    assert_eq!(
        (p.request_id, p.result, ekeys(&p)),
        (
            41,
            SystemQueryResult::Ok,
            vec![
                k("2026-11-13", 13, T3),
                k("2026-11-13", 12, T3),
                k("2026-11-13", 12, T1),
                k("2026-11-12", 20, T4),
                k("2026-11-12", 12, T1)
            ],
        )
    );
    for r in &p.rows {
        assert_eq!(
            Some(r),
            evals
                .iter()
                .find(|w| (w.task_id, w.full_account, w.eval_day) == (r.task_id, r.full_account, r.eval_day)),
            "rows read back as written"
        );
    }
    assert!(p.rows[0].is_final() && p.rows[2].is_final() && !p.rows[1].is_final());
    assert_eq!(
        p.rows[2].figures.avg_cost.map(|c| c.to_string()),
        Some("1630.407500".into()),
        "prices keep their scale"
    );
    for (query, want) in [
        (
            eq(|q| TaskEvalsQuery {
                funds: only(&[B2]),
                ..q
            }),
            vec![k("2026-11-12", 20, T4)],
        ),
        (
            eq(|q| TaskEvalsQuery { task_id: Some(12), ..q }),
            vec![
                k("2026-11-13", 12, T3),
                k("2026-11-13", 12, T1),
                k("2026-11-12", 12, T1),
            ],
        ),
        (
            eq(|q| TaskEvalsQuery {
                account: Some(T1.parse().unwrap()),
                ..q
            }),
            vec![k("2026-11-13", 12, T1), k("2026-11-12", 12, T1)],
        ),
        (
            eq(|q| TaskEvalsQuery {
                day_from: Some("2026-11-12".parse().unwrap()),
                day_to: Some("2026-11-12".parse().unwrap()),
                ..q
            }),
            vec![k("2026-11-12", 20, T4), k("2026-11-12", 12, T1)],
        ),
        (
            eq(|q| TaskEvalsQuery {
                day_from: Some("2026-11-13".parse().unwrap()),
                task_id: Some(13),
                ..q
            }),
            vec![k("2026-11-13", 13, T3)],
        ),
        (
            eq(|q| TaskEvalsQuery {
                cursor: Some(TaskEvalCursor {
                    eval_day: "2026-11-13".parse().unwrap(),
                    task_id: 12,
                    full_account: T3.parse().unwrap(),
                }),
                ..q
            }),
            vec![
                k("2026-11-13", 12, T1),
                k("2026-11-12", 20, T4),
                k("2026-11-12", 12, T1),
            ],
        ),
        (eq(|q| TaskEvalsQuery { funds: only(&[]), ..q }), vec![]),
    ] {
        let p: TaskEvalsPage = ask(&store, query.clone()).await;
        assert_eq!((p.result, ekeys(&p)), (SystemQueryResult::Ok, want), "{query:?}");
    }
    let p: TaskEvalsPage = ask(&store, eq(|q| TaskEvalsQuery { limit: 3, ..q })).await;
    assert_eq!(
        (ekeys(&p).len(), p.has_more, p.next_cursor.map(|c| c.to_string())),
        (3, true, Some(format!("20261113.12.{T1}")))
    );
    let next = DataQuery::SystemTaskEvals(TaskEvalsQuery {
        limit: 3,
        cursor: p.next_cursor,
        ..TaskEvalsQuery::new(42, FundScope::All)
    });
    let p: TaskEvalsPage = ask(&store, next).await;
    assert_eq!(
        (ekeys(&p), p.has_more),
        (vec![k("2026-11-12", 20, T4), k("2026-11-12", 12, T1)], false)
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_history_merges_the_nas_and_the_buffer() {
    use kunlun_common::data_query::system::{TaskEvalsPage, TaskEvalsQuery, TaskRevisionsPage, TaskRevisionsQuery};
    let dir = tempfile::tempdir().unwrap();
    let nas = fake_nas(&dir.path().join("nas.sqlite3")).await;
    let buffer = fake_nas(&dir.path().join("buffer.sqlite3")).await;
    let revisions = task_revisions();
    let evals = task_evals();
    // The NAS holds the three oldest revisions and judgements, the buffer the two newest and
    // one the NAS also holds.
    let put = async |pool: &DbPool,
                     rev: &[kunlun_common::manager::model::TaskRevisionRow],
                     ev: &[kunlun_common::manager::model::TaskEvalRow]| {
        let ws = write_set(
            1,
            1,
            0,
            1,
            vec![
                ("task_revision", rev.iter().map(revision_row).collect()),
                ("task_eval", ev.iter().map(eval_row).collect()),
            ],
            vec![],
            vec![],
        );
        let mut tx = pool.pool().begin().await.unwrap();
        sql::apply_rows(&mut tx, pool.dialect(), &ws, sql::Target::Primary)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    put(&nas, &revisions[..3], &evals[..3]).await;
    put(&buffer, &revisions[2..], &evals[2..]).await;
    let merged = Sources {
        primary: Some(nas.clone()),
        buffer: Some(buffer.clone()),
        head_seq: 9,
    };
    let (r, bytes) = sq::answer(
        &merged,
        &DataQuery::SystemTaskRevisions(TaskRevisionsQuery::new(1, FundScope::All)),
    )
    .await;
    let p: TaskRevisionsPage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(r, SystemQueryResult::Ok);
    assert_eq!(
        p.rows
            .iter()
            .map(|r| (r.task_id, r.rev, r.pending_replay))
            .collect::<Vec<_>>(),
        [
            (13, 2, true),
            (13, 1, true),
            (12, 2, false),
            (20, 1, false),
            (12, 1, false)
        ]
    );
    let (_, bytes) = sq::answer(
        &merged,
        &DataQuery::SystemTaskEvals(TaskEvalsQuery::new(2, FundScope::All)),
    )
    .await;
    let p: TaskEvalsPage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        p.rows.iter().map(|r| (r.task_id, r.pending_replay)).collect::<Vec<_>>(),
        [(13, true), (12, true), (12, false), (20, false), (12, false)]
    );
    // Without the NAS only the buffer's rows are shown, and the page says so.
    let buffered = Sources {
        primary: None,
        buffer: Some(buffer.clone()),
        head_seq: 9,
    };
    let (_, bytes) = sq::answer(
        &buffered,
        &DataQuery::SystemTaskRevisions(TaskRevisionsQuery::new(3, FundScope::All)),
    )
    .await;
    let p: TaskRevisionsPage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        (p.result, p.rows.len(), p.rows.iter().all(|r| r.pending_replay)),
        (SystemQueryResult::Ok, 3, true)
    );
    assert!(p.detail.contains("NAS"), "{}", p.detail);
    let none = Sources {
        primary: None,
        buffer: None,
        head_seq: 9,
    };
    let (r, bytes) = sq::answer(
        &none,
        &DataQuery::SystemTaskEvals(TaskEvalsQuery::new(4, FundScope::All)),
    )
    .await;
    let p: TaskEvalsPage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        (r, p.result, p.rows.len()),
        (SystemQueryResult::Unavailable, SystemQueryResult::Unavailable, 0)
    );
    nas.close().await;
    buffer.close().await;
}

/// The fake NAS: a SQLite file behind a handle the test publishes and withdraws.
struct Nas {
    pool: DbPool,
    tx: watch::Sender<Option<DbPool>>,
}

impl Nas {
    async fn new(dir: &std::path::Path) -> Self {
        let pool = fake_nas(&dir.join("nas.sqlite3")).await;
        let (tx, _) = watch::channel(Some(pool.clone()));
        Self { pool, tx }
    }

    fn handle(&self) -> PoolHandle {
        PoolHandle::watching(self.tx.subscribe())
    }

    fn down(&self) {
        self.tx.send_replace(None);
    }

    fn up(&self) {
        self.tx.send_replace(Some(self.pool.clone()));
    }

    async fn scalar(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.pool.pool()).await.unwrap()
    }
}

async fn open_file(path: &std::path::Path) -> DbPool {
    let target = DbTarget::sqlite(SqliteLocation::File(path.to_path_buf())).unwrap();
    DbPool::open_existing(&target, &sqlite_cfg(path.to_path_buf()))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nas_outage_is_buffered_read_merged_and_replayed_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let nas = Nas::new(dir.path()).await;
    let (store, rt) = nas_store(dir.path(), nas.handle(), settings(dir.path()));
    wait_mode(&store, DataStoreMode::Direct, WAIT).await;
    let o = open(&store, "n1").await;
    assert_eq!((o.mode, o.nas), (DataStoreMode::Direct, NasState::Up));
    assert_eq!(
        write(&store, &first(1)).await,
        WriteReply::Committed(Committed {
            durable: Durability::Nas,
            head_seq: 10
        })
    );

    // The NAS goes away: the next write sets go to the buffer.
    nas.down();
    wait_mode(&store, DataStoreMode::Buffered, WAIT).await;
    assert_eq!(
        write(&store, &second(1, 10)).await,
        WriteReply::Committed(Committed {
            durable: Durability::Buffer,
            head_seq: 13
        })
    );
    assert_eq!(
        write(&store, &third(1, 13)).await,
        WriteReply::Committed(Committed {
            durable: Durability::Buffer,
            head_seq: 16
        })
    );
    assert_eq!(
        write(&store, &first(1)).await,
        WriteReply::Duplicate(Committed {
            durable: Durability::Nas,
            head_seq: 16
        })
    );
    assert_eq!(
        write(&store, &second(1, 10)).await,
        WriteReply::Duplicate(Committed {
            durable: Durability::Buffer,
            head_seq: 16
        })
    );
    let o = open(&store, "n2").await;
    assert_eq!(
        (o.epoch, o.head_seq, o.mode, o.nas),
        (2, 16, DataStoreMode::Buffered, NasState::Down)
    );
    let s = status(&store).await;
    assert_eq!(
        (s.mode, s.nas, s.head_seq),
        (DataStoreMode::Buffered, NasState::Down, 16)
    );
    assert_eq!(s.buffer_rows, 11, "3 rows of the second write set and 8 of the third");
    assert!(s.buffer_oldest_us.is_some());
    assert_eq!(
        nas.scalar("SELECT COUNT(*) FROM system_write_set").await,
        1,
        "the NAS has only the first write set"
    );

    // While the NAS cannot be read, state pages say they are incomplete and the ledger shows the
    // buffered rows it can place.
    let p: SystemStatePage = ask(&store, state("sys_account", None, 0)).await;
    assert_eq!((p.result, p.complete, p.rows.len()), (SystemQueryResult::Ok, false, 1));
    assert_eq!(p.rows[0]["version"], 3);
    let p: LedgerEventsPage = ask(
        &store,
        DataQuery::SystemLedgerEvents(LedgerEventsQuery::new(1, only(&[B1]))),
    )
    .await;
    assert_eq!(
        p.rows
            .iter()
            .map(|r| (r.event_seq, r.pending_replay))
            .collect::<Vec<_>>(),
        [(3, true)]
    );
    assert!(p.detail.contains("NAS"), "{}", p.detail);
    let d: DigestAnswer = ask(&store, DataQuery::SystemDigest(DigestQuery { request_id: 7 })).await;
    assert!(d.partial);

    // With the NAS readable again, a read merges the NAS and the buffer: the buffered rows win,
    // the revoked assignment stays revoked, and only buffered rows are pending.
    let buffer = open_file(&dir.path().join("system-buffer.sqlite3")).await;
    let merged = Sources {
        primary: Some(nas.pool.clone()),
        buffer: Some(buffer.clone()),
        head_seq: 16,
    };
    let (r, bytes) = sq::answer(&merged, &state("sys_user_fund", None, 0)).await;
    let p: SystemStatePage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!((r, p.complete), (SystemQueryResult::Ok, true));
    assert_eq!(
        p.rows.iter().map(|r| r["fund_code"].clone()).collect::<Vec<_>>(),
        [json!(B1)],
        "the deletion while buffering hides the NAS row"
    );
    let (_, bytes) = sq::answer(&merged, &state("sys_account", None, 0)).await;
    let p: SystemStatePage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(p.rows[0]["version"], 3);
    let (_, bytes) = sq::answer(
        &merged,
        &DataQuery::SystemLedgerEvents(LedgerEventsQuery::new(1, FundScope::All)),
    )
    .await;
    let p: LedgerEventsPage = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        p.rows
            .iter()
            .map(|r| (r.event_seq, r.pending_replay))
            .collect::<Vec<_>>(),
        [(3, true), (2, false), (1, false)]
    );
    let (_, bytes) = sq::answer(&merged, &DataQuery::SystemDigest(DigestQuery { request_id: 7 })).await;
    let d: DigestAnswer = serde_json::from_slice(&bytes).unwrap();
    assert!(!d.partial);
    let free = d
        .balances
        .iter()
        .find(|b| b.holder.to_string() == "B:B001" && b.bucket == Bucket::Free)
        .unwrap();
    assert_eq!(free.sum_minor, Some(800_000_000));
    buffer.close().await;

    // The NAS comes back: the buffer is replayed in order and checked, then emptied.
    nas.up();
    wait_mode(&store, DataStoreMode::Direct, WAIT).await;
    let s = status(&store).await;
    assert_eq!(
        (s.nas, s.last_check, s.replayed_to_seq, s.buffer_rows),
        (NasState::Up, Some(CheckState::Ok), Some(16), 0)
    );
    assert!(s.last_replay_us.is_some());
    assert_eq!(nas.scalar("SELECT COUNT(*) FROM system_write_set").await, 3);
    assert_eq!(
        nas.scalar("SELECT head_seq FROM system_store_head WHERE id = 1").await,
        16
    );
    assert_eq!(
        nas.scalar("SELECT writer_epoch FROM system_store_head WHERE id = 1")
            .await,
        2,
        "the epoch raised while buffering reached the NAS"
    );
    assert_eq!(
        nas.scalar("SELECT version FROM sys_account").await,
        3,
        "write sets were replayed in sequence order"
    );
    assert_eq!(
        nas.scalar("SELECT COUNT(*) FROM sys_user_fund").await,
        1,
        "the deletion was replayed"
    );
    let buffer = open_file(&dir.path().join("system-buffer.sqlite3")).await;
    for t in [
        "system_buffer_log",
        "system_write_set",
        "sys_account",
        "system_buffer_tombstone",
        "ledger_event",
    ] {
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {t}")))
            .fetch_one(buffer.pool())
            .await
            .unwrap();
        assert_eq!(n, 0, "{t} is emptied after the replay");
    }
    buffer.close().await;
    let mut c = nas.pool.pool().acquire().await.unwrap();
    let check = sql::storage_check(&mut c).await.unwrap();
    assert_eq!(check.verdict(16, 16), Ok(()));
    drop(c);
    assert_eq!(
        write(&store, &second(2, 10)).await,
        WriteReply::Duplicate(Committed {
            durable: Durability::Nas,
            head_seq: 16
        })
    );

    // Back to direct writes; the watermark follows the NAS.
    let w4 = write_set(
        4,
        2,
        16,
        1,
        vec![("audit_log", vec![audit(6, 6, None, "store.unblock")])],
        vec![],
        vec![],
    );
    assert_eq!(
        write(&store, &w4).await,
        WriteReply::Committed(Committed {
            durable: Durability::Nas,
            head_seq: 17
        })
    );
    let wm: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("system-store-watermark.json")).unwrap()).unwrap();
    assert_eq!(
        (wm["nas_confirmed_seq"].clone(), wm["writer_epoch"].clone()),
        (json!(17), json!(2))
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_set_the_nas_already_holds_is_skipped_by_the_replay() {
    let dir = tempfile::tempdir().unwrap();
    let nas = Nas::new(dir.path()).await;
    let (store, rt) = nas_store(dir.path(), nas.handle(), settings(dir.path()));
    wait_mode(&store, DataStoreMode::Direct, WAIT).await;
    open(&store, "u").await;
    assert!(write(&store, &first(1)).await.stored().is_some());
    nas.down();
    wait_mode(&store, DataStoreMode::Buffered, WAIT).await;
    let w2 = second(1, 10);
    assert_eq!(write(&store, &w2).await.stored().unwrap().durable, Durability::Buffer);
    // As if the NAS had committed the same write set before its answer was lost.
    {
        let d = nas.pool.dialect();
        let mut tx = nas.pool.pool().begin().await.unwrap();
        sql::apply_rows(&mut tx, d, &w2, sql::Target::Primary).await.unwrap();
        sql::insert_write_set(&mut tx, &w2, "sha256:x", 1).await.unwrap();
        sql::write_head(
            &mut tx,
            d,
            &sql::Head {
                epoch: 1,
                head_seq: 13,
                last_write_set_uid: Some(w2.write_set_uid.clone()),
            },
            1,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(
        write(&store, &third(1, 13)).await.stored().unwrap().durable,
        Durability::Buffer
    );
    nas.up();
    wait_mode(&store, DataStoreMode::Direct, WAIT).await;
    let s = status(&store).await;
    assert_eq!((s.last_check, s.head_seq), (Some(CheckState::Ok), 16));
    assert_eq!(
        nas.scalar("SELECT COUNT(*) FROM system_write_set").await,
        3,
        "no write set twice"
    );
    assert_eq!(nas.scalar("SELECT COUNT(*) FROM audit_log").await, 5);
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nas_behind_the_watermark_is_a_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    {
        let nas = Nas::new(dir.path()).await;
        let (store, rt) = nas_store(dir.path(), nas.handle(), settings(dir.path()));
        wait_mode(&store, DataStoreMode::Direct, WAIT).await;
        open(&store, "w").await;
        assert_eq!(
            write(&store, &first(1)).await.stored().unwrap().durable,
            Durability::Nas
        );
        rt.close(Duration::from_secs(5)).await;
        nas.pool.close().await;
    }
    // The NAS database is replaced by an empty one (a restore from before the first write).
    std::fs::remove_file(dir.path().join("nas.sqlite3")).unwrap();
    for ext in ["sqlite3-wal", "sqlite3-shm"] {
        let _ = std::fs::remove_file(dir.path().join(format!("nas.{ext}")));
    }
    let nas = Nas::new(dir.path()).await;
    let (store, rt) = nas_store(dir.path(), nas.handle(), settings(dir.path()));
    wait_mode(&store, DataStoreMode::Direct, WAIT).await;
    let s = status(&store).await;
    assert_eq!(s.last_check, Some(CheckState::Mismatch));
    assert_eq!(
        open(&store, "w2").await.epoch,
        2,
        "the epoch never goes back: the watermark keeps it"
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_without_the_nas_keeps_the_head_the_nas_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let nas = Nas::new(dir.path()).await;
    {
        let (store, rt) = nas_store(dir.path(), nas.handle(), settings(dir.path()));
        wait_mode(&store, DataStoreMode::Direct, WAIT).await;
        open(&store, "r1").await;
        assert_eq!(
            write(&store, &first(1)).await.stored().unwrap().durable,
            Durability::Nas
        );
        rt.close(Duration::from_secs(5)).await;
    }
    // The buffer is empty; the NAS does not answer at the next start.
    nas.down();
    let (store, rt) = nas_store(dir.path(), nas.handle(), settings(dir.path()));
    wait_mode(&store, DataStoreMode::Buffered, WAIT).await;
    let s = status(&store).await;
    assert_eq!(
        (s.head_seq, s.epoch, s.nas),
        (10, 1, NasState::Down),
        "the watermark holds the head and the epoch"
    );
    assert_eq!(open(&store, "r2").await.epoch, 2);
    assert_eq!(
        write(&store, &second(2, 10)).await.stored().unwrap().durable,
        Durability::Buffer
    );
    nas.up();
    wait_mode(&store, DataStoreMode::Direct, WAIT).await;
    assert_eq!(
        status(&store).await.last_check,
        Some(CheckState::Ok),
        "the replay continues the NAS sequence"
    );
    assert_eq!(
        nas.scalar("SELECT head_seq FROM system_store_head WHERE id = 1").await,
        13
    );
    rt.close(Duration::from_secs(5)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_store_is_not_ready_while_starting_and_buffers_without_a_nas() {
    let dir = tempfile::tempdir().unwrap();
    let (_never, rx) = watch::channel(None::<DbPool>);
    let mut s = settings(dir.path());
    s.start_wait = Duration::from_millis(1_500);
    let (store, rt) = nas_store(dir.path(), PoolHandle::watching(rx), s);
    match call::<OpenReply>(
        &store,
        &StoreRequest::Open(OpenRequest {
            boot_id: "s".into(),
            schema_version: kunlun_system_schema::SCHEMA_VERSION,
        }),
    )
    .await
    {
        OpenReply::NotReady(n) => assert!(!n.detail.is_empty()),
        other => panic!("{other:?}"),
    }
    assert!(matches!(write(&store, &first(1)).await, WriteReply::NotReady(_)));
    let p: SystemStatePage = ask(&store, state("sys_fund", None, 0)).await;
    assert_eq!(p.result, SystemQueryResult::Unavailable);
    assert!(p.detail.contains("starting"));
    wait_mode(&store, DataStoreMode::Buffered, WAIT).await;
    let o = open(&store, "s2").await;
    assert_eq!((o.epoch, o.mode, o.nas), (1, DataStoreMode::Buffered, NasState::Down));
    assert_eq!(
        write(&store, &first(1)).await.stored().unwrap().durable,
        Durability::Buffer
    );
    rt.close(Duration::from_secs(5)).await;
}

// ---------------------------------------------------------------- end to end

fn service_config(dir: &std::path::Path) -> DataConfig {
    let mut cfg = DataConfig::default();
    cfg.data.data_dir = dir.join("data");
    cfg.data.metrics_interval_ms = 0;
    cfg.database.backend = DbBackend::Sqlite;
    cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
    cfg.ingest.bind = free_addr();
    cfg.ingest.allowed_peers = vec!["127.0.0.1".parse().unwrap()];
    cfg.admin.bind = free_addr();
    cfg.shutdown.grace_ms = 2_000;
    cfg
}

/// kunlun-system's side of K28 and K12: a `system_store` channel with one slot.
async fn system_channel(addr: &str) -> Arc<RedundantChannel<TcpTransport>> {
    let cfg = RedundantConfig {
        channel_label: "system_store".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "system  ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let ch = RedundantChannel::new(
        ChannelId::new_v4(),
        Arc::new(TcpTransport::new(addr.to_string())),
        cfg,
        None,
        None,
    );
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ch.any_slot_up().await {
        assert!(tokio::time::Instant::now() < deadline, "could not connect to {addr}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ch
}

async fn request(ch: &Arc<RedundantChannel<TcpTransport>>, payload: Vec<u8>) -> Result<Vec<u8>, String> {
    ch.send_request(Bytes::from(payload), Duration::from_secs(10))
        .await
        .map(|b| b.to_vec())
        .map_err(|e| e.to_string())
}

async fn run(
    cfg: DataConfig,
) -> (
    oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<app::ShutdownReport, app::DataError>>,
) {
    let (stop, rx) = oneshot::channel::<()>();
    let admin = cfg.admin.bind.clone();
    let handle = tokio::spawn(app::run(cfg, async move {
        let _ = rx.await;
    }));
    wait_ready(&admin, WAIT).await;
    (stop, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn k28_and_system_queries_travel_on_the_data_listener() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = service_config(dir.path());
    let (ingest, admin) = (cfg.ingest.bind.clone(), cfg.admin.bind.clone());
    let (stop, handle) = run(cfg).await;
    let ch = system_channel(&ingest).await;

    // The store opens its SQLite file in the background; open until it answers.
    let open_req = StoreRequest::Open(OpenRequest {
        boot_id: "e2e".into(),
        schema_version: kunlun_system_schema::SCHEMA_VERSION,
    })
    .encode()
    .unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    let o = loop {
        match serde_json::from_slice::<OpenReply>(&request(&ch, open_req.clone()).await.unwrap()).unwrap() {
            OpenReply::Ok(o) => break o,
            OpenReply::NotReady(_) => {
                assert!(tokio::time::Instant::now() < deadline, "the store never opened");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!((o.epoch, o.mode), (1, DataStoreMode::Sqlite));
    let w = serde_json::from_slice::<WriteReply>(
        &request(&ch, StoreRequest::Write(first(1)).encode().unwrap())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        w,
        WriteReply::Committed(Committed {
            durable: Durability::Sqlite,
            head_seq: 10
        })
    );
    let s: StatusReply =
        serde_json::from_slice(&request(&ch, StoreRequest::Status.encode().unwrap()).await.unwrap()).unwrap();
    assert_eq!((s.mode, s.head_seq, s.epoch), (DataStoreMode::Sqlite, 10, 1));
    let page: SystemStatePage = serde_json::from_slice(
        &request(&ch, state("sys_fund", None, 0).encode().unwrap())
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (page.result, page.rows.len(), page.complete),
        (SystemQueryResult::Ok, 2, true)
    );
    assert!(
        dir.path().join("data").join("system.sqlite3").is_file(),
        "the default SQLite primary lives in data_dir"
    );

    let (code, ready) = http_get(&admin, "/ready").await.unwrap();
    assert_eq!(code, 200);
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(
        (
            ready["system_store"]["mode"].clone(),
            ready["system_store"]["head_seq"].clone()
        ),
        (json!("sqlite"), json!(10))
    );
    let text = http_get(&admin, "/metrics").await.unwrap().1;
    assert_eq!(metric(&text, "system_store_head_seq"), Some(10));
    assert_eq!(
        metric(&text, "system_store_requests_total{op=\"write\",result=\"committed\"}"),
        Some(1)
    );
    assert_eq!(
        metric(&text, "system_store_queries_total{kind=\"system_state\",result=\"ok\"}"),
        Some(1)
    );
    assert_eq!(
        metric(&text, "system_store_committed_total{durable=\"sqlite\"}"),
        Some(1)
    );
    stop.send(()).unwrap();
    tokio::time::timeout(WAIT, handle).await.unwrap().unwrap().unwrap();

    // A source outside [system_store] allowed_peers gets error replies; so does every K28
    // request of a disabled store, and its system queries are not served.
    for (enabled, peers) in [(true, vec!["192.0.2.1".parse::<IpAddr>().unwrap()]), (false, vec![])] {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = service_config(dir.path());
        cfg.system_store.enabled = enabled;
        cfg.system_store.allowed_peers = peers;
        let ingest = cfg.ingest.bind.clone();
        let (stop, handle) = run(cfg).await;
        let ch = system_channel(&ingest).await;
        let err = request(&ch, StoreRequest::Status.encode().unwrap()).await.unwrap_err();
        assert!(
            err.contains(if enabled { "peer not allowed" } else { "disabled" }),
            "{err}"
        );
        let q = request(&ch, state("sys_fund", None, 0).encode().unwrap()).await;
        if enabled {
            assert!(q.unwrap_err().contains("peer not allowed"));
        } else {
            assert!(q.unwrap_err().contains("system_state is not served"));
            assert!(
                !dir.path().join("data").join("system.sqlite3").exists(),
                "a disabled store opens nothing"
            );
        }
        stop.send(()).unwrap();
        tokio::time::timeout(WAIT, handle).await.unwrap().unwrap().unwrap();
    }
}
