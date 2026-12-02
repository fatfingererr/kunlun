//! Startup phase two: open today's journal, replay it, and rebuild the order index.

use std::sync::Arc;

use anyhow::{Context, Result};
use kunlun_common::market::Market;
use kunlun_common::wire::order::OrderRequest;
use kunlun_sim_core::Clock;
use tracing::info;

use crate::config::OrderConfig;
use crate::journal::{Journal, MarketReplay, ReplayItem};
use crate::order_index::OrderIndex;

/// Journal, order index, and replay results.
pub struct SharedStores {
    /// journal
    pub journal: Arc<Journal>,
    /// Order index.
    pub index: Arc<OrderIndex>,
    /// Replay results by market, later loaded into engines and used to resend unacknowledged reports.
    pub replays: Vec<MarketReplay>,
}

/// Rebuild the order index from replay results.
pub fn rebuild_index(index: &OrderIndex, replays: &[MarketReplay]) {
    for replay in replays {
        for item in &replay.items {
            match item {
                ReplayItem::Accepted {
                    venue,
                    request: OrderRequest::New(n),
                    ..
                } => {
                    index.try_insert_new(n, *venue, 0);
                }
                ReplayItem::Accepted { venue, request, .. } => {
                    index.try_mark_request(request.order_id(), venue.market);
                }
                ReplayItem::Report(r) => index.apply(&r.output),
            }
        }
    }
}

/// Open the journal and rebuild the index.
pub fn build_shared_stores(cfg: &OrderConfig, clock: Clock) -> Result<SharedStores> {
    let markets: Vec<_> = Market::ALL.iter().map(|m| (*m, cfg.markets.params(*m))).collect();
    let (journal, replays) = Journal::open(&cfg.order.data_dir, &markets, clock, cfg.journal.fsync)
        .with_context(|| format!("failed to open journal {}", cfg.order.data_dir.display()))?;
    let index = OrderIndex::new();
    rebuild_index(&index, &replays);
    info!(
        "order.main: order.boot.index.rebuilt orders={} open={} requests={}",
        index.len(),
        index.open_count(),
        index.request_count()
    );
    Ok(SharedStores {
        journal: Arc::new(journal),
        index: Arc::new(index),
        replays,
    })
}
