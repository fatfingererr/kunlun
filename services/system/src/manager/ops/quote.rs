//! `quote.fetch_status` (admin): how kunlun-quote fetches the bars of a market, read over K31
//! ([`crate::quote_link`]).
//!
//! The answer is kunlun-quote's [`kunlun_common::quote::admin::FetchStatus`] as it came: the
//! schedule settings, the capacity and load, the running and the finished rounds, the day's
//! counts, the sources, and every symbol with its tier and subscribers. The symbols tell which
//! instruments the funds hold or have orders in, across every fund, so only admins read it.
//! Nothing is cached, written or audited.
//!
//! Without `[quote_admin] enabled`, or from a kunlun-quote that does not know the query
//! (`unknown_kind`), the operation answers E4004 (`not_available`); without an answer from
//! kunlun-quote, E6103 (`quote_unavailable`, retriable).

use kunlun_common::manager::ops::QuoteFetchParams;
use kunlun_common::manager::ManagerError;
use kunlun_common::market::Market;

use super::{not_available, read, Principal};
use crate::manager::ManagerContext;
use crate::store::Done;

/// `quote.fetch_status`.
pub async fn fetch_status(ctx: &ManagerContext, p: &Principal, x: &QuoteFetchParams) -> Result<Done, ManagerError> {
    const OP: &str = "quote.fetch_status";
    p.require_admin(OP)?;
    let link = ctx.quote.as_ref().ok_or_else(|| not_available(OP))?;
    read(
        link.fetch_status(x.market.unwrap_or(Market::CnA))
            .await
            .map_err(|e| link.error(&e))?,
    )
}
