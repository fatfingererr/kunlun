//! `account.list`, `account.get`, `account.create`, `account.update` (name, markets, `active` ↔
//! `suspended`), `account.reset_password`, `account.close`.
//!
//! When the trading services see a change: a new account, a new name, markets widened and an
//! account back to `active` wait for the next full directory publication (an admin may publish
//! at once with `directory.publish`); a suspension, a closing, a password reset and markets
//! narrowed are published at once in a security publication ([`Notice::SecurityChange`]).
//!
//! Account numbers: the fund code plus the fund's next seven-digit number (`0000000` is
//! never assigned); the number only grows and skips numbers some account already holds, so a
//! number is never reused, closed accounts included. A fund past `9999999` answers E6101.
//!
//! An account closes only when no transfer of it is pending and nothing allocated to it is left
//! to take back: every asset with a non-zero net allocation (`account_funding`) must have been
//! taken back by a zeroing recall that took effect after its last allocation. Position decided
//! such a recall at the publication, taking everything it could give back, gains included; the
//! account cannot trade once closed (the closing is published at once). With
//! `[position_query] enabled`, kunlun-position is asked as well (K27, after the ledger check
//! passed): an account it still holds lots or cash of at least one minor unit for is refused
//! (E4005 `account_not_empty`), and while it does not answer the closing waits (E6102,
//! retriable, nothing written). A request for an account already closed, or one the ledger
//! check refuses, goes to the store without asking, so a repeated request gets its original
//! answer.
//!
//! Closing an account removes it from every task it is on, in the same write set: one revision
//! per task (`op = system`, reason `account_closed`).
//!
//! `account.emergency_suspend` (admin) suspends an active account at once: while kunlun-data
//! takes writes, as one write set with a security publication; while it is unavailable or a
//! write set is in doubt, through the emergency journal ([`crate::store::emergency`]), answered
//! `pending_persist: true` and written to kunlun-data once it is back.

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::manager::model::FundStatus;
use kunlun_common::manager::ops::{
    AccountClose, AccountCreate, AccountCreated, AccountList, AccountResetPassword, AccountUpdate, EmergencySuspend,
    PasswordReset,
};
use kunlun_common::manager::{ManagerError, ManagerErrorCode};

use super::user::chosen_or_temp;
use super::{check_version, invalid, not_available, not_found, page, read, write, Principal};
use crate::manager::ManagerContext;
use crate::store::model::Account;
use crate::store::{Audit, Change, Done, Notice, Prepared, State};

/// `account.list`: the accounts of the funds the user reaches, or of one of them.
pub fn list(ctx: &ManagerContext, p: &Principal, x: &AccountList) -> Result<Done, ManagerError> {
    if let Some(b) = &x.fund {
        p.require_fund(b)?;
    }
    let search = x.search.as_deref().map(str::to_ascii_lowercase);
    let state = ctx.store.read();
    let rows = state
        .accounts()
        .filter(|a| p.allows(&a.fund_code))
        .filter(|a| x.fund.as_deref().is_none_or(|b| a.fund_code == b))
        .filter(|a| x.status.is_none_or(|s| s == state.effective_account(a).status))
        .filter(|a| {
            search.as_deref().is_none_or(|s| {
                a.full_account.to_string().to_ascii_lowercase().starts_with(s) || a.name.to_lowercase().contains(s)
            })
        })
        .map(|a| (a.full_account.to_string(), state.account_view(a)));
    read(page(rows, &x.paging))
}

/// `account.get`.
pub fn get(ctx: &ManagerContext, p: &Principal, full: &FullAccount) -> Result<Done, ManagerError> {
    p.require_fund(full.fund_str())?;
    let state = ctx.store.read();
    let a = state
        .account(full)
        .ok_or_else(|| not_found(format!("account {full}")))?;
    read(state.account_view(a))
}

fn open_account<'a>(state: &'a State, full: &FullAccount) -> Result<&'a Account, ManagerError> {
    let a = state
        .account(full)
        .ok_or_else(|| not_found(format!("account {full}")))?;
    if a.status == AccountStatus::Closed {
        return Err(invalid("account_closed", format!("account {full} is closed")));
    }
    Ok(a)
}

/// `account.create`: the next number of the fund, a typed or one-time password; the account
/// reaches the trading services with the next publication.
pub async fn create(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: AccountCreate,
) -> Result<Done, ManagerError> {
    p.require_fund(&x.fund_code)?;
    let (pw, temp) = chosen_or_temp(x.password.clone());
    let hash = ctx.passwords.hash(&pw).await?;
    let actor = p.user_id;
    write(
        ctx,
        p,
        rid,
        "account.create",
        Box::new(move |state, w| {
            let b = state
                .fund(&x.fund_code)
                .ok_or_else(|| not_found(format!("fund {}", x.fund_code)))?;
            if b.status != FundStatus::Active {
                return Err(invalid("fund_closed", format!("fund {} is closed", b.code)));
            }
            let seq = state.next_account_seq(b).ok_or_else(|| {
                ManagerError::new(
                    ManagerErrorCode::AccountSeqExhausted,
                    format!("fund {} has no free seven-digit account number", b.code),
                )
            })?;
            let full = FullAccount::from_fund_number(&b.code, seq).map_err(|e| invalid("fund_code", e.to_string()))?;
            let mut markets = x.markets.clone();
            markets.sort();
            markets.dedup();
            let now = w.now_us;
            let account = Account {
                full_account: full,
                fund_code: b.code.clone(),
                seq,
                name: x.name.clone(),
                status: AccountStatus::Active,
                markets,
                password_hash: Some(hash),
                must_change_password: true,
                dma: None,
                risk: b.risk_defaults.clone(),
                created_us: now,
                created_by: Some(actor),
                updated_us: now,
                closed_us: None,
                version: 1,
            };
            let mut fund = b.clone();
            fund.next_account_seq = seq + 1;
            let view = state.account_view(&account);
            let audit = Audit::new("account.create", format!("account:{full}"))
                .fund(&b.code)
                .after(&view);
            Ok(Prepared::new(
                vec![Change::Fund(fund), Change::Account(account)],
                audit,
                AccountCreated {
                    account: view,
                    temp_password: temp,
                },
            ))
        }),
    )
    .await
}

/// `account.update`: name, markets, and `active` ↔ `suspended`.
pub async fn update(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: AccountUpdate,
) -> Result<Done, ManagerError> {
    p.require_fund(x.full_account.fund_str())?;
    write(
        ctx,
        p,
        rid,
        "account.update",
        Box::new(move |state, w| {
            let a = open_account(state, &x.full_account)?;
            check_version(&format!("account {}", a.full_account), a.version, x.version)?;
            let before = state.account_view(a);
            let mut next = a.clone();
            if let Some(n) = &x.name {
                next.name = n.clone();
            }
            if let Some(m) = &x.markets {
                let mut m = m.clone();
                m.sort();
                m.dedup();
                next.markets = m;
            }
            if let Some(s) = x.status {
                next.status = s;
            }
            if next == *a {
                return Ok(Prepared::unchanged(before));
            }
            next.version += 1;
            next.updated_us = w.now_us;
            let after = state.account_view(&next);
            let audit = Audit::new("account.update", format!("account:{}", next.full_account))
                .fund(&next.fund_code)
                .before(&before)
                .after(&after);
            let prepared = Prepared::new(vec![Change::Account(next.clone())], audit, after);
            Ok(if takes_effect_at_once(a, &next) {
                prepared.notifying(Notice::SecurityChange)
            } else {
                prepared
            })
        }),
    )
    .await
}

/// Whether the change from `before` to `after` must reach the trading services at once: the
/// account leaves `active`, or loses a market.
pub fn takes_effect_at_once(before: &Account, after: &Account) -> bool {
    let leaves_active = before.status == AccountStatus::Active && after.status != AccountStatus::Active;
    let narrowed = before.markets.iter().any(|m| !after.markets.contains(m));
    leaves_active || narrowed
}

/// `account.reset_password`: a typed or one-time password.
pub async fn reset_password(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: AccountResetPassword,
) -> Result<Done, ManagerError> {
    p.require_fund(x.full_account.fund_str())?;
    let (pw, temp) = chosen_or_temp(x.password.clone());
    let hash = ctx.passwords.hash(&pw).await?;
    write(
        ctx,
        p,
        rid,
        "account.reset_password",
        Box::new(move |state, w| {
            let a = open_account(state, &x.full_account)?;
            let mut next = a.clone();
            next.password_hash = Some(hash);
            next.must_change_password = true;
            next.version += 1;
            next.updated_us = w.now_us;
            let audit = Audit::new("account.reset_password", format!("account:{}", next.full_account))
                .fund(&next.fund_code)
                .after(serde_json::json!({ "version": next.version }));
            let result = PasswordReset {
                version: next.version,
                temp_password: temp,
            };
            Ok(Prepared::new(vec![Change::Account(next)], audit, result).notifying(Notice::SecurityChange))
        }),
    )
    .await
}

/// `account.emergency_suspend` (admin): active → suspended at once (see the module doc).
pub async fn emergency_suspend(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: EmergencySuspend,
) -> Result<Done, ManagerError> {
    p.require_admin("account.emergency_suspend")?;
    if ctx.directory.is_none() || !ctx.store.emergency_enabled() {
        return Err(not_available("account.emergency_suspend"));
    }
    ctx.store
        .emergency_suspend(p.caller(), rid, x.full_account, x.reason)
        .await
}

/// `account.close`: only an account with nothing allocated to it any more.
pub async fn close(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: AccountClose,
) -> Result<Done, ManagerError> {
    p.require_fund(x.full_account.fund_str())?;
    if let Some(link) = &ctx.position {
        let ask = {
            let state = ctx.store.read();
            state
                .account(&x.full_account)
                .is_some_and(|a| a.status != AccountStatus::Closed && a.version == x.version)
                && super::bank::close_refusal(&state, &x.full_account).is_none()
        };
        if ask {
            if let Some(why) = super::pnl::holdings(link, &x.full_account).await? {
                return Err(invalid("account_not_empty", why));
            }
        }
    }
    write(
        ctx,
        p,
        rid,
        "account.close",
        Box::new(move |state, w| {
            let a = open_account(state, &x.full_account)?;
            check_version(&format!("account {}", a.full_account), a.version, x.version)?;
            if let Some(why) = super::bank::close_refusal(state, &a.full_account) {
                return Err(invalid("account_not_empty", why));
            }
            let before = state.account_view(a);
            let mut next = a.clone();
            next.status = AccountStatus::Closed;
            next.closed_us = Some(w.now_us);
            next.version += 1;
            next.updated_us = w.now_us;
            let after = state.account_view(&next);
            let mut audit = Audit::new("account.close", format!("account:{}", next.full_account))
                .fund(&next.fund_code)
                .before(&before)
                .after(&after);
            if !x.reason.is_empty() {
                audit.after = Some(serde_json::json!({ "account": after, "reason": x.reason }));
            }
            let removals =
                crate::tasks::book::removals(state, crate::tasks::book::Removal::Account(next.full_account), w.now_us);
            let mut changes = vec![Change::Account(next)];
            changes.extend(removals.changes.iter().cloned());
            let mut prepared = Prepared::new(changes, audit, after).notifying(Notice::SecurityChange);
            removals.add_rows(&mut prepared.inserts);
            prepared.notices.extend(removals.notices);
            Ok(prepared)
        }),
    )
    .await
}
