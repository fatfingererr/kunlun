//! `session.info`, `session.change_password`, `session.logout`.

use kunlun_common::manager::model::UserView;
use kunlun_common::manager::ops::{ChangePassword, Empty};
use kunlun_common::manager::{ManagerError, ManagerErrorCode, SessionInfo, MANAGER_PROTOCOL_VERSION};

use super::{not_found, read, write, Principal};
use crate::manager::ManagerContext;
use crate::store::actor::now_us;
use crate::store::model::User;
use crate::store::{Audit, Change, Done, Prepared, State};

/// The view of `u` with the login facts kept in memory (last login, lock).
pub fn user_view(ctx: &ManagerContext, state: &State, u: &User) -> UserView {
    let now = now_us();
    let mut v = state.user_view(u);
    v.last_login_us = ctx.guard.last_login(u.id).or(v.last_login_us);
    v.locked_until_us = ctx
        .guard
        .locked_until(&u.username, now)
        .or(v.locked_until_us.filter(|t| *t > now));
    v
}

/// The session of `p`.
pub fn session_info(ctx: &ManagerContext, p: &Principal) -> Result<SessionInfo, ManagerError> {
    let state = ctx.store.read();
    let u = state
        .user(p.user_id)
        .ok_or_else(|| not_found(format!("user {}", p.user_id)))?;
    Ok(SessionInfo {
        session_id: p.session.session_id,
        user: user_view(ctx, &state, u),
        server_time_us: now_us(),
        store_mode: ctx.store.mode().mode,
        protocol_version: MANAGER_PROTOCOL_VERSION,
    })
}

/// `session.info`.
pub fn info(ctx: &ManagerContext, p: &Principal) -> Result<Done, ManagerError> {
    read(session_info(ctx, p)?)
}

/// `session.change_password`: the current password, then the new one (password policy, checked
/// when the call was decoded).
pub async fn change_password(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: ChangePassword,
) -> Result<Done, ManagerError> {
    let current = ctx.store.read().user(p.user_id).map(|u| u.password_hash.clone());
    let Some(current) = current else {
        return Err(not_found(format!("user {}", p.user_id)));
    };
    if !ctx.passwords.verify(Some(current.clone()), &x.old_password).await {
        return Err(ManagerError::from_code(2200, "the current password is wrong").with_reason("invalid_credentials"));
    }
    if x.old_password == x.new_password {
        return Err(ManagerError::new(
            ManagerErrorCode::PasswordPolicy,
            "the new password must differ from the current one",
        ));
    }
    let hash = ctx.passwords.hash(&x.new_password).await?;
    let id = p.user_id;
    let done = write(
        ctx,
        p,
        rid,
        "session.change_password",
        Box::new(move |state, w| {
            let u = state.user(id).ok_or_else(|| not_found(format!("user {id}")))?;
            if u.password_hash != current {
                return Err(ManagerError::new(
                    ManagerErrorCode::StaleVersion,
                    "the password changed meanwhile",
                ));
            }
            let mut next = u.clone();
            next.password_hash = hash;
            next.must_change_password = false;
            next.version += 1;
            next.updated_us = w.now_us;
            let audit = Audit::new("session.change_password", format!("user:{id}"))
                .after(serde_json::json!({ "version": next.version }));
            Ok(Prepared::new(vec![Change::User(next)], audit, Empty {}))
        }),
    )
    .await?;
    ctx.guard.clear(&p.username);
    Ok(done)
}

/// `session.logout`: the resume token ends; the connection closes after the answer.
pub fn logout(ctx: &ManagerContext, p: &Principal) -> Result<Done, ManagerError> {
    ctx.tokens.revoke(Some(p.session.session_id), None);
    read(Empty {})
}
