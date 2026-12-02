//! The operations of the manager protocol: authorization, then a read of the state or a write
//! through the store.
//!
//! Every request is authorized against the current state: the user must still exist and be
//! active (otherwise the session ends), and its role and assignments decide what it reaches.
//!
//! | Rule | Error |
//! |---|---|
//! | the user must change the password: only `session.info`, `session.change_password`, `session.logout` | E2302 |
//! | an operation marked admin in [`kunlun_common::manager::ops`] by a manager | E2300 |
//! | a fund, or an account of a fund, the manager is not assigned to | E2300 |
//! | an object that does not exist | E9002 |
//! | a `version` other than the stored one | E4103 |
//! | an operation this kunlun-system does not serve (PnL other than `pnl.fund_days` and `pnl.account_days` without `[position_query] enabled`; the directory without `[directory] enabled`; the emergency suspension without `[store.emergency] enabled`; the trading calendar status and the fetch status without `[quote_admin] enabled`, or from a kunlun-quote that does not know the query; risk writes without `[directory] enabled`; `task.*` without `[tasks] enabled`; `instrument.*` while kunlun-data has no readable instrument master; `pnl.fund_days` and `pnl.account_days` while kunlun-data cannot read the days; `announcement.list` without `[announcements] enabled`) | E4004 `not_available` |
//! | PnL (and the holdings check of `account.close`) while kunlun-position does not answer | E6102 `position_unavailable` (retriable) |
//! | the trading calendar status and the fetch status while kunlun-quote does not answer | E6103 `quote_unavailable` (retriable) |
//! | a read through kunlun-data (K12: audit, ledger, histories, `instrument.*`, `pnl.fund_days`, `pnl.account_days`) without an answer | E6100 (retriable) |
//!
//! An admin reaches every fund; a manager the funds assigned to it (many-to-many).
//! Writes carry the call's `request_id`: the store answers a repeated one with the original
//! result (`replayed: true`).

pub mod account;
pub mod admin;
pub mod announcement;
pub mod bank;
pub mod calendar;
pub mod directory;
pub mod fund;
pub mod instrument;
pub mod pnl;
pub mod quote;
pub mod risk;
pub mod session;
pub mod task;
pub mod user;

use kunlun_common::manager::model::Role;
use kunlun_common::manager::ops::{Page, Paging};
use kunlun_common::manager::{Call, ManagerError, ManagerErrorCode, Op, Reply};
use kunlun_common::position::FundScope;
use serde::Serialize;
use serde_json::Value;

use super::ManagerContext;
use crate::store::{Caller, Done, PrepareFn, State};

/// The session a request arrives on.
#[derive(Debug, Clone)]
pub struct SessionCtx {
    /// Session id.
    pub session_id: u64,
    /// Logged-in user.
    pub user_id: u64,
    /// Address of the manager-app (from the relay header).
    pub peer_ip: String,
    /// Manager-app version.
    pub client_version: Option<String>,
}

/// The logged-in user as the state shows it now.
#[derive(Debug, Clone)]
pub struct Principal {
    /// User id.
    pub user_id: u64,
    /// Username.
    pub username: String,
    /// Role.
    pub role: Role,
    /// Assigned funds (managers).
    pub funds: Vec<String>,
    /// Must change the password first.
    pub must_change_password: bool,
    /// The session.
    pub session: SessionCtx,
}

impl Principal {
    /// The principal of `sess`; E2205 when the user no longer exists or is disabled.
    pub fn of(state: &State, sess: &SessionCtx) -> Result<Self, ManagerError> {
        let Some(u) = state
            .user(sess.user_id)
            .filter(|u| u.status == kunlun_common::manager::model::UserStatus::Active)
        else {
            return Err(ManagerError::from_code(
                2205,
                "the session's user no longer exists or is disabled",
            ));
        };
        Ok(Self {
            user_id: u.id,
            username: u.username.clone(),
            role: u.role,
            funds: state.funds_of(u.id),
            must_change_password: u.must_change_password,
            session: sess.clone(),
        })
    }

    /// Whether the user is an admin.
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }

    /// E2300 unless the user is an admin.
    pub fn require_admin(&self, op: &str) -> Result<(), ManagerError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(denied(format!("{op} is for admins")))
        }
    }

    /// Whether the user reaches `fund`.
    pub fn allows(&self, fund: &str) -> bool {
        self.is_admin() || self.funds.iter().any(|b| b == fund)
    }

    /// E2300 unless the user reaches `fund`.
    pub fn require_fund(&self, fund: &str) -> Result<(), ManagerError> {
        if self.allows(fund) {
            Ok(())
        } else {
            Err(denied(format!("fund {fund} is not assigned to {}", self.username)))
        }
    }

    /// The funds the user reaches, for K12 queries.
    pub fn scope(&self) -> FundScope {
        if self.is_admin() {
            FundScope::All
        } else {
            FundScope::Only(self.funds.clone())
        }
    }

    /// The acting user of a write.
    pub fn caller(&self) -> Caller {
        Caller {
            user_id: Some(self.user_id),
            username: self.username.clone(),
            role: Some(self.role),
            peer_ip: Some(self.session.peer_ip.clone()),
            session_id: Some(self.session.session_id),
            client_version: self.session.client_version.clone(),
        }
    }
}

/// E2300.
pub fn denied(msg: impl Into<String>) -> ManagerError {
    ManagerError::new(ManagerErrorCode::PermissionDenied, msg)
}

/// E9002.
pub fn not_found(what: impl Into<String>) -> ManagerError {
    ManagerError::from_code(9002, format!("{} does not exist", what.into()))
}

/// E4103 unless `given` is the stored `version`.
pub fn check_version(what: &str, stored: u64, given: u64) -> Result<(), ManagerError> {
    if stored == given {
        Ok(())
    } else {
        Err(ManagerError::new(
            ManagerErrorCode::StaleVersion,
            format!("{what} is at version {stored}, the request is based on {given}"),
        ))
    }
}

/// E4005 with a reason code.
pub fn invalid(reason: &str, msg: impl Into<String>) -> ManagerError {
    ManagerError::from_code(4005, msg).with_reason(reason)
}

/// E4004 of an operation this kunlun-system does not serve.
pub fn not_available(op: &str) -> ManagerError {
    ManagerError::from_code(4004, format!("operation {op} is not served by this kunlun-system"))
        .with_reason("not_available")
}

/// A read result.
pub fn read<T: Serialize>(v: T) -> Result<Done, ManagerError> {
    serde_json::to_value(v)
        .map(|result| Done {
            result,
            replayed: false,
        })
        .map_err(|e| ManagerError::from_code(9000, format!("cannot encode the result: {e}")))
}

/// One page of `rows` (ascending by their key text) after `paging.cursor`.
pub fn page<T>(rows: impl Iterator<Item = (String, T)>, paging: &Paging) -> Page<T> {
    let limit = paging.effective_limit() as usize;
    let mut items = Vec::with_capacity(limit);
    let mut last: Option<String> = None;
    let mut has_more = false;
    for (key, row) in rows.filter(|(k, _)| paging.cursor.as_deref().is_none_or(|c| k.as_str() > c)) {
        if items.len() == limit {
            has_more = true;
            break;
        }
        last = Some(key);
        items.push(row);
    }
    Page {
        items,
        next_cursor: if has_more { last } else { None },
        has_more,
    }
}

/// Runs a write of `p` through the store.
pub async fn write(
    ctx: &ManagerContext,
    p: &Principal,
    request_id: Option<String>,
    op: &'static str,
    prepare: PrepareFn,
) -> Result<Done, ManagerError> {
    ctx.store.write(p.caller(), request_id, op, prepare).await
}

fn wants_change(op: &Op) -> bool {
    !matches!(
        op,
        Op::SessionInfo(_) | Op::SessionChangePassword(_) | Op::SessionLogout(_)
    )
}

/// Answers one call of session `sess`.
pub async fn execute(ctx: &ManagerContext, sess: &SessionCtx, call: Call) -> Reply<Value> {
    let rid = call.request_id.clone();
    let outcome = run(ctx, sess, call).await;
    match outcome {
        Ok(Done { result, replayed: true }) => Reply::replayed(result),
        Ok(Done {
            result,
            replayed: false,
        }) => Reply::ok(result),
        Err(mut e) => {
            if e.request_id.is_none() {
                e.request_id = rid;
            }
            Reply::err(e)
        }
    }
}

async fn run(ctx: &ManagerContext, sess: &SessionCtx, call: Call) -> Result<Done, ManagerError> {
    let p = {
        let state = ctx.store.read();
        Principal::of(&state, sess)?
    };
    if p.must_change_password && wants_change(&call.op) {
        return Err(super::auth::change_required());
    }
    let rid = call.request_id;
    match call.op {
        Op::SessionInfo(_) => session::info(ctx, &p),
        Op::SessionChangePassword(x) => session::change_password(ctx, &p, rid, x).await,
        Op::SessionLogout(_) => session::logout(ctx, &p),
        Op::FundList(x) => fund::list(ctx, &p, &x),
        Op::FundGet(x) => fund::get(ctx, &p, &x.code),
        Op::FundCreate(x) => fund::create(ctx, &p, rid, x).await,
        Op::FundUpdate(x) => fund::update(ctx, &p, rid, x).await,
        Op::UserList(x) => user::list(ctx, &p, &x),
        Op::UserGet(x) => user::get(ctx, &p, x.user_id),
        Op::UserCreate(x) => user::create(ctx, &p, rid, x).await,
        Op::UserUpdate(x) => user::update(ctx, &p, rid, x).await,
        Op::UserResetPassword(x) => user::reset_password(ctx, &p, rid, x).await,
        Op::UserAssignFund(x) => user::assign(ctx, &p, rid, x, true).await,
        Op::UserUnassignFund(x) => user::assign(ctx, &p, rid, x, false).await,
        Op::AccountList(x) => account::list(ctx, &p, &x),
        Op::AccountGet(x) => account::get(ctx, &p, &x.full_account),
        Op::AccountCreate(x) => account::create(ctx, &p, rid, x).await,
        Op::AccountUpdate(x) => account::update(ctx, &p, rid, x).await,
        Op::AccountResetPassword(x) => account::reset_password(ctx, &p, rid, x).await,
        Op::AccountClose(x) => account::close(ctx, &p, rid, x).await,
        Op::StoreStatus(_) => admin::store_status(ctx, &p),
        Op::StoreUnblock(x) => admin::store_unblock(ctx, &p, rid, x).await,
        Op::AuditList(x) => admin::audit_list(ctx, &p, &x).await,
        Op::DirectoryStatus(_) => directory::status(ctx, &p),
        Op::DirectoryPublish(x) => directory::publish(ctx, &p, rid, x).await,
        Op::DirectoryHistory(x) => directory::history(ctx, &p, &x).await,
        Op::AccountEmergencySuspend(x) => account::emergency_suspend(ctx, &p, rid, x).await,
        Op::BankGet(x) => bank::get(ctx, &p, &x),
        Op::BankAdjust(x) => bank::adjust(ctx, &p, rid, x).await,
        Op::BankReverse(x) => bank::reverse(ctx, &p, rid, x).await,
        Op::TransferAllocate(x) => bank::allocate(ctx, &p, rid, x).await,
        Op::TransferRecall(x) => bank::recall(ctx, &p, rid, x).await,
        Op::TransferCancel(x) => bank::cancel(ctx, &p, rid, x).await,
        Op::TransferList(x) => bank::list(ctx, &p, &x),
        Op::LedgerList(x) => bank::ledger_list(ctx, &p, &x).await,
        Op::LedgerGet(x) => bank::ledger_get(ctx, &p, &x).await,
        Op::PnlFund(x) => pnl::fund(ctx, &p, &x).await,
        Op::PnlAccounts(x) => pnl::accounts(ctx, &p, &x).await,
        Op::PnlAccountDetail(x) => pnl::account_detail(ctx, &p, &x).await,
        Op::PnlFundBoard(x) => pnl::fund_board(ctx, &p, &x).await,
        Op::PnlFundDays(x) => pnl::fund_days(ctx, &p, &x).await,
        Op::PnlAccountDays(x) => pnl::account_days(ctx, &p, &x).await,
        Op::CalendarStatus(_) => calendar::status(ctx, &p).await,
        Op::RiskList(x) => risk::list(ctx, &p, &x).await,
        Op::RiskGet(x) => risk::get(ctx, &p, &x.full_account).await,
        Op::RiskSetLimit(x) => risk::set_limit(ctx, &p, rid, x).await,
        Op::RiskSetLevels(x) => risk::set_levels(ctx, &p, rid, x).await,
        Op::RiskReset(x) => risk::reset(ctx, &p, rid, x).await,
        Op::RiskHistory(x) => risk::history(ctx, &p, &x).await,
        Op::TaskList(x) => task::list(ctx, &p, &x),
        Op::TaskGet(x) => task::get(ctx, &p, &x).await,
        Op::TaskCreate(x) => task::create(ctx, &p, rid, x).await,
        Op::TaskUpdate(x) => task::update(ctx, &p, rid, x).await,
        Op::TaskRemove(x) => task::remove(ctx, &p, rid, x).await,
        Op::TaskHistory(x) => task::history(ctx, &p, &x).await,
        Op::InstrumentDays(x) => instrument::days(ctx, &p, &x).await,
        Op::InstrumentList(x) => instrument::list(ctx, &p, &x).await,
        Op::QuoteFetchStatus(x) => quote::fetch_status(ctx, &p, &x).await,
        Op::AnnouncementList(x) => announcement::list(ctx, &p, &x),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_follow_the_cursor() {
        let rows = || (1..=5).map(|i| (format!("k{i}"), i));
        let first = page(
            rows(),
            &Paging {
                cursor: None,
                limit: Some(2),
            },
        );
        assert_eq!(
            (first.items.clone(), first.next_cursor.clone(), first.has_more),
            (vec![1, 2], Some("k2".to_string()), true)
        );
        let second = page(
            rows(),
            &Paging {
                cursor: first.next_cursor,
                limit: Some(2),
            },
        );
        assert_eq!(second.items, vec![3, 4]);
        let last = page(
            rows(),
            &Paging {
                cursor: Some("k4".into()),
                limit: Some(2),
            },
        );
        assert_eq!((last.items, last.next_cursor, last.has_more), (vec![5], None, false));
    }
}
