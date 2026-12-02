//! `calendar.status` (any user): the status of kunlun-quote's A-share trading calendar, read over
//! K31 ([`crate::quote_link`]).
//!
//! The answer is kunlun-quote's [`kunlun_common::quote::admin::CalendarStatus`] as it came: the
//! years with their state and applied version, the versions waiting for an administrator, the
//! latest and the next crawl, the alerts, the emergency changes and the upcoming closures. It
//! names no fund, account or password, so admins and managers read the same. Nothing is cached,
//! written or audited; the calendar is changed on kunlun-quote's own administration interface.
//!
//! Without `[quote_admin] enabled` the operation answers E4004 (`not_available`); without an
//! answer from kunlun-quote, E6103 (`quote_unavailable`, retriable).

use kunlun_common::manager::ManagerError;

use super::{not_available, read, Principal};
use crate::manager::ManagerContext;
use crate::store::Done;

/// `calendar.status`.
pub async fn status(ctx: &ManagerContext, _p: &Principal) -> Result<Done, ManagerError> {
    let link = ctx.quote.as_ref().ok_or_else(|| not_available("calendar.status"))?;
    read(link.calendar_status().await.map_err(|e| link.error(&e))?)
}
