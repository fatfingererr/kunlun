//! `store.status`, `store.unblock` (admin) and `audit.list` (fund scope enforced).

use kunlun_common::data_query::system::{AuditPage, AuditQuery, SystemQueryResult};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::ops::{AuditList, Page, StoreUnblock};
use kunlun_common::manager::ManagerError;
use kunlun_common::position::FundScope;
use tracing::{info, warn};

use super::{invalid, read, write, Principal};
use crate::manager::ManagerContext;
use crate::store::{Audit, Done, LinkError, Prepared};

/// `store.status`: kunlun-system's mode and head, the write set in doubt, kunlun-data's status.
pub fn store_status(ctx: &ManagerContext, p: &Principal) -> Result<Done, ManagerError> {
    p.require_admin("store.status")?;
    read(ctx.store.status_view())
}

/// `store.unblock`: leaves `blocked` (the state is loaded again before writes resume), audited
/// once the store takes writes again; answers the store's status.
pub async fn store_unblock(
    ctx: &ManagerContext,
    p: &Principal,
    rid: Option<String>,
    x: StoreUnblock,
) -> Result<Done, ManagerError> {
    p.require_admin("store.unblock")?;
    let was = ctx.store.mode();
    ctx.store.unblock().await?;
    info!(
        "system.manager: store.unblock user={} was={:?} reason=\"{}\"",
        p.username, was.mode, x.reason
    );
    let reason = x.reason.clone();
    let done = write(
        ctx,
        p,
        rid,
        "store.unblock",
        Box::new(move |_, _| {
            let audit = Audit::new("store.unblock", "store").after(serde_json::json!({ "reason": reason }));
            Ok(Prepared::new(
                Vec::new(),
                audit,
                serde_json::json!({ "reason": x.reason }),
            ))
        }),
    )
    .await?;
    let mut answer = read(ctx.store.status_view())?;
    answer.replayed = done.replayed;
    Ok(answer)
}

/// `audit.list`: K12 `system_audit` within the user's funds (rows without a fund are for
/// admins only).
pub async fn audit_list(ctx: &ManagerContext, p: &Principal, x: &AuditList) -> Result<Done, ManagerError> {
    let funds = match &x.fund {
        Some(b) => {
            p.require_fund(b)?;
            FundScope::Only(vec![b.clone()])
        }
        None => p.scope(),
    };
    let cursor = match x.paging.cursor.as_deref() {
        Some(c) => Some(
            c.parse::<u64>()
                .map_err(|_| invalid("cursor", format!("cursor {c:?} is not an audit_seq")))?,
        ),
        None => None,
    };
    let link = ctx.store.link();
    let q = AuditQuery {
        request_id: link.query_id(),
        funds,
        actor: x.actor,
        op: x.op.clone(),
        from_us: x.from_us,
        to_us: x.to_us,
        cursor,
        limit: x.paging.effective_limit(),
    };
    let answer: Result<AuditPage, LinkError> = link.query(&DataQuery::SystemAudit(q)).await;
    let page = match answer {
        Ok(page) => page,
        Err(e) => {
            warn!("system.manager: audit.unavailable err=\"{e}\"");
            return Err(ctx.store.unavailable_error());
        }
    };
    match page.result {
        SystemQueryResult::Ok | SystemQueryResult::NotFound => {}
        SystemQueryResult::Invalid => return Err(invalid("query", page.detail)),
        SystemQueryResult::Unavailable => return Err(ctx.store.unavailable_error()),
    }
    read(Page {
        items: page.rows,
        next_cursor: page.next_cursor.map(|c| c.to_string()),
        has_more: page.has_more,
    })
}
