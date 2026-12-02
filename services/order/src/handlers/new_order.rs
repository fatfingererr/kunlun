//! New order: deduplicate, determine market, find engine, precheck, write journal, and submit to engine.
//!
//! - The journal's time of the record is the order's acceptance time; the engine receives it with
//!   the order ([`kunlun_common::engine::TradingEngine::submit_at`]) and gets the same value back
//!   on replay.
//! - Ignore a previously seen `order_id` as a resend.
//! - Unknown market, disabled engine, or journal write failure produces an envelope Reject.
//! - A failed precheck or engine admission still counts as accepted; order emits a 150=8 report through the report pipeline.

use kunlun_common::engine::{ord_rej_reason, EngineOutput};
use kunlun_common::error::RejectCode;
use kunlun_common::wire::order::{OrderNew, OrderRequest};
use tracing::{debug, error, info, warn};

use super::{IntakeContext, IntakeOutcome};
use crate::report::encode_fix::new_order_reject;

/// Handle a new order.
pub async fn handle(ctx: &IntakeContext, n: OrderNew) -> IntakeOutcome {
    if ctx.index.contains(n.order_id) {
        debug!("order.intake: new.duplicate oid={}", n.order_id);
        return IntakeOutcome::Duplicate;
    }
    let venue = match ctx.router.resolve_venue(&n) {
        Ok(v) => v,
        Err(e) => {
            warn!(
                "order.intake: new.reject oid={} sym={} reason=\"{e}\"",
                n.order_id, n.symbol
            );
            return IntakeOutcome::Reject(e.to_string());
        }
    };
    let engine = match ctx.router.engine(venue.market) {
        Ok(e) => e,
        Err(e) => {
            warn!(
                "order.intake: new.reject oid={} market={} reason=\"{e}\"",
                n.order_id, venue.market
            );
            return IntakeOutcome::Reject(e.to_string());
        }
    };
    let now_us = ctx.now_us();
    if !ctx.index.try_insert_new(&n, venue, now_us) {
        return IntakeOutcome::Duplicate;
    }
    let accepted_us = match ctx.journal.append_accepted(venue, &OrderRequest::New(n.clone())) {
        Ok(ts) => ts,
        Err(e) => {
            error!("order.intake: journal.write.failed oid={} err=\"{e}\"", n.order_id);
            ctx.index.remove(n.order_id);
            return IntakeOutcome::Reject(format!("{} journal write failed", RejectCode::Internal.fix_text()));
        }
    };
    info!(
        "order.intake: new.accepted oid={} fa={} sym={} market={} side={} qty={}",
        n.order_id,
        n.full_account,
        n.symbol,
        venue.market,
        n.side.as_fix(),
        n.qty
    );

    if let Err(rej) = engine.precheck(&n) {
        info!(
            "order.intake: new.precheck.reject oid={} code={} text=\"{}\"",
            n.order_id,
            rej.code.code(),
            rej.text
        );
        let er = new_order_reject(&n, venue, rej.code, rej.ord_rej_reason, &rej.text, now_us);
        ctx.emit(EngineOutput::Exec(er)).await;
        return IntakeOutcome::Accepted;
    }
    let order_id = n.order_id;
    let snapshot = n.clone();
    if let Err(down) = engine.submit_at(n, accepted_us).await {
        error!("order.intake: engine.down oid={order_id} err=\"{down}\"");
        let er = new_order_reject(
            &snapshot,
            venue,
            RejectCode::DownstreamUnavailable,
            ord_rej_reason::OTHER,
            "engine unavailable",
            ctx.now_us(),
        );
        ctx.emit(EngineOutput::Exec(er)).await;
    }
    IntakeOutcome::Accepted
}
