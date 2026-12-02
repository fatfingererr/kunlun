//! `risk.list`, `risk.get`, `risk.set_limit`, `risk.set_levels`, `risk.reset`, `risk.history`:
//! the risk settings of the accounts of the current risk day.
//!
//! Every operation is for an admin or a manager of the account's fund (E2300 otherwise). A write
//! names the settings `version` it is based on (E4103 otherwise), is checked with the market
//! rules of the risk crate over the day's baseline (E4005 shapes, E4105 levels, E5103 an amount
//! above the baseline cash; amounts are not checked while the baseline is pending), and stores,
//! as one write set, one `risk_setting_event` row per changed limit or symbol, the account's
//! `risk` projection with the next version, and its audit row ([`crate::risk::settings_prepare`]).
//! The change reaches the account service with the next `risk` publication (within
//! `[risk] publish_merge_ms`) and the sessions with `risk.changed`. A write that changes
//! nothing writes nothing and keeps the version.
//!
//! | Operation | Rule |
//! |---|---|
//! | `risk.set_limit` | the currency's limit becomes the input given |
//! | `risk.set_levels` | each row replaces the levels of its symbol; a side the row leaves out is the default |
//! | `risk.reset` | the named limits, the named symbols of `market` (or all of them), or everything back to the defaults; the funding adjustments stay |
//! | `risk.history` | `risk_setting_event` rows from kunlun-data (K12), newest first |
//!
//! Views carry the position service's figures (`used_est`, `qty_now`) when it answers; without
//! `[position_query] enabled`, or while it does not answer, they are `null`. Writes need
//! `[directory] enabled` (E4004 `not_available` otherwise).

use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::system::{RiskEventsPage, RiskEventsQuery, SystemQueryResult};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::ops::{Page, RiskHistory, RiskList, RiskReset, RiskSetLevels, RiskSetLimit};
use kunlun_common::manager::ManagerError;
use kunlun_common::position::FundScope;
use kunlun_common::risk::{LevelSetting, LimitSetting};
use tracing::{debug, warn};

use super::{invalid, not_available, not_found, page, read, write, Principal};
use crate::manager::ManagerContext;
use crate::risk::view::{read_position, risk_summary, risk_view, Ctx, PositionRead};
use crate::risk::{settings_day, settings_prepare, Risk, SettingsWrite, Target};
use crate::store::{Done, LinkError};

fn service<'a>(ctx: &'a ManagerContext, op: &str) -> Result<&'a Arc<Risk>, ManagerError> {
    ctx.risk.as_ref().ok_or_else(|| not_available(op))
}

fn writable<'a>(ctx: &'a ManagerContext, op: &str) -> Result<&'a Arc<Risk>, ManagerError> {
    let risk = service(ctx, op)?;
    if risk.directory().is_none() {
        return Err(not_available(op));
    }
    Ok(risk)
}

/// The position service's figures of `funds` (or one account); `None` when it is not read or
/// does not answer.
async fn position(
    risk: &Risk,
    funds: FundScope,
    account: Option<FullAccount>,
    positions: bool,
) -> Option<PositionRead> {
    let link = risk.position()?;
    match read_position(link, funds, account, positions).await {
        Ok(p) => Some(p),
        Err(e) => {
            debug!("system.manager: risk.position_unread err=\"{e}\"");
            None
        }
    }
}

fn view_of(
    ctx: &ManagerContext,
    risk: &Risk,
    full: &FullAccount,
    pos: Option<&PositionRead>,
) -> Result<Done, ManagerError> {
    let state = ctx.store.read();
    let a = state
        .account(full)
        .ok_or_else(|| not_found(format!("account {full}")))?;
    let day = settings_day(&state).ok_or_else(|| ManagerError::from_code(9000, "the risk day cannot be told"))?;
    read(risk_view(
        &Ctx {
            state: &state,
            validator: risk.validator(),
            day,
        },
        a,
        pos,
    ))
}

/// The view after a write, with the position service's figures; a repeated request keeps its
/// original answer.
async fn after_write(ctx: &ManagerContext, risk: &Risk, full: &FullAccount, done: Done) -> Result<Done, ManagerError> {
    if done.replayed {
        return Ok(done);
    }
    let pos = position(
        risk,
        FundScope::Only(vec![full.fund_str().to_string()]),
        Some(*full),
        true,
    )
    .await;
    view_of(ctx, risk, full, pos.as_ref())
}

/// `risk.list`: one row per account of the funds the user reaches (or one of them).
pub async fn list(ctx: &ManagerContext, p: &Principal, x: &RiskList) -> Result<Done, ManagerError> {
    let risk = service(ctx, "risk.list")?;
    let funds = match &x.fund {
        Some(b) => {
            p.require_fund(b)?;
            FundScope::Only(vec![b.clone()])
        }
        None => p.scope(),
    };
    let pos = position(risk, funds, None, false).await;
    let search = x.search.as_deref().map(str::to_ascii_lowercase);
    let state = ctx.store.read();
    let day = settings_day(&state).ok_or_else(|| ManagerError::from_code(9000, "the risk day cannot be told"))?;
    let cx = Ctx {
        state: &state,
        validator: risk.validator(),
        day,
    };
    let rows = state
        .accounts()
        .filter(|a| p.allows(&a.fund_code))
        .filter(|a| x.fund.as_deref().is_none_or(|b| a.fund_code == b))
        .filter(|a| x.market.is_none_or(|m| a.markets.contains(&m)))
        .filter(|a| {
            search.as_deref().is_none_or(|s| {
                a.full_account.to_string().to_ascii_lowercase().starts_with(s) || a.name.to_lowercase().contains(s)
            })
        })
        .map(|a| risk_summary(&cx, a, pos.as_ref()))
        .filter(|s| x.ccy.is_none_or(|c| s.pools.iter().any(|pool| pool.ccy == c)))
        .map(|s| (s.full_account.to_string(), s));
    read(page(rows, &x.paging))
}

/// `risk.get`.
pub async fn get(ctx: &ManagerContext, p: &Principal, full: &FullAccount) -> Result<Done, ManagerError> {
    p.require_fund(full.fund_str())?;
    let risk = service(ctx, "risk.get")?;
    if ctx.store.read().account(full).is_none() {
        return Err(not_found(format!("account {full}")));
    }
    let pos = position(
        risk,
        FundScope::Only(vec![full.fund_str().to_string()]),
        Some(*full),
        true,
    )
    .await;
    view_of(ctx, risk, full, pos.as_ref())
}

/// `risk.set_limit`.
pub async fn set_limit(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: RiskSetLimit,
) -> Result<Done, ManagerError> {
    const OP: &str = "risk.set_limit";
    p.require_fund(x.full_account.fund_str())?;
    let risk = writable(ctx, OP)?;
    let validator = risk.validator().clone();
    let caller = p.caller();
    let key = rid.clone();
    let full = x.full_account;
    let done = write(
        ctx,
        p,
        rid,
        OP,
        Box::new(move |state, w| {
            let sw = SettingsWrite {
                op: OP,
                full_account: x.full_account,
                version: Some(x.version),
                caller: &caller,
                request_id: key.as_deref(),
                reason: &x.reason,
            };
            settings_prepare(state, w, &validator, &sw, |next, basis, now| {
                validator
                    .check_limit(basis, x.ccy, x.input)
                    .map_err(|e| e.to_manager_error())?;
                if next.limit(x.ccy).is_some_and(|l| l.input == x.input) {
                    return Ok(Vec::new());
                }
                next.limits.retain(|l| l.ccy != x.ccy);
                next.limits.push(LimitSetting {
                    ccy: x.ccy,
                    input: x.input,
                    set_us: Some(now),
                });
                next.limits.sort_by_key(|l| l.ccy);
                Ok(vec![Target::Limit(x.ccy)])
            })
        }),
    )
    .await?;
    after_write(ctx, risk, &full, done).await
}

/// `risk.set_levels`.
pub async fn set_levels(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: RiskSetLevels,
) -> Result<Done, ManagerError> {
    const OP: &str = "risk.set_levels";
    p.require_fund(x.full_account.fund_str())?;
    let risk = writable(ctx, OP)?;
    let validator = risk.validator().clone();
    let caller = p.caller();
    let key = rid.clone();
    let full = x.full_account;
    let done = write(
        ctx,
        p,
        rid,
        OP,
        Box::new(move |state, w| {
            let sw = SettingsWrite {
                op: OP,
                full_account: x.full_account,
                version: Some(x.version),
                caller: &caller,
                request_id: key.as_deref(),
                reason: &x.reason,
            };
            settings_prepare(state, w, &validator, &sw, |next, basis, now| {
                validator
                    .check_levels(basis, x.market, &x.rows)
                    .map_err(|e| e.to_manager_error())?;
                let list = next.levels.entry(x.market).or_default();
                let mut targets = Vec::new();
                for r in &x.rows {
                    let new = LevelSetting {
                        symbol: r.symbol.clone(),
                        lower: r.lower,
                        upper: r.upper,
                        set_us: Some(now),
                    };
                    match list.iter_mut().find(|l| l.symbol == r.symbol) {
                        Some(l) if l.lower == r.lower && l.upper == r.upper => continue,
                        Some(l) => *l = new,
                        None => list.push(new),
                    }
                    targets.push(Target::Level(x.market, r.symbol.clone()));
                }
                list.sort_by(|a, b| a.symbol.cmp(&b.symbol));
                next.levels.retain(|_, l| !l.is_empty());
                Ok(targets)
            })
        }),
    )
    .await?;
    after_write(ctx, risk, &full, done).await
}

/// `risk.reset`.
pub async fn reset(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: RiskReset,
) -> Result<Done, ManagerError> {
    const OP: &str = "risk.reset";
    p.require_fund(x.full_account.fund_str())?;
    let risk = writable(ctx, OP)?;
    let validator = risk.validator().clone();
    let caller = p.caller();
    let key = rid.clone();
    let full = x.full_account;
    let done = write(
        ctx,
        p,
        rid,
        OP,
        Box::new(move |state, w| {
            let sw = SettingsWrite {
                op: OP,
                full_account: x.full_account,
                version: Some(x.version),
                caller: &caller,
                request_id: key.as_deref(),
                reason: &x.reason,
            };
            settings_prepare(state, w, &validator, &sw, |next, _basis, _now| {
                let mut targets = Vec::new();
                next.limits.retain(|l| {
                    let reset = x.all || x.limits.contains(&l.ccy);
                    if reset {
                        targets.push(Target::Limit(l.ccy));
                    }
                    !reset
                });
                for (m, list) in next.levels.iter_mut() {
                    list.retain(|l| {
                        let reset =
                            x.all || (x.market == Some(*m) && (x.symbols.is_empty() || x.symbols.contains(&l.symbol)));
                        if reset {
                            targets.push(Target::Level(*m, l.symbol.clone()));
                        }
                        !reset
                    });
                }
                next.levels.retain(|_, l| !l.is_empty());
                Ok(targets)
            })
        }),
    )
    .await?;
    after_write(ctx, risk, &full, done).await
}

/// `risk.history`: K12 `system_risk_events` within the user's funds, newest first, with the
/// acting users' names.
pub async fn history(ctx: &ManagerContext, p: &Principal, x: &RiskHistory) -> Result<Done, ManagerError> {
    let funds = match &x.fund {
        Some(b) => {
            p.require_fund(b)?;
            FundScope::Only(vec![b.clone()])
        }
        None => p.scope(),
    };
    if let Some(a) = &x.full_account {
        p.require_fund(a.fund_str())?;
        if x.fund.as_deref().is_some_and(|b| b != a.fund_str()) {
            return read(Page::<()> {
                items: Vec::new(),
                next_cursor: None,
                has_more: false,
            });
        }
    }
    let cursor = match x.paging.cursor.as_deref() {
        Some(c) => Some(
            c.parse::<u64>()
                .map_err(|_| invalid("cursor", format!("cursor {c:?} is not an event_id")))?,
        ),
        None => None,
    };
    let link = ctx.store.link();
    let q = RiskEventsQuery {
        request_id: link.query_id(),
        funds,
        account: x.full_account,
        ccy: x.ccy,
        market: x.market,
        symbol: x.symbol.clone(),
        from_us: x.from_us,
        to_us: x.to_us,
        cursor,
        limit: x.paging.effective_limit(),
    };
    let answer: Result<RiskEventsPage, LinkError> = link.query(&DataQuery::SystemRiskEvents(q)).await;
    let page = match answer {
        Ok(page) => page,
        Err(e) => {
            warn!("system.manager: risk.history.unavailable err=\"{e}\"");
            return Err(ctx.store.unavailable_error());
        }
    };
    match page.result {
        SystemQueryResult::Ok | SystemQueryResult::NotFound => {}
        SystemQueryResult::Invalid => return Err(invalid("query", page.detail)),
        SystemQueryResult::Unavailable => return Err(ctx.store.unavailable_error()),
    }
    let mut items = page.rows;
    {
        let state = ctx.store.read();
        for r in &mut items {
            r.actor_username = r
                .actor_user_id
                .and_then(|id| state.user(id))
                .map(|u| u.username.clone());
        }
    }
    read(Page {
        items,
        next_cursor: page.next_cursor.map(|c| c.to_string()),
        has_more: page.has_more,
    })
}
