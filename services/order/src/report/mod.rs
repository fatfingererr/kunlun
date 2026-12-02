//! Report pipeline: engine output and intake rejects -> allocate IDs -> journal -> group commit -> K6a.
//!
//! ```text
//! TradingEngine actor ─┐
//! EngineOutput and intake rejects enter a single `ReportPipeline` task through mpsc. It:
//! 1. Fills missing fields (for an A-share report without 207, use the order index).
//! 2. Calls `journal.append_report` to allocate report_id, ExecID, and 34 and encode FIX.
//! 3. Updates the order index.
//! 4. Group-commits with at least `group_commit_ms` between fsync calls.
//! 5. Enqueues into ReportOutbox only after persistence, then sends over K6a.
//! ```
//!
//! One task processes reports in arrival order. Within a market, report order, engine output order,
//! and FIX 34 order are identical.

pub mod channel;
pub mod encode_fix;
pub mod exec_id;

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::engine::EngineOutput;
use kunlun_common::market::Market;
use kunlun_sim_core::Clock;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, error};

use crate::journal::Journal;
use crate::order_index::OrderIndex;

use self::channel::{Outgoing, ReportOutbox};
use self::encode_fix::{encode, CompIds};

/// Maximum reports processed in one batch.
const MAX_BATCH: usize = 1024;

/// Report pipeline.
pub struct ReportPipeline {
    journal: Arc<Journal>,
    index: Arc<OrderIndex>,
    outbox: Arc<ReportOutbox>,
    comp: CompIds,
    clock: Clock,
    group_commit: Duration,
}

impl ReportPipeline {
    /// Create the pipeline.
    pub fn new(
        journal: Arc<Journal>,
        index: Arc<OrderIndex>,
        outbox: Arc<ReportOutbox>,
        comp: CompIds,
        clock: Clock,
        group_commit: Duration,
    ) -> Self {
        Self {
            journal,
            index,
            outbox,
            comp,
            clock,
            group_commit,
        }
    }

    /// Run until all senders close.
    pub fn spawn(self, rx: mpsc::Receiver<EngineOutput>) -> JoinHandle<()> {
        tokio::spawn(self.run(rx))
    }

    async fn run(self, mut rx: mpsc::Receiver<EngineOutput>) {
        let mut last_sync: Option<Instant> = None;
        while let Some(first) = rx.recv().await {
            let mut staged = Vec::with_capacity(16);
            staged.extend(self.stage(first));
            while staged.len() < MAX_BATCH {
                match rx.try_recv() {
                    Ok(out) => staged.extend(self.stage(out)),
                    Err(_) => {
                        break;
                    }
                }
            }
            // Wait out the fsync interval and include reports arriving during that time in the same batch.
            if let Some(prev) = last_sync {
                let deadline = prev + self.group_commit;
                while staged.len() < MAX_BATCH {
                    match tokio::time::timeout_at(deadline, rx.recv()).await {
                        Ok(Some(out)) => staged.extend(self.stage(out)),
                        Ok(None) | Err(_) => {
                            break;
                        }
                    }
                }
            }
            if let Err(e) = self.journal.commit().await {
                error!("order.report: journal.commit.failed n={} err=\"{e}\"", staged.len());
            }
            last_sync = Some(Instant::now());
            for item in staged {
                self.outbox.push_back(item);
            }
        }
        debug!("order.report: pipeline.stop");
    }

    /// Allocate IDs, journal, update the index, and return the report to send.
    fn stage(&self, mut out: EngineOutput) -> Option<Outgoing> {
        if let EngineOutput::Exec(er) = &mut out {
            if er.market == Market::CnA && er.exchange.is_none() {
                er.exchange = self.index.venue_of(er.order_id).and_then(|v| v.exchange);
            }
        }
        let market = out.market();
        let now_us = (self.clock)().timestamp_micros();
        let comp = &self.comp;
        let appended = self.journal.append_report(market, |day| {
            if let EngineOutput::Exec(er) = &mut out {
                if er.exec_id.is_empty() {
                    er.exec_id = day.exec_ids.next_id();
                } else {
                    day.exec_ids.observe(&er.exec_id);
                }
            }
            let seq = day.seq.next_seq(comp.sender(market), comp.target());
            encode(&out, comp, seq, false, now_us)
        });
        let appended = match appended {
            Ok(a) => a,
            Err(e) => {
                error!(
                    "order.report: report.dropped market={market} oid={} err=\"{e}\"",
                    out.order_id()
                );
                return None;
            }
        };
        self.index.apply(&out);
        debug!(
            "order.report: report.staged market={market} oid={} report.id={} persisted={}",
            out.order_id(),
            appended.report_id,
            appended.persisted
        );
        Some(Outgoing {
            market,
            date: appended.date,
            report_id: appended.report_id,
            fix: appended.fix,
            poss_dup: false,
        })
    }
}
