//! `fund.list`, `fund.get`, `fund.create` (the wizard: the fund, its first manager and
//! its initial bank in one write set), `fund.update`.
//!
//! Every item of an initial bank is a `fund` transaction of the new fund's bank; the items
//! are numbered from 1 and their transactions carry the call's `request_id` followed by `#n`
//! (cut to 36 characters), since a transaction's `request_id` is unique per actor.

use kunlun_common::manager::model::{FundStatus, FundView, Role, UserRef, UserStatus};
use kunlun_common::manager::ops::{FirstManager, FundCreate, FundCreated, FundList, FundUpdate};
use kunlun_common::manager::{ManagerError, ManagerErrorCode, Secret};

use super::{check_version, denied, invalid, not_found, page, read, write, Principal};
use crate::ledger::{ops as ledger_ops, LedgerSettings, Post};
use crate::manager::auth::temp_password;
use crate::manager::ManagerContext;
use crate::store::model::{Assignment, Fund, User};
use crate::store::{Audit, Caller, Change, Done, Notice, PrepareFn, Prepared};

/// The `request_id` of item `n` of a call's initial bank.
pub fn item_request_id(rid: &str, n: usize) -> String {
    let suffix = format!("#{n}");
    let keep = 36usize.saturating_sub(suffix.len());
    format!("{}{suffix}", rid.chars().take(keep).collect::<String>())
}

/// `fund.list`: every fund for an admin, the assigned ones for a manager.
pub fn list(ctx: &ManagerContext, p: &Principal, x: &FundList) -> Result<Done, ManagerError> {
    let state = ctx.store.read();
    let rows = state
        .funds()
        .filter(|b| p.allows(&b.code))
        .filter(|b| x.status.is_none_or(|s| s == b.status))
        .map(|b| (b.code.clone(), state.fund_view(b)));
    read(page(rows, &x.paging))
}

/// `fund.get`.
pub fn get(ctx: &ManagerContext, p: &Principal, code: &str) -> Result<Done, ManagerError> {
    p.require_fund(code)?;
    let state = ctx.store.read();
    let b = state.fund(code).ok_or_else(|| not_found(format!("fund {code}")))?;
    read(state.fund_view(b))
}

/// `fund.create` (admin): the fund, its first manager (a new one or an existing manager),
/// the assignment and the initial bank in one write set.
pub async fn create(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: FundCreate,
) -> Result<Done, ManagerError> {
    p.require_admin("fund.create")?;
    let mut temp: Option<Secret> = None;
    let new_hash = match &x.first_manager {
        Some(FirstManager::New { password, .. }) => {
            let pw = match password {
                Some(pw) => pw.clone(),
                None => temp.insert(temp_password()).clone(),
            };
            Some(ctx.passwords.hash(&pw).await?)
        }
        _ => None,
    };
    let prepare = create_prepare(
        p.caller(),
        rid.clone().unwrap_or_default(),
        ctx.ledger.clone(),
        x,
        new_hash,
        temp,
    );
    write(ctx, p, rid, "fund.create", prepare).await
}

/// The write of `fund.create` by `caller` (`key` = the call's `request_id`); `new_hash` is the
/// password hash of a new first manager, `temp` its one-time password.
pub fn create_prepare(
    caller: Caller,
    key: String,
    settings: LedgerSettings,
    x: FundCreate,
    new_hash: Option<String>,
    temp: Option<Secret>,
) -> PrepareFn {
    let actor = caller.user_id.unwrap_or(0);
    Box::new(move |state, w| {
        if state.fund(&x.code).is_some() {
            return Err(ManagerError::new(
                ManagerErrorCode::FundExists,
                format!("fund {} already exists", x.code),
            ));
        }
        let now = w.now_us;
        let fund = Fund {
            code: x.code.clone(),
            name: x.name.clone(),
            status: FundStatus::Active,
            next_account_seq: 1,
            risk_defaults: None,
            created_us: now,
            created_by: Some(actor),
            updated_us: now,
            version: 1,
        };
        let mut changes = vec![Change::Fund(fund.clone())];
        let manager = match x.first_manager {
            None => None,
            Some(FirstManager::New {
                username, display_name, ..
            }) => {
                if state.user_by_name(&username).is_some() {
                    return Err(ManagerError::new(
                        ManagerErrorCode::UserExists,
                        format!("username {username} already exists"),
                    ));
                }
                let u = User {
                    id: state.next_user_id(),
                    username,
                    display_name,
                    role: Role::Manager,
                    status: UserStatus::Active,
                    password_hash: new_hash.unwrap_or_default(),
                    must_change_password: true,
                    failed_logins: 0,
                    locked_until_us: None,
                    created_us: now,
                    created_by: Some(actor),
                    updated_us: now,
                    last_login_us: None,
                    version: 1,
                };
                changes.push(Change::User(u.clone()));
                Some(u)
            }
            Some(FirstManager::Existing { user_id }) => {
                let u = state
                    .user(user_id)
                    .ok_or_else(|| not_found(format!("user {user_id}")))?;
                if u.role != Role::Manager {
                    return Err(invalid(
                        "not_a_manager",
                        format!("user {user_id} is not a manager; admins see every fund"),
                    ));
                }
                let mut u = u.clone();
                u.version += 1;
                u.updated_us = now;
                changes.push(Change::User(u.clone()));
                Some(u)
            }
        };
        let mut managers = Vec::new();
        let manager_view = manager.as_ref().map(|u| {
            changes.push(Change::Assign(Assignment {
                user_id: u.id,
                fund_code: fund.code.clone(),
                granted_us: now,
                granted_by: Some(actor),
            }));
            managers.push(UserRef {
                id: u.id,
                username: u.username.clone(),
                display_name: u.display_name.clone(),
            });
            let mut v = state.user_view(u);
            v.funds.push(fund.code.clone());
            v.funds.sort();
            v
        });
        let view = FundView {
            code: fund.code.clone(),
            name: fund.name.clone(),
            status: fund.status,
            next_account_seq: fund.next_account_seq,
            account_count: 0,
            managers,
            risk_defaults: None,
            created_us: now,
            created_by: Some(actor),
            updated_us: now,
            version: 1,
        };
        let mut funding = Vec::new();
        let mut notices = Vec::new();
        let mut inserts = kunlun_common::system_store::TableRows::new();
        if !x.initial_bank.is_empty() {
            let origin = settings.origin_day(now);
            let mut post = Post::new(state.ledger(), w);
            let mut uids = Vec::new();
            for (i, item) in x.initial_bank.iter().enumerate() {
                let qty = item.amount_minor.or(item.qty).unwrap_or(0);
                let reason = format!("initial bank of fund {}", fund.code);
                uids.push(ledger_ops::fund(
                    &mut post,
                    &caller,
                    item_request_id(&key, i + 1),
                    &fund.code,
                    &item.asset,
                    qty,
                    item.cost.as_ref(),
                    origin,
                    &reason,
                )?);
            }
            let posted = post.finish()?;
            funding = uids
                .iter()
                .filter_map(|u| posted.delta.txns.iter().find(|t| t.row.txn_uid == *u))
                .map(|t| t.view())
                .collect();
            notices = posted.events.into_iter().map(Notice::Transfer).collect();
            inserts = posted.inserts;
            changes.push(Change::Ledger(Box::new(posted.delta)));
        }
        let audit = Audit::new("fund.create", format!("fund:{}", fund.code))
            .fund(&fund.code)
            .after(serde_json::json!({ "fund": view, "manager": manager_view, "funding": funding }));
        let result = FundCreated {
            fund: view,
            manager: manager_view,
            temp_password: temp,
            funding,
        };
        let mut prepared = Prepared::new(changes, audit, result);
        prepared.inserts = inserts;
        prepared.notices = notices;
        Ok(prepared)
    })
}

/// `fund.update`: an admin changes the name and the status of any fund; a manager changes the
/// name of a fund assigned to it (the status stays with the admins, E2300). Closing a fund
/// removes its tasks in the same write set: one revision per task (`op = system`, reason
/// `fund_closed`).
pub async fn update(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: FundUpdate,
) -> Result<Done, ManagerError> {
    if !p.is_admin() {
        p.require_fund(&x.code)?;
        if x.status.is_some() {
            return Err(denied("fund.update: the status of a fund is for admins"));
        }
    }
    write(
        ctx,
        p,
        rid,
        "fund.update",
        Box::new(move |state, w| {
            let b = state
                .fund(&x.code)
                .ok_or_else(|| not_found(format!("fund {}", x.code)))?;
            check_version(&format!("fund {}", x.code), b.version, x.version)?;
            let before = state.fund_view(b);
            let mut next = b.clone();
            if let Some(n) = &x.name {
                next.name = n.clone();
            }
            if let Some(s) = x.status {
                next.status = s;
            }
            if next == *b {
                return Ok(Prepared::unchanged(before));
            }
            next.version += 1;
            next.updated_us = w.now_us;
            let mut after = before.clone();
            after.name = next.name.clone();
            after.status = next.status;
            after.version = next.version;
            after.updated_us = next.updated_us;
            let audit = Audit::new("fund.update", format!("fund:{}", next.code))
                .fund(&next.code)
                .before(&before)
                .after(&after);
            let closing = next.status == FundStatus::Closed && b.status != FundStatus::Closed;
            let removals = if closing {
                crate::tasks::book::removals(state, crate::tasks::book::Removal::Fund(&next.code), w.now_us)
            } else {
                Default::default()
            };
            let mut changes = vec![Change::Fund(next)];
            changes.extend(removals.changes.iter().cloned());
            let mut prepared = Prepared::new(changes, audit, after);
            removals.add_rows(&mut prepared.inserts);
            prepared.notices.extend(removals.notices);
            Ok(prepared)
        }),
    )
    .await
}
