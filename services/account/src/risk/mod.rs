//! Risk management: engine interface, default implementations, the risk engine bridge, and
//! sharded workers.
//!
//! ```text
//! ingress ─ Dispatcher::route_single(account) ─► shard-worker[N] ─ RiskEngine ─┬─ Pass   → RiskCleared → forward
//!                                                                              └─ Reject → rejection notice
//! trading view ─ DayTracker (risk day due) ─► BaselineTask ─K7 risk_baseline─► ShardMessage::RiskBaseline
//! shard-worker[N] ─ after_batch ─► RiskViews (query kind 10, /admin/query?type=risk)
//! ```
//!
//! | Module | Contents |
//! |---|---|
//! | [`engine`] | [`RiskEngine`], [`RiskEngineFactory`], [`PassThroughRisk`], [`UnavailableRisk`] |
//! | [`worker`] | shard workers: batches, group commit, readiness per market |
//! | [`plan`] | [`PlanEngine`]: `kunlun_risk::Engine` in a shard |
//! | [`baseline`] | the risk day due ([`DayTracker`]) and the baseline requests ([`BaselineTask`]) |
//! | [`view`] | read-only views of the engines ([`RiskViews`]) |

pub mod baseline;
pub mod engine;
pub mod plan;
pub mod view;
pub mod worker;

pub use baseline::{BaselineSource, BaselineTask, DayTracker, DueDay, DAY_FILE};
pub use engine::{PassThroughFactory, PassThroughRisk, RiskEngine, RiskEngineFactory, RiskVerdict, UnavailableRisk};
pub use plan::{order_summary, PlanEngine, PlanFactory};
pub use view::{NeededBaseline, RiskViews, ShardState, ShardView};
pub use worker::{
    build_shards, build_shards_with, spawn_shard_workers, EngineReadiness, RiskCleared, ShardSink, ShardWorker,
    MAX_BATCH,
};
