//! Round trips of every operation, result and login message of the manager protocol, and the
//! error codes of broken rules.

use std::collections::{BTreeMap, BTreeSet};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;

use super::model::*;
use super::ops::*;
use super::*;
use crate::account_id::FullAccount;
use crate::data_query::instrument::{
    InstrumentDays as InstrumentDaysAnswer, InstrumentsPage, InstrumentsQuery, InstrumentsResult, PageHead,
};
use crate::directory::{AckStatus, DirectoryView, PublishReason, ViewDigests};
use crate::instrument::{DayStatus, Flags, InstrumentDay, InstrumentPhase, InstrumentRow};
use crate::market::Market;
use crate::market::Price;
use crate::position::admin::{CashRow, LotRow, PnlFigures, PnlRow};
use crate::position::{Amount, Ccy, PnlLevel};
use crate::quote::admin::{
    CalendarStatus, FetchCapacity, FetchRecent, FetchSettings, FetchStatus, FetchSymbol, YearState, YearStatus,
};
use crate::risk::{LevelBound, LevelRow, LimitInput, QtyUnit, RiskMode, SettingSource};
use crate::system_store::{CheckState, DataStoreMode, NasState, StatusReply};
use crate::task::{
    DayOpen, EvalBasis, Goal, GoalCheck, GoalChecks, GoalCmp, RevisionOp, TaskContent, TaskCounts, TaskEval, TaskField,
    TaskGoals, TaskInvalidReason, TaskRefusal, TaskState, TaskStatus,
};

fn acct(s: &str) -> FullAccount {
    s.parse().unwrap()
}

fn uid(tail: &str) -> String {
    format!("01JD{}{tail}", "0".repeat(22 - tail.len()))
}

fn paging() -> Paging {
    Paging {
        cursor: Some("15".into()),
        limit: Some(100),
    }
}

fn cost() -> CostLot {
    CostLot {
        px: "1500.00".into(),
        fee: "0".into(),
        tax: "0".into(),
        origin_day: Some(20261030),
    }
}

/// One sample of every operation, in the order of [`Op::NAMES`].
fn samples() -> Vec<Op> {
    vec![
        Op::SessionInfo(NoParams {}),
        Op::SessionChangePassword(ChangePassword {
            old_password: Secret::new("old-password-1"),
            new_password: Secret::new("new-password-22"),
        }),
        Op::SessionLogout(NoParams {}),
        Op::FundList(FundList {
            status: Some(FundStatus::Active),
            paging: paging(),
        }),
        Op::FundGet(FundKey { code: "B001".into() }),
        Op::FundCreate(FundCreate {
            code: "B001".into(),
            name: "Fund one".into(),
            first_manager: Some(FirstManager::New {
                username: "mgr01".into(),
                display_name: "Manager one".into(),
                password: None,
            }),
            initial_bank: vec![
                FundItem {
                    asset: Asset::cash(Ccy::CNY),
                    amount_minor: Some(1_000_000_000),
                    qty: None,
                    cost: None,
                },
                FundItem {
                    asset: Asset::cash(Ccy::USD),
                    amount_minor: Some(1_000_000_000),
                    qty: None,
                    cost: None,
                },
                FundItem {
                    asset: Asset::stock("600519"),
                    amount_minor: None,
                    qty: Some(3_000_000),
                    cost: Some(cost()),
                },
            ],
        }),
        Op::FundUpdate(FundUpdate {
            code: "B001".into(),
            version: 3,
            name: Some("Fund 1".into()),
            status: None,
        }),
        Op::UserList(UserList {
            role: Some(Role::Manager),
            status: Some(UserStatus::Active),
            fund: Some("B001".into()),
            paging: Paging::default(),
        }),
        Op::UserGet(UserKey { user_id: 2 }),
        Op::UserCreate(UserCreate {
            username: "mgr02".into(),
            display_name: "Manager two".into(),
            role: Role::Manager,
            password: Some(Secret::new("a-long-password")),
            funds: vec!["B001".into(), "B002".into()],
        }),
        Op::UserUpdate(UserUpdate {
            user_id: 2,
            version: 4,
            display_name: None,
            status: Some(UserStatus::Disabled),
        }),
        Op::UserResetPassword(UserResetPassword {
            user_id: 2,
            password: None,
        }),
        Op::UserAssignFund(UserFund {
            user_id: 2,
            fund_code: "B003".into(),
        }),
        Op::UserUnassignFund(UserFund {
            user_id: 2,
            fund_code: "B003".into(),
        }),
        Op::AccountList(AccountList {
            fund: Some("B001".into()),
            status: Some(AccountStatus::Active),
            search: Some("000".into()),
            paging: paging(),
        }),
        Op::AccountGet(AccountKey {
            full_account: acct("B0010000001"),
        }),
        Op::AccountCreate(AccountCreate {
            fund_code: "B001".into(),
            name: "茅台账户".into(),
            markets: vec![Market::CnA],
            password: None,
        }),
        Op::AccountUpdate(AccountUpdate {
            full_account: acct("B0010000002"),
            version: 7,
            name: None,
            markets: Some(vec![Market::CnA, Market::Fx]),
            status: Some(AccountStatus::Suspended),
        }),
        Op::AccountResetPassword(AccountResetPassword {
            full_account: acct("B0010000001"),
            password: Some(Secret::new("0123456789")),
        }),
        Op::AccountClose(AccountClose {
            full_account: acct("B0010000003"),
            version: 2,
            reason: "client left".into(),
        }),
        Op::AccountEmergencySuspend(EmergencySuspend {
            full_account: acct("B0010000002"),
            reason: "compromised password".into(),
        }),
        Op::BankGet(BankKey {
            fund_code: "B001".into(),
        }),
        Op::BankAdjust(BankAdjust {
            fund_code: "B001".into(),
            kind: AdjustKind::Defund,
            asset: Asset::cash(Ccy::CNY),
            amount_minor: None,
            qty: None,
            zeroing: true,
            cost: None,
            reason: "close the bank".into(),
        }),
        Op::BankReverse(BankReverse {
            txn_uid: uid("T1"),
            reason: "wrong amount".into(),
        }),
        Op::TransferAllocate(TransferAllocate {
            full_account: acct("B0010000001"),
            asset: Asset::cash(Ccy::CNY),
            amount_minor: Some(50_000_000),
            qty: None,
            cost_basis: None,
            reason: String::new(),
        }),
        Op::TransferRecall(TransferRecall {
            full_account: acct("B0010000001"),
            asset: Asset::stock("600519"),
            amount_minor: None,
            qty: Some(500_000),
            zeroing: false,
            partial_policy: PartialPolicy::Deny,
            cost_basis: Some("1712.5".into()),
            reason: "rebalance".into(),
        }),
        Op::TransferCancel(TransferCancel {
            txn_uid: uid("T4"),
            reason: String::new(),
        }),
        Op::TransferList(TransferList {
            fund: Some("B001".into()),
            account: None,
            kind: Some(TransferKind::Recall),
            state: Some(TransferState::Pending),
            paging: Paging::default(),
        }),
        Op::LedgerList(LedgerList {
            fund: Some("B001".into()),
            account: Some(acct("B0010000001")),
            kind: Some(TransferKind::Allocate),
            state: Some(TransferState::Effective),
            asset_kind: Some(AssetKind::Stock),
            ccy: None,
            symbol: Some("600519".into()),
            from_us: Some(1),
            to_us: Some(2),
            actor: Some(2),
            generation: Some(7),
            paging: paging(),
        }),
        Op::LedgerGet(TxnKey { txn_uid: uid("T5") }),
        Op::DirectoryStatus(NoParams {}),
        Op::DirectoryPublish(DirectoryPublish {
            confirm_shrink: true,
            reason: "new accounts".into(),
        }),
        Op::DirectoryHistory(HistoryList {
            paging: Paging::default(),
        }),
        Op::PnlFund(PnlFund {
            fund: None,
            filter: PnlFilter {
                market: Some(Market::CnA),
                ccy: Some(Ccy::CNY),
            },
        }),
        Op::PnlAccounts(PnlAccounts {
            fund: Some("B001".into()),
            filter: PnlFilter::default(),
        }),
        Op::PnlAccountDetail(PnlAccountDetail {
            full_account: acct("B0010000001"),
            filter: PnlFilter::default(),
        }),
        Op::PnlFundBoard(PnlFundBoard {
            fund: "A001".into(),
            market: Market::CnA,
            ccy: Some(Ccy::CNY),
            all_symbols: true,
        }),
        Op::PnlFundDays(PnlFundDays {
            fund: "A001".into(),
            market: Market::CnA,
            ccy: None,
            from_day: Some(20261105),
            to_day: Some(20261124),
        }),
        Op::PnlAccountDays(PnlAccountDays {
            full_account: acct("A0010000004"),
            market: Market::Fx,
            ccy: Some(Ccy::USD),
            from_day: None,
            to_day: Some(20261124),
        }),
        Op::StoreStatus(NoParams {}),
        Op::StoreUnblock(StoreUnblock {
            reason: "NAS restored and checked".into(),
        }),
        Op::AuditList(AuditList {
            fund: Some("B001".into()),
            actor: Some(1),
            op: Some("account.create".into()),
            from_us: None,
            to_us: None,
            paging: Paging::default(),
        }),
        Op::CalendarStatus(NoParams {}),
        Op::RiskList(RiskList {
            fund: Some("B001".into()),
            ccy: Some(Ccy::CNY),
            market: Some(Market::CnA),
            search: Some("茅台".into()),
            paging: paging(),
        }),
        Op::RiskGet(AccountKey {
            full_account: acct("B0010000001"),
        }),
        Op::RiskSetLimit(RiskSetLimit {
            full_account: acct("B0010000001"),
            version: 7,
            ccy: Ccy::CNY,
            input: LimitInput::Pct { bp: 5000 },
            reason: "half today".into(),
        }),
        Op::RiskSetLevels(RiskSetLevels {
            full_account: acct("B0010000001"),
            version: 8,
            market: Market::CnA,
            rows: vec![
                LevelRow {
                    symbol: "600519".into(),
                    lower: Some(LevelBound::Pct { bp: -2000 }),
                    upper: Some(LevelBound::Pct { bp: 1000 }),
                },
                LevelRow {
                    symbol: "000002".into(),
                    lower: None,
                    upper: Some(LevelBound::Qty { qty: 5000 }),
                },
            ],
            reason: String::new(),
        }),
        Op::RiskReset(RiskReset {
            full_account: acct("B0010000001"),
            version: 9,
            limits: vec![Ccy::CNY],
            market: Some(Market::CnA),
            symbols: vec!["000002".into()],
            all: false,
            reason: "back to normal".into(),
        }),
        Op::RiskHistory(RiskHistory {
            full_account: Some(acct("B0010000001")),
            market: Some(Market::CnA),
            symbol: Some("600519".into()),
            from_us: Some(1),
            to_us: Some(2),
            paging: paging(),
            ..RiskHistory::default()
        }),
        Op::TaskList(TaskList {
            fund: Some("B001".into()),
            state: Some(TaskState::Open),
            status: Some(TaskStatus::InProgress),
            account: Some(acct("B0010000001")),
            market: Some(Market::CnA),
            symbol: Some("600519".into()),
            search: Some("茅台".into()),
            deadline_from: Some("2026-11-01".parse().unwrap()),
            deadline_to: Some("2026-11-30".parse().unwrap()),
            include_removed: true,
            paging: paging(),
        }),
        Op::TaskGet(TaskGet {
            task_id: 12,
            live: true,
            include_removed: false,
        }),
        Op::TaskCreate(task_create()),
        Op::TaskUpdate(TaskUpdate {
            task_id: 12,
            rev: 2,
            market: None,
            symbol: None,
            symbol_name: Some(String::new()),
            goals: Some(TaskGoals {
                qty: Some(Goal::new(GoalCmp::Gte, 25_000)),
                ..task_goals()
            }),
            deadline: Some("2026-11-20".parse().unwrap()),
            note: None,
            add_accounts: vec![acct("B0010000003")],
            remove_accounts: vec![acct("B0010000002")],
            reason: Some("延长两天并提高数量目标".into()),
        }),
        Op::TaskRemove(TaskRemove {
            task_id: 12,
            rev: 3,
            accounts: vec![acct("B0010000001")],
            reason: Some("策略调整".into()),
        }),
        Op::TaskHistory(TaskHistory {
            task_id: Some(12),
            fund: Some("B001".into()),
            account: Some(acct("B0010000001")),
            kind: TaskHistoryKind::Evals,
            from_us: Some(1),
            to_us: Some(2),
            paging: paging(),
        }),
        Op::InstrumentDays(InstrumentDays {
            market: Some(Market::CnA),
        }),
        Op::InstrumentList(InstrumentList {
            market: None,
            trading_day: Some(20261112),
            rev: Some(2),
            cursor: Some("000422".into()),
            limit: Some(2000),
        }),
        Op::QuoteFetchStatus(QuoteFetchParams {
            market: Some(Market::CnA),
        }),
        Op::AnnouncementList(AnnouncementList {
            state: Some(AnnouncementListState::Current),
            from_us: Some(1),
            to_us: Some(2),
            paging: Paging {
                cursor: Some("17".into()),
                limit: Some(50),
            },
        }),
    ]
}

fn task_goals() -> TaskGoals {
    TaskGoals {
        qty: Some(Goal::new(GoalCmp::Gte, 20_000)),
        value: Some(Goal::new(GoalCmp::Gte, "30000000.00".parse().unwrap())),
        avg_cost: Some(Goal::new(GoalCmp::Lte, "1650.00".parse::<Price>().unwrap())),
    }
}

fn task_create() -> TaskCreate {
    TaskCreate {
        fund: "B001".into(),
        market: Market::CnA,
        symbol: "600519".into(),
        symbol_name: Some("贵州茅台".into()),
        goals: task_goals(),
        deadline: "2026-11-15".parse().unwrap(),
        note: Some("分三天建仓，避开午盘".into()),
        accounts: vec![acct("B0010000001"), acct("B0010000002")],
        reason: None,
    }
}

#[test]
fn every_operation_round_trips() {
    let samples = samples();
    let names: Vec<&str> = samples.iter().map(Op::name).collect();
    assert_eq!(names, Op::NAMES, "one sample per operation, in order");
    assert_eq!(
        Op::NAMES.iter().collect::<BTreeSet<_>>().len(),
        Op::NAMES.len(),
        "names are unique"
    );
    for (i, op) in samples.into_iter().enumerate() {
        let call = if op.is_write() {
            Call::write(format!("r-{i}"), op)
        } else {
            Call::read(op)
        };
        assert!(call.validate().is_ok(), "{}: {:?}", call.op.name(), call.validate());
        let bytes = call.encode().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["op"], call.op.name());
        assert!(
            v["params"].is_object(),
            "{}: params is always an object",
            call.op.name()
        );
        assert_eq!(v.get("request_id").and_then(|r| r.as_str()), call.request_id.as_deref());
        assert_eq!(Call::decode(&bytes).unwrap(), call, "{}", call.op.name());
    }
}

#[test]
fn call_json_shape() {
    let call = Call::write(
        "r-77",
        Op::TransferAllocate(TransferAllocate {
            full_account: acct("B0010000001"),
            asset: Asset::cash(Ccy::CNY),
            amount_minor: Some(50_000_000),
            qty: None,
            cost_basis: None,
            reason: String::new(),
        }),
    );
    let v: serde_json::Value = serde_json::from_slice(&call.encode().unwrap()).unwrap();
    assert_eq!(
        v,
        json!({"op": "transfer.allocate", "request_id": "r-77",
               "params": {"full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 50_000_000, "reason": ""}})
    );
    // Operations without parameters accept a missing, null or empty params; unknown fields are ignored.
    for text in [
        r#"{"op":"store.status"}"#,
        r#"{"op":"store.status","params":null}"#,
        r#"{"op":"store.status","params":{},"x":1}"#,
    ] {
        assert_eq!(
            Call::decode(text.as_bytes()).unwrap(),
            Call::read(Op::StoreStatus(NoParams {})),
            "{text}"
        );
    }
    let read = Call::decode(br#"{"op":"fund.list"}"#).unwrap();
    assert_eq!(read.op, Op::FundList(FundList::default()));
    // Secrets do not show in Debug.
    let login = format!(
        "{:?}",
        Op::SessionChangePassword(ChangePassword {
            old_password: Secret::new("old-pw-123"),
            new_password: Secret::new("new-pw-1234")
        })
    );
    assert!(!login.contains("old-pw") && !login.contains("new-pw"), "{login}");
}

#[test]
fn broken_calls_carry_their_error_codes() {
    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    assert_eq!(code(r#"{"op":"bank.burn","request_id":"r","params":{}}"#), 4004);
    assert_eq!(code(r#"[1,2]"#), 4005);
    assert_eq!(code(r#"{"params":{}}"#), 4005);
    assert_eq!(
        code(r#"{"op":"fund.get","params":{"cod":"B001"}}"#),
        4005,
        "missing field"
    );
    assert_eq!(code(r#"{"op":"fund.get","params":{"code":"B0"}}"#), 4005);
    assert_eq!(
        code(r#"{"op":"fund.create","request_id":"r","params":{"code":"b001","name":"x"}}"#),
        4100
    );
    assert_eq!(
        code(
            r#"{"op":"fund.create","request_id":"r","params":{"code":"B001","name":"x","first_manager":{"kind":"new","username":"mgr01","password":"short"}}}"#
        ),
        2301
    );
    assert_eq!(
        code(
            r#"{"op":"user.create","request_id":"r","params":{"username":"mgr01","role":"manager","password":"123456789"}}"#
        ),
        2301
    );
    assert_eq!(
        code(
            r#"{"op":"session.change_password","request_id":"r","params":{"old_password":"x","new_password":"short"}}"#
        ),
        2301
    );
    assert_eq!(
        code(
            r#"{"op":"fund.update","request_id":"r","params":{"code":"B001","version":1,"name":"昆仑价值成长一号基金十二三"}}"#
        ),
        4005,
        "13 Chinese characters"
    );
    assert_eq!(
        code(r#"{"op":"fund.create","request_id":"r","params":{"code":"B001","name":" x"}}"#),
        4005,
        "padded name"
    );
    let renamed = Call::decode(r#"{"op":"fund.update","request_id":"r","params":{"code":"B001","version":1,"name":"崑崙價值成長壹號基金十二"}}"#.as_bytes());
    assert!(renamed.is_ok(), "12 Traditional Chinese characters: {renamed:?}");
    assert_eq!(
        code(r#"{"op":"account.create","params":{"fund_code":"B001","name":"x"}}"#),
        4005,
        "a write needs a request_id"
    );
    assert_eq!(
        code(r#"{"op":"account.create","request_id":"r 1","params":{"fund_code":"B001","name":"x"}}"#),
        4005
    );
    let err = Call::decode(br#"{"op":"bank.burn"}"#).unwrap_err().to_error();
    assert_eq!(
        (err.code, err.slug.as_str(), err.retriable),
        (4004, "unsupported_message", false)
    );
    let cases: Vec<(Op, u32)> = vec![
        (
            Op::UserCreate(UserCreate {
                username: "root".into(),
                display_name: String::new(),
                role: Role::Admin,
                password: None,
                funds: vec!["B001".into()],
            }),
            4005,
        ),
        (
            Op::AccountCreate(AccountCreate {
                fund_code: "B001".into(),
                name: "x".into(),
                markets: vec![Market::CnA, Market::CnA],
                password: None,
            }),
            4005,
        ),
        (
            Op::AccountUpdate(AccountUpdate {
                full_account: acct("B0010000001"),
                version: 1,
                name: None,
                markets: None,
                status: Some(AccountStatus::Closed),
            }),
            4005,
        ),
        (
            Op::AccountEmergencySuspend(EmergencySuspend {
                full_account: acct("B0010000001"),
                reason: String::new(),
            }),
            4005,
        ),
        (
            Op::BankAdjust(BankAdjust {
                fund_code: "B001".into(),
                kind: AdjustKind::Fund,
                asset: Asset::stock("600519"),
                amount_minor: None,
                qty: Some(1),
                zeroing: false,
                cost: None,
                reason: "x".into(),
            }),
            4005,
        ),
        (
            Op::BankAdjust(BankAdjust {
                fund_code: "B001".into(),
                kind: AdjustKind::Fund,
                asset: Asset::cash(Ccy::CNY),
                amount_minor: None,
                qty: None,
                zeroing: true,
                cost: None,
                reason: "x".into(),
            }),
            4005,
        ),
        (
            Op::TransferAllocate(TransferAllocate {
                full_account: acct("B0010000001"),
                asset: Asset::stock("600519"),
                amount_minor: Some(1),
                qty: None,
                cost_basis: Some("1500".into()),
                reason: String::new(),
            }),
            4005,
        ),
        (
            Op::TransferCancel(TransferCancel {
                txn_uid: "T4".into(),
                reason: String::new(),
            }),
            4005,
        ),
        (
            Op::LedgerList(LedgerList {
                from_us: Some(2),
                to_us: Some(1),
                ..LedgerList::default()
            }),
            4005,
        ),
        (
            Op::AuditList(AuditList {
                paging: Paging {
                    cursor: None,
                    limit: Some(0),
                },
                ..AuditList::default()
            }),
            4005,
        ),
        (
            Op::FundList(FundList {
                status: None,
                paging: Paging {
                    cursor: None,
                    limit: Some(MAX_PAGE_LIMIT + 1),
                },
            }),
            4005,
        ),
        (
            Op::FundCreate(FundCreate {
                code: "B001".into(),
                name: "x".into(),
                first_manager: None,
                initial_bank: vec![FundItem {
                    asset: Asset::cash(Ccy::CNY),
                    amount_minor: Some(1),
                    qty: None,
                    cost: Some(cost()),
                }],
            }),
            4005,
        ),
    ];
    for (op, want) in cases {
        let name = op.name();
        let err = Call::write("r-1", op).validate().unwrap_err();
        assert_eq!(err.code, want, "{name}: {err}");
    }
    assert_eq!(Paging::default().effective_limit(), DEFAULT_PAGE_LIMIT);
    assert_eq!(paging().effective_limit(), 100);
}

#[test]
fn transfers_of_shares_name_their_cost_basis() {
    let allocate = |asset: Asset, qty: Option<i64>, cash: Option<i64>, basis: Option<&str>| {
        Op::TransferAllocate(TransferAllocate {
            full_account: acct("B0010000001"),
            asset,
            amount_minor: cash,
            qty,
            cost_basis: basis.map(str::to_string),
            reason: String::new(),
        })
    };
    let recall = |asset: Asset, qty: Option<i64>, cash: Option<i64>, zeroing: bool, basis: Option<&str>| {
        Op::TransferRecall(TransferRecall {
            full_account: acct("B0010000001"),
            asset,
            amount_minor: cash,
            qty,
            zeroing,
            partial_policy: PartialPolicy::Allow,
            cost_basis: basis.map(str::to_string),
            reason: String::new(),
        })
    };
    let stock = || Asset::stock("600519");
    let cash = || Asset::cash(Ccy::CNY);
    // The JSON: a string next to the quantity, left out when absent.
    let call = Call::write("r-1", allocate(stock(), Some(1_000), None, Some("12.0000")));
    let v: serde_json::Value = serde_json::from_slice(&call.encode().unwrap()).unwrap();
    assert_eq!(
        v["params"],
        json!({"full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519", "qty": 1000, "cost_basis": "12.0000", "reason": ""})
    );
    assert_eq!(Call::decode(&call.encode().unwrap()).unwrap(), call);
    let decoded = Call::decode(br#"{"op":"transfer.recall","request_id":"r-2","params":{"full_account":"B0010000001","asset_kind":"stock","market":"cna","symbol":"600519","zeroing":true,"cost_basis":"14"}}"#).unwrap();
    assert_eq!(decoded.op, recall(stock(), None, None, true, Some("14")));
    let plain = Call::write("r-3", allocate(cash(), None, Some(1), None));
    assert!(!String::from_utf8(plain.encode().unwrap())
        .unwrap()
        .contains("cost_basis"));
    for ok in [
        allocate(stock(), Some(1), None, Some("0.0001")),
        allocate(cash(), None, Some(1), None),
        recall(cash(), None, None, true, None),
        recall(stock(), Some(5), None, false, Some("9.9999")),
    ] {
        assert!(Call::write("r-1", ok.clone()).validate().is_ok(), "{ok:?}");
    }
    // Shares need one, cash takes none, and the format is a decimal above 0 with at most four places.
    let cases = [
        (allocate(stock(), Some(1), None, None), "cost_basis_required"),
        (recall(stock(), Some(1), None, false, None), "cost_basis_required"),
        (recall(stock(), None, None, true, None), "cost_basis_required"),
        (allocate(cash(), None, Some(1), Some("1")), "cost_basis_not_allowed"),
        (
            recall(cash(), None, Some(1), false, Some("1")),
            "cost_basis_not_allowed",
        ),
        (allocate(stock(), Some(1), None, Some("0")), "cost_basis_invalid"),
        (allocate(stock(), Some(1), None, Some("-12")), "cost_basis_invalid"),
        (allocate(stock(), Some(1), None, Some("12.34567")), "cost_basis_invalid"),
        (
            recall(stock(), Some(1), None, false, Some("12,5")),
            "cost_basis_invalid",
        ),
    ];
    for (op, reason) in cases {
        let err = Call::write("r-1", op.clone()).validate().unwrap_err();
        assert_eq!((err.code, err.reason.as_deref()), (4005, Some(reason)), "{op:?}: {err}");
        assert_eq!(
            CostBasisReason::parse(reason).map(CostBasisReason::as_str),
            Some(reason)
        );
        let e = err.to_error();
        assert_eq!(
            (e.code, e.slug.as_str(), e.reason.as_deref()),
            (4005, "invalid_field", Some(reason))
        );
    }
    let err = Call::write("r-1", allocate(stock(), Some(1), None, None))
        .validate()
        .unwrap_err();
    assert_eq!(err.detail, "cost basis is required for shares");
    // Through the decoder the reason survives into the error JSON.
    let e = Call::decode(br#"{"op":"transfer.allocate","request_id":"r-4","params":{"full_account":"B0010000001","asset_kind":"stock","market":"cna","symbol":"600519","qty":100}}"#)
        .unwrap_err()
        .to_error();
    assert_eq!((e.code, e.reason.as_deref()), (4005, Some("cost_basis_required")));
}

#[test]
fn ledger_rows_carry_the_cost_basis_and_the_transfer_pnl() {
    let mut t = transfer();
    t.txn.asset = Asset::stock("600519");
    t.txn.req_amount_minor = None;
    t.txn.req_qty = Some(1_000);
    t.txn.basis_px = Some("12".into());
    t.state.transfer_pnl = Some("3000".into());
    let v = serde_json::to_value(&t).unwrap();
    assert_eq!(
        (v["txn"]["basis_px"].clone(), v["state"]["transfer_pnl"].clone()),
        (serde_json::json!("12"), serde_json::json!("3000"))
    );
    round_trip(TransferResult { transfer: t.clone() });
    let mut e = event_row();
    e.transfer_pnl = Some("-1250.5".into());
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(v["transfer_pnl"], "-1250.5");
    round_trip(LedgerTxnDetail {
        txn: t.txn.clone(),
        state: t.state.clone(),
        events: vec![e],
        postings: vec![],
        lots: vec![],
        pending_replay: false,
    });
    // Rows without them (cash, other events, older stores) read as `null`.
    let v = serde_json::to_value(transfer()).unwrap();
    assert_eq!(
        (v["txn"]["basis_px"].clone(), v["state"]["transfer_pnl"].clone()),
        (serde_json::Value::Null, serde_json::Value::Null)
    );
    let mut old = serde_json::to_value(transfer()).unwrap();
    old["txn"].as_object_mut().unwrap().remove("basis_px");
    old["state"].as_object_mut().unwrap().remove("transfer_pnl");
    assert_eq!(serde_json::from_value::<TransferView>(old).unwrap(), transfer());
    let mut old = serde_json::to_value(event_row()).unwrap();
    old.as_object_mut().unwrap().remove("transfer_pnl");
    assert_eq!(serde_json::from_value::<LedgerEventRow>(old).unwrap(), event_row());
}

fn user() -> UserView {
    UserView {
        id: 2,
        username: "mgr01".into(),
        display_name: "Manager one".into(),
        role: Role::Manager,
        status: UserStatus::Active,
        must_change_password: true,
        funds: vec!["B001".into()],
        locked_until_us: None,
        created_us: 1,
        created_by: Some(1),
        updated_us: 2,
        last_login_us: Some(3),
        version: 1,
    }
}

fn fund() -> FundView {
    FundView {
        code: "B001".into(),
        name: "Fund one".into(),
        status: FundStatus::Active,
        next_account_seq: 3,
        account_count: 2,
        managers: vec![UserRef {
            id: 2,
            username: "mgr01".into(),
            display_name: "Manager one".into(),
        }],
        risk_defaults: None,
        created_us: 1,
        created_by: Some(1),
        updated_us: 1,
        version: 1,
    }
}

fn account() -> AccountView {
    AccountView {
        full_account: acct("B0010000001"),
        fund_code: "B001".into(),
        seq: 1,
        name: "茅台账户".into(),
        status: AccountStatus::Active,
        markets: vec![Market::CnA],
        must_change_password: false,
        dma: false,
        risk: Some(json!({"max_order_value": "1000000"})),
        created_us: 1,
        created_by: Some(2),
        updated_us: 1,
        closed_us: None,
        version: 1,
        published_generation: None,
        pending_publish: true,
        pending_persist: false,
    }
}

fn transfer() -> TransferView {
    let txn = LedgerTxnRow {
        txn_uid: uid("T4"),
        txn_seq: 4,
        kind: TransferKind::Allocate,
        zeroing: false,
        fund_code: "B001".into(),
        from_holder: Holder::bank("B001").unwrap(),
        to_holder: Holder::Account(acct("B0010000001")),
        asset: Asset::cash(Ccy::CNY),
        req_amount_minor: Some(200_000_000),
        req_qty: None,
        cost_px: None,
        cost_fee: None,
        cost_tax: None,
        partial_policy: None,
        actor_user_id: 2,
        actor_username: "mgr01".into(),
        actor_role: Role::Manager,
        request_id: "r-4".into(),
        reason: String::new(),
        peer_ip: None,
        session_id: Some(17),
        client_version: None,
        reverses_txn_uid: None,
        write_set_uid: uid("W2"),
        created_us: 1_762_063_200_000_000,
        basis_px: None,
    };
    let state = TxnStateRow {
        txn_uid: uid("T4"),
        state: TransferState::Effective,
        applied_amount_minor: Some(200_000_000),
        applied_qty: None,
        cut_amount_minor: None,
        cut_qty: None,
        generation: Some(7),
        last_event_seq: 8,
        updated_us: 1_762_131_602_000_000,
        transfer_pnl: None,
    };
    TransferView {
        txn,
        state,
        pending_replay: false,
    }
}

fn event_row() -> LedgerEventRow {
    LedgerEventRow {
        event_uid: uid("E8"),
        event_seq: 8,
        txn_uid: uid("T4"),
        state_from: TransferState::Pending,
        state_to: TransferState::Effective,
        event_kind: LedgerEventKind::Applied,
        generation: Some(7),
        applied_amount_minor: Some(200_000_000),
        applied_qty: None,
        cut_amount_minor: None,
        cut_qty: None,
        reason_code: None,
        reason_text: None,
        source: EventSource::Position,
        actor_user_id: None,
        actor_role: None,
        consumer_ref: Some("kunlun-position:7".into()),
        write_set_uid: uid("W5"),
        ts_us: 1_762_131_602_000_000,
        transfer_pnl: None,
        txn_kind: TransferKind::Allocate,
        fund_code: "B001".into(),
        from_holder: Holder::bank("B001").unwrap(),
        to_holder: Holder::Account(acct("B0010000001")),
        asset: Asset::cash(Ccy::CNY),
        req_amount_minor: Some(200_000_000),
        req_qty: None,
        pending_replay: false,
    }
}

fn pnl_row() -> PnlRow {
    PnlRow {
        level: PnlLevel::Account,
        node_key: "A|B0010000001".into(),
        fund: Some("B001".into()),
        full_account: Some(acct("B0010000001")),
        market: Market::CnA,
        ccy: Ccy::CNY,
        trading_day: Some(20261103),
        accounts: None,
        funds: None,
        lc: None,
        lc_qty: None,
        round_since_day: None,
        ended_lc: None,
        ended_qty: None,
        dd_since_day: None,
        dd_base: None,
        dd_peak: None,
        mdd: None,
        mdd_capital: None,
        ended_mdd: None,
        ended_round_pnl: None,
        cash: None,
        intraday_sum: None,
        session: None,
        transfer_pnl: None,
        figures: PnlFigures {
            realized: "47675".parse::<Amount>().unwrap(),
            ..PnlFigures::default()
        },
        extra: serde_json::Map::new(),
    }
}

/// A trading calendar status as kunlun-quote answers K31: 2026 applied, 2027 not published yet.
fn calendar_status() -> CalendarStatus {
    let day = |m, d| chrono::NaiveDate::from_ymd_opt(2027, m, d).unwrap();
    CalendarStatus {
        market: "cna".into(),
        as_of_us: 1_796_311_800_000_000,
        enabled: true,
        calendar_version: 3,
        sha256: format!("sha256:{}", "0".repeat(64)),
        version_applied_us: 1_795_081_800_000_000,
        years: vec![
            YearStatus {
                year: 2026,
                state: YearState::Applied,
                revision: Some(2),
                source: Some("sse".into()),
                decided_by: Some("auto".into()),
                applied_us: Some(1_795_081_800_000_000),
                holiday_count: Some(19),
                cross_check: Some("szse_match".into()),
                replaced_source: Some("file".into()),
                ..YearStatus::default()
            },
            YearStatus {
                year: 2027,
                state: YearState::Missing,
                provisional: vec![day(1, 1)],
                ..YearStatus::default()
            },
        ],
        next_run_us: Some(1_796_823_000_000_000),
        upcoming_holidays: vec![day(1, 1)],
        ..CalendarStatus::default()
    }
}

/// A fetch status as kunlun-quote answers K31: one order symbol fetched in the last round.
fn fetch_status() -> FetchStatus {
    FetchStatus {
        market: "cna".into(),
        as_of_us: 1_793_586_300_000_000,
        trading_day: 20261102,
        state: "open".into(),
        settings: FetchSettings {
            cycle_s: 300,
            bar_period_s: 300,
            min_interval_ms: 1_000,
            reserve_pct: 10,
            overflow: "stretch".into(),
            ..FetchSettings::default()
        },
        capacity: FetchCapacity {
            budget_ms: 270_000,
            symbols: 270,
            active: 1,
            effective_cycle_s: 300,
            ..FetchCapacity::default()
        },
        symbols: vec![FetchSymbol {
            symbol: "600519".into(),
            exchange: "sse".into(),
            active: true,
            tier: Some(1),
            subscribers: vec!["order-cna".into()],
            last_outcome: "ok".into(),
            last_source: "eastmoney".into(),
            recent: vec![FetchRecent {
                t_us: 1,
                job: "round".into(),
                source: "eastmoney".into(),
                outcome: "ok".into(),
                ms: 190,
                late_ms: Some(0),
                bar_lag_s: Some(30),
            }],
            ..FetchSymbol::default()
        }],
        ..FetchStatus::default()
    }
}

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(result: T) {
    let reply = Reply::ok(result);
    let bytes = reply.encode().unwrap();
    let back: Reply<T> = Reply::decode(&bytes).unwrap();
    assert_eq!(back, reply);
    assert_eq!(back.status(), 0);
    let again = Reply::replayed(back.into_result().unwrap());
    let text = String::from_utf8(again.encode().unwrap()).unwrap();
    assert!(text.ends_with(r#","replayed":true}"#), "{text}");
    assert_eq!(Reply::<T>::decode(text.as_bytes()).unwrap(), again);
}

#[test]
fn every_result_round_trips() {
    let session = SessionInfo {
        session_id: 17,
        user: user(),
        server_time_us: 5,
        store_mode: StoreMode::Normal,
        protocol_version: MANAGER_PROTOCOL_VERSION,
    };
    round_trip(session.clone());
    round_trip(Empty {});
    round_trip(Page {
        items: vec![fund()],
        next_cursor: Some("B001".into()),
        has_more: true,
    });
    round_trip(fund());
    round_trip(FundCreated {
        fund: fund(),
        manager: Some(user()),
        temp_password: Some(Secret::new("k3Xy-91Lm-Qa")),
        funding: vec![transfer()],
    });
    round_trip(Page {
        items: vec![user()],
        next_cursor: None,
        has_more: false,
    });
    round_trip(UserCreated {
        user: user(),
        temp_password: None,
    });
    round_trip(PasswordReset {
        version: 5,
        temp_password: Some(Secret::new("x7")),
    });
    round_trip(account());
    round_trip(Page {
        items: vec![account()],
        next_cursor: None,
        has_more: false,
    });
    round_trip(AccountCreated {
        account: account(),
        temp_password: Some(Secret::new("one-time")),
    });
    round_trip(EmergencySuspended {
        full_account: acct("B0010000002"),
        generation: 10,
        record_uid: "01JE00000000000000000000E1".into(),
        pending_persist: true,
    });
    round_trip(BankView {
        fund_code: "B001".into(),
        cash: vec![BankCash {
            ccy: Ccy::CNY,
            free_minor: 800_000_000,
            reserved_minor: 200_000_000,
            recalling_minor: 0,
        }],
        lots: vec![BankLot {
            batch_id: "B-3".into(),
            market: Market::CnA,
            symbol: "600519".into(),
            free_qty: 2_500_000,
            reserved_qty: 500_000,
            px: "1500.00".into(),
            fee: "0".into(),
            tax: "0".into(),
            origin_day: 20261030,
        }],
        head_seq: 230,
    });
    round_trip(TransferResult { transfer: transfer() });
    round_trip(Page {
        items: vec![transfer()],
        next_cursor: Some("4".into()),
        has_more: true,
    });
    round_trip(Page {
        items: vec![event_row()],
        next_cursor: Some("8".into()),
        has_more: true,
    });
    round_trip(LedgerTxnDetail {
        txn: transfer().txn,
        state: transfer().state,
        events: vec![event_row()],
        postings: vec![LedgerPostingRow {
            posting_uid: uid("P11"),
            posting_seq: 11,
            event_uid: uid("E8"),
            txn_uid: uid("T4"),
            holder: Holder::bank("B001").unwrap(),
            bucket: Bucket::Reserved,
            fund_code: "B001".into(),
            asset: Asset::cash(Ccy::CNY),
            delta_minor: Some(-200_000_000),
            delta_qty: None,
            ts_us: 1,
        }],
        lots: vec![LedgerLotRow {
            lot_move_uid: uid("L4"),
            lot_seq: 4,
            posting_uid: uid("P13"),
            batch_id: "B-3".into(),
            qty: -500_000,
            px: "1500.00".into(),
            fee: "0".into(),
            tax: "0".into(),
            origin_day: 20261030,
            ts_us: 1,
        }],
        pending_replay: false,
    });
    round_trip(DirectoryStatus {
        generation: Some(9),
        published_us: Some(1),
        reason: Some(PublishReason::Scheduled),
        account_count: 5,
        pending_changes: 2,
        next_publish_us: Some(2),
        waiting_for_data: false,
        consumers: vec![ConsumerStatus {
            consumer: "kunlun-dispatch".into(),
            view: DirectoryView::Auth,
            connected: true,
            acked_generation: Some(9),
            status: Some(AckStatus::Applied),
            last_ack_us: Some(3),
            detail: None,
        }],
    });
    round_trip(PublishResult {
        generation: 10,
        published_us: 1,
        account_count: 6,
    });
    round_trip(Page {
        items: vec![PublicationRow {
            generation: 9,
            published_us: 1,
            reason: PublishReason::Scheduled,
            actor_user_id: None,
            ledger_hwm: 15,
            account_count: 5,
            digests: ViewDigests {
                auth: "sha256:a".into(),
                trading: "sha256:t".into(),
                funding: "sha256:f".into(),
            },
            base_generation: None,
            pending_replay: true,
        }],
        next_cursor: None,
        has_more: false,
    });
    round_trip(PnlAnswer {
        as_of_us: 1,
        trading_days: BTreeMap::from([("cna".to_string(), Some(20261103)), ("fx".to_string(), None)]),
        rows: vec![pnl_row()],
    });
    round_trip(PnlAccountDetailAnswer {
        as_of_us: 1,
        trading_days: BTreeMap::new(),
        account: vec![pnl_row()],
        symbols: vec![PnlRow {
            level: PnlLevel::Symbol,
            node_key: "S|B0010000001|600519|0".into(),
            ..pnl_row()
        }],
        lots: vec![LotRow {
            trading_day: Some(20261103),
            market: Market::CnA,
            fund: "B001".into(),
            full_account: acct("B0010000001"),
            symbol: "600519".into(),
            trade_class: 0,
            ccy: Ccy::CNY,
            open_exec_id: "XFER-01JD00000000000000000000T5-1".into(),
            open_order_id: 0,
            open_day: 20261102,
            qty: 500_000,
            open_px: "1500.00".into(),
            open_fee: Amount::ZERO,
            open_tax: Amount::ZERO,
            cost: "750000000".parse().unwrap(),
            mark: Some("1550.00".into()),
            mark_ts_us: Some(1_793_334_000_400_000),
            extra: serde_json::Map::new(),
        }],
        cash: vec![CashRow {
            fund: "B001".into(),
            full_account: acct("B0010000001"),
            ccy: Ccy::CNY,
            transfers: "2000000".parse().unwrap(),
            flows: "26155".parse().unwrap(),
            cash: "2026155".parse().unwrap(),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: "2026155".parse().unwrap(),
        }],
    });
    round_trip(StoreStatusView {
        mode: StoreMode::InDoubt,
        since_us: 1,
        reason: None,
        epoch: Some(43),
        head_seq: 230,
        in_doubt: Some(InDoubtRef {
            txn_uid: Some(uid("T4")),
            write_set_uid: uid("W2"),
        }),
        data: Some(StatusReply {
            mode: DataStoreMode::Direct,
            nas: NasState::Up,
            epoch: 43,
            head_seq: 230,
            buffer_rows: 0,
            buffer_oldest_us: None,
            last_replay_us: None,
            replayed_to_seq: None,
            last_check: Some(CheckState::Ok),
        }),
        launcher: vec![LauncherChildView {
            name: "data".into(),
            state: ChildState::Restarting,
            pid: None,
            restarts: 1,
            restart_burst: 5,
            last_exit_code: Some(101),
            last_exit_us: Some(1),
            next_restart_us: Some(2),
        }],
        emergency: EmergencyStatus {
            pending_records: 1,
            last_generation: Some(10),
            oldest_pending_us: Some(1),
        },
    });
    round_trip(Page {
        items: vec![AuditRow {
            audit_uid: uid("A1"),
            audit_seq: 1,
            ts_us: 1,
            fund_code: None,
            actor_user_id: Some(1),
            actor_role: Some(Role::Admin),
            peer_ip: Some("203.0.113.13".into()),
            op: "user.create".into(),
            target: "user:2".into(),
            request_id: Some("r-1".into()),
            before: None,
            after: Some(json!({"username": "mgr01"})),
            result: "ok".into(),
            detail: None,
            pending_replay: false,
        }],
        next_cursor: None,
        has_more: false,
    });
    round_trip(calendar_status());
    round_trip(fetch_status());
    // A result decoded without knowing its type.
    let any: Reply<serde_json::Value> = Reply::decode(&Reply::ok(session).encode().unwrap()).unwrap();
    assert_eq!(any.result.unwrap()["user"]["username"], "mgr01");
}

/// A day of `pnl.fund_days` without a day summary: worked out, its cash checked.
fn fund_day() -> FundDayView {
    use crate::data_query::position::{DayCash, Derived};
    FundDayView {
        trading_day: 20261121,
        session: false,
        session_source: SessionSource::Weekday,
        revision: 0,
        version: 1_795_536_300_000_000,
        accounts: Some(2),
        figures: PnlFigures {
            unrealized: "112600".parse().unwrap(),
            market_value: "5978000".parse().unwrap(),
            ..PnlFigures::default()
        },
        intraday: None,
        cash: Some(DayCash {
            transfers: Some("7900000".parse().unwrap()),
            flows: Some("-5835500".parse().unwrap()),
            cash: Some("2064500".parse().unwrap()),
        }),
        drawdown: None,
        transfer_pnl: Some(crate::position::admin::TransferPnl {
            day: Amount::ZERO,
            cum: "3000".parse().unwrap(),
        }),
        derived: vec![Derived::MarketValue, Derived::Flows, Derived::Transfers],
    }
}

#[test]
fn the_fund_board_and_days_are_reads_of_one_fund() {
    let names: Vec<&str> = Op::NAMES.iter().copied().filter(|n| n.starts_with("pnl.")).collect();
    assert_eq!(
        names,
        [
            "pnl.fund",
            "pnl.accounts",
            "pnl.account_detail",
            "pnl.fund_board",
            "pnl.fund_days",
            "pnl.account_days"
        ]
    );
    let board =
        Call::decode(br#"{"op":"pnl.fund_board","params":{"fund":"A001","market":"cna","ccy":"CNY"}}"#).unwrap();
    assert_eq!(
        board.op,
        Op::PnlFundBoard(PnlFundBoard {
            fund: "A001".into(),
            market: Market::CnA,
            ccy: Some(Ccy::CNY),
            all_symbols: false
        })
    );
    assert!(!board.op.is_write());
    let v = serde_json::to_value(&board.op).unwrap();
    assert_eq!(
        v["params"],
        json!({"fund": "A001", "market": "cna", "ccy": "CNY"}),
        "all_symbols is left out while false"
    );
    let days = Call::decode(br#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"cna"}}"#).unwrap();
    let Op::PnlFundDays(d) = &days.op else {
        panic!("{days:?}")
    };
    assert_eq!(
        (d.ccy, d.ccy_of(), d.from_day, d.to_day),
        (None, Some(Ccy::CNY), None, None)
    );

    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    assert_eq!(
        code(r#"{"op":"pnl.fund_board","params":{"market":"cna"}}"#),
        4005,
        "the fund is required"
    );
    assert_eq!(
        code(r#"{"op":"pnl.fund_board","params":{"fund":"A001"}}"#),
        4005,
        "the market is required"
    );
    assert_eq!(
        code(r#"{"op":"pnl.fund_board","params":{"fund":"A0","market":"cna"}}"#),
        4005
    );
    assert_eq!(
        code(r#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"cna","from_day":20261125,"to_day":20261124}}"#),
        4005,
        "a reversed range"
    );
    assert_eq!(
        code(r#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"cna","from_day":20231123,"to_day":20261124}}"#),
        4005,
        "more than three years"
    );
    assert_eq!(
        code(r#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"cna","to_day":20261131}}"#),
        4005,
        "not a date"
    );
    assert_eq!(
        code(r#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"fx"}}"#),
        4005,
        "the FX market names its currency"
    );
    assert!(
        Call::decode(
            br#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"cna","from_day":20231124,"to_day":20261124}}"#
        )
        .is_ok(),
        "exactly three years"
    );
    assert!(Call::decode(br#"{"op":"pnl.fund_days","params":{"fund":"A001","market":"fx","ccy":"USD"}}"#).is_ok());
    assert_eq!(
        (
            fund_days_floor(20261124),
            fund_days_floor(20280229),
            fund_days_floor(20261131)
        ),
        (Some(20231124), Some(20250228), None)
    );

    // The board: the fund row as kunlun-position sent it, the cash added up per currency.
    let cash = |account: &str, ccy: Ccy, transfers: &str, flows: &str| CashRow {
        fund: "A001".into(),
        full_account: acct(account),
        ccy,
        transfers: transfers.parse().unwrap(),
        flows: flows.parse().unwrap(),
        cash: (transfers.parse::<Amount>().unwrap() + flows.parse::<Amount>().unwrap()),
        orders: Amount::ZERO,
        margin: Amount::ZERO,
        recallable: Amount::ZERO,
    };
    let sums = FundCashRow::sums(&[
        cash("A0010000004", Ccy::CNY, "2000000", "-1135500"),
        cash("A0010000001", Ccy::CNY, "5900000", "-4700000"),
        cash("A0010000001", Ccy::USD, "100", "0"),
    ]);
    assert_eq!(
        serde_json::to_value(&sums).unwrap(),
        json!([
            {"ccy": "CNY", "accounts": 2, "transfers": "7900000", "flows": "-5835500", "cash": "2064500"},
            {"ccy": "USD", "accounts": 1, "transfers": "100", "flows": "0", "cash": "100"}
        ])
    );
    let answer = PnlFundBoardAnswer {
        as_of_us: 1_795_588_145_000_000,
        trading_days: BTreeMap::from([("cna".to_string(), Some(20261125)), ("fx".to_string(), Some(20261124))]),
        session: BTreeMap::from([("cna".to_string(), true)]),
        fund: vec![PnlRow {
            level: PnlLevel::Fund,
            node_key: "F|A001".into(),
            fund: Some("A001".into()),
            full_account: None,
            accounts: Some(2),
            ..pnl_row()
        }],
        cash: sums,
        symbols: vec![PnlRow {
            level: PnlLevel::Symbol,
            node_key: "S|A0010000001|600519|0".into(),
            ..pnl_row()
        }],
    };
    round_trip(answer.clone());
    let v = serde_json::to_value(&answer).unwrap();
    assert_eq!(
        (
            v["session"].clone(),
            v["trading_days"]["cna"].clone(),
            v["fund"][0]["node_key"].clone()
        ),
        (json!({"cna": true}), json!(20261125), json!("F|A001"))
    );

    // The days: every part named, unknown parts null, the check of the derived cash.
    let days = PnlFundDaysAnswer {
        fund: "A001".into(),
        full_account: None,
        market: Market::CnA,
        ccy: Ccy::CNY,
        as_of_us: 1_795_588_145_000_000,
        from_day: 20231124,
        to_day: 20261124,
        days: vec![fund_day()],
        check: Some(FundDaysCheck {
            flows_match: Some(true),
            transfers_match: true,
            checked_us: 1_795_588_145_000_000,
            accounts: vec![AccountCashCheck {
                full_account: acct("A0010000001"),
                flows: Some("-4700000".parse().unwrap()),
                position_flows: "-4700000".parse().unwrap(),
                transfers: "5900000".parse().unwrap(),
                position_transfers: "5900000".parse().unwrap(),
            }],
            detail: String::new(),
        }),
    };
    round_trip(days.clone());
    let v = serde_json::to_value(&days).unwrap();
    let day = &v["days"][0];
    assert_eq!(
        (
            day["session"].clone(),
            day["session_source"].clone(),
            day["intraday"].clone(),
            day["drawdown"].clone()
        ),
        (json!(false), json!("weekday"), json!(null), json!(null))
    );
    assert_eq!(
        day["cash"],
        json!({"transfers": "7900000", "flows": "-5835500", "cash": "2064500"})
    );
    assert_eq!(
        (day["figures"]["market_value"].clone(), day["transfer_pnl"].clone()),
        (json!("5978000"), json!({"day": "0", "cum": "3000"}))
    );
    assert_eq!(day["derived"], json!(["market_value", "flows", "transfers"]));
    assert_eq!(v["check"]["accounts"][0]["position_flows"], "-4700000");
    let plain = FundDayView {
        transfer_pnl: None,
        derived: Vec::new(),
        ..fund_day()
    };
    let p = serde_json::to_value(&plain).unwrap();
    assert!(p.get("transfer_pnl").is_none() && p["derived"] == json!([]), "{p}");
    assert!(v.get("full_account").is_none(), "the fund's days name no account");
}

#[test]
fn the_days_of_one_account_are_read_like_the_fund_days() {
    // The parameters of the manager-app: the account in place of the fund.
    let call = Call::decode(br#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"cna","ccy":"CNY","from_day":20260820,"to_day":20261125}}"#).unwrap();
    let Op::PnlAccountDays(p) = &call.op else {
        panic!("{call:?}")
    };
    assert!(!call.op.is_write() && call.request_id.is_none());
    assert_eq!(
        (p.full_account, p.ccy_of(), p.from_day, p.to_day),
        (acct("A0010000004"), Some(Ccy::CNY), Some(20260820), Some(20261125))
    );
    let bare =
        Call::decode(br#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"cna"}}"#).unwrap();
    let Op::PnlAccountDays(b) = &bare.op else {
        panic!("{bare:?}")
    };
    assert_eq!(
        (b.ccy, b.ccy_of(), b.from_day, b.to_day),
        (None, Some(Ccy::CNY), None, None)
    );
    assert_eq!(
        serde_json::to_value(&bare.op).unwrap()["params"],
        json!({"full_account": "A0010000004", "market": "cna"})
    );

    // The rules of `pnl.fund_days`: E4005.
    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    assert_eq!(
        code(r#"{"op":"pnl.account_days","params":{"market":"cna"}}"#),
        4005,
        "the account is required"
    );
    assert_eq!(
        code(r#"{"op":"pnl.account_days","params":{"full_account":"A001","market":"cna"}}"#),
        4005,
        "not an account"
    );
    assert_eq!(
        code(
            r#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"cna","from_day":20261125,"to_day":20261124}}"#
        ),
        4005,
        "a reversed range"
    );
    assert_eq!(
        code(
            r#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"cna","from_day":20231123,"to_day":20261124}}"#
        ),
        4005,
        "more than three years"
    );
    assert_eq!(
        code(r#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"cna","from_day":20261131}}"#),
        4005,
        "not a date"
    );
    assert_eq!(
        code(r#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"fx"}}"#),
        4005,
        "the FX market names its currency"
    );
    assert!(Call::decode(br#"{"op":"pnl.account_days","params":{"full_account":"A0010000004","market":"cna","from_day":20231124,"to_day":20261124}}"#).is_ok(), "exactly three years");

    // The answer: the fund days' answer naming the account, without the bank transfer PnL.
    let day = FundDayView {
        accounts: None,
        transfer_pnl: None,
        ..fund_day()
    };
    let answer = PnlFundDaysAnswer {
        fund: "A001".into(),
        full_account: Some(acct("A0010000004")),
        market: Market::CnA,
        ccy: Ccy::CNY,
        as_of_us: 1_795_588_145_000_000,
        from_day: 20261120,
        to_day: 20261124,
        days: vec![day],
        check: None,
    };
    round_trip(answer.clone());
    let v = serde_json::to_value(&answer).unwrap();
    assert_eq!(
        (
            v["fund"].clone(),
            v["full_account"].clone(),
            v["days"][0]["accounts"].clone()
        ),
        (json!("A001"), json!("A0010000004"), json!(null))
    );
    assert!(
        v["days"][0].get("transfer_pnl").is_none() && v.get("check").is_none(),
        "{v}"
    );
    // An answer of `pnl.fund_days` decodes without the account.
    let fund_days: PnlFundDaysAnswer = serde_json::from_value(json!({"fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 1, "from_day": 20261120, "to_day": 20261124, "days": []})).unwrap();
    assert_eq!(fund_days.full_account, None);
}

#[test]
fn calendar_status_is_a_read_without_parameters_answered_from_the_quote_service() {
    assert!(Op::NAMES.contains(&"calendar.status"));
    let op = Op::CalendarStatus(NoParams {});
    assert!(!op.is_write() && op.validate().is_ok());
    for text in [r#"{"op":"calendar.status"}"#, r#"{"op":"calendar.status","params":{}}"#] {
        assert_eq!(Call::decode(text.as_bytes()).unwrap(), Call::read(op.clone()), "{text}");
    }
    // The result is kunlun-quote's status as it came.
    let status = calendar_status();
    let v = serde_json::to_value(Reply::ok(status.clone())).unwrap();
    assert_eq!(
        (
            v["result"]["calendar_version"].as_u64(),
            v["result"]["years"][1]["state"].as_str()
        ),
        (Some(3), Some("missing"))
    );
    assert_eq!(v["result"]["upcoming_holidays"], json!(["2027-01-01"]));
    let typed: Calendar = serde_json::from_value(v["result"].clone()).unwrap();
    assert_eq!(typed, status);
    // Without an answer from kunlun-quote: E6103, retriable, with the link's reason and wait.
    let e = ManagerError::new(
        ManagerErrorCode::QuoteUnavailable,
        "kunlun-quote is not reachable: no connection",
    )
    .with_reason("not_connected")
    .with_retry_after_ms(2000);
    let fail: Reply<Calendar> = Reply::err(e.clone());
    assert_eq!(fail.status(), 6103);
    let text = String::from_utf8(fail.encode().unwrap()).unwrap();
    assert!(text.starts_with(r#"{"error":{"code":6103,"slug":"quote_unavailable","retriable":true,"reason":"not_connected","retry_after_ms":2000"#), "{text}");
    let back = Reply::<Calendar>::decode(text.as_bytes())
        .unwrap()
        .into_result()
        .unwrap_err();
    assert_eq!(
        (back.manager_code(), back.store_reason()),
        (Some(ManagerErrorCode::QuoteUnavailable), None)
    );
    assert_eq!(*back, e);
    assert!(crate::error_catalog::is_retriable(6103));
}

#[test]
fn announcement_list_is_a_read_of_any_user_paged_by_id() {
    let names: Vec<&str> = Op::NAMES
        .iter()
        .copied()
        .filter(|n| n.starts_with("announcement."))
        .collect();
    assert_eq!(names, ["announcement.list"]);
    assert_eq!(Op::NAMES.len(), 59);
    for text in [
        r#"{"op":"announcement.list"}"#,
        r#"{"op":"announcement.list","params":{"state":null,"from_us":null,"to_us":null,"cursor":null,"limit":50}}"#,
    ] {
        let call = Call::decode(text.as_bytes()).unwrap();
        let Op::AnnouncementList(p) = &call.op else {
            panic!("not announcement.list")
        };
        assert!(!call.op.is_write() && call.request_id.is_none());
        assert_eq!(p.state.unwrap_or_default(), AnnouncementListState::All, "{text}");
    }
    let call =
        Call::decode(br#"{"op":"announcement.list","params":{"state":"current","cursor":"17","limit":20}}"#).unwrap();
    let Op::AnnouncementList(p) = &call.op else {
        panic!("not announcement.list")
    };
    assert_eq!(
        (p.state, p.paging.cursor.as_deref(), p.paging.limit),
        (Some(AnnouncementListState::Current), Some("17"), Some(20))
    );
    use crate::announce::State;
    assert!(
        AnnouncementListState::Current.matches(State::Scheduled)
            && AnnouncementListState::Current.matches(State::Active)
    );
    assert!(
        !AnnouncementListState::Current.matches(State::Ended) && AnnouncementListState::All.matches(State::Expired)
    );
    assert!(
        AnnouncementListState::Ended.matches(State::Ended) && !AnnouncementListState::Ended.matches(State::Expired)
    );
    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    assert_eq!(code(r#"{"op":"announcement.list","params":{"cursor":"x"}}"#), 4005);
    assert_eq!(
        code(r#"{"op":"announcement.list","params":{"from_us":5,"to_us":4}}"#),
        4005
    );
    assert_eq!(code(r#"{"op":"announcement.list","params":{"limit":0}}"#), 4005);
    assert_ne!(code(r#"{"op":"announcement.list","params":{"state":"gone"}}"#), 0);
}

#[test]
fn quote_fetch_status_is_a_read_answered_from_the_quote_service() {
    let names: Vec<&str> = Op::NAMES.iter().copied().filter(|n| n.starts_with("quote.")).collect();
    assert_eq!(names, ["quote.fetch_status"]);
    assert_eq!(Op::NAMES.len(), 59);
    let cna = Op::QuoteFetchStatus(QuoteFetchParams {
        market: Some(Market::CnA),
    });
    assert!(!cna.is_write() && cna.validate().is_ok());
    // Without parameters, or with `market` `cna`: the A-share market.
    for text in [
        r#"{"op":"quote.fetch_status"}"#,
        r#"{"op":"quote.fetch_status","params":{}}"#,
    ] {
        assert_eq!(
            Call::decode(text.as_bytes()).unwrap(),
            Call::read(Op::QuoteFetchStatus(QuoteFetchParams::default())),
            "{text}"
        );
    }
    let call = Call::decode(br#"{"op":"quote.fetch_status","params":{"market":"cna"}}"#).unwrap();
    assert_eq!(call, Call::read(cna));
    let v: serde_json::Value = serde_json::from_slice(&call.encode().unwrap()).unwrap();
    assert_eq!(v, json!({"op": "quote.fetch_status", "params": {"market": "cna"}}));
    // Another market is E4005; an unknown one does not decode either.
    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    assert_eq!(code(r#"{"op":"quote.fetch_status","params":{"market":"fx"}}"#), 4005);
    assert_ne!(code(r#"{"op":"quote.fetch_status","params":{"market":"nyse"}}"#), 0);
    // The result is kunlun-quote's fetch status as it came.
    let status = fetch_status();
    let v = serde_json::to_value(Reply::ok(status.clone())).unwrap();
    assert_eq!(
        (
            v["result"]["capacity"]["budget_ms"].as_u64(),
            v["result"]["symbols"][0]["tier"].as_u64()
        ),
        (Some(270_000), Some(1))
    );
    assert_eq!(
        (
            v["result"]["round"].clone(),
            v["result"]["symbols"][0]["subscribers"].clone()
        ),
        (serde_json::Value::Null, json!(["order-cna"]))
    );
    let typed: QuoteFetch = serde_json::from_value(v["result"].clone()).unwrap();
    assert_eq!(typed, status);
    // From a kunlun-quote that does not know the query: E4004 `not_available`, not retriable.
    let e = ManagerError::from_code(4004, "kunlun-quote does not serve this query").with_reason("not_available");
    let fail: Reply<QuoteFetch> = Reply::err(e.clone());
    assert_eq!(fail.status(), 4004);
    assert!(!crate::error_catalog::is_retriable(4004));
    let back = Reply::<QuoteFetch>::decode(&fail.encode().unwrap())
        .unwrap()
        .into_result()
        .unwrap_err();
    assert_eq!(*back, e);
}

fn risk_pool() -> RiskPoolView {
    RiskPoolView {
        ccy: Ccy::CNY,
        base_cash: Some("1200000".parse().unwrap()),
        adjustments: RiskAdjustments {
            margin: Amount::ZERO,
            funding_adj: "-200000".parse().unwrap(),
        },
        limit_input: LimitInput::Pct { bp: 5000 },
        limit: Some("500000".parse().unwrap()),
        clamped: false,
        used_est: Some("510000".parse().unwrap()),
        source: SettingSource::Manager,
        set_us: Some(1_762_740_000_000_000),
        set_by: Some(UserRef {
            id: 2,
            username: "mgr01".into(),
            display_name: "Manager one".into(),
        }),
        markets: vec![Market::CnA],
    }
}

fn risk_view() -> RiskView {
    RiskView {
        full_account: acct("B0010000001"),
        fund_code: "B001".into(),
        version: 8,
        day: Some("2026-11-10".parse().unwrap()),
        synced_us: Some(1_762_732_803_000_000),
        pools: vec![risk_pool()],
        markets: vec![
            RiskMarketView {
                market: Market::CnA,
                mode: Some(RiskMode::Shadow),
                market_off: false,
                qty_unit: QtyUnit::Shares,
                levels: vec![
                    RiskLevelView {
                        symbol: "600519".into(),
                        base_qty: Some(2000),
                        qty_now: Some(2300),
                        lower_input: LevelBound::DEFAULT_LOWER,
                        lower: Some(1000),
                        upper_input: LevelBound::DEFAULT_UPPER,
                        upper: Some(3000),
                        source: SettingSource::Default,
                        set_us: None,
                        set_by: None,
                    },
                    RiskLevelView {
                        symbol: "000002".into(),
                        base_qty: Some(0),
                        qty_now: None,
                        lower_input: LevelBound::Qty { qty: 0 },
                        lower: Some(0),
                        upper_input: LevelBound::Qty { qty: 5000 },
                        upper: Some(5000),
                        source: SettingSource::Manager,
                        set_us: Some(1_762_740_000_000_000),
                        set_by: Some(UserRef {
                            id: 2,
                            username: "mgr01".into(),
                            display_name: String::new(),
                        }),
                    },
                ],
            },
            RiskMarketView {
                market: Market::Fx,
                mode: None,
                market_off: true,
                qty_unit: QtyUnit::BaseUnits,
                levels: vec![],
            },
        ],
    }
}

fn risk_event() -> RiskEventRow {
    RiskEventRow {
        event_id: 31,
        day: "2026-11-10".parse().unwrap(),
        full_account: acct("B0010000001"),
        fund_code: "B001".into(),
        version: 8,
        op: "risk.set_levels".into(),
        target_kind: RiskTargetKind::Level,
        ccy: None,
        market: Some(Market::CnA),
        symbol: Some("000002".into()),
        target_key: risk_level_key(Market::CnA, "000002"),
        before: None,
        after: serde_json::to_value(RiskLevelState {
            lower_input: LevelBound::Qty { qty: 0 },
            lower: Some(0),
            upper_input: LevelBound::Qty { qty: 5000 },
            upper: Some(5000),
            source: SettingSource::Manager,
        })
        .unwrap(),
        base: Some(serde_json::to_value(RiskLevelBase { base_qty: 0 }).unwrap()),
        reason: None,
        actor_user_id: Some(2),
        actor_role: Some(Role::Manager),
        actor_username: Some("mgr01".into()),
        peer_ip: Some("203.0.113.13".into()),
        request_id: "r-31".into(),
        created_us: 1_762_740_000_000_000,
        pending_replay: false,
    }
}

#[test]
fn risk_operations_are_reads_and_writes_of_any_user() {
    let names: Vec<&str> = Op::NAMES.iter().copied().filter(|n| n.starts_with("risk.")).collect();
    assert_eq!(
        names,
        [
            "risk.list",
            "risk.get",
            "risk.set_limit",
            "risk.set_levels",
            "risk.reset",
            "risk.history"
        ]
    );
    assert_eq!(Op::NAMES.len(), 59);
    let writes: Vec<&str> = samples()
        .iter()
        .filter(|o| o.name().starts_with("risk.") && o.is_write())
        .map(Op::name)
        .collect();
    assert_eq!(writes, ["risk.set_limit", "risk.set_levels", "risk.reset"]);
    // The limit input reads with or without its mode, the amount in any decimal form.
    let call = Call::decode(br#"{"op":"risk.set_limit","request_id":"r-1","params":{"full_account":"B0010000001","version":7,"ccy":"USD","amount":"50000.00"}}"#).unwrap();
    let Op::RiskSetLimit(p) = &call.op else {
        panic!("not risk.set_limit")
    };
    assert_eq!(
        (p.ccy, p.input, p.reason.as_str()),
        (
            Ccy::USD,
            LimitInput::Amount {
                amount: "50000".parse().unwrap()
            },
            ""
        )
    );
    let v: serde_json::Value = serde_json::from_slice(&call.encode().unwrap()).unwrap();
    assert_eq!(
        v["params"],
        json!({"full_account": "B0010000001", "version": 7, "ccy": "USD", "mode": "amount", "amount": "50000", "reason": ""})
    );
    let levels = Call::decode(
        br#"{"op":"risk.set_levels","request_id":"r-2","params":{"full_account":"B0010000001","version":8,"market":"fx",
            "rows":[{"symbol":"GBPUSD","lower":{"qty":-50000},"upper":{"qty":0}}]}}"#
    ).unwrap();
    let Op::RiskSetLevels(p) = &levels.op else {
        panic!("not risk.set_levels")
    };
    assert_eq!(
        (p.market, p.rows[0].lower, p.rows[0].upper),
        (
            Market::Fx,
            Some(LevelBound::Qty { qty: -50_000 }),
            Some(LevelBound::Qty { qty: 0 })
        )
    );
    let all = Call::decode(
        br#"{"op":"risk.reset","request_id":"r-3","params":{"full_account":"B0010000001","version":9,"all":true}}"#,
    )
    .unwrap();
    assert!(matches!(all.op, Op::RiskReset(RiskReset { all: true, .. })));
    assert_eq!(
        Call::decode(br#"{"op":"risk.list"}"#).unwrap().op,
        Op::RiskList(RiskList::default())
    );
    assert_eq!(
        Call::decode(br#"{"op":"risk.history"}"#).unwrap().op,
        Op::RiskHistory(RiskHistory::default())
    );
}

#[test]
fn broken_risk_calls_carry_their_error_codes() {
    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    let set_limit = |params: &str| {
        format!(
            r#"{{"op":"risk.set_limit","request_id":"r","params":{{"full_account":"B0010000001","version":1,"ccy":"CNY",{params}}}}}"#
        )
    };
    assert_eq!(code(&set_limit(r#""pct_bp":10001"#)), 4005);
    assert_eq!(code(&set_limit(r#""amount":"-1""#)), 4005);
    assert_eq!(code(&set_limit(r#""pct_bp":1,"amount":"1""#)), 4005);
    assert_eq!(code(&set_limit(r#""mode":"amount","pct_bp":1"#)), 4005);
    assert_eq!(
        code(r#"{"op":"risk.set_limit","params":{"full_account":"B0010000001","version":1,"ccy":"CNY","pct_bp":1}}"#),
        4005,
        "a write needs a request_id"
    );
    let set_levels = |market: &str, rows: &str| {
        format!(
            r#"{{"op":"risk.set_levels","request_id":"r","params":{{"full_account":"B0010000001","version":1,"market":"{market}","rows":{rows}}}}}"#
        )
    };
    assert_eq!(code(&set_levels("cna", "[]")), 4005);
    assert_eq!(
        code(&set_levels("cna", r#"[{"symbol":"600519"}]"#)),
        4005,
        "neither side"
    );
    assert_eq!(
        code(&set_levels("cna", r#"[{"symbol":"EURUSD","upper":{"qty":1}}]"#)),
        4005,
        "not an A-share symbol"
    );
    assert_eq!(
        code(&set_levels("fx", r#"[{"symbol":"600519","upper":{"qty":1}}]"#)),
        4005,
        "not a currency pair"
    );
    assert_eq!(
        code(&set_levels(
            "cna",
            r#"[{"symbol":"600519","upper":{"qty":1}},{"symbol":"600519","lower":{"qty":0}}]"#
        )),
        4005,
        "repeated symbol"
    );
    assert_eq!(
        code(&set_levels(
            "cna",
            r#"[{"symbol":"600519","upper":{"qty":1,"pct_bp":1}}]"#
        )),
        4005
    );
    let reset = |params: &str| {
        format!(
            r#"{{"op":"risk.reset","request_id":"r","params":{{"full_account":"B0010000001","version":1{params}}}}}"#
        )
    };
    assert_eq!(code(&reset("")), 4005, "nothing to reset");
    assert_eq!(code(&reset(r#","all":true,"limits":["CNY"]"#)), 4005);
    assert_eq!(
        code(&reset(r#","symbols":["600519"]"#)),
        4005,
        "symbols without their market"
    );
    assert_eq!(code(&reset(r#","limits":["CNY","CNY"]"#)), 4005);
    assert_eq!(code(&reset(r#","market":"cna","symbols":["600519","600519"]"#)), 4005);
    assert!(
        Call::decode(reset(r#","market":"fx""#).as_bytes()).is_ok(),
        "every level of a market"
    );
    assert_eq!(code(r#"{"op":"risk.history","params":{"from_us":2,"to_us":1}}"#), 4005);
    assert_eq!(code(r#"{"op":"risk.list","params":{"fund":"B0"}}"#), 4005);
    assert_eq!(code(r#"{"op":"risk.get","params":{}}"#), 4005);
    // The market rules of a level and the cash check are kunlun-system's, with their own codes.
    assert_eq!(ManagerErrorCode::RiskInvalidLevel.code(), 4105);
    assert_eq!(ManagerErrorCode::RiskInvalidLevel.slug(), "risk_invalid_level");
    assert_eq!(ManagerErrorCode::RiskLimitAboveCash.code(), 5103);
    assert_eq!(ManagerErrorCode::RiskLimitAboveCash.slug(), "risk_limit_above_cash");
    let e = ManagerError::new(
        ManagerErrorCode::RiskLimitAboveCash,
        "amount 2000000 is above the baseline cash 1200000",
    );
    assert_eq!((e.status(), e.retriable), (5103, false));
}

#[test]
fn risk_results_round_trip() {
    round_trip(risk_view());
    round_trip(Page {
        items: vec![RiskSummary {
            full_account: acct("B0010000001"),
            fund_code: "B001".into(),
            name: "茅台账户".into(),
            version: 8,
            day: Some("2026-11-10".parse().unwrap()),
            synced_us: Some(1),
            pools: vec![risk_pool()],
            markets: vec![
                RiskMarketSummary {
                    market: Market::CnA,
                    market_off: false,
                    levels: 2,
                    adjusted: 1,
                },
                RiskMarketSummary {
                    market: Market::Fx,
                    market_off: true,
                    levels: 0,
                    adjusted: 0,
                },
            ],
            last_change_us: Some(2),
            last_change_by: None,
        }],
        next_cursor: None,
        has_more: false,
    });
    round_trip(Page {
        items: vec![risk_event()],
        next_cursor: Some("31".into()),
        has_more: true,
    });
    // The documented JSON of a pool and a level row.
    let v = serde_json::to_value(risk_view()).unwrap();
    let pool = &v["pools"][0];
    assert_eq!(pool["limit_input"], json!({"mode": "pct", "pct_bp": 5000}));
    assert_eq!(
        (
            pool["limit"].as_str(),
            pool["base_cash"].as_str(),
            pool["source"].as_str()
        ),
        (Some("500000"), Some("1200000"), Some("manager"))
    );
    assert_eq!(pool["adjustments"], json!({"margin": "0", "funding_adj": "-200000"}));
    let level = &v["markets"][0]["levels"][1];
    assert_eq!(level["lower_input"], json!({"qty": 0}));
    assert_eq!(level["upper_input"], json!({"qty": 5000}));
    assert_eq!(
        (level["upper"].as_i64(), level["qty_now"].is_null()),
        (Some(5000), true)
    );
    assert_eq!(
        (
            v["markets"][1]["market_off"].as_bool(),
            v["markets"][1]["qty_unit"].as_str(),
            v["markets"][1]["mode"].is_null()
        ),
        (Some(true), Some("base_units"), true)
    );
    assert_eq!(v["day"], "2026-11-10");
    // Event rows hold typed states as JSON.
    let row = risk_event();
    assert_eq!(row.target_key, "level:cna:000002");
    assert_eq!(risk_limit_key(Ccy::USD), "limit:USD");
    let after: RiskLevelState = serde_json::from_value(row.after.clone()).unwrap();
    assert_eq!((after.upper, after.source), (Some(5000), SettingSource::Manager));
    let limit = RiskLimitState {
        input: LimitInput::Amount {
            amount: "50000".parse().unwrap(),
        },
        limit: Some("50000".parse().unwrap()),
        clamped: true,
        source: SettingSource::Manager,
    };
    let text = serde_json::to_value(&limit).unwrap();
    assert_eq!(
        text,
        json!({"mode": "amount", "amount": "50000", "limit": "50000", "clamped": true, "source": "manager"})
    );
    assert_eq!(serde_json::from_value::<RiskLimitState>(text).unwrap(), limit);
    let base = RiskLimitBase {
        base_cash: "1200000".parse().unwrap(),
        adjustments: RiskAdjustments::default(),
    };
    assert_eq!(
        serde_json::from_value::<RiskLimitBase>(serde_json::to_value(&base).unwrap()).unwrap(),
        base
    );
    assert_eq!(serde_json::to_value(RiskTargetKind::Limit).unwrap(), "limit");
    assert_eq!(RISK_OP_FUNDING_ADJ, "system.funding_adj");
    // A system adjustment has no acting user.
    let sys = RiskEventRow {
        actor_user_id: None,
        actor_role: None,
        actor_username: None,
        op: RISK_OP_FUNDING_ADJ.into(),
        ..risk_event()
    };
    let v = serde_json::to_value(&sys).unwrap();
    assert!(v["actor_role"].is_null() && v["actor_user_id"].is_null());
}

#[test]
fn task_operations_are_reads_and_writes_of_any_user() {
    let names: Vec<&str> = Op::NAMES.iter().copied().filter(|n| n.starts_with("task.")).collect();
    assert_eq!(
        names,
        [
            "task.list",
            "task.get",
            "task.create",
            "task.update",
            "task.remove",
            "task.history"
        ]
    );
    assert_eq!(Op::NAMES.len(), 59);
    let writes: Vec<&str> = samples()
        .iter()
        .filter(|o| o.name().starts_with("task.") && o.is_write())
        .map(Op::name)
        .collect();
    assert_eq!(writes, ["task.create", "task.update", "task.remove"]);
    // The documented create call.
    let call = Call::decode(
        r#"{"op":"task.create","request_id":"r-1","params":{"fund":"B001","market":"cna","symbol":"600519","symbol_name":"贵州茅台",
            "goals":{"qty":{"cmp":"gte","value":20000},"value":{"cmp":"gte","value":"30000000.00"},"avg_cost":{"cmp":"lte","value":"1650.00"}},
            "deadline":"2026-11-15","note":"分三天建仓，避开午盘","accounts":["B0010000001","B0010000002"],"reason":null}}"#.as_bytes()
    ).unwrap();
    assert_eq!(call.op, Op::TaskCreate(task_create()));
    let Op::TaskCreate(p) = &call.op else {
        panic!("not task.create")
    };
    let c = p.content().unwrap();
    assert_eq!(
        (c.ccy, c.symbol_name.as_deref(), c.deadline.to_string()),
        (Ccy::CNY, Some("贵州茅台"), "2026-11-15".to_string())
    );
    let v: serde_json::Value = serde_json::from_slice(&call.encode().unwrap()).unwrap();
    assert_eq!(
        v["params"]["goals"]["avg_cost"],
        json!({"cmp": "lte", "value": "1650.00"})
    );
    assert!(v["params"].get("reason").is_none(), "an absent reason is left out");
    // Empty name and note are none.
    let blank = TaskCreate {
        symbol_name: Some(String::new()),
        note: Some(String::new()),
        ..task_create()
    };
    let c = blank.content().unwrap();
    assert_eq!((c.symbol_name, c.note), (None, None));
    // An update changes only what it names; empty texts clear.
    let before = task_create().content().unwrap();
    let Op::TaskUpdate(u) = &samples()[samples().iter().position(|o| o.name() == "task.update").unwrap()] else {
        panic!("not task.update")
    };
    let after = u.apply_to(&before).unwrap();
    assert_eq!(
        (after.symbol_name, after.note.clone(), after.deadline.to_string()),
        (None, before.note.clone(), "2026-11-20".to_string())
    );
    assert_eq!(after.goals.qty, Some(Goal::new(GoalCmp::Gte, 25_000)));
    assert_eq!(
        before.changed_fields(&u.apply_to(&before).unwrap()),
        [TaskField::SymbolName, TaskField::Goals, TaskField::Deadline]
    );
    let fx = TaskUpdate {
        task_id: 12,
        rev: 2,
        market: Some(Market::Fx),
        symbol: Some("EURUSD".into()),
        ..TaskUpdate::default_for_test()
    };
    assert_eq!(fx.apply_to(&before).unwrap().ccy, Ccy::USD);
    // Reads with defaults.
    assert_eq!(
        Call::decode(br#"{"op":"task.list"}"#).unwrap().op,
        Op::TaskList(TaskList::default())
    );
    assert_eq!(
        Call::decode(br#"{"op":"task.history"}"#).unwrap().op,
        Op::TaskHistory(TaskHistory::default())
    );
    assert_eq!(
        Call::decode(br#"{"op":"task.get","params":{"task_id":12}}"#)
            .unwrap()
            .op,
        Op::TaskGet(TaskGet {
            task_id: 12,
            live: false,
            include_removed: false
        })
    );
    assert_eq!(serde_json::to_value(TaskHistoryKind::Evals).unwrap(), "evals");
    let whole = Call::decode(br#"{"op":"task.remove","request_id":"r-9","params":{"task_id":12,"rev":3}}"#).unwrap();
    assert!(matches!(whole.op, Op::TaskRemove(TaskRemove { ref accounts, .. }) if accounts.is_empty()));
}

impl TaskUpdate {
    fn default_for_test() -> Self {
        TaskUpdate {
            task_id: 1,
            rev: 1,
            market: None,
            symbol: None,
            symbol_name: None,
            goals: None,
            deadline: None,
            note: None,
            add_accounts: vec![],
            remove_accounts: vec![],
            reason: None,
        }
    }
}

#[test]
fn broken_task_calls_carry_their_error_codes() {
    let decode = |text: &str| Call::decode(text.as_bytes()).unwrap_err();
    let create = |params: &str| {
        format!(
            r#"{{"op":"task.create","request_id":"r","params":{{"fund":"B001","market":"cna","symbol":"600519","deadline":"2026-11-15","accounts":["B0010000001"],{params}}}}}"#
        )
    };
    let qty = r#""goals":{"qty":{"cmp":"gte","value":20000}}"#;
    assert!(Call::decode(create(qty).as_bytes()).is_ok());
    for (params, what) in [
        (r#""goals":{}"#.to_string(), "no goal"),
        (
            r#""goals":{"avg_cost":{"cmp":"lte","value":"0"}}"#.to_string(),
            "cost not above 0",
        ),
        (
            r#""goals":{"avg_cost":{"cmp":"lte","value":"1650.001"}}"#.to_string(),
            "cost beyond the price decimals",
        ),
        (
            r#""goals":{"value":{"cmp":"gte","value":"-1"}}"#.to_string(),
            "negative A-share value",
        ),
        (
            r#""goals":{"qty":{"cmp":"ge","value":1}}"#.to_string(),
            "unknown direction",
        ),
        (format!(r#"{qty},"symbol_name":"{}""#, "名".repeat(33)), "long name"),
        (format!(r#"{qty},"note":"{}""#, "说".repeat(201)), "long note"),
        (format!(r#"{qty},"deadline":"2026-11-31""#), "not a date"),
    ] {
        let text = create(&params).replacen(
            r#""deadline":"2026-11-15","#,
            "",
            usize::from(params.contains("deadline")),
        );
        assert_eq!(decode(&text).code(), 4005, "{what}: {text}");
    }
    let accounts = |list: &str| {
        format!(
            r#"{{"op":"task.create","request_id":"r","params":{{"fund":"B001","market":"cna","symbol":"600519","deadline":"2026-11-15","goals":{{"qty":{{"cmp":"gte","value":100}}}},"accounts":{list}}}}}"#
        )
    };
    assert_eq!(decode(&accounts("[]")).code(), 4005, "no account");
    assert_eq!(
        decode(&accounts(r#"["B0010000001","B0010000001"]"#)).code(),
        4005,
        "repeated account"
    );
    let many: Vec<String> = (1..=65).map(|n| format!("\"B001{n:07}\"")).collect();
    assert_eq!(
        decode(&accounts(&format!("[{}]", many.join(",")))).code(),
        4005,
        "65 accounts"
    );
    assert_eq!(
        decode(&create(qty).replace(r#""symbol":"600519""#, r#""symbol":"EURUSD""#)).code(),
        4005,
        "not an A-share symbol"
    );
    assert_eq!(
        decode(&create(qty).replace(r#""request_id":"r","#, "")).code(),
        4005,
        "a write needs a request_id"
    );
    // The lot rule is E4106 with its reason.
    let err = decode(&create(r#""goals":{"qty":{"cmp":"gte","value":150}}"#));
    assert_eq!(err.code(), 4106);
    let e = err.to_error();
    assert_eq!(
        (e.code, e.slug.as_str(), e.reason.as_deref(), e.retriable),
        (4106, "task_invalid", Some("qty_lot"), false)
    );
    // Updates.
    let update =
        |params: &str| format!(r#"{{"op":"task.update","request_id":"r","params":{{"task_id":12,"rev":2{params}}}}}"#);
    assert!(
        Call::decode(update("").as_bytes()).is_ok(),
        "an update that changes nothing decodes"
    );
    assert!(
        Call::decode(update(r#","note":"","symbol_name":"" "#).as_bytes()).is_ok(),
        "empty texts clear"
    );
    assert_eq!(decode(&update(r#","goals":{}"#)).code(), 4005);
    assert_eq!(
        decode(&update(
            r#","add_accounts":["B0010000003"],"remove_accounts":["B0010000003"]"#
        ))
        .code(),
        4005,
        "added and removed"
    );
    assert_eq!(decode(&update(r#","market":"cna","symbol":"EURUSD""#)).code(), 4005);
    assert_eq!(
        decode(&update(r#","market":"cna","goals":{"qty":{"cmp":"lte","value":50}}"#)).code(),
        4106,
        "a lot rule of a named market"
    );
    assert_eq!(
        decode(r#"{"op":"task.update","request_id":"r","params":{"task_id":12,"rev":0}}"#).code(),
        4005
    );
    assert_eq!(
        decode(r#"{"op":"task.update","request_id":"r","params":{"task_id":12}}"#).code(),
        4005,
        "rev is required"
    );
    assert_eq!(
        decode(r#"{"op":"task.remove","request_id":"r","params":{"task_id":12,"rev":0}}"#).code(),
        4005
    );
    assert_eq!(
        decode(r#"{"op":"task.list","params":{"deadline_from":"2026-11-30","deadline_to":"2026-11-01"}}"#).code(),
        4005
    );
    assert_eq!(decode(r#"{"op":"task.list","params":{"fund":"B0"}}"#).code(), 4005);
    assert_eq!(
        decode(r#"{"op":"task.history","params":{"fund":"B001","account":"B0020000001"}}"#).code(),
        4005
    );
    assert_eq!(
        decode(r#"{"op":"task.history","params":{"kind":"changes"}}"#).code(),
        4005
    );
    assert_eq!(decode(r#"{"op":"task.get","params":{}}"#).code(), 4005);
    // The state rules are kunlun-system's, with their own codes.
    assert_eq!(
        (
            ManagerErrorCode::TaskInvalid.code(),
            ManagerErrorCode::TaskInvalid.slug()
        ),
        (4106, "task_invalid")
    );
    assert_eq!(
        (
            ManagerErrorCode::TaskRemoved.code(),
            ManagerErrorCode::TaskRemoved.slug()
        ),
        (5104, "task_removed")
    );
    let e = TaskRefusal::invalid(TaskInvalidReason::AccountNotInFund, "accounts outside fund B001").to_error();
    assert_eq!((e.status(), e.reason.as_deref()), (4106, Some("account_not_in_fund")));
    let e = TaskRefusal::Invalid {
        reason: TaskInvalidReason::AccountNotActive,
        accounts: vec![acct("B0010000002"), acct("B0010000003")],
        tasks: vec![],
        detail: "not active".into(),
    }
    .to_error();
    assert_eq!(e.message, "not active; accounts B0010000002,B0010000003");
}

fn task_eval() -> TaskEval {
    TaskEval {
        day: "2026-11-12".parse().unwrap(),
        rev: 2,
        at_us: 1_762_905_604_000_000,
        basis: EvalBasis::DayOpen,
        status: TaskStatus::InProgress,
        late: false,
        cost_exact: true,
        qty: 12_000,
        value: Some("20400000".parse().unwrap()),
        avg_cost: Some("1630.407500".parse().unwrap()),
        mark: Some("1700.00".parse().unwrap()),
        mark_kind: crate::position::MarkKind::Close,
        mark_ts_us: 1_762_844_400_000_000,
        goals: GoalChecks {
            qty: Some(GoalCheck {
                diff: Some(8_000),
                met: false,
            }),
            ..GoalChecks::default()
        },
    }
}

fn task_view() -> TaskView {
    TaskView {
        task_id: 12,
        rev: 3,
        fund: "B001".into(),
        state: TaskState::Open,
        content: task_create().content().unwrap(),
        qty_unit: QtyUnit::Shares,
        last_trading_day: Some("2026-11-13".parse().unwrap()),
        created_us: 1,
        created_by: "mgr01".into(),
        updated_us: 2,
        updated_by: Some("mgr01".into()),
        closed_us: None,
        last_revision: TaskRevisionInfo {
            rev: 3,
            op: RevisionOp::Update,
            changed: vec![TaskField::Goals, TaskField::Deadline],
            at_us: 2,
            by: Some("mgr01".into()),
            reason: Some("延期".into()),
        },
        counts: TaskCounts {
            in_progress: 1,
            achieved: 0,
            missed: 0,
        },
        accounts: vec![TaskAssignmentView {
            full_account: acct("B0010000001"),
            account_name: "张三".into(),
            status: TaskStatus::InProgress,
            assigned_rev: 1,
            status_rev: 3,
            judged_from: "2026-11-12".parse().unwrap(),
            assigned_us: 1,
            ended_us: None,
            removed: false,
            removed_rev: None,
            baseline: Some(TaskBaseline {
                at_us: 1,
                qty: 0,
                value: Some(Amount::ZERO),
                avg_cost: None,
                mark: None,
            }),
            last_eval: Some(task_eval()),
            live: None,
            live_error: Some("position_unavailable".into()),
        }],
        removed_accounts: vec![TaskAssignmentView {
            full_account: acct("B0010000002"),
            account_name: "李四".into(),
            status: TaskStatus::InProgress,
            assigned_rev: 1,
            status_rev: 1,
            judged_from: "2026-11-11".parse().unwrap(),
            assigned_us: 1,
            ended_us: Some(2),
            removed: true,
            removed_rev: Some(2),
            baseline: None,
            last_eval: None,
            live: Some(TaskLive {
                as_of_us: 3,
                qty: 15_000,
                value: Some("25650000".parse().unwrap()),
                avg_cost: Some("1640.1000".parse().unwrap()),
                mark: Some("1710.00".parse().unwrap()),
                mark_kind: crate::position::MarkKind::Quote,
                mark_ts_us: 3,
                goals: GoalChecks {
                    qty: Some(GoalCheck {
                        diff: Some(5_000),
                        met: false,
                    }),
                    ..GoalChecks::default()
                },
            }),
            live_error: None,
        }],
    }
}

fn task_revision() -> TaskRevisionRow {
    TaskRevisionRow {
        task_id: 12,
        rev: 2,
        fund_code: "B001".into(),
        op: RevisionOp::Update,
        changed: vec![TaskField::Goals, TaskField::Deadline, TaskField::Accounts],
        substantive: true,
        content: TaskRevisionContent {
            content: task_create().content().unwrap(),
            state: TaskState::Open,
            accounts: vec![acct("B0010000001"), acct("B0010000003")],
            added: vec![acct("B0010000003")],
            removed: vec![acct("B0010000002")],
        },
        reopened: vec![acct("B0010000001")],
        reason: Some("延长两天".into()),
        actor_user_id: Some(2),
        actor_role: Some(Role::Manager),
        actor_username: Some("mgr01".into()),
        peer_ip: Some("203.0.113.13".into()),
        request_id: Some("r-2".into()),
        created_us: 1_762_913_100_000_000,
        pending_replay: false,
    }
}

fn task_eval_row() -> TaskEvalRow {
    TaskEvalRow {
        task_id: 12,
        full_account: acct("B0010000001"),
        eval_day: "2026-11-12".parse().unwrap(),
        fund_code: "B001".into(),
        rev: 2,
        goals: task_goals(),
        deadline: "2026-11-15".parse().unwrap(),
        status_before: TaskStatus::InProgress,
        status_after: TaskStatus::InProgress,
        basis: EvalBasis::DayOpen,
        close_day: "2026-11-11".parse().unwrap(),
        cost_exact: true,
        late: false,
        figures: TaskEvalFigures {
            day_open: DayOpen {
                q_open: 12_000,
                prev_close: Some("1700.00".parse().unwrap()),
                carry_qty: 12_000,
                carry_cost: "19564890".parse().unwrap(),
            },
            mark_kind: crate::position::MarkKind::Close,
            mark_ts_us: 1_762_844_400_000_000,
            trading_day: Some(20261112),
            fifo_rev: Some(0),
            as_of_us: 1_762_905_600_400_000,
            qty: 12_000,
            value: Some("20400000".parse().unwrap()),
            avg_cost: Some("1630.407500".parse().unwrap()),
            goals: GoalChecks {
                qty: Some(GoalCheck {
                    diff: Some(8_000),
                    met: false,
                }),
                ..GoalChecks::default()
            },
        },
        run_id: "2026-11-12T08:00:00+08:00#1".into(),
        created_us: 1_762_905_604_000_000,
        pending_replay: false,
    }
}

#[test]
fn task_results_round_trip() {
    round_trip(task_view());
    let summary = TaskSummary {
        task_id: 12,
        fund: "B001".into(),
        rev: 3,
        content: task_create().content().unwrap(),
        last_trading_day: None,
        days_left: 3,
        state: TaskState::Open,
        counts: TaskCounts {
            in_progress: 1,
            achieved: 1,
            missed: 0,
        },
        last_eval_day: Some("2026-11-12".parse().unwrap()),
        created_by: "mgr01".into(),
        created_us: 1,
        updated_us: 2,
    };
    round_trip(Page {
        items: vec![summary.clone()],
        next_cursor: Some("12".into()),
        has_more: true,
    });
    round_trip(Page {
        items: vec![task_revision()],
        next_cursor: None,
        has_more: false,
    });
    round_trip(Page {
        items: vec![task_eval_row()],
        next_cursor: None,
        has_more: false,
    });
    // The documented JSON: the content at the top level, prices keep their scale.
    let v = serde_json::to_value(task_view()).unwrap();
    assert_eq!(
        (
            v["market"].as_str(),
            v["symbol"].as_str(),
            v["ccy"].as_str(),
            v["deadline"].as_str()
        ),
        (Some("cna"), Some("600519"), Some("CNY"), Some("2026-11-15"))
    );
    assert_eq!(
        (v["state"].as_str(), v["qty_unit"].as_str(), v["rev"].as_u64()),
        (Some("open"), Some("shares"), Some(3))
    );
    assert_eq!(v["goals"]["avg_cost"]["value"], "1650.00");
    assert_eq!(v["last_revision"]["changed"], json!(["goals", "deadline"]));
    assert_eq!(v["counts"], json!({"in_progress": 1, "achieved": 0, "missed": 0}));
    let a = &v["accounts"][0];
    assert_eq!(
        (a["status"].as_str(), a["live"].is_null(), a["live_error"].as_str()),
        (Some("in_progress"), true, Some("position_unavailable"))
    );
    assert!(a.get("removed").is_none(), "only removed accounts say so");
    assert_eq!(
        a["baseline"],
        json!({"at_us": 1, "qty": 0, "value": "0", "avg_cost": null, "mark": null})
    );
    assert_eq!(v["removed_accounts"][0]["live"]["avg_cost"], "1640.1000");
    let s = serde_json::to_value(&summary).unwrap();
    assert_eq!(
        (s["days_left"].as_i64(), s["symbol_name"].as_str()),
        (Some(3), Some("贵州茅台"))
    );
    let r = serde_json::to_value(task_revision()).unwrap();
    assert_eq!(r["content"]["accounts"], json!(["B0010000001", "B0010000003"]));
    assert_eq!(
        (
            r["op"].as_str(),
            r["content"]["state"].as_str(),
            r["reopened"][0].as_str()
        ),
        (Some("update"), Some("open"), Some("B0010000001"))
    );
    let e = serde_json::to_value(task_eval_row()).unwrap();
    assert_eq!(e["figures"]["prev_close"], "1700.00");
    assert_eq!(
        (e["figures"]["q_open"].as_i64(), e["figures"]["carry_cost"].as_str()),
        (Some(12_000), Some("19564890"))
    );
    // A judgement row is the view's last judgement.
    let row = task_eval_row();
    let eval = row.to_eval();
    assert_eq!(
        (eval.day, eval.rev, eval.mark, eval.qty),
        (row.eval_day, 2, Some("1700.00".parse().unwrap()), 12_000)
    );
    assert!(!row.is_final());
    // A system revision has no acting user.
    let sys = TaskRevisionRow {
        op: RevisionOp::System,
        actor_user_id: None,
        actor_role: None,
        actor_username: None,
        request_id: None,
        reason: Some(TASK_REASON_ACCOUNT_CLOSED.into()),
        ..task_revision()
    };
    let v = serde_json::to_value(&sys).unwrap();
    assert!(v["actor_role"].is_null() && v["request_id"].is_null());
    assert_eq!(
        (v["op"].as_str(), v["reason"].as_str()),
        (Some("system"), Some("account_closed"))
    );
    let _: TaskContent =
        serde_json::from_value(serde_json::to_value(task_create().content().unwrap()).unwrap()).unwrap();
}

#[test]
fn failures_and_malformed_answers() {
    let fail: Reply<Empty> = Reply::err(
        ManagerError::store_unavailable(StoreUnavailableReason::DataStarting, 500, 9).with_request_id("r-77"),
    );
    assert_eq!(fail.status(), 6100);
    let text = String::from_utf8(fail.encode().unwrap()).unwrap();
    assert!(text.starts_with(r#"{"error":{"code":6100,"slug":"store_unavailable","retriable":true,"reason":"data_starting","retry_after_ms":500,"request_id":"r-77""#), "{text}");
    let back: Reply<Empty> = Reply::decode(text.as_bytes()).unwrap();
    assert_eq!(
        back.into_result().unwrap_err().store_reason(),
        Some(StoreUnavailableReason::DataStarting)
    );
    assert!(Reply::<Empty>::decode(br#"{}"#).is_err(), "neither result nor error");
    assert!(
        Reply::<Empty>::decode(br#"{"result":{},"error":{"code":9000,"slug":"internal_error","retriable":false}}"#)
            .is_err(),
        "both"
    );
    assert!(Reply::<Empty>::decode(b"nope").is_err());
    let empty: Reply<Empty> = Reply {
        result: None,
        error: None,
        replayed: false,
    };
    assert_eq!(empty.into_result().unwrap_err().code, 4005);
}

#[test]
fn logins_round_trip() {
    let login = LoginRequest {
        credential: LoginCredential::Password {
            username: "mgr01".into(),
            password: Secret::new("a-long-password"),
        },
        protocol_version: MANAGER_PROTOCOL_VERSION,
        client_version: Some("0.0.1".into()),
    };
    let bytes = login.encode().unwrap();
    assert_eq!(
        std::str::from_utf8(&bytes).unwrap(),
        r#"{"kind":"password","username":"mgr01","password":"a-long-password","protocol_version":1,"client_version":"0.0.1"}"#
    );
    assert_eq!(LoginRequest::decode(&bytes).unwrap(), login);
    assert!(!format!("{login:?}").contains("a-long-password"));
    let resume = LoginRequest {
        credential: LoginCredential::Resume {
            token: Secret::new("rt-5f2c"),
        },
        protocol_version: 1,
        client_version: None,
    };
    assert_eq!(LoginRequest::decode(&resume.encode().unwrap()).unwrap(), resume);
    // The policy is not checked at login: an old short password can still log in to change it.
    assert!(
        LoginRequest::decode(br#"{"kind":"password","username":"mgr01","password":"short","protocol_version":1}"#)
            .is_ok()
    );
    for bad in [
        r#"{"kind":"password","username":"m","password":"x","protocol_version":1}"#,
        r#"{"kind":"password","username":"mgr01","password":"","protocol_version":1}"#,
        r#"{"kind":"resume","token":"","protocol_version":1}"#,
        r#"{"kind":"api_key","username":"mgr01","protocol_version":1}"#,
        r#"{"kind":"password","username":"mgr01","password":"x"}"#,
    ] {
        assert_eq!(LoginRequest::decode(bad.as_bytes()).unwrap_err().code, 4005, "{bad}");
    }
    let result = LoginResult {
        session: SessionInfo {
            session_id: 17,
            user: user(),
            server_time_us: 5,
            store_mode: StoreMode::DataUnavailable,
            protocol_version: 1,
        },
        resume_token: Secret::new("rt-5f2c"),
        resume_expires_us: 300_000_005,
    };
    round_trip(result);
    let degraded: Reply<LoginResult> = Reply::err(ManagerError::store_unavailable(
        StoreUnavailableReason::Degraded,
        10_000,
        1,
    ));
    let back: Reply<LoginResult> = Reply::decode(&degraded.encode().unwrap()).unwrap();
    assert_eq!(back.status(), 6100);
}

fn instrument_day(day: u32, status: DayStatus, rev: u32) -> InstrumentDay {
    InstrumentDay {
        trading_day: day,
        status,
        rev,
        phase: (rev > 0).then_some(InstrumentPhase::Confirmed),
        rows: if rev > 0 { 5310 } else { 0 },
        board_counts: if rev > 0 {
            BTreeMap::from([
                ("sse_main".to_string(), 1700),
                ("star".to_string(), 600),
                ("szse_main".to_string(), 1500),
                ("chinext".to_string(), 1510),
            ])
        } else {
            BTreeMap::new()
        },
        digest: (rev > 0).then(|| format!("sha256:{}", "a".repeat(64))),
        source: (rev > 0).then(|| "eastmoney".to_string()),
        limit_computed: 0,
        mismatch: 3,
        name_outside_gb2312: 0,
        attempts: 1,
        last_error: None,
        started_us: Some(1_794_441_600_000_000),
        published_us: (rev > 0).then_some(1_794_446_400_000_000),
        updated_us: 1_794_446_400_000_000,
    }
}

fn instrument_row() -> InstrumentRow {
    InstrumentRow {
        symbol: "000001".into(),
        exchange: 2,
        board: 3,
        name: "平安银行".into(),
        status: 1,
        flags: Flags::NONE,
        prev_close_m: Some(1171),
        limit_up_m: Some(1288),
        limit_down_m: Some(1054),
        limit_source: 2,
        limit_pct: Some(10),
        min_qty: 100,
        qty_step: 100,
        list_date: Some(19910403),
        total_shares: Some(19_405_918_198),
        float_shares: Some(19_405_684_991),
        industry: Some("银行Ⅱ".into()),
    }
}

#[test]
fn instrument_operations_are_reads_of_any_user() {
    let names: Vec<&str> = Op::NAMES
        .iter()
        .copied()
        .filter(|n| n.starts_with("instrument."))
        .collect();
    assert_eq!(names, ["instrument.days", "instrument.list"]);
    assert_eq!(Op::NAMES.len(), 59);
    assert!(samples()
        .iter()
        .filter(|o| o.name().starts_with("instrument."))
        .all(|o| !o.is_write()));
    // Without parameters: A-shares, the newest ready day, the first page.
    assert_eq!(
        Call::decode(br#"{"op":"instrument.days"}"#).unwrap().op,
        Op::InstrumentDays(InstrumentDays::default())
    );
    let Op::InstrumentList(p) = Call::decode(br#"{"op":"instrument.list"}"#).unwrap().op else {
        panic!("not instrument.list")
    };
    assert_eq!(p, InstrumentList::default());
    let q = p.to_query(9);
    assert_eq!(
        (
            q.request_id,
            q.trading_day,
            q.rev,
            q.cursor.as_str(),
            q.limit,
            q.max_bytes
        ),
        (9, 0, 0, "", 0, 0)
    );
    let call = Call::decode(br#"{"op":"instrument.list","params":{"market":"cna","trading_day":20261112,"rev":2,"cursor":"000422","limit":2000}}"#).unwrap();
    let Op::InstrumentList(p) = &call.op else {
        panic!("not instrument.list")
    };
    assert_eq!(p.to_query(1).cursor, "000422");
    let v: serde_json::Value = serde_json::from_slice(&call.encode().unwrap()).unwrap();
    assert_eq!(
        v["params"],
        json!({"market": "cna", "trading_day": 20261112, "rev": 2, "cursor": "000422", "limit": 2000})
    );
    // Broken parameters are E4005.
    let code = |text: &str| Call::decode(text.as_bytes()).unwrap_err().code();
    assert_eq!(code(r#"{"op":"instrument.days","params":{"market":"fx"}}"#), 4005);
    assert_eq!(code(r#"{"op":"instrument.list","params":{"market":"fx"}}"#), 4005);
    assert_eq!(code(r#"{"op":"instrument.list","params":{"limit":0}}"#), 4005);
    assert_eq!(code(r#"{"op":"instrument.list","params":{"limit":2001}}"#), 4005);
    assert_eq!(
        code(r#"{"op":"instrument.list","params":{"trading_day":20261131}}"#),
        4005
    );
    assert_eq!(code(r#"{"op":"instrument.list","params":{"cursor":"60 05"}}"#), 4005);
}

#[test]
fn instrument_results_carry_decimal_prices() {
    let days = InstrumentDaysAnswer::ok(
        7,
        vec![
            instrument_day(20261112, DayStatus::Ready, 2),
            instrument_day(20261111, DayStatus::Ready, 2),
        ],
    );
    let view = InstrumentDaysView::from(days);
    assert_eq!(
        (view.latest_day, view.latest_status),
        (20261112, Some(DayStatus::Ready))
    );
    round_trip(view.clone());
    let v = serde_json::to_value(&view).unwrap();
    assert_eq!(
        (
            v["latest_status"].as_str(),
            v["days"][0]["phase"].as_str(),
            v["days"][0]["board_counts"]["sse_main"].as_u64()
        ),
        (Some("ready"), Some("confirmed"), Some(1700))
    );
    // A pending day without rows.
    let pending = InstrumentDaysView::from(InstrumentDaysAnswer::ok(
        8,
        vec![
            instrument_day(20261113, DayStatus::Pending, 0),
            instrument_day(20261112, DayStatus::Ready, 2),
        ],
    ));
    let v = serde_json::to_value(&pending).unwrap();
    assert_eq!(
        (
            v["latest_day"].as_u64(),
            v["latest_status"].as_str(),
            v["days"][0]["phase"].is_null()
        ),
        (Some(20261113), Some("pending"), true)
    );
    // Rows: prices as decimal strings of the page's scale, absent limits stay absent.
    let query = InstrumentsQuery {
        request_id: 1,
        trading_day: 0,
        rev: 0,
        cursor: String::new(),
        limit: 2,
        max_bytes: 0,
    };
    let day = instrument_day(20261112, DayStatus::Ready, 2);
    let no_limit = InstrumentRow {
        symbol: "688827".into(),
        exchange: 1,
        board: 2,
        name: "C钶锐".into(),
        flags: Flags::NEW_LISTING | Flags::NO_LIMIT,
        prev_close_m: Some(10810),
        limit_up_m: None,
        limit_down_m: None,
        limit_pct: None,
        min_qty: 200,
        qty_step: 1,
        ..instrument_row()
    };
    let rows = vec![
        instrument_row(),
        no_limit,
        InstrumentRow {
            symbol: "688981".into(),
            ..instrument_row()
        },
    ];
    let page = InstrumentsPage::from_rows(&query, &PageHead::of(&day, Some(&day)), rows, 2);
    let list = InstrumentListView::from(&page);
    assert_eq!(
        (list.result, list.total, list.has_more, list.next_cursor.as_deref()),
        (InstrumentsResult::Ok, 5310, true, Some("688827"))
    );
    round_trip(list.clone());
    let v = serde_json::to_value(&list).unwrap();
    assert_eq!(v["items"][0]["prev_close"], "11.71");
    assert_eq!(
        (v["items"][0]["limit_up"].as_str(), v["items"][0]["limit_down"].as_str()),
        (Some("12.88"), Some("10.54"))
    );
    assert!(v["items"][1]["limit_up"].is_null() && v["items"][1]["limit_pct"].is_null());
    assert_eq!(v["items"][1]["flags"], json!(8 | 256));
    assert_eq!(
        (v["result"].as_str(), v["phase"].as_str(), v["px_scale"].as_u64()),
        (Some("ok"), Some("confirmed"), Some(2))
    );
    // The last page has no cursor; a changed revision answers with the current one.
    let last = InstrumentListView::from(&InstrumentsPage::from_rows(
        &query,
        &PageHead::of(&day, None),
        vec![instrument_row()],
        2,
    ));
    assert_eq!((last.has_more, last.next_cursor), (false, None));
    let changed = InstrumentListView::from(&InstrumentsPage::empty(
        1,
        InstrumentsResult::Changed,
        Some(&PageHead::of(&day, None)),
        "000001",
        "rev 1 is gone",
    ));
    let v = serde_json::to_value(&changed).unwrap();
    assert_eq!(
        (
            v["result"].as_str(),
            v["rev"].as_u64(),
            v["items"].as_array().map(Vec::len)
        ),
        (Some("changed"), Some(2), Some(0))
    );
}
