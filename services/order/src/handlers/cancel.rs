//! Cancel handling and preliminary steps shared by cancel and replace.
//!
//! Preliminary steps ([`prepare_amend`]):
//! 1. Find `orig_order_id` in the order index; if missing, return envelope Reject because the
//!    market is unknown and a 35=9 cannot be generated.
//! 2. Detect a resend by the request's own `order_id` and ignore duplicates.
//! 3. Find the engine for the original order's market; reject if disabled.
//! 4. Write the journal.
//! 5. If the original order is terminal or the account differs, emit 35=9 directly (too late or
//!    unknown order) without submitting to the engine.
//!
//! Then submit to the engine, which decides between a successful cancel (150=4) and 35=9.

use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::engine::{cxl_rej_reason, CxlRejResponseTo, EngineOutput, OrdStatus, TradingEngine};
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::wire::order::{OrderCancel, OrderRequest};
use tracing::{debug, error, info, warn};

use super::{IntakeContext, IntakeOutcome};
use crate::report::encode_fix::cancel_reject;

/// Fields shared by cancel and replace requests.
pub(crate) struct AmendRequest {
    pub request_id: u64,
    pub orig_order_id: u64,
    pub full_account: FullAccount,
    pub client_order_id: String,
    pub orig_client_order_id: String,
    pub response_to: CxlRejResponseTo,
    pub request: OrderRequest,
}

/// Result of preliminary steps.
pub(crate) enum AmendStep {
    /// Submit to the engine.
    Proceed(Arc<dyn TradingEngine>, Market),
    /// Already handled.
    Done(IntakeOutcome),
}

pub(crate) async fn prepare_amend(ctx: &IntakeContext, req: &AmendRequest) -> AmendStep {
    let kind = match req.response_to {
        CxlRejResponseTo::Cancel => "cancel",
        CxlRejResponseTo::Replace => "replace",
    };
    let Some(orig) = ctx.index.get(req.orig_order_id) else {
        if ctx.index.contains(req.request_id) {
            return AmendStep::Done(IntakeOutcome::Duplicate);
        }
        warn!(
            "order.intake: {kind}.reject oid={} orig={} reason=\"orig order not found\"",
            req.request_id, req.orig_order_id
        );
        return AmendStep::Done(IntakeOutcome::Reject(format!(
            "{} orig_order_id={} not found",
            RejectCode::OrderNotFound.fix_text(),
            req.orig_order_id
        )));
    };
    let market = orig.market();
    if !ctx.index.try_mark_request(req.request_id, market) {
        debug!("order.intake: {kind}.duplicate oid={}", req.request_id);
        return AmendStep::Done(IntakeOutcome::Duplicate);
    }
    let engine = match ctx.router.engine(market) {
        Ok(e) => e,
        Err(e) => {
            ctx.index.unmark_request(req.request_id);
            warn!(
                "order.intake: {kind}.reject oid={} market={market} reason=\"{e}\"",
                req.request_id
            );
            return AmendStep::Done(IntakeOutcome::Reject(e.to_string()));
        }
    };
    if let Err(e) = ctx.journal.append_accepted(orig.venue, &req.request) {
        ctx.index.unmark_request(req.request_id);
        error!("order.intake: journal.write.failed oid={} err=\"{e}\"", req.request_id);
        return AmendStep::Done(IntakeOutcome::Reject(format!(
            "{} journal write failed",
            RejectCode::Internal.fix_text()
        )));
    }
    info!(
        "order.intake: {kind}.accepted oid={} orig={} market={market}",
        req.request_id, req.orig_order_id
    );

    let shell_reject = if orig.full_account != req.full_account {
        Some((
            OrdStatus::Rejected,
            cxl_rej_reason::UNKNOWN_ORDER,
            RejectCode::OrderNotFound.fix_text(),
        ))
    } else if orig.ord_status.is_terminal() {
        Some((
            orig.ord_status,
            cxl_rej_reason::TOO_LATE,
            RejectCode::OrderAlreadyClosed.fix_text(),
        ))
    } else {
        None
    };
    if let Some((status, reason, text)) = shell_reject {
        let cr = cancel_reject(
            req.orig_order_id,
            req.full_account,
            &req.client_order_id,
            &req.orig_client_order_id,
            market,
            status,
            req.response_to,
            reason,
            text,
            ctx.now_us(),
        );
        ctx.emit(EngineOutput::CancelReject(cr)).await;
        return AmendStep::Done(IntakeOutcome::Accepted);
    }
    AmendStep::Proceed(engine, market)
}

/// Emit 35=9 from order when the engine cannot accept the request.
pub(crate) async fn engine_down_reject(ctx: &IntakeContext, req: &AmendRequest, market: Market) {
    let status = ctx
        .index
        .get(req.orig_order_id)
        .map_or(OrdStatus::Rejected, |e| e.ord_status);
    let cr = cancel_reject(
        req.orig_order_id,
        req.full_account,
        &req.client_order_id,
        &req.orig_client_order_id,
        market,
        status,
        req.response_to,
        cxl_rej_reason::OTHER,
        format!("{} engine unavailable", RejectCode::DownstreamUnavailable.fix_text()),
        ctx.now_us(),
    );
    ctx.emit(EngineOutput::CancelReject(cr)).await;
}

/// Handle a cancel request.
pub async fn handle(ctx: &IntakeContext, c: OrderCancel) -> IntakeOutcome {
    let req = AmendRequest {
        request_id: c.order_id,
        orig_order_id: c.orig_order_id,
        full_account: c.full_account,
        client_order_id: c.client_order_id.clone(),
        orig_client_order_id: c.orig_client_order_id.clone(),
        response_to: CxlRejResponseTo::Cancel,
        request: OrderRequest::Cancel(c.clone()),
    };
    match prepare_amend(ctx, &req).await {
        AmendStep::Done(outcome) => outcome,
        AmendStep::Proceed(engine, market) => {
            if let Err(down) = engine.cancel(c).await {
                error!("order.intake: engine.down oid={} err=\"{down}\"", req.request_id);
                engine_down_reject(ctx, &req, market).await;
            }
            IntakeOutcome::Accepted
        }
    }
}
