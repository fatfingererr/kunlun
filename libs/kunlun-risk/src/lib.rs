//! kunlun-risk: the risk engine of the account service.
//!
//! Every account has, per risk day, a trading limit per currency (a pool shared by every market
//! whose orders use that currency) and inventory levels per symbol (the lowest and highest
//! position allowed). The engine of one shard ([`Engine`]) checks new orders and replace requests
//! against them, follows the reports, and keeps its state in a write-ahead log with generation
//! checkpoints so a restart rebuilds exactly the state it had.
//!
//! | Module | Contents |
//! |---|---|
//! | [`config`] | `[risk]` and `[risk.markets.<market>]` |
//! | [`types`] | the state: store, accounts, pools, symbols, orders |
//! | [`rules`] | the [`MarketRules`] trait, [`CnaRules`] (A-shares), [`FxRules`] (FX), [`Rulebook`] |
//! | [`check`] | the common checks and their order |
//! | [`convert`] | limits and inventory levels from settings to numbers |
//! | [`reject`] | refusal texts |
//! | [`record`] | write-ahead log records |
//! | [`apply`] | applying a record (live and replay) |
//! | [`wal`], [`snapshot`] | log files, scanner, snapshot file |
//! | [`engine`] | [`Engine`]: the API of the account service's shard worker |
//! | [`plan`] | the risk plan of an account (query kind 10) |
//! | [`reconcile`] | comparison with the order cache |
//! | [`validate`] | [`Validator`]: settings validation and use estimates for kunlun-system |
//! | [`tool`] | what the `risk-wal` binary does |
//!
//! The `risk-wal` binary inspects, dumps and truncates an engine directory.

pub mod apply;
pub mod check;
pub mod config;
pub mod convert;
pub mod engine;
pub mod plan;
pub mod reconcile;
pub mod record;
pub mod reject;
pub mod rules;
pub mod snapshot;
pub mod tool;
pub mod types;
pub mod validate;
pub mod wal;

pub use config::{EngineKind, MarketConfig, MarketOrderPolicy, RiskConfig, UnlistedSymbol};
pub use engine::{BaselineNeed, BaselineOutcome, Changes, Decision, Engine, Verdict};
pub use reconcile::{Mismatch, MismatchKind, OrderSummary};
pub use reject::Refusal;
pub use rules::{CnaRules, FxRules, MarketRules, Rulebook};
pub use validate::{AccountBasis, EstimateItem, ValidateError, Validator};

#[cfg(test)]
mod tests;
