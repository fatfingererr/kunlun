//! [`MarketModule`]: what the core of the quote service needs from a market.
//!
//! The core owns what every market shares: the subscription registry (subscriptions last until
//! removed, the subscriber allowlist, orphans), the push hub (one queue and push sequence per
//! subscriber session), the control and query protocol, the store connection and migrations,
//! administration and metrics. A market module owns its data model, how its data is obtained,
//! its schedule and sessions, its source adapters, its tables, and how its data becomes a
//! [`QuoteSnapshot`] for marks.
//!
//! | Method | Called by the core |
//! |---|---|
//! | [`MarketModule::validate`] | Before a symbol is subscribed: shape, instrument file, market rules |
//! | [`MarketModule::on_active_changed`] | When a symbol gains its first subscriber or loses its last one |
//! | [`MarketModule::on_tiers_changed`] | After a registry change, with the tiers of the active symbols whose subscribers changed (after `on_active_changed`) |
//! | [`MarketModule::snapshot`] | For `0x14` queries and the snapshots of control answers |
//! | [`MarketModule::catch_up`] | For the catch-up of a `sync` or `add` item with or without `since_us` |
//! | [`MarketModule::schedule`] | For the `schedules` of every control answer |
//! | [`MarketModule::is_unknown`] | For the `unknown` of control answers: subscribed symbols the source does not know |
//! | [`MarketModule::capacity`] | Once at startup: the most active symbols the market fetches (new ones beyond it are refused) |
//! | [`MarketModule::gauges`] | For `/metrics` |
//! | [`MarketModule::admin`] | For the administration views (`/admin/schedule`, `/admin/source`, `/admin/bars`) |
//! | [`MarketModule::fetch_status`] | For `/admin/fetch` and the K31 `fetch_status` query: the market's fetch statistics with the registry's reasons ([`super::server::ControlServer::fetch_status`]) |
//! | [`MarketModule::spawn`] | Once at startup: the module's own tasks, sending events through [`ModuleCtx::events`] |

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use kunlun_common::market::Market;
use kunlun_common::quote::admin::FetchStatus;
use kunlun_common::quote::sub::{MarketEvent, MarketSchedule};
use kunlun_common::quote::QuoteSnapshot;
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::registry::SymbolReason;
use crate::metrics::Gauge;

/// Why a symbol cannot be subscribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolVerdict {
    /// Not a symbol of the market's shape.
    Malformed,
    /// The market does not know the symbol (not in the instrument file, or the source said so).
    Unknown,
}

/// Events after a catch-up start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatchUp {
    /// Events in time order.
    pub events: Vec<MarketEvent>,
    /// Whether the events stopped at the limit.
    pub truncated: bool,
}

/// What a module's tasks get from the core.
pub struct ModuleCtx {
    /// Events for the push hub, in the order they are to reach subscribers.
    pub events: mpsc::Sender<MarketEvent>,
    /// Becomes `true` when the service stops.
    pub stop: watch::Receiver<bool>,
}

/// An administration view of a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminView<'a> {
    /// Sessions, rounds, the effective cycle, and each symbol's fetch state.
    Schedule,
    /// The data source and its circuit breaker.
    Source,
    /// The bars of a symbol in memory, of one trading day or all.
    Bars {
        /// Symbol.
        symbol: &'a str,
        /// Trading day (`YYYYMMDD`).
        day: Option<u32>,
    },
}

/// A task of a module, named for logs and shutdown.
pub struct NamedTask {
    /// Name.
    pub name: &'static str,
    /// Handle.
    pub handle: JoinHandle<()>,
}

/// A market of the quote service.
#[async_trait]
pub trait MarketModule: Send + Sync + 'static {
    /// The market.
    fn market(&self) -> Market;

    /// Check a symbol before it is subscribed.
    fn validate(&self, symbol: &str) -> Result<(), SymbolVerdict>;

    /// The set of symbols with at least one subscriber (or on the watchlist) changed.
    fn on_active_changed(&self, added: &[String], removed: &[String]);

    /// The tiers of active symbols changed (1 is fetched first in a round; see
    /// [`super::registry::Registry::tier_of`]); symbols not listed keep theirs.
    fn on_tiers_changed(&self, _tiers: &[(String, u8)]) {}

    /// Current value of a symbol in the `0x14` shape; `None` without data.
    fn snapshot(&self, symbol: &str, now_us: i64) -> Option<QuoteSnapshot>;

    /// Events of `symbol` after `since_us` (exclusive; memory first, then the store), at most
    /// `limit` bars; without `since_us`, the newest bar only.
    async fn catch_up(&self, symbol: &str, since_us: Option<i64>, limit: usize) -> CatchUp;

    /// The market's schedule at `now_us`.
    fn schedule(&self, now_us: i64) -> MarketSchedule;

    /// Whether the source reported `symbol` unknown (it stays subscribed and is asked for less
    /// often).
    fn is_unknown(&self, _symbol: &str) -> bool {
        false
    }

    /// Most active symbols the market fetches; `None` without a limit.
    fn capacity(&self) -> Option<usize> {
        None
    }

    /// Gauges of the market at `now_us`.
    fn gauges(&self, _now_us: i64) -> Vec<Gauge> {
        Vec::new()
    }

    /// An administration view at `now_us`; `None` when the module has nothing for it.
    fn admin(&self, _view: AdminView<'_>, _now_us: i64) -> Option<Value> {
        None
    }

    /// The fetch status at `now_us`, with `reasons` (each active symbol's reasons, copied from
    /// the registry beforehand); `None` when the market keeps no fetch statistics. Built from
    /// what the module copies under its own lock; the caller serializes it.
    fn fetch_status(&self, _reasons: &BTreeMap<String, SymbolReason>, _now_us: i64) -> Option<FetchStatus> {
        None
    }

    /// Start the module's own tasks.
    fn spawn(self: Arc<Self>, ctx: ModuleCtx) -> Vec<NamedTask>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::quote::sub::{MarketPhase, Notice};

    /// A module with one known symbol that announces its state once.
    struct OneSymbol;

    #[async_trait]
    impl MarketModule for OneSymbol {
        fn market(&self) -> Market {
            Market::CnA
        }

        fn validate(&self, symbol: &str) -> Result<(), SymbolVerdict> {
            match symbol {
                "600519" => Ok(()),
                s if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) => Err(SymbolVerdict::Unknown),
                _ => Err(SymbolVerdict::Malformed),
            }
        }

        fn on_active_changed(&self, _added: &[String], _removed: &[String]) {}

        fn snapshot(&self, symbol: &str, now_us: i64) -> Option<QuoteSnapshot> {
            (symbol == "600519").then(|| QuoteSnapshot {
                market: 2,
                symbol: symbol.into(),
                trading_day: 20261102,
                ts_us: now_us,
                ..QuoteSnapshot::default()
            })
        }

        async fn catch_up(&self, _symbol: &str, _since_us: Option<i64>, _limit: usize) -> CatchUp {
            CatchUp::default()
        }

        fn schedule(&self, now_us: i64) -> MarketSchedule {
            MarketSchedule {
                market: 2,
                cycle_s: 300,
                bar_period_s: 300,
                state: MarketPhase::Open,
                fresh_until_us: now_us,
                session_closed_day: None,
            }
        }

        fn spawn(self: Arc<Self>, ctx: ModuleCtx) -> Vec<NamedTask> {
            let handle = tokio::spawn(async move {
                let _ = ctx
                    .events
                    .send(MarketEvent::notice(Notice::MarketState {
                        market: 2,
                        state: MarketPhase::Open,
                        fresh_until_us: 1,
                    }))
                    .await;
            });
            vec![NamedTask {
                name: "one_symbol",
                handle,
            }]
        }
    }

    #[tokio::test]
    async fn modules_are_used_through_the_trait_object() {
        let m: Arc<dyn MarketModule> = Arc::new(OneSymbol);
        assert_eq!(m.market(), Market::CnA);
        assert_eq!(
            (m.validate("600519"), m.validate("000001"), m.validate("EURUSD")),
            (Ok(()), Err(SymbolVerdict::Unknown), Err(SymbolVerdict::Malformed))
        );
        assert_eq!(m.snapshot("600519", 5).map(|s| s.ts_us), Some(5));
        assert!(m.catch_up("600519", None, 10).await.events.is_empty());
        assert_eq!(m.schedule(9).fresh_until_us, 9);
        assert!(!m.is_unknown("600519") && m.capacity().is_none() && m.gauges(0).is_empty());
        assert_eq!(m.admin(AdminView::Schedule, 0), None);
        m.on_tiers_changed(&[("600519".into(), 1)]);
        assert_eq!(m.fetch_status(&BTreeMap::new(), 0), None);
        let (tx, mut rx) = mpsc::channel(4);
        let (_stop_tx, stop) = watch::channel(false);
        let tasks = m.clone().spawn(ModuleCtx { events: tx, stop });
        assert_eq!(tasks[0].name, "one_symbol");
        assert!(matches!(
            rx.recv().await,
            Some(MarketEvent::Notice {
                notice: Notice::MarketState { .. }
            })
        ));
    }
}
