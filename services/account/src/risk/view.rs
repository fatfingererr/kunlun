//! Read-only views of the risk engines: what query kind 10 and `/admin/query?type=risk` read,
//! and what the baseline task asks kunlun-system for, without touching a shard thread.
//!
//! Every shard publishes one [`ShardState`] through an [`ArcSwap`] after each batch: the header of
//! its engine (risk day, readiness, baseline time), the market items (every market the
//! configuration lists, its mode and whether its orders are accepted), the risk plan of every
//! account it holds, the baseline its engine still needs and the error it is latched in. A batch
//! rebuilds only the plans of the accounts it changed; a change of the header or of a market's
//! readiness (a new risk day, a pending one, a market's baseline, a failure) rebuilds every plan of
//! the shard. Readers load the current state and never wait for a shard.
//!
//! An account the engine holds nothing for gets an empty plan with the shard's header and market
//! items. Without a tracked market (every market `off`, or `engine = "passthrough"`) there is no
//! plan to give.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use arc_swap::ArcSwap;
use serde_json::{json, Value};

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::Market;
use kunlun_common::risk::{RiskDay, RiskMode, RiskPlan, RiskPlanHeader, RiskPlanMarket, RiskPlanPool, RiskPlanSymbol};
use kunlun_common::risk_management::{shard_no, AccountKey};
use kunlun_common::sharding::shard_for;
use kunlun_risk::{EngineKind, RiskConfig};

/// A baseline one shard's engine still needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeededBaseline {
    /// Risk day.
    pub day: RiskDay,
    /// The directory publication to name in the request: the one that made the day due, or the
    /// one that started the current day.
    pub generation: u64,
    /// Tracked markets without baseline positions for the day.
    pub markets: Vec<Market>,
}

/// What one shard published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardState {
    /// Whether any market is tracked.
    pub tracked: bool,
    /// The engine's header: risk day, readiness of every tracked market, baseline time; version 0.
    pub header: RiskPlanHeader,
    /// The engine's market items: every market the configuration lists, its mode and readiness.
    pub markets: Vec<RiskPlanMarket>,
    /// Risk plans by account.
    pub plans: HashMap<AccountKey, Arc<RiskPlan>>,
    /// The baseline the engine still needs.
    pub need: Option<NeededBaseline>,
    /// The error the engine is latched in.
    pub failure: Option<String>,
}

impl ShardState {
    /// A shard whose engine has not published anything yet; no market items.
    pub fn initial(tracked: bool) -> Self {
        Self {
            tracked,
            header: RiskPlanHeader {
                day: None,
                ready: false,
                synced_us: 0,
                version: 0,
            },
            markets: Vec::new(),
            plans: HashMap::new(),
            need: None,
            failure: None,
        }
    }

    /// The plan of `account`: the one published, or an empty one with the shard's header and
    /// market items.
    pub fn plan(&self, account: &AccountKey) -> RiskPlan {
        match self.plans.get(account) {
            Some(p) => (**p).clone(),
            None => RiskPlan {
                header: self.header,
                markets: self.markets.clone(),
                pools: Vec::new(),
                symbols: Vec::new(),
            },
        }
    }
}

/// The view of one shard.
pub struct ShardView {
    state: ArcSwap<ShardState>,
}

impl ShardView {
    fn new(state: ShardState) -> Self {
        Self {
            state: ArcSwap::from_pointee(state),
        }
    }

    /// The state published last.
    pub fn load(&self) -> Arc<ShardState> {
        self.state.load_full()
    }

    /// Publish `state`.
    pub fn store(&self, state: ShardState) {
        self.state.store(Arc::new(state));
    }

    /// Publish that the shard's engine could not start: no tracked market accepts orders.
    pub fn fail(&self, why: &str) {
        let mut st = (*self.load()).clone();
        st.failure = Some(why.to_string());
        st.header.ready = false;
        for m in st.markets.iter_mut().filter(|m| m.mode.is_tracked()) {
            m.ready = false;
        }
        self.store(st);
    }
}

/// The views of every shard.
pub struct RiskViews {
    shards: Vec<ShardView>,
    engine: EngineKind,
    modes: BTreeMap<Market, RiskMode>,
}

impl RiskViews {
    /// Views of `shards` shards of engines run with `config`. Until an engine publishes, its shard
    /// lists the configuration's markets with only the `off` ones accepting orders.
    pub fn new(shards: usize, config: &RiskConfig) -> Arc<Self> {
        let tracked = !config.tracked_markets().is_empty();
        let initial = ShardState {
            markets: kunlun_risk::plan::markets(config, |m| !config.mode(m).is_tracked()),
            ..ShardState::initial(tracked)
        };
        Arc::new(Self {
            shards: (0..shards.max(1)).map(|_| ShardView::new(initial.clone())).collect(),
            engine: config.engine,
            modes: Market::ALL.into_iter().map(|m| (m, config.mode(m))).collect(),
        })
    }

    /// Number of shards.
    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    /// The shard that owns `account` (the same hash the dispatcher routes by).
    pub fn shard_of(&self, account: &FullAccount) -> usize {
        shard_for(&account.to_string(), self.shards.len())
    }

    /// The view of zero-based `shard`.
    pub fn shard(&self, shard: usize) -> &ShardView {
        &self.shards[shard.min(self.shards.len() - 1)]
    }

    /// Mode of `market`.
    pub fn mode(&self, market: Market) -> RiskMode {
        self.modes.get(&market).copied().unwrap_or_default()
    }

    /// The risk plan of `account` (query kind 10); `None` without a tracked market.
    pub fn plan(&self, account: &FullAccount) -> Option<RiskPlan> {
        let st = self.shard(self.shard_of(account)).load();
        st.tracked.then(|| st.plan(&AccountKey::from(account)))
    }

    /// The baselines the shards still need.
    pub fn needs(&self) -> Vec<NeededBaseline> {
        self.shards.iter().filter_map(|s| s.load().need.clone()).collect()
    }

    fn modes_json(&self) -> Value {
        self.modes
            .iter()
            .map(|(m, mode)| (m.as_str().to_string(), json!(mode.as_str())))
            .collect::<serde_json::Map<String, Value>>()
            .into()
    }

    /// `/admin/query?type=risk&account=…`: the account's shard and its risk plan.
    pub fn account_json(&self, account: &FullAccount) -> Value {
        let shard = self.shard_of(account);
        let st = self.shard(shard).load();
        json!({
            "account": account.to_string(),
            "engine": engine_name(self.engine),
            "modes": self.modes_json(),
            "shard": shard_no(shard),
            "failure": st.failure,
            "plan": st.tracked.then(|| plan_json(&st.plan(&AccountKey::from(account)))),
        })
    }

    /// The `risk` part of the summary: engine, modes and every shard's header.
    pub fn summary_json(&self) -> Value {
        let shards: Vec<Value> = self.shards
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let st = s.load();
                json!({
                    "shard": shard_no(i),
                    "day": st.header.day.map(|d| d.to_string()),
                    "ready": st.header.ready,
                    "synced_us": st.header.synced_us,
                    "markets": markets_json(&st.markets),
                    "accounts": st.plans.len(),
                    "need": st.need.as_ref().map(|n| json!({ "day": n.day.to_string(), "generation": n.generation, "markets": n.markets })),
                    "failure": st.failure,
                })
            })
            .collect();
        json!({ "engine": engine_name(self.engine), "modes": self.modes_json(), "shards": shards })
    }
}

/// Market codes separated by commas (`fx,cna`), for logs.
pub fn market_list(markets: &[Market]) -> String {
    markets.iter().map(|m| m.as_str()).collect::<Vec<_>>().join(",")
}

/// `plan` or `passthrough`.
pub fn engine_name(engine: EngineKind) -> &'static str {
    match engine {
        EngineKind::Plan => "plan",
        EngineKind::Passthrough => "passthrough",
    }
}

fn markets_json(markets: &[RiskPlanMarket]) -> Value {
    markets
        .iter()
        .map(|m| json!({ "market": m.market, "mode": m.mode, "ready": m.ready }))
        .collect::<Vec<_>>()
        .into()
}

fn pool_json(p: &RiskPlanPool) -> Value {
    json!({
        "ccy": p.ccy,
        "base_cash": p.base_cash,
        "adj_margin": p.adj_margin,
        "adj_funding": p.adj_funding,
        "effective_base": p.effective_base(),
        "limit_input": p.limit_input,
        "limit": p.limit,
        "used": p.used,
        "remaining": p.remaining,
        "source": p.source,
        "set_us": p.set_us,
        "clamped": p.clamped,
        "markets": p.markets,
    })
}

fn symbol_json(s: &RiskPlanSymbol) -> Value {
    json!({
        "market": s.market,
        "mode": s.mode,
        "symbol": s.symbol,
        "qty_unit": s.qty_unit,
        "base_qty": s.base_qty,
        "lower": s.lower,
        "upper": s.upper,
        "lower_input": s.lower_input,
        "upper_input": s.upper_input,
        "qty_now": s.qty_now,
        "working_buy": s.working_buy,
        "working_sell": s.working_sell,
        "sellable": s.sellable,
        "buyable": s.buyable(),
        "can_sell": s.can_sell(),
        "source": s.source,
        "set_us": s.set_us,
    })
}

/// A risk plan as JSON (the fields of body kind 8, amounts as decimal strings).
pub fn plan_json(plan: &RiskPlan) -> Value {
    let h = &plan.header;
    json!({
        "header": { "day": h.day.map(|d| d.to_string()), "ready": h.ready, "synced_us": h.synced_us, "version": h.version },
        "markets": markets_json(&plan.markets),
        "pools": plan.pools.iter().map(pool_json).collect::<Vec<_>>(),
        "symbols": plan.symbols.iter().map(symbol_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_without_a_plan_gets_the_header_of_its_shard() {
        let views = RiskViews::new(2, &RiskConfig::with_modes(&[(Market::CnA, RiskMode::Shadow)]));
        let fa: FullAccount = "A0010000001".parse().unwrap();
        let shard = views.shard_of(&fa);
        assert_eq!(shard, shard_for("A0010000001", 2));
        let empty = views.plan(&fa).unwrap();
        assert_eq!(
            (empty.header.day, empty.header.ready, empty.pools.len()),
            (None, false, 0)
        );
        assert_eq!(
            empty.markets,
            [RiskPlanMarket {
                market: Market::CnA,
                mode: RiskMode::Shadow,
                ready: false
            }]
        );
        let day: RiskDay = "2026-11-10".parse().unwrap();
        let header = RiskPlanHeader {
            day: Some(day),
            ready: true,
            synced_us: 5,
            version: 0,
        };
        let mut st = ShardState::initial(true);
        st.header = header;
        st.markets = vec![
            RiskPlanMarket {
                market: Market::Fx,
                mode: RiskMode::Off,
                ready: true,
            },
            RiskPlanMarket {
                market: Market::CnA,
                mode: RiskMode::Shadow,
                ready: true,
            },
        ];
        st.need = Some(NeededBaseline {
            day,
            generation: 3,
            markets: vec![Market::CnA],
        });
        views.shard(shard).store(st);
        assert_eq!(views.plan(&fa).unwrap().header, header);
        assert_eq!(
            views.needs(),
            vec![NeededBaseline {
                day,
                generation: 3,
                markets: vec![Market::CnA]
            }]
        );
        let json = views.account_json(&fa);
        assert_eq!(json["plan"]["header"]["day"], "2026-11-10");
        assert_eq!(
            json["plan"]["markets"],
            serde_json::json!([
                { "market": "fx", "mode": "off", "ready": true },
                { "market": "cna", "mode": "shadow", "ready": true }
            ])
        );
        assert_eq!(json["modes"]["cna"], "shadow");
        assert_eq!(json["modes"]["fx"], "off");
        views.shard(shard).fail("disk");
        assert_eq!(views.summary_json()["shards"][shard]["failure"], "disk");
        assert_eq!(views.summary_json()["shards"][shard]["markets"][1]["ready"], false);
        let failed = views.plan(&fa).unwrap();
        assert!(!failed.header.ready);
        assert_eq!(
            failed.markets.iter().map(|m| m.ready).collect::<Vec<_>>(),
            [true, false],
            "an off market still accepts orders"
        );
    }

    #[test]
    fn without_a_tracked_market_there_is_no_plan() {
        let views = RiskViews::new(1, &RiskConfig::with_modes(&[(Market::CnA, RiskMode::Off)]));
        assert!(views.plan(&"A0010000001".parse().unwrap()).is_none());
        let passthrough = RiskConfig {
            engine: EngineKind::Passthrough,
            ..RiskConfig::with_modes(&[(Market::CnA, RiskMode::Enforce)])
        };
        let views = RiskViews::new(1, &passthrough);
        assert!(views.plan(&"A0010000001".parse().unwrap()).is_none());
        assert_eq!(views.summary_json()["engine"], "passthrough");
    }
}
