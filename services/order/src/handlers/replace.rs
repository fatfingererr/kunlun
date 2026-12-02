//! Replace request: follow the same preliminary steps as cancel (see [`super::cancel`]), then submit to the engine.
//!
//! Wire format permits either a price or quantity change. The engine checks replace support,
//! new price tick size, and new quantity against market parameters. The initial A-share version
//! does not support replacement; the engine returns 35=9 (434=2, 102=99, 58=`K5008 replace_not_supported`).

use kunlun_common::engine::CxlRejResponseTo;
use kunlun_common::wire::order::{OrderReplace, OrderRequest};
use tracing::error;

use super::cancel::{engine_down_reject, prepare_amend, AmendRequest, AmendStep};
use super::{IntakeContext, IntakeOutcome};

/// Handle a replace request.
pub async fn handle(ctx: &IntakeContext, r: OrderReplace) -> IntakeOutcome {
    let req = AmendRequest {
        request_id: r.order_id,
        orig_order_id: r.orig_order_id,
        full_account: r.full_account,
        client_order_id: r.client_order_id.clone(),
        orig_client_order_id: r.orig_client_order_id.clone(),
        response_to: CxlRejResponseTo::Replace,
        request: OrderRequest::Replace(r.clone()),
    };
    match prepare_amend(ctx, &req).await {
        AmendStep::Done(outcome) => outcome,
        AmendStep::Proceed(engine, market) => {
            if let Err(down) = engine.replace(r).await {
                error!("order.intake: engine.down oid={} err=\"{down}\"", req.request_id);
                engine_down_reject(ctx, &req, market).await;
            }
            IntakeOutcome::Accepted
        }
    }
}
