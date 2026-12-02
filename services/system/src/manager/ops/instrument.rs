//! `instrument.days`, `instrument.list` (any user): the daily A-share instrument master that
//! kunlun-quote builds, read from kunlun-data over K12 (`cna_instrument_days`, `cna_instruments`,
//! [`kunlun_common::data_query::instrument`]).
//!
//! Both are read-only reference data: they name no fund, account or password, so admins and
//! managers read the same; nothing is cached, written or audited, and no fetch is started from here
//! (kunlun-quote's own administration interface does that).
//!
//! | kunlun-data's answer | Operation's answer |
//! |---|---|
//! | `ok` | `instrument.days`: [`InstrumentDaysView`]; `instrument.list`: [`InstrumentListView`] with prices as decimal strings |
//! | `not_found` (no ready day matches), `changed` (`rev` is not the day's revision any more) | `instrument.list` answers with that `result`, the day's head and no items; the manager-app starts again from the first page on `changed` |
//! | `unavailable` (no readable instrument store) | E4004 `not_available` with kunlun-data's reason |
//! | `invalid` | E4005 |
//! | no answer (link down, timeout, error reply, unreadable answer) | E6100 (retriable) |

use kunlun_common::data_query::instrument::{
    InstrumentDays as DaysAnswer, InstrumentDaysQuery, InstrumentsPage, InstrumentsResult,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::model::{InstrumentDaysView, InstrumentListView};
use kunlun_common::manager::ops::{InstrumentDays, InstrumentList};
use kunlun_common::manager::ManagerError;
use tracing::{debug, warn};

use super::{invalid, read, Principal};
use crate::manager::ManagerContext;
use crate::store::{Done, LinkError};

/// E4004 `not_available` of `op` while kunlun-data has no readable instrument store.
fn not_readable(op: &str, detail: &str) -> ManagerError {
    let why = if detail.is_empty() {
        "kunlun-data has no readable instrument master".to_string()
    } else {
        format!("kunlun-data has no readable instrument master: {detail}")
    };
    ManagerError::from_code(4004, format!("operation {op} is not served: {why}")).with_reason("not_available")
}

/// E6100 after a failed K12 request.
fn no_answer(ctx: &ManagerContext, op: &str, e: &LinkError) -> ManagerError {
    warn!("system.manager: {op}.unavailable err=\"{e}\"");
    ctx.store.unavailable_error()
}

/// `instrument.days`: the stored days of the master, newest first, with the newest day's state.
pub async fn days(ctx: &ManagerContext, _p: &Principal, _x: &InstrumentDays) -> Result<Done, ManagerError> {
    let link = ctx.store.link();
    let q = DataQuery::CnaInstrumentDays(InstrumentDaysQuery {
        request_id: link.query_id(),
    });
    let answer: DaysAnswer = link
        .query(&q)
        .await
        .map_err(|e| no_answer(ctx, "instrument.days", &e))?;
    match answer.result {
        InstrumentsResult::Ok => read(InstrumentDaysView::from(answer)),
        InstrumentsResult::Unavailable => Err(not_readable("instrument.days", &answer.detail)),
        other => Err(invalid(
            "query",
            format!("kunlun-data answered {}: {}", other.as_str(), answer.detail),
        )),
    }
}

/// `instrument.list`: one page of the rows of a day (the newest ready day without `trading_day`).
pub async fn list(ctx: &ManagerContext, _p: &Principal, x: &InstrumentList) -> Result<Done, ManagerError> {
    let link = ctx.store.link();
    let q = x.to_query(link.query_id());
    let page: InstrumentsPage = link
        .query(&DataQuery::CnaInstruments(q))
        .await
        .map_err(|e| no_answer(ctx, "instrument.list", &e))?;
    debug!(
        "system.manager: instrument.list day={} rev={} cursor={:?} result={} rows={} has_more={}",
        page.trading_day,
        page.rev,
        x.cursor,
        page.result.as_str(),
        page.rows.len(),
        page.has_more
    );
    match page.result {
        InstrumentsResult::Ok | InstrumentsResult::NotFound | InstrumentsResult::Changed => {
            read(InstrumentListView::from(&page))
        }
        InstrumentsResult::Unavailable => Err(not_readable("instrument.list", &page.detail)),
        InstrumentsResult::Invalid | InstrumentsResult::RateLimited => Err(invalid(
            "query",
            format!("kunlun-data answered {}: {}", page.result.as_str(), page.detail),
        )),
    }
}
