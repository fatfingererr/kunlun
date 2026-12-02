//! `user.*` (admin only): managers and admins, their passwords and fund assignments.

use kunlun_common::manager::model::{Role, UserStatus};
use kunlun_common::manager::ops::{
    PasswordReset, UserCreate, UserCreated, UserFund, UserList, UserResetPassword, UserUpdate,
};
use kunlun_common::manager::{ManagerError, ManagerErrorCode, Secret};

use super::session::user_view;
use super::{check_version, invalid, not_found, page, read, write, Principal};
use crate::manager::auth::temp_password;
use crate::manager::ManagerContext;
use crate::store::model::{Assignment, User};
use crate::store::{Audit, Change, Done, Prepared};

/// `user.list`.
pub fn list(ctx: &ManagerContext, p: &Principal, x: &UserList) -> Result<Done, ManagerError> {
    p.require_admin("user.list")?;
    let state = ctx.store.read();
    let rows = state
        .users()
        .filter(|u| x.role.is_none_or(|r| r == u.role))
        .filter(|u| x.status.is_none_or(|s| s == u.status))
        .filter(|u| x.fund.as_deref().is_none_or(|b| state.is_assigned(u.id, b)))
        .map(|u| (format!("{:020}", u.id), user_view(ctx, &state, u)));
    read(page(rows, &x.paging))
}

/// `user.get`.
pub fn get(ctx: &ManagerContext, p: &Principal, id: u64) -> Result<Done, ManagerError> {
    p.require_admin("user.get")?;
    let state = ctx.store.read();
    let u = state.user(id).ok_or_else(|| not_found(format!("user {id}")))?;
    read(user_view(ctx, &state, u))
}

/// The password a manager typed, or a fresh one-time password.
pub fn chosen_or_temp(given: Option<Secret>) -> (Secret, Option<Secret>) {
    match given {
        Some(pw) => (pw, None),
        None => {
            let t = temp_password();
            (t.clone(), Some(t))
        }
    }
}

/// `user.create`: a manager (with funds) or an admin; the user changes the password at the
/// first login.
pub async fn create(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: UserCreate,
) -> Result<Done, ManagerError> {
    p.require_admin("user.create")?;
    let (pw, temp) = chosen_or_temp(x.password.clone());
    let hash = ctx.passwords.hash(&pw).await?;
    let actor = p.user_id;
    write(
        ctx,
        p,
        rid,
        "user.create",
        Box::new(move |state, w| {
            if state.user_by_name(&x.username).is_some() {
                return Err(ManagerError::new(
                    ManagerErrorCode::UserExists,
                    format!("username {} already exists", x.username),
                ));
            }
            let mut funds = x.funds.clone();
            funds.sort();
            funds.dedup();
            if let Some(b) = funds.iter().find(|b| state.fund(b).is_none()) {
                return Err(not_found(format!("fund {b}")));
            }
            let now = w.now_us;
            let u = User {
                id: state.next_user_id(),
                username: x.username,
                display_name: x.display_name,
                role: x.role,
                status: UserStatus::Active,
                password_hash: hash,
                must_change_password: true,
                failed_logins: 0,
                locked_until_us: None,
                created_us: now,
                created_by: Some(actor),
                updated_us: now,
                last_login_us: None,
                version: 1,
            };
            let mut changes = vec![Change::User(u.clone())];
            for b in &funds {
                changes.push(Change::Assign(Assignment {
                    user_id: u.id,
                    fund_code: b.clone(),
                    granted_us: now,
                    granted_by: Some(actor),
                }));
            }
            let mut view = state.user_view(&u);
            view.funds = funds;
            let audit = Audit::new("user.create", format!("user:{}", u.id)).after(&view);
            Ok(Prepared::new(
                changes,
                audit,
                UserCreated {
                    user: view,
                    temp_password: temp,
                },
            ))
        }),
    )
    .await
}

/// `user.update`: display name and status; disabling a user closes its sessions. The last
/// active admin cannot be disabled.
pub async fn update(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: UserUpdate,
) -> Result<Done, ManagerError> {
    p.require_admin("user.update")?;
    write(
        ctx,
        p,
        rid,
        "user.update",
        Box::new(move |state, w| {
            let u = state
                .user(x.user_id)
                .ok_or_else(|| not_found(format!("user {}", x.user_id)))?;
            check_version(&format!("user {}", u.id), u.version, x.version)?;
            let before = state.user_view(u);
            let mut next = u.clone();
            if let Some(n) = &x.display_name {
                next.display_name = n.clone();
            }
            if let Some(s) = x.status {
                next.status = s;
            }
            if next == *u {
                return Ok(Prepared::unchanged(before));
            }
            let disabling = u.status == UserStatus::Active && next.status == UserStatus::Disabled;
            if disabling && u.role == Role::Admin && state.active_admins() <= 1 {
                return Err(invalid("last_admin", "the last active admin cannot be disabled"));
            }
            next.version += 1;
            next.updated_us = w.now_us;
            let after = state.user_view(&next);
            let audit = Audit::new("user.update", format!("user:{}", next.id))
                .before(&before)
                .after(&after);
            let prepared = Prepared::new(vec![Change::User(next)], audit, after);
            Ok(if disabling {
                prepared.revoking(x.user_id, "user_disabled")
            } else {
                prepared
            })
        }),
    )
    .await
}

/// `user.reset_password`: a typed or one-time password the user must change at the next
/// login; the user's sessions close and a lock on the username ends.
pub async fn reset_password(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: UserResetPassword,
) -> Result<Done, ManagerError> {
    p.require_admin("user.reset_password")?;
    let (pw, temp) = chosen_or_temp(x.password.clone());
    let hash = ctx.passwords.hash(&pw).await?;
    let id = x.user_id;
    let done = write(
        ctx,
        p,
        rid,
        "user.reset_password",
        Box::new(move |state, w| {
            let u = state.user(id).ok_or_else(|| not_found(format!("user {id}")))?;
            let mut next = u.clone();
            next.password_hash = hash;
            next.must_change_password = true;
            next.version += 1;
            next.updated_us = w.now_us;
            let audit = Audit::new("user.reset_password", format!("user:{id}"))
                .after(serde_json::json!({ "version": next.version, "must_change_password": true }));
            let result = PasswordReset {
                version: next.version,
                temp_password: temp,
            };
            Ok(Prepared::new(vec![Change::User(next)], audit, result).revoking(id, "password_reset"))
        }),
    )
    .await?;
    let name = ctx.store.read().user(id).map(|u| u.username.clone());
    if let Some(n) = name {
        ctx.guard.clear(&n);
    }
    Ok(done)
}

/// `user.assign_fund` / `user.unassign_fund`: a manager's funds.
pub async fn assign(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: UserFund,
    on: bool,
) -> Result<Done, ManagerError> {
    let op = if on { "user.assign_fund" } else { "user.unassign_fund" };
    p.require_admin(op)?;
    let actor = p.user_id;
    write(
        ctx,
        p,
        rid,
        op,
        Box::new(move |state, w| {
            let u = state
                .user(x.user_id)
                .ok_or_else(|| not_found(format!("user {}", x.user_id)))?;
            if state.fund(&x.fund_code).is_none() {
                return Err(not_found(format!("fund {}", x.fund_code)));
            }
            if on && u.role != Role::Manager {
                return Err(invalid(
                    "not_a_manager",
                    format!("user {} is not a manager; admins see every fund", u.id),
                ));
            }
            let before = state.user_view(u);
            if state.is_assigned(u.id, &x.fund_code) == on {
                return Ok(Prepared::unchanged(before));
            }
            let mut next = u.clone();
            next.version += 1;
            next.updated_us = w.now_us;
            let change = if on {
                Change::Assign(Assignment {
                    user_id: u.id,
                    fund_code: x.fund_code.clone(),
                    granted_us: w.now_us,
                    granted_by: Some(actor),
                })
            } else {
                Change::Unassign {
                    user_id: u.id,
                    fund_code: x.fund_code.clone(),
                }
            };
            let mut after = state.user_view(&next);
            if on {
                after.funds.push(x.fund_code.clone());
                after.funds.sort();
            } else {
                after.funds.retain(|b| *b != x.fund_code);
            }
            let audit = Audit::new(op, format!("user:{}", u.id))
                .fund(&x.fund_code)
                .before(&before)
                .after(&after);
            Ok(Prepared::new(vec![Change::User(next), change], audit, after))
        }),
    )
    .await
}
