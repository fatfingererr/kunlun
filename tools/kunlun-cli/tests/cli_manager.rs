//! `kunlun-cli manager` end to end: the executable against a scripted kunlun-system manager
//! listener (`kunlun_manager_client::testkit::FakeSystem`) over a direct connection.

use std::process::Output;

use kunlun_common::manager::{ManagerError, ManagerErrorCode, StoreUnavailableReason};
use kunlun_manager_client::testkit::{FakeAnswer, FakeSystem};
use serde_json::{json, Value};

const PW: &str = "admin-password-1";

async fn cli(fake: &FakeSystem, args: &[&str]) -> Output {
    let addr = fake.addr.to_string();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"));
    cmd.arg("manager")
        .args(["--direct", &addr, "--user", "admin", "--password", PW])
        .args(args);
    for var in [
        "KUNLUN_MANAGER_USER",
        "KUNLUN_MANAGER_PASSWORD",
        "KUNLUN_MANAGER_RETRY_MAX_MS",
        "KUNLUN_MANAGER_RETRY_CAP_MS",
        "KUNLUN_MANAGER_RETRY_QUEUE",
    ] {
        cmd.env_remove(var);
    }
    tokio::time::timeout(std::time::Duration::from_secs(60), cmd.output())
        .await
        .expect("kunlun-cli finished in time")
        .expect("kunlun-cli runs")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

fn accounts() -> Value {
    json!({"items": [
        {"full_account": "B0010000001", "name": "Client one", "status": "active", "markets": ["cna"], "pending_publish": true, "version": 1},
        {"full_account": "B0010000002", "name": "Client two", "status": "suspended", "markets": [], "pending_publish": false, "version": 3}
    ], "next_cursor": "B0010000002", "has_more": false})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lists_print_as_tables_or_json() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "account.list" => FakeAnswer::ok(accounts()),
        "session.info" => FakeAnswer::ok(json!({"session_id": 1, "user": {"username": "admin"}})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let out = cli(&fake, &["account", "list", "--fund", "B001"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines[0],
        "ACCOUNT      NAME        STATUS     MARKETS  PENDING_PUBLISH  VERSION"
    );
    assert!(lines[2].starts_with("B0010000002  Client two  suspended"), "{stdout}");
    assert_eq!(lines[3], "== rows=2 has_more=false next_cursor=B0010000002");
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("== connected to") && stderr.contains("(direct) user=admin role=admin"),
        "{stderr}"
    );
    let call = fake.log().calls.last().cloned().unwrap();
    assert_eq!(
        (call.op.as_str(), call.params.clone(), call.request_id.clone()),
        ("account.list", json!({"fund": "B001"}), None)
    );

    let out = cli(&fake, &["--json", "account", "list"]).await;
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).expect("stdout is the result JSON alone");
    assert_eq!(v, accounts());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_waits_through_e6100_and_prints_the_one_time_password() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.seen {
        1 => FakeAnswer::store_unavailable(StoreUnavailableReason::DataUnavailable, 200),
        _ => FakeAnswer::ok(json!({"account": {"full_account": "B0010000003", "name": "Client three"}, "temp_password": "one-time-pass-01"})),
    });
    let out = cli(
        &fake,
        &[
            "--request-id",
            "cli-r-1",
            "account",
            "create",
            "B001",
            "Client three",
            "--markets",
            "cna",
        ],
    )
    .await;
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains(".. retrying request_id=cli-r-1 op=account.create attempt=1 reason=data_unavailable"),
        "{stderr}"
    );
    assert!(
        stdout.contains("temp_password: one-time-pass-01") && stdout.contains("full_account: B0010000003"),
        "{stdout}"
    );
    let calls = fake.calls_with("cli-r-1");
    assert_eq!(calls.len(), 2, "sent again with the same key");
    assert_eq!(
        calls[0].params,
        json!({"fund_code": "B001", "name": "Client three", "markets": ["cna"]})
    );
    assert_eq!(calls[0].params, calls[1].params);
}

fn risk_view(version: u64) -> Value {
    json!({
        "full_account": "B0010000001", "fund_code": "B001", "version": version, "day": "2026-11-10", "synced_us": 1_762_300_800_000_000i64,
        "pools": [{"ccy": "CNY", "base_cash": "1000000", "limit_input": {"mode": "pct", "pct_bp": 5000}, "limit": "500000", "source": "manager", "markets": ["cna"]}],
        "markets": [{"market": "cna", "mode": "enforce", "qty_unit": "shares",
                     "levels": [{"symbol": "600519", "base_qty": 2000, "lower_input": {"pct_bp": -5000}, "lower": 1000, "upper_input": {"pct_bp": 5000}, "upper": 3000, "source": "default"}]}]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_risk_write_reads_the_settings_version_first() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "risk.get" => FakeAnswer::ok(risk_view(7)),
        "risk.set_limit" if c.params["version"] == 7 => FakeAnswer::ok(risk_view(8)),
        "risk.set_limit" => FakeAnswer::err(ManagerError::new(ManagerErrorCode::StaleVersion, "version is not 7")),
        "calendar.status" => FakeAnswer::ok(json!({"market": "cna", "as_of_us": 0, "enabled": true, "calendar_version": 3})),
        "quote.fetch_status" =>
            FakeAnswer::ok(json!({"market": "cna", "as_of_us": 0, "trading_day": 20261102, "state": "open", "capacity": {"budget_ms": 270000, "active": 1},
                "rounds": [], "sources": [], "symbols": [{"symbol": "600519", "exchange": "sse", "active": true, "tier": 1, "subscribers": ["order-cna"]}]})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let out = cli(
        &fake,
        &[
            "--request-id",
            "cli-risk-1",
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--pct",
            "50",
            "--reason",
            "cut",
        ],
    )
    .await;
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("== risk account=B0010000001 version=7 (read with risk.get)"),
        "{stderr}"
    );
    assert!(
        stdout.starts_with("full_account: B0010000001\nfund_code: B001\nversion: 8\n"),
        "{stdout}"
    );
    assert!(stdout.contains("levels cna mode=enforce unit=shares:"), "{stdout}");
    let calls: Vec<_> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("risk.get".to_string(), None),
            ("risk.set_limit".to_string(), Some("cli-risk-1".to_string()))
        ]
    );
    let set = fake.calls_with("cli-risk-1");
    assert_eq!(
        set[0].params,
        json!({"full_account": "B0010000001", "version": 7, "ccy": "CNY", "mode": "pct", "pct_bp": 5000, "reason": "cut"})
    );

    // A given version is sent as it is, without reading it first.
    let out = cli(
        &fake,
        &[
            "risk",
            "set-limit",
            "B0010000001",
            "--ccy",
            "CNY",
            "--amount",
            "450000",
            "--version",
            "6",
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("!! E4103 stale_version"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(
        fake.log().calls.last().map(|c| c.op.clone()),
        Some("risk.set_limit".to_string())
    );
    assert_eq!(fake.log().calls.iter().filter(|c| c.op == "risk.get").count(), 1);

    let out = cli(&fake, &["calendar", "status"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("calendar_version: 3"),
        "{}",
        text(&out.stdout)
    );

    let out = cli(&fake, &["quote", "fetch-status"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        stdout.starts_with("market: cna\n") && stdout.contains("\nsymbols:\n"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("== rounds=0 sources=0 symbols=1 active=1\n"),
        "{stdout}"
    );
    let out = cli(&fake, &["quote", "fetch-status", "--market", "fx"]).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("!! E4005"),
        "another market breaks the parameters: {}",
        text(&out.stderr)
    );
}

fn task_view(rev: u32) -> Value {
    json!({
        "task_id": 12, "rev": rev, "fund": "B001", "state": "open", "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
        "goals": {"qty": {"cmp": "gte", "value": 20000}}, "deadline": "2026-11-15", "qty_unit": "shares", "last_trading_day": "2026-11-13",
        "created_us": 1, "created_by": "mgr01", "updated_us": 2, "updated_by": "mgr01", "closed_us": null,
        "last_revision": {"rev": rev, "op": "update", "changed": ["deadline"], "at_us": 2, "by": "mgr01", "reason": null},
        "counts": {"in_progress": 1, "achieved": 0, "missed": 0},
        "accounts": [{"full_account": "B0010000001", "account_name": "Client one", "status": "in_progress", "assigned_rev": 1, "status_rev": rev,
                      "judged_from": "2026-11-12", "assigned_us": 1, "ended_us": null, "baseline": null, "last_eval": null, "live": null}]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_write_reads_the_revision_first() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "task.get" => FakeAnswer::ok(task_view(3)),
        "task.update" if c.params["rev"] == 3 => FakeAnswer::ok(task_view(4)),
        "task.update" => FakeAnswer::err(ManagerError::new(ManagerErrorCode::StaleVersion, "revision is not 3")),
        "task.create" => FakeAnswer::err(
            ManagerError::new(ManagerErrorCode::TaskInvalid, "account B0010000001 has task 9 open")
                .with_reason("overlap"),
        ),
        "task.list" => FakeAnswer::ok(json!({"items": [], "next_cursor": null, "has_more": false})),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let out = cli(
        &fake,
        &[
            "--request-id",
            "cli-task-1",
            "task",
            "update",
            "--task",
            "12",
            "--deadline",
            "2026-11-20",
            "--reason",
            "延期",
        ],
    )
    .await;
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("== task task_id=12 rev=3 (read with task.get)"),
        "{stderr}"
    );
    assert!(stdout.starts_with("task_id: 12\nrev: 4\nfund: B001\n"), "{stdout}");
    assert!(
        stdout.contains("goals: qty>=20000") && stdout.contains("\naccounts:\nACCOUNT"),
        "{stdout}"
    );
    let calls: Vec<_> = fake
        .log()
        .calls
        .iter()
        .map(|c| (c.op.clone(), c.request_id.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("task.get".to_string(), None),
            ("task.update".to_string(), Some("cli-task-1".to_string()))
        ]
    );
    assert_eq!(fake.log().calls[0].params, json!({"task_id": 12}));
    assert_eq!(
        fake.calls_with("cli-task-1")[0].params,
        json!({"task_id": 12, "rev": 3, "deadline": "2026-11-20", "reason": "延期"})
    );

    // A given revision is sent as it is, without reading it first.
    let out = cli(&fake, &["task", "update", "--task", "12", "--rev", "2", "--note", "x"]).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("!! E4103 stale_version"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(fake.log().calls.iter().filter(|c| c.op == "task.get").count(), 1);

    // A refusal names its reason.
    let out = cli(
        &fake,
        &[
            "task",
            "create",
            "--fund",
            "B001",
            "--market",
            "cna",
            "--symbol",
            "600519",
            "--qty",
            ">=20000",
            "--deadline",
            "2026-11-20",
            "--account",
            "B0010000001",
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("!! E4106 task_invalid reason=overlap"),
        "{}",
        text(&out.stderr)
    );

    let out = cli(&fake, &["--json", "task", "list", "--fund", "B001"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["has_more"], false);
}

fn instrument(symbol: &str, name: &str) -> Value {
    json!({"symbol": symbol, "exchange": 1, "board": 1, "name": name, "status": 1, "flags": 0, "prev_close": "10.17",
           "limit_up": "11.19", "limit_down": "9.15", "limit_source": 2, "limit_pct": 10, "min_qty": 100, "qty_step": 100})
}

fn instrument_page(rev: u32, items: Vec<Value>, next: Option<&str>) -> Value {
    json!({"result": "ok", "trading_day": 20261112, "rev": rev, "phase": "confirmed", "total": 3, "px_scale": 2, "published_us": 1,
           "latest_day": 20261112, "latest_status": "ready", "items": items, "next_cursor": next, "has_more": next.is_some()})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_instrument_master_prints_its_days_and_every_page() {
    let fake = FakeSystem::start(PW).await;
    let changed_once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = changed_once.clone();
    fake.on_call(move |c| match (c.op.as_str(), c.params.get("cursor").and_then(Value::as_str)) {
        ("instrument.days", _) => FakeAnswer::ok(json!({"latest_day": 20261112, "latest_status": "ready",
            "days": [{"trading_day": 20261112, "status": "ready", "rev": 2, "phase": "confirmed", "rows": 3, "board_counts": {"sse_main": 3}, "updated_us": 1}]})),
        // The first reading meets a new revision on its second page and starts over.
        ("instrument.list", Some("600001")) if !seen.swap(true, std::sync::atomic::Ordering::SeqCst) =>
            FakeAnswer::ok(json!({"result": "changed", "trading_day": 20261112, "rev": 3, "items": [], "next_cursor": null, "has_more": false})),
        ("instrument.list", Some("600001")) => FakeAnswer::ok(instrument_page(3, vec![instrument("600519", "贵州茅台")], None)),
        ("instrument.list", _) => FakeAnswer::ok(instrument_page(3, vec![instrument("600000", "浦发银行"), instrument("600001", "万  科Ａ")], Some("600001"))),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let out = cli(&fake, &["instrument", "days"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        stdout.starts_with("DAY       STATUS  REV  PHASE      ROWS  BOARDS"),
        "{stdout}"
    );
    assert!(
        stdout.contains("== latest_day=20261112 latest_status=ready days=1"),
        "{stdout}"
    );

    let out = cli(&fake, &["instrument", "list", "--all"]).await;
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("== instruments day=20261112 changed to rev=3; reading again from the first page"),
        "{stderr}"
    );
    let codes: Vec<&str> = stdout
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| w.starts_with('6'))
        .collect();
    assert_eq!(codes, ["600000", "600001", "600519"], "{stdout}");
    assert!(
        stdout.contains("== result=ok day=20261112 rev=3 phase=confirmed total=3 rows=3"),
        "{stdout}"
    );
    let lists: Vec<Value> = fake
        .log()
        .calls
        .iter()
        .filter(|c| c.op == "instrument.list")
        .map(|c| c.params.clone())
        .collect();
    assert_eq!(
        lists,
        [
            json!({"limit": 2000}),
            json!({"trading_day": 20261112, "rev": 3, "cursor": "600001", "limit": 2000}),
            json!({"limit": 2000}),
            json!({"trading_day": 20261112, "rev": 3, "cursor": "600001", "limit": 2000}),
        ]
    );

    // A prefix keeps the codes starting with it; one page alone prints as it came.
    let out = cli(&fake, &["--json", "instrument", "list", "--symbol", "6005"]).await;
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (
            v["items"].as_array().unwrap().len(),
            v["items"][0]["symbol"].clone(),
            v["has_more"].clone()
        ),
        (1, json!("600519"), json!(false))
    );
    let out = cli(&fake, &["instrument", "list", "--limit", "2"]).await;
    assert!(
        text(&out.stdout).contains("has_more=true next_cursor=600001"),
        "{}",
        text(&out.stdout)
    );
}

fn share_transfer(state: &str, transfer_pnl: Value) -> Value {
    json!({"transfer": {
        "txn": {"txn_uid": "01JD00000000000000000000T5", "txn_seq": 5, "kind": "allocate", "zeroing": false, "fund_code": "B001",
                "from_holder": "B:B001", "to_holder": "A:B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519",
                "req_qty": 1000, "basis_px": "12", "created_us": 0},
        "state": {"txn_uid": "01JD00000000000000000000T5", "state": state, "applied_qty": null, "generation": null, "last_event_seq": 2,
                  "updated_us": 0, "transfer_pnl": transfer_pnl},
        "pending_replay": false
    }})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transfer_of_shares_sends_its_cost_basis() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|c| match c.op.as_str() {
        "transfer.allocate" => FakeAnswer::ok(share_transfer("pending", Value::Null)),
        "transfer.list" => FakeAnswer::ok(
            json!({"items": [share_transfer("effective", json!("3000"))["transfer"].clone()], "has_more": false}),
        ),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let out = cli(
        &fake,
        &[
            "--request-id",
            "cli-xfer-1",
            "transfer",
            "allocate",
            "B0010000001",
            "--symbol",
            "600519",
            "--qty",
            "1000",
            "--cost-basis",
            "12",
        ],
    )
    .await;
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(
        stdout.contains("basis_px: 12") && stdout.contains("transfer_pnl: -"),
        "{stdout}"
    );
    assert_eq!(
        fake.calls_with("cli-xfer-1")[0].params,
        json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1000, "cost_basis": "12", "reason": ""})
    );

    let out = cli(&fake, &["transfer", "list", "--account", "B0010000001"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let header: Vec<&str> = stdout.lines().next().unwrap().split_whitespace().collect();
    let row: Vec<&str> = stdout.lines().nth(1).unwrap().split_whitespace().collect();
    let at = |h: &str| row[header.iter().position(|x| *x == h).unwrap()];
    assert_eq!(
        (at("BASIS"), at("STATE"), at("TRANSFER_PNL")),
        ("12", "effective", "3000"),
        "{stdout}"
    );
    let out = cli(&fake, &["--json", "transfer", "list"]).await;
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (
            v["items"][0]["txn"]["basis_px"].clone(),
            v["items"][0]["state"]["transfer_pnl"].clone()
        ),
        (json!("12"), json!("3000"))
    );

    // Shares without a cost basis, or with a malformed one, are refused before anything is sent.
    let sent = fake.log().calls.len();
    for line in [
        &[
            "transfer",
            "allocate",
            "B0010000001",
            "--symbol",
            "600519",
            "--qty",
            "1000",
        ][..],
        &[
            "transfer",
            "recall",
            "B0010000001",
            "--symbol",
            "600519",
            "--zeroing",
            "--cost-basis",
            "12.34567",
        ][..],
        &[
            "transfer",
            "allocate",
            "B0010000001",
            "--ccy",
            "CNY",
            "--amount",
            "100",
            "--cost-basis",
            "12",
        ][..],
    ] {
        let out = cli(&fake, line).await;
        assert_eq!(out.status.code(), Some(2), "{line:?}");
        assert!(
            text(&out.stderr).contains("--cost-basis"),
            "{line:?}: {}",
            text(&out.stderr)
        );
    }
    assert_eq!(fake.log().calls.len(), sent, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pnl_tables_show_the_drawdown_of_each_row() {
    let fake = FakeSystem::start(PW).await;
    // An account with a window since 2026-11-19 (high 5,459.10, max drawdown 6,500.00 at the row's
    // mark, P&L to date -1,040.90), and one from a kunlun-position without drawdowns.
    let answer = json!({"as_of_us": 0, "trading_days": {"cna": 20261124}, "rows": [
        {"level": "account", "node_key": "A|B0010000001", "fund": "B001", "full_account": "B0010000001", "market": "cna", "ccy": "CNY", "trading_day": 20261124,
         "cum_realized": "1464.1", "unrealized": "-2505", "dd_since_day": 20261119, "dd_base": "0", "dd_peak": "5459.1", "mdd": "6500", "mdd_capital": "1000000"},
        {"level": "account", "node_key": "A|B0010000002", "fund": "B001", "full_account": "B0010000002", "market": "cna", "ccy": "CNY", "trading_day": 20261124,
         "cum_realized": "0"}
    ]});
    let rows = answer.clone();
    fake.on_call(move |c| match c.op.as_str() {
        "pnl.accounts" => FakeAnswer::ok(rows.clone()),
        _ => FakeAnswer::err(ManagerError::from_code(4004, "not here")),
    });
    let out = cli(&fake, &["pnl", "accounts", "--fund", "B001"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let lines: Vec<Vec<&str>> = stdout.lines().take(3).map(|l| l.split_whitespace().collect()).collect();
    assert_eq!(
        lines[0][11..],
        ["CUM_REALIZED", "MDD", "MDD_PCT", "RF", "DD_SINCE"],
        "{stdout}"
    );
    assert_eq!(lines[1][..1], ["B0010000001"], "{stdout}");
    assert_eq!(lines[1][12..], ["6500", "0.65%", "-0.16", "20261119"], "{stdout}");
    assert_eq!(lines[2][12..], ["-", "-", "-", "-"], "{stdout}");
    // --json prints kunlun-system's rows as they are, the drawdown fields included.
    let out = cli(&fake, &["--json", "pnl", "accounts"]).await;
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v, answer);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failures_and_refused_logins_set_the_exit_code() {
    let fake = FakeSystem::start(PW).await;
    fake.on_call(|_| FakeAnswer::err(ManagerError::new(ManagerErrorCode::StaleVersion, "version 2 is not 3")));
    let out = cli(
        &fake,
        &[
            "account",
            "update",
            "B0010000001",
            "--version",
            "2",
            "--status",
            "suspended",
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(1));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("!! E4103 stale_version request_id="), "{stderr}");
    let out = cli(&fake, &["--json", "store", "status"]).await;
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((v["kind"].as_str(), v["code"].as_u64()), (Some("server"), Some(4103)));

    fake.set_password("another-password");
    let out = cli(&fake, &["whoami"]).await;
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("!! E2200"), "{}", text(&out.stderr));

    // The trading client still needs its account; the group needs a way to reach kunlun-system.
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args(["--insecure-dev"])
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("--account"), "{}", text(&out.stderr));
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args(["manager", "--password", PW, "whoami"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("--ca"), "{}", text(&out.stderr));
    // Backup ports belong to the gateway, not to the direct connection.
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kunlun-cli"))
        .args([
            "manager",
            "--direct",
            &fake.addr.to_string(),
            "--backup-ports",
            "8889",
            "--password",
            PW,
            "whoami",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("--backup-ports"), "{}", text(&out.stderr));
}
