//! `instrument.days` and `instrument.list` over the manager listener, read through kunlun-data
//! (K12):
//!
//! - a stand-in kunlun-data holding a master: admins and managers read the same days and pages,
//!   prices as decimal strings, paging by cursor and revision, `changed` and `not_found` as
//!   results, parameter checks (E4005), nothing audited, E6100 while kunlun-data does not answer;
//! - a real kunlun-data without an instrument store: E4004 `not_available` with its reason.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use kunlun_common::instrument::{DayStatus, Flags, InstrumentDay, InstrumentPhase, InstrumentRow};
use kunlun_common::manager::model::{InstrumentDaysView, InstrumentListView, StoreMode};
use kunlun_system::bootstrap::{self, SystemHandle};
use kunlun_system::config::SystemConfig;
use serde_json::{json, Value};

/// 2026-11-12 09:20 Shanghai.
const PUBLISHED: i64 = 1_794_446_400_000_000;

async fn start(cfg: SystemConfig) -> SystemHandle {
    let sys = bootstrap::start(cfg).await.unwrap();
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::Normal).await;
    let store = sys.store.clone().unwrap();
    wait_until("the bootstrap", move || store.bootstrapped()).await;
    sys
}

async fn login(sys: &SystemHandle, user: &str, pw: &str) -> Client {
    let mut c = Client::connect(sys.manager_addr.unwrap()).await;
    ok(c.login(user, pw).await);
    c
}

fn day(trading_day: u32, status: DayStatus, rev: u32, rows: u32) -> InstrumentDay {
    InstrumentDay {
        trading_day,
        status,
        rev,
        phase: (rev > 0).then_some(if rev == 1 {
            InstrumentPhase::Preopen
        } else {
            InstrumentPhase::Confirmed
        }),
        rows,
        board_counts: [("sse_main".to_string(), rows)].into_iter().collect(),
        digest: (rev > 0).then(|| "sha256:00".into()),
        source: (rev > 0).then(|| "eastmoney".into()),
        limit_computed: 0,
        mismatch: 0,
        name_outside_gb2312: 0,
        attempts: 1,
        last_error: None,
        started_us: Some(PUBLISHED),
        published_us: (rev > 0).then_some(PUBLISHED),
        updated_us: PUBLISHED,
    }
}

fn row(symbol: &str, name: &str, base: i64, limits: Option<(i64, i64)>) -> InstrumentRow {
    InstrumentRow {
        symbol: symbol.into(),
        exchange: 1,
        board: 1,
        name: name.into(),
        status: 1,
        flags: if limits.is_none() {
            Flags::NEW_LISTING.with(Flags::NO_LIMIT)
        } else {
            Flags::NONE
        },
        prev_close_m: Some(base),
        limit_up_m: limits.map(|l| l.0),
        limit_down_m: limits.map(|l| l.1),
        limit_source: 2,
        limit_pct: limits.map(|_| 10),
        min_qty: 100,
        qty_step: 100,
        list_date: Some(20_010_827),
        total_shares: Some(1_256_197_800),
        float_shares: Some(1_256_197_800),
        industry: Some("酿酒行业".into()),
    }
}

/// Wednesday and Thursday ready, Friday pending; five shares.
fn master() -> FakeInstruments {
    FakeInstruments {
        days: vec![
            day(20261111, DayStatus::Ready, 1, 5),
            day(20261112, DayStatus::Ready, 2, 5),
            day(20261113, DayStatus::Pending, 0, 0),
        ],
        rows: vec![
            row("600000", "浦发银行", 1017, Some((1119, 915))),
            row("600001", "万  科Ａ", 712, Some((783, 641))),
            row("600519", "贵州茅台", 170_000, Some((187_000, 153_000))),
            row("600900", "长江电力", 2_905, Some((3_196, 2_615))),
            row("603061", "C金海通", 4_500, None),
        ],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admins_and_managers_read_the_master_through_kunlun_data() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let fake = FakeData::start(
        &addr,
        Arc::new(Mutex::new(FakeState {
            instruments: Some(master()),
            ..FakeState::default()
        })),
    )
    .await;
    let sys = start(system_cfg(dir.path(), &addr)).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    ok(admin.call("fund.create", Some("b-1"), json!({"code": "B001", "name": "One", "first_manager": {"kind": "new", "username": "mgr01", "password": "manager-pass-1"}})).await);
    let mut mgr = login(&sys, "mgr01", "manager-pass-1").await;
    assert_eq!(
        code(&mgr.call("instrument.days", None, json!({})).await),
        2302,
        "the password change comes first"
    );
    ok(mgr
        .call(
            "session.change_password",
            Some("cp-1"),
            json!({"old_password": "manager-pass-1", "new_password": "manager-pass-2"}),
        )
        .await);

    // The days: the same for admins and managers, newest first, Friday still pending.
    let days = ok(admin.call("instrument.days", None, json!({})).await);
    assert_eq!(
        days,
        ok(mgr.call("instrument.days", None, json!({"market": "cna"})).await)
    );
    let view: InstrumentDaysView = serde_json::from_value(days.clone()).unwrap();
    assert_eq!(
        (view.latest_day, view.latest_status),
        (20261113, Some(DayStatus::Pending))
    );
    assert_eq!(
        view.days.iter().map(|d| d.trading_day).collect::<Vec<_>>(),
        [20261113, 20261112, 20261111]
    );
    assert_eq!(
        (
            days["days"][1]["phase"].clone(),
            days["days"][1]["rows"].clone(),
            days["days"][1]["board_counts"].clone()
        ),
        (json!("confirmed"), json!(5), json!({"sse_main": 5}))
    );

    // A page: the newest ready day, prices as decimal strings, codes and flags as numbers.
    let page = ok(mgr.call("instrument.list", None, json!({"limit": 2})).await);
    assert_eq!(
        (
            page["result"].clone(),
            page["trading_day"].clone(),
            page["rev"].clone(),
            page["phase"].clone(),
            page["total"].clone()
        ),
        (json!("ok"), json!(20261112), json!(2), json!("confirmed"), json!(5))
    );
    assert_eq!(
        (
            page["latest_day"].clone(),
            page["latest_status"].clone(),
            page["px_scale"].clone(),
            page["published_us"].clone()
        ),
        (json!(20261113), json!("pending"), json!(2), json!(PUBLISHED))
    );
    assert_eq!(
        (page["next_cursor"].clone(), page["has_more"].clone()),
        (json!("600001"), json!(true))
    );
    let first = &page["items"][0];
    assert_eq!(
        (
            first["symbol"].clone(),
            first["name"].clone(),
            first["prev_close"].clone(),
            first["limit_up"].clone(),
            first["limit_down"].clone()
        ),
        (
            json!("600000"),
            json!("浦发银行"),
            json!("10.17"),
            json!("11.19"),
            json!("9.15")
        )
    );
    assert_eq!(
        (
            first["exchange"].clone(),
            first["board"].clone(),
            first["status"].clone(),
            first["flags"].clone(),
            first["limit_pct"].clone()
        ),
        (json!(1), json!(1), json!(1), json!(0), json!(10))
    );
    assert_eq!(page["items"][1]["name"], "万  科Ａ");
    // The following pages with the cursor and the revision.
    let rest = ok(admin
        .call(
            "instrument.list",
            None,
            json!({"trading_day": 20261112, "rev": 2, "cursor": "600001", "limit": 2000}),
        )
        .await);
    let view: InstrumentListView = serde_json::from_value(rest.clone()).unwrap();
    assert_eq!(
        view.items.iter().map(|i| i.symbol.as_str()).collect::<Vec<_>>(),
        ["600519", "600900", "603061"]
    );
    assert_eq!((view.has_more, view.next_cursor), (false, None));
    let new = &view.items[2];
    assert_eq!(
        (
            new.prev_close.as_deref(),
            new.limit_up.as_deref(),
            new.limit_down.as_deref(),
            new.limit_pct
        ),
        (Some("45.00"), None, None, None)
    );
    assert!(new.flags.contains(Flags::NO_LIMIT));
    assert_eq!(view.items[0].prev_close.as_deref(), Some("1700.00"));
    // An earlier ready day by date.
    assert_eq!(
        ok(admin
            .call("instrument.list", None, json!({"trading_day": 20261111}))
            .await)["rev"],
        1
    );

    // A revision that is gone, a day that is not ready: results, not errors.
    let changed = ok(mgr
        .call("instrument.list", None, json!({"rev": 1, "cursor": "600001"}))
        .await);
    assert_eq!(
        (
            changed["result"].clone(),
            changed["rev"].clone(),
            changed["items"].clone(),
            changed["next_cursor"].clone()
        ),
        (json!("changed"), json!(2), json!([]), Value::Null)
    );
    let pending = ok(mgr
        .call("instrument.list", None, json!({"trading_day": 20261113}))
        .await);
    assert_eq!(
        (
            pending["result"].clone(),
            pending["latest_status"].clone(),
            pending["items"].clone()
        ),
        (json!("not_found"), json!("pending"), json!([]))
    );

    // Parameters are checked before kunlun-data is asked.
    for params in [
        json!({"limit": 0}),
        json!({"limit": 2001}),
        json!({"market": "fx"}),
        json!({"trading_day": 20261340}),
        json!({"cursor": "6005|9"}),
    ] {
        assert_eq!(
            code(&admin.call("instrument.list", None, params.clone()).await),
            4005,
            "{params}"
        );
    }
    assert_eq!(
        code(&admin.call("instrument.days", None, json!({"market": "fx"})).await),
        4005
    );

    // Reads are not audited.
    let audit = ok(admin.call("audit.list", None, json!({"limit": 200})).await);
    assert!(
        !audit["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["op"].as_str().unwrap_or_default().starts_with("instrument.")),
        "{audit}"
    );
    assert!(
        fake.with(|s| s
            .audit
            .iter()
            .all(|r| !r["op"].as_str().unwrap_or_default().starts_with("instrument."))),
        "nothing of it was written"
    );

    // kunlun-data stops answering: E6100, retriable.
    fake.stop().await;
    wait_mode(sys.store.as_ref().unwrap(), StoreMode::DataUnavailable).await;
    for op in ["instrument.days", "instrument.list"] {
        let r = admin.call(op, None, json!({})).await;
        let e = r.error.unwrap_or_else(|| panic!("{op}: expected E6100"));
        assert_eq!((e.code, e.retriable), (6100, true), "{op}: {e:?}");
    }
    drop((admin, mgr));
    sys.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_an_instrument_store_the_operations_are_not_available() {
    let dir = tempfile::tempdir().unwrap();
    let addr = free_addr();
    let data = Data::start(dir.path(), &addr).await;
    let sys = start(system_cfg(dir.path(), &addr)).await;
    let mut admin = login(&sys, "admin", ADMIN_PW).await;
    for op in ["instrument.days", "instrument.list"] {
        let r = admin.call(op, None, json!({})).await;
        let e = r.error.unwrap_or_else(|| panic!("{op}: expected E4004"));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (4004, Some("not_available")),
            "{op}: {e:?}"
        );
        assert!(
            e.message.contains(op) && e.message.contains("[instruments] source = \"none\""),
            "{op}: {}",
            e.message
        );
    }
    drop(admin);
    sys.shutdown().await;
    data.stop().await;
}
