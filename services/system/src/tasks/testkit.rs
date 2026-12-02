//! Fixtures of the task tests: a state with users, funds and accounts, write contexts, and the
//! application of a prepared write to the state.

use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::manager::model::{FundStatus, Role, UserStatus};
use kunlun_common::manager::ops::TaskCreate;
use kunlun_common::market::Market;
use kunlun_common::system_store::WriteSet;
use kunlun_common::task::{Goal, GoalCmp, TaskDay, TaskGoals};
use kunlun_system_schema::check_write_set;

use crate::manager::ops::task::{Limits, WriteEnv};
use crate::store::model::{Account, Fund, User};
use crate::store::write::build_write_set;
use crate::store::{Caller, PrepareFn, Prepared, State, WriteCtx};
use crate::tasks::TaskCalendar;

/// `B001`'s first account (A-shares).
pub const A1: &str = "B0010000001";
/// `B001`'s second account (A-shares).
pub const A2: &str = "B0010000002";
/// `B001`'s suspended account.
pub const A3: &str = "B0010000003";
/// `B001`'s FX-only account.
pub const A4: &str = "B0010000004";
/// `B002`'s account.
pub const B1: &str = "B0020000001";

/// An account number.
pub fn acct(s: &str) -> FullAccount {
    s.parse().unwrap()
}

/// A day.
pub fn day(s: &str) -> TaskDay {
    s.parse().unwrap()
}

fn user(id: u64, name: &str, role: Role) -> User {
    User {
        id,
        username: name.into(),
        display_name: String::new(),
        role,
        status: UserStatus::Active,
        password_hash: "h".into(),
        must_change_password: false,
        failed_logins: 0,
        locked_until_us: None,
        created_us: 1,
        created_by: None,
        updated_us: 1,
        last_login_us: None,
        version: 1,
    }
}

fn fund(code: &str) -> Fund {
    Fund {
        code: code.into(),
        name: code.into(),
        status: FundStatus::Active,
        next_account_seq: 10,
        risk_defaults: None,
        created_us: 1,
        created_by: None,
        updated_us: 1,
        version: 1,
    }
}

fn account(full: &str, status: AccountStatus, markets: &[Market]) -> Account {
    let full = acct(full);
    Account {
        full_account: full,
        fund_code: full.fund_str().to_string(),
        seq: full.account_number(),
        name: format!("client {full}"),
        status,
        markets: markets.to_vec(),
        password_hash: Some("h".into()),
        must_change_password: false,
        dma: None,
        risk: None,
        created_us: 1,
        created_by: None,
        updated_us: 1,
        closed_us: None,
        version: 1,
    }
}

/// The state: `admin` (1), `mgr01` (2); funds `B001`, `B002`; accounts [`A1`]..[`A4`], [`B1`].
pub fn state() -> State {
    State::from_parts(
        vec![user(1, "admin", Role::Admin), user(2, "mgr01", Role::Manager)],
        vec![],
        vec![fund("B001"), fund("B002")],
        vec![
            account(A1, AccountStatus::Active, &[Market::CnA]),
            account(A2, AccountStatus::Active, &[Market::CnA]),
            account(A3, AccountStatus::Suspended, &[Market::CnA]),
            account(A4, AccountStatus::Active, &[Market::Fx]),
            account(B1, AccountStatus::Active, &[Market::CnA]),
        ],
        vec![],
        100,
    )
}

/// The manager `mgr01` acting.
pub fn caller() -> Caller {
    Caller {
        user_id: Some(2),
        username: "mgr01".into(),
        role: Some(Role::Manager),
        peer_ip: Some("10.0.0.9".into()),
        session_id: Some(1),
        client_version: None,
    }
}

/// A write environment on `today` with the default limits.
pub fn write_env(today: &str) -> WriteEnv {
    WriteEnv {
        caller: caller(),
        request_id: Some("r-1".into()),
        today: day(today),
        limits: Limits {
            markets: vec![Market::CnA],
            max_open_per_fund: 500,
            max_accounts_per_task: 64,
        },
        calendar: TaskCalendar::new(),
        baselines: None,
    }
}

/// Quantity goal `≥ qty`.
pub fn qty_goal(qty: i64) -> TaskGoals {
    TaskGoals {
        qty: Some(Goal::new(GoalCmp::Gte, qty)),
        ..TaskGoals::default()
    }
}

/// A `task.create` of `B001` for `accounts` in `symbol` with `goals` by `deadline`.
pub fn new_task(symbol: &str, goals: TaskGoals, deadline: &str, accounts: &[&str]) -> TaskCreate {
    TaskCreate {
        fund: "B001".into(),
        market: Market::CnA,
        symbol: symbol.into(),
        symbol_name: Some("名称".into()),
        goals,
        deadline: day(deadline),
        note: None,
        accounts: accounts.iter().map(|a| acct(a)).collect(),
        reason: None,
    }
}

/// Runs `prepare` on `state` at `now_us`.
pub fn run(state: &State, prepare: PrepareFn, now_us: i64) -> Result<Prepared, kunlun_common::manager::ManagerError> {
    prepare(state, &mut WriteCtx::new(now_us, state.head_seq()))
}

/// The write set of `p` (checked against the table catalog), then `p` applied to `state`.
pub fn apply(state: &mut State, p: &Prepared, now_us: i64) -> WriteSet {
    let head = state.head_seq();
    let ws = build_write_set(1, head, WriteCtx::new(now_us, head), p, &caller(), Some("r-1"));
    check_write_set(&ws).unwrap_or_else(|e| panic!("the write set breaks the catalog: {e}"));
    ws.validate().unwrap();
    state.apply(&p.changes, ws.seq_to);
    ws
}

/// The calendar of the views.
pub fn calendar() -> Arc<TaskCalendar> {
    TaskCalendar::new()
}
