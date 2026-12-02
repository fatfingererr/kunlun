// Order routing to downstream endpoints
//
// Decides which downstream host an order is sent to. The route key is a
// combination of three dimensions: account (full_account), order class
// (regular order or another class code), and market (fx / cna).
//
// # Three-layer structure
//
// | Layer | Object | Scale | Description |
// |---|---|---|---|
// | Rule | [`matcher::RouteRule`] | a few to a few hundred | `(account pattern, class pattern, market pattern) -> endpoint name` |
// | Endpoint | [`Endpoint`] | unknown, possibly many | address and channel parameters of one downstream host |
// | Connection | held by the caller | **equals the number of distinct addresses** | endpoints sharing the same address open only one connection group |
//
// # New orders and lifecycle commands: the same fallback chain, different entry points
//
// This is the most important design property of the module. Both paths walk the
// same rule chain with the same fallback semantics; the only difference is
// **which level they enter at**:
//
// - A **new order** is not yet bound to any endpoint;
//   [`RouteTable::resolve_for_new_order`] enters at the head of the chain
//   (the most specific matching rule).
// - A **cancel / amend** already has route stickiness;
//   [`RouteTable::resolve_for_lifecycle`] enters at **the level where the
//   sticky endpoint sits**: if the sticky endpoint is connected it is used
//   directly, without re-running the earlier levels.
//
// Entering from the sticky endpoint rather than from the chain head is the key
// to this design. If a new order once fell back to a next-best endpoint, its
// cancel/amend must go straight to that host; if the chain were re-walked from
// the head, every cancel/amend would first knock once on a first choice already
// known to be down, and if the first choice happens to come back to life the
// cancel/amend would be delivered to a host that never received that order.
//
// When the sticky endpoint is unavailable, the lifecycle command continues
// falling back **downward** from that level, never climbing back up — climbing
// up would hand the "sticky first" semantics back to the chain head.
//
// The precondition for lifecycle fallback is that **downstream endpoints
// synchronize order state among themselves**: the same order is recognized by
// every endpoint capable of taking it over, so cancel/amend need not return to
// the original host. This precondition is guaranteed downstream; the routing
// layer does not verify it.
//
// The fallback destination is always another `[[route]]` that can be written
// in the config file, put down explicitly by operations; the system derives no
// equivalence from properties like "these two machines have similar capacity."
// A derived backup that is derived wrong fails silently — orders sit on a host
// that will never report failure — whereas every possible destination of a
// rule-level fallback is visible in the config file, with a load-time stale-flag
// check as a safety net.
//
// Fallback always terminates in finitely many steps: specificity strictly
// decreases and the candidate set is finite, so a cycle is structurally
// impossible. Every fallback hop is recorded individually — it is the only
// evidence with which after-the-fact reconciliation can answer "why is this
// batch of orders on the other host."
//
// # Two endpoint identifiers
//
// - [`EndpointId`]: hashed from the endpoint name; **persisted** into the order
//   cache as the stickiness key. An endpoint name cannot be changed once in
//   production.
// - [`EndpointSlot`]: a dense index of distinct addresses, used by the runtime
//   connection array and flag array; **never persisted** — it changes with the
//   ordering of endpoints in the config file.
//
// If an array index were used as the persisted key, any reordering of the
// config file done for readability would point the stickiness of every existing
// order at the wrong endpoint.

pub mod config;
pub mod keys;
pub mod matcher;

pub use config::{load_from_str, NoMatchPolicy, UnknownMarketPolicy};
pub use keys::{Market, OrderClass, RouteKey};
pub use matcher::{AccountPattern, ClassPattern, MarketPattern, RouteRule, RuleIndex};

use std::collections::HashMap;

use crate::sharding::fnv1a_32;

/// Stable identifier of an endpoint, hashed from the endpoint name.
///
/// **Persisted** into the order cache as the route stickiness key, so an
/// endpoint name cannot be changed once in production. The value `0` is
/// reserved as the "no stickiness / unknown" sentinel; load time rejects any
/// name that hashes to 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EndpointId(pub u32);

impl EndpointId {
    /// "No stickiness" sentinel; reading this value means the order has not
    /// been through a routing decision and must be treated as having no
    /// stickiness and rejected — the destination must not be recomputed.
    pub const NONE: EndpointId = EndpointId(0);

    /// Derives the identifier from the endpoint name.
    pub fn from_name(name: &str) -> Self {
        EndpointId(fnv1a_32(name.as_bytes()))
    }

    /// Whether this is the "no stickiness" sentinel.
    pub fn is_none(self) -> bool {
        self == Self::NONE
    }
}

impl std::fmt::Display for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:08x}", self.0)
    }
}

/// Dense index of distinct addresses, used by runtime arrays; recomputed on
/// every startup and never persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EndpointSlot(pub usize);

/// Endpoint kind.
///
/// Describes the role the endpoint plays in the topology, not which program it
/// is: the same role may be filled by different implementations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointKind {
    /// Default destination: the kunlun order service.
    Default,
    /// Third-party endpoint.
    ///
    /// Accepts orders through the same interface as the order service, but
    /// manages its own backend connections and market data sources.
    Vendor,
}

impl EndpointKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EndpointKind::Default => "default",
            EndpointKind::Vendor => "vendor",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "default" => Some(EndpointKind::Default),
            "vendor" => Some(EndpointKind::Vendor),
            _ => None,
        }
    }
}

/// Definition of one downstream endpoint.
#[derive(Debug, Clone)]
pub struct Endpoint {
    /// Endpoint name; routing rules reference it by this, and it is also the
    /// source of [`EndpointId`]. Cannot be changed once in production.
    pub name: String,
    /// Endpoint kind
    pub kind: EndpointKind,
    /// Connection address `host:port`
    pub addr: String,
    /// Number of channel shards opened to this endpoint
    pub shards: usize,
    /// Number of connection slots per shard
    pub slots_per_shard: usize,
    /// Capacity limit of the outbox queue (bytes)
    pub outbox_high_water_bytes: usize,
    /// Maximum wait (milliseconds) when the outbox queue is full; the order is
    /// rejected on timeout instead of blocking indefinitely
    pub outbox_wait_ms: u64,
}

impl Endpoint {
    /// Stable identifier of this endpoint.
    pub fn id(&self) -> EndpointId {
        EndpointId::from_name(&self.name)
    }
}

/// Reason a route failed; corresponds to the error code the client sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// No matching rule in the route table
    NoRoute,
    /// Market of the instrument code not found
    UnknownMarket,
    /// Target endpoint unavailable
    LinkDown,
    /// Sticky endpoint not in the current config (usually the config removed it)
    UnknownEndpoint,
}

/// Result of a routing decision; shared by new orders and lifecycle commands.
///
/// It carries `primary` and `hops` rather than only the final endpoint because
/// "where did this order go" and "where was it supposed to go" are both
/// questions that after-the-fact reconciliation must answer, and only the
/// decision moment knows both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteDecision {
    /// The endpoint finally decided
    pub endpoint: EndpointId,
    /// The endpoint at the level where the fallback chain was entered: for a
    /// new order, the first choice computed by the rules; for a lifecycle
    /// command, the order's route stickiness. Differing from `endpoint` means
    /// a fallback occurred.
    pub primary: EndpointId,
    /// Number of fallback levels; 0 = hit at the entry point
    pub hops: u8,
}

impl RouteDecision {
    /// Whether a fallback occurred.
    pub fn is_fallback(&self) -> bool {
        self.hops > 0
    }

    /// The entry point and the first backup after it are both unavailable and
    /// the walk is still going down.
    ///
    /// This is no longer expected degraded operation but a page-someone
    /// condition; the log level is escalated accordingly.
    pub fn is_deep(&self) -> bool {
        self.hops >= 2
    }
}

/// Fallback-chain lookup key for lifecycle commands.
///
/// Cancel/amend packets carry no route key themselves; these three dimensions
/// are rebuilt from the original order's cache record. Used only when the
/// sticky endpoint is unavailable and its position on the chain must be
/// located — when the sticky endpoint is connected, the rule table is not
/// consulted at all.
#[derive(Debug, Clone, Copy)]
pub struct LifecycleKey<'a> {
    /// Account of the original order
    pub full_account: &'a str,
    /// Order class of the original order
    pub class: OrderClass,
    /// Market of the original order's instrument
    pub market: Market,
}

/// Route table: endpoint definitions, rule index, and global policies.
///
/// The route table is always in effect and has no switch: the destination of
/// every order is decided by this table.
#[derive(Debug)]
pub struct RouteTable {
    /// Handling when no rule matches
    pub on_no_match: NoMatchPolicy,
    /// Handling when the instrument's market is unknown
    pub on_unknown_market: UnknownMarketPolicy,
    /// Endpoint used when nothing matches and the policy is to use the default
    pub default_endpoint: Option<EndpointId>,

    endpoints: Vec<Endpoint>,
    /// Identifier -> index into `endpoints`
    by_id: HashMap<EndpointId, usize>,
    /// Endpoint name -> index into `endpoints`
    by_name: HashMap<String, usize>,
    /// `endpoints` index -> slot
    index_slot: Vec<EndpointSlot>,
    /// Slot -> representative address of that slot
    slot_addrs: Vec<String>,
    rules: RuleIndex,
    /// Digest of the config content, for cross-node verification that the same
    /// copy was read
    digest: String,
    /// `[order_routing]` contains `enabled = true`; see
    /// [`RouteTable::has_residual_enabled_key`]
    residual_enabled_key: bool,
}

impl RouteTable {
    /// Whether `[order_routing]` contains `enabled = true`.
    ///
    /// This line has no effect: the route table is always in effect. Loading
    /// still succeeds; the caller prints a reminder to delete it, so the config
    /// file does not keep a switch that looks like it could turn routing off.
    pub fn has_residual_enabled_key(&self) -> bool {
        self.residual_enabled_key
    }

    /// Total number of endpoints.
    pub fn endpoint_count(&self) -> usize {
        self.endpoints.len()
    }

    /// Number of distinct addresses, equal to the number of connection groups
    /// actually opened.
    pub fn slot_count(&self) -> usize {
        self.slot_addrs.len()
    }

    /// Total number of rules.
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Config content digest (first 8 hex characters of the hash of the
    /// normalized content).
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Iterates endpoint definitions (in config file order).
    pub fn endpoints(&self) -> &[Endpoint] {
        &self.endpoints
    }

    /// Iterates routing rules (order not guaranteed).
    pub fn rules(&self) -> impl Iterator<Item = &RouteRule> {
        self.rules.iter()
    }

    /// Looks up an endpoint definition by identifier.
    pub fn endpoint(&self, id: EndpointId) -> Option<&Endpoint> {
        self.by_id.get(&id).map(|i| &self.endpoints[*i])
    }

    /// Looks up an endpoint definition by name.
    pub fn endpoint_by_name(&self, name: &str) -> Option<&Endpoint> {
        self.by_name.get(name).map(|i| &self.endpoints[*i])
    }

    /// Looks up the runtime slot by identifier; the caller uses it to index the
    /// connection array and the link-up flag array.
    pub fn slot_of(&self, id: EndpointId) -> Option<EndpointSlot> {
        self.by_id.get(&id).map(|i| self.index_slot[*i])
    }

    /// Connection address corresponding to a slot.
    pub fn slot_addr(&self, slot: EndpointSlot) -> Option<&str> {
        self.slot_addrs.get(slot.0).map(String::as_str)
    }

    /// Representative addresses of all slots, in slot order.
    pub fn slot_addrs(&self) -> &[String] {
        &self.slot_addrs
    }

    /// Channel parameters of each slot; taken from the first endpoint of that
    /// slot (load time has verified that endpoints sharing an address must have
    /// identical channel parameters).
    pub fn slot_endpoint(&self, slot: EndpointSlot) -> Option<&Endpoint> {
        self.endpoints
            .iter()
            .enumerate()
            .find(|(i, _)| self.index_slot[*i] == slot)
            .map(|(_, e)| e)
    }

    /// Sum of the outbox limits of all endpoints; corresponds to the worst-case
    /// memory usage when "all downstreams lose contact at the same time."
    pub fn total_outbox_high_water(&self) -> usize {
        // Computed per slot: endpoints sharing an address have only one
        // connection group and one queue
        (0..self.slot_addrs.len())
            .filter_map(|i| self.slot_endpoint(EndpointSlot(i)))
            .map(|e| e.outbox_high_water_bytes)
            .sum()
    }

    /// New-order routing: consults the rule table to decide the destination;
    /// when the endpoint is not connected, reroutes level by level per the
    /// rule's fallback authorization.
    ///
    /// `link_up` reports whether the given endpoint is currently connected.
    /// When the endpoint of the matching rule is down:
    ///
    /// - The rule has no `fallback` flag -> reject immediately
    ///   ([`RejectReason::LinkDown`]). This level explicitly refuses to hand
    ///   off; no rerouting even if the next level's endpoint is up.
    /// - The rule has `fallback` -> the next level (strictly less specific) of
    ///   matching rules takes over, with `hops` incremented; the taking-over
    ///   level then decides by its own `fallback` whether to continue down.
    ///
    /// Three ways to end: hitting a connected endpoint, some level refusing to
    /// hand off, or the chain running out (no lower-level matching rule left).
    /// Strictly decreasing specificity guarantees termination in finitely many
    /// steps, so no level cap is needed — a cap would be a guessed number, and
    /// the cycle it would guard against is structurally impossible.
    ///
    /// Two deliberately omitted behaviors:
    ///
    /// - When **no rule matches at all**, `on_no_match` applies; the fallback
    ///   chain is not entered. "The config is missing some combination" and
    ///   "a machine is down" are two different things, and the error codes must
    ///   stay distinguishable.
    /// - When **the fallback chain runs out with everything still down**, the
    ///   order is rejected and **does not** fall back to `default_endpoint`.
    ///   Letting the default endpoint moonlight as the last-resort backup would
    ///   mix orders from the "no match" and "all down" states on the same
    ///   machine, and afterwards nobody could tell why an order was there.
    ///
    /// When two consecutive levels point to the same endpoint, the connectivity
    /// check repeats once and `hops` still increments: `hops` means "how many
    /// rules were walked"; merging identical endpoints would make it disagree
    /// with the rule chain in the logs.
    pub fn resolve_for_new_order(
        &self,
        full_account: &str,
        class: OrderClass,
        market: Market,
        link_up: &dyn Fn(EndpointId) -> bool,
    ) -> Result<RouteDecision, RejectReason> {
        let Some(first) = self.rules.resolve(full_account, class, market) else {
            let ep = match self.on_no_match {
                NoMatchPolicy::Reject => return Err(RejectReason::NoRoute),
                NoMatchPolicy::Default => self.default_endpoint.ok_or(RejectReason::NoRoute)?,
            };
            if !link_up(ep) {
                return Err(RejectReason::LinkDown);
            }
            return Ok(RouteDecision {
                endpoint: ep,
                primary: ep,
                hops: 0,
            });
        };

        self.walk_chain(first, full_account, class, market, EndpointId::NONE, 0, link_up)
    }

    /// Endpoint identifier a rule points to; load time has verified the
    /// reference exists, so this just avoids making an unchecked assumption.
    fn endpoint_of(&self, rule: &RouteRule) -> Result<EndpointId, RejectReason> {
        self.by_name
            .get(&rule.endpoint)
            .map(|i| self.endpoints[*i].id())
            .ok_or(RejectReason::UnknownEndpoint)
    }

    /// Falls back level by level starting from `rule`, until a connected
    /// endpoint is hit or the chain ends.
    ///
    /// When `primary` is [`EndpointId::NONE`] it is filled in by the first
    /// level — a new order's entry point is the chain head, known only at
    /// decision time; for lifecycle commands the caller passes the sticky
    /// endpoint directly.
    ///
    /// Strictly decreasing specificity guarantees termination in finitely many
    /// steps; a cycle is structurally impossible.
    #[allow(clippy::too_many_arguments)]
    fn walk_chain(
        &self,
        start: &RouteRule,
        full_account: &str,
        class: OrderClass,
        market: Market,
        primary: EndpointId,
        hops: u8,
        link_up: &dyn Fn(EndpointId) -> bool,
    ) -> Result<RouteDecision, RejectReason> {
        let mut rule = start;
        let mut primary = primary;
        let mut hops = hops;
        loop {
            let ep = self.endpoint_of(rule)?;
            if primary.is_none() {
                primary = ep;
            }

            if link_up(ep) {
                return Ok(RouteDecision {
                    endpoint: ep,
                    primary,
                    hops,
                });
            }
            if !rule.fallback {
                return Err(RejectReason::LinkDown);
            }
            let Some(next) = self
                .rules
                .resolve_below(full_account, class, market, Some(rule.specificity()))
            else {
                return Err(RejectReason::LinkDown);
            };
            rule = next;
            hops = hops.saturating_add(1);
        }
    }

    /// Locates the level of the fallback chain where the sticky endpoint sits.
    ///
    /// When the same endpoint appears at multiple levels, the **most specific**
    /// one is taken: that is where a new order walking the chain would have
    /// stopped, and only that level deciding whether to hand off stays
    /// consistent with the original decision.
    fn locate_in_chain(&self, sticky: EndpointId, key: LifecycleKey<'_>) -> Option<&RouteRule> {
        let mut below = None;
        while let Some(rule) = self.rules.resolve_below(key.full_account, key.class, key.market, below) {
            if self.endpoint_of(rule) == Ok(sticky) {
                return Some(rule);
            }
            below = Some(rule.specificity());
        }
        None
    }

    /// Lifecycle command (cancel / amend) routing: **sticky first**; when the
    /// sticky endpoint is unavailable, falls back downward from the level where
    /// it sits.
    ///
    /// The decision order is the point of this function:
    ///
    /// 1. Sticky endpoint not in the current config -> reject. The config has
    ///    removed the endpoint, so its position cannot be inferred.
    /// 2. **Sticky endpoint connected -> use it directly**, without even
    ///    consulting the rule table. If a new order once fell back to a
    ///    next-best endpoint, its cancel/amend should go straight to that host;
    ///    re-walking from the chain head would knock once on a first choice
    ///    already known to be down, and if the first choice happens to come
    ///    back to life the cancel/amend would be delivered to a host that never
    ///    received that order.
    /// 3. Sticky endpoint down -> locate it on the chain; whether it can hand
    ///    off is decided by **that level's own** `fallback`, and if so the walk
    ///    continues down the same chain. Only downward, never back up — going
    ///    up would abandon "sticky first."
    ///
    /// `key` is rebuilt from the original order's cache record; `None` means
    /// the route key cannot be rebuilt (for example, the instrument file has
    /// no market for it), in which case a down sticky endpoint is rejected
    /// outright without guessing a position. Step 2 does not need `key`, so a
    /// missing route key only affects the "sticky already down" case.
    ///
    /// If the sticky endpoint is not on the chain (after a config change it is
    /// no longer referenced by any rule matching this key), the command is also
    /// rejected: without a position there is no way to decide which level is
    /// "down."
    ///
    /// The precondition for fallback is that downstream endpoints synchronize
    /// order state among themselves; it is guaranteed downstream and not
    /// verified by this layer.
    pub fn resolve_for_lifecycle(
        &self,
        sticky: EndpointId,
        key: Option<LifecycleKey<'_>>,
        link_up: &dyn Fn(EndpointId) -> bool,
    ) -> Result<RouteDecision, RejectReason> {
        if !self.by_id.contains_key(&sticky) {
            return Err(RejectReason::UnknownEndpoint);
        }
        if link_up(sticky) {
            return Ok(RouteDecision {
                endpoint: sticky,
                primary: sticky,
                hops: 0,
            });
        }

        let Some(key) = key else {
            return Err(RejectReason::LinkDown);
        };
        let Some(entry) = self.locate_in_chain(sticky, key) else {
            return Err(RejectReason::LinkDown);
        };
        if !entry.fallback {
            return Err(RejectReason::LinkDown);
        }
        let Some(next) = self
            .rules
            .resolve_below(key.full_account, key.class, key.market, Some(entry.specificity()))
        else {
            return Err(RejectReason::LinkDown);
        };
        self.walk_chain(next, key.full_account, key.class, key.market, sticky, 1, link_up)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[order_routing]
on_no_match = "reject"
on_unknown_market = "reject"
max_endpoints = 64
outbox_total_budget_bytes = 1073741824

[endpoint_defaults]
shards = 2
slots_per_shard = 2
outbox_high_water_bytes = 33554432
outbox_wait_ms = 10000

[[endpoint]]
name = "order_fx_a"
kind = "default"
addr = "192.0.2.1:9999"

[[endpoint]]
name = "order_fx_b"
kind = "default"
addr = "192.0.2.2:9999"

[[endpoint]]
name = "order_cna_a"
kind = "default"
addr = "192.0.2.3:9999"

[[endpoint]]
name = "vendor_a"
kind = "vendor"
addr = "192.0.2.5:9990"

[[route]]
id = "basic_fx"
account = "*"
order = "0"
market = "fx"
endpoint = "order_fx_a"

[[route]]
id = "basic_cna"
account = "*"
order = "0"
market = "cna"
endpoint = "order_cna_a"

[[route]]
id = "special_all"
account = "*"
order = "special"
market = "*"
endpoint = "vendor_a"
"#;

    fn table() -> RouteTable {
        load_from_str(SAMPLE).expect("sample config should load")
    }

    fn id(t: &RouteTable, name: &str) -> EndpointId {
        t.endpoint_by_name(name).unwrap().id()
    }

    #[test]
    fn endpoint_id_is_derived_from_name_and_never_zero() {
        let t = table();
        for e in t.endpoints() {
            assert_eq!(e.id(), EndpointId::from_name(&e.name));
            assert!(!e.id().is_none());
        }
    }

    #[test]
    fn resolves_new_order_to_matching_endpoint() {
        let t = table();
        let up = |_: EndpointId| true;
        let route = t
            .resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up)
            .unwrap();
        assert_eq!(route.endpoint, id(&t, "order_fx_a"));
        assert_eq!(route.primary, route.endpoint);
        assert_eq!(route.hops, 0);
        assert!(!route.is_fallback());
    }

    #[test]
    fn special_orders_go_to_vendor_regardless_of_market() {
        let t = table();
        let up = |_: EndpointId| true;
        for market in [Market::Fx, Market::CnA] {
            let route = t
                .resolve_for_new_order("A0010483206", OrderClass::Other(2), market, &up)
                .unwrap();
            assert_eq!(route.endpoint, id(&t, "vendor_a"));
        }
    }

    /// A rule without `fallback` rejects immediately when its endpoint is
    /// down; no rerouting even if other endpoints are connected.
    #[test]
    fn new_order_rejected_when_target_is_down() {
        let t = table();
        let target = id(&t, "order_fx_a");
        let up = |e: EndpointId| e != target;
        assert_eq!(
            t.resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up),
            Err(RejectReason::LinkDown)
        );
    }

    /// When the rule for non-regular orders is restricted to a specific fund,
    /// orders of the same class from other accounts have no route.
    #[test]
    fn no_matching_rule_is_rejected() {
        let cfg = SAMPLE.replace(
            r#"id = "special_all"
account = "*""#,
            r#"id = "special_a001"
account = "A001*""#,
        );
        let t = load_from_str(&cfg).expect("load");
        let up = |_: EndpointId| true;
        assert!(t
            .resolve_for_new_order("A0010483206", OrderClass::Other(2), Market::Fx, &up)
            .is_ok());
        assert_eq!(
            t.resolve_for_new_order("B0012260365", OrderClass::Other(2), Market::Fx, &up),
            Err(RejectReason::NoRoute)
        );
    }

    /// Lifecycle lookup key matching the fallback-chain sample.
    fn fb_key() -> LifecycleKey<'static> {
        LifecycleKey {
            full_account: "A0010483206",
            class: OrderClass::Basic,
            market: Market::Fx,
        }
    }

    #[test]
    fn lifecycle_returns_sticky_endpoint_when_up() {
        let t = table();
        let sticky = id(&t, "order_fx_a");
        let up = |_: EndpointId| true;
        let r = t
            .resolve_for_lifecycle(sticky, None, &up)
            .expect("sticky endpoint is reachable");
        assert_eq!(r.endpoint, sticky);
        assert_eq!(r.hops, 0);
        assert!(!r.is_fallback());
    }

    /// Sticky routing takes precedence over rule order. After a new order falls back
    /// to the next endpoint, its cancel and replace requests go to that endpoint,
    /// even if the primary endpoint is now reachable.
    #[test]
    fn lifecycle_prefers_sticky_over_a_more_specific_rule() {
        let t = fallback_table();
        let first_choice = id(&t, "ep_exact");
        let sticky = id(&t, "ep_prefix");
        let up = |_: EndpointId| true;

        // A new order with the same routing key now uses the primary, showing that
        // the different result comes from stickiness rather than rule order.
        let new_order = t
            .resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up)
            .expect("new order should use the primary endpoint");
        assert_eq!(new_order.endpoint, first_choice);

        let r = t
            .resolve_for_lifecycle(sticky, Some(fb_key()), &up)
            .expect("sticky endpoint is reachable");
        assert_eq!(r.endpoint, sticky);
        assert_eq!(r.hops, 0);
    }

    /// When the sticky endpoint is unreachable, fallback starts below its rule level.
    #[test]
    fn lifecycle_falls_back_from_the_sticky_level() {
        let t = fallback_table();
        let sticky = id(&t, "ep_exact");
        let up = |e: EndpointId| e != sticky;

        let r = t
            .resolve_for_lifecycle(sticky, Some(fb_key()), &up)
            .expect("should fall back to the next level");
        assert_eq!(r.endpoint, id(&t, "ep_prefix"));
        assert_eq!(r.primary, sticky);
        assert_eq!(r.hops, 1);
        assert!(r.is_fallback());
    }

    /// Fallback moves only down the chain. A recovered endpoint above the sticky level
    /// must not receive the order because it never saw the original order.
    #[test]
    fn lifecycle_never_climbs_back_to_a_recovered_first_choice() {
        let t = fallback_table();
        let sticky = id(&t, "ep_prefix");
        let up = |e: EndpointId| e != sticky;

        let r = t
            .resolve_for_lifecycle(sticky, Some(fb_key()), &up)
            .expect("should continue falling back down the chain");
        assert_eq!(r.endpoint, id(&t, "ep_any"));
        assert_ne!(r.endpoint, id(&t, "ep_exact"));
        assert_eq!(r.hops, 1);
    }

    /// Reject if the sticky rule does not authorize handoff, even when a lower endpoint is reachable.
    #[test]
    fn lifecycle_stops_at_a_level_that_refuses_to_hand_off() {
        let t = fallback_table();
        let sticky = id(&t, "ep_any");
        let up = |e: EndpointId| e != sticky;
        assert_eq!(
            t.resolve_for_lifecycle(sticky, Some(fb_key()), &up),
            Err(RejectReason::LinkDown)
        );
    }

    /// If two consecutive levels are unavailable, use the third and mark deep fallback.
    #[test]
    fn lifecycle_deep_fallback_is_flagged() {
        let t = fallback_table();
        let sticky = id(&t, "ep_exact");
        let mid = id(&t, "ep_prefix");
        let up = |e: EndpointId| e != sticky && e != mid;

        let r = t
            .resolve_for_lifecycle(sticky, Some(fb_key()), &up)
            .expect("should fall back to the third level");
        assert_eq!(r.endpoint, id(&t, "ep_any"));
        assert_eq!(r.primary, sticky);
        assert_eq!(r.hops, 2);
        assert!(r.is_deep());
    }

    /// If the routing key cannot be reconstructed, reject an unreachable sticky endpoint
    /// rather than guessing its position in the fallback chain.
    #[test]
    fn lifecycle_rejects_when_route_key_is_unavailable() {
        let t = fallback_table();
        let sticky = id(&t, "ep_exact");
        let up = |e: EndpointId| e != sticky;
        assert_eq!(t.resolve_for_lifecycle(sticky, None, &up), Err(RejectReason::LinkDown));
    }

    /// Reject if no rule matching the routing key references the sticky endpoint;
    /// its position and the next fallback level cannot be determined.
    #[test]
    fn lifecycle_rejects_sticky_absent_from_the_chain() {
        let t = table();
        let sticky = id(&t, "order_cna_a");
        let up = |e: EndpointId| e != sticky;
        let key = LifecycleKey {
            full_account: "A0010483206",
            class: OrderClass::Basic,
            market: Market::Fx,
        };
        assert_eq!(
            t.resolve_for_lifecycle(sticky, Some(key), &up),
            Err(RejectReason::LinkDown)
        );
    }

    #[test]
    fn lifecycle_rejects_endpoint_removed_from_config() {
        let t = table();
        let up = |_: EndpointId| true;
        assert_eq!(
            t.resolve_for_lifecycle(EndpointId::from_name("gone"), None, &up),
            Err(RejectReason::UnknownEndpoint)
        );
    }

    /// Endpoints sharing an address use only one connection slot.
    #[test]
    fn endpoints_sharing_an_address_share_one_slot() {
        let cfg = SAMPLE.replace(r#"addr = "192.0.2.2:9999""#, r#"addr = "192.0.2.1:9999""#);
        let t = load_from_str(&cfg).expect("load");
        assert_eq!(t.endpoint_count(), 4);
        assert_eq!(t.slot_count(), 3);
        assert_eq!(t.slot_of(id(&t, "order_fx_a")), t.slot_of(id(&t, "order_fx_b")));
    }

    #[test]
    fn digest_is_stable_for_identical_content() {
        assert_eq!(table().digest(), table().digest());
    }

    // ============================================================
    // Level-by-level fallback chain.
    // ============================================================

    /// Three rule levels with strictly decreasing specificity; the first two authorize handoff.
    const FALLBACK_SAMPLE: &str = r#"
[order_routing]
on_no_match = "reject"
on_unknown_market = "reject"

[[endpoint]]
name = "ep_exact"
kind = "vendor"
addr = "192.0.2.1:9999"

[[endpoint]]
name = "ep_prefix"
kind = "vendor"
addr = "192.0.2.2:9999"

[[endpoint]]
name = "ep_any"
kind = "default"
addr = "192.0.2.3:9999"

[[route]]
id = "exact"
account = "A0010483206"
order = "*"
market = "*"
endpoint = "ep_exact"
fallback = true

[[route]]
id = "prefix"
account = "A001*"
order = "*"
market = "*"
endpoint = "ep_prefix"
fallback = true

[[route]]
id = "any"
account = "*"
order = "*"
market = "*"
endpoint = "ep_any"
fallback = false
"#;

    fn fallback_table() -> RouteTable {
        load_from_str(FALLBACK_SAMPLE).expect("fallback sample should load")
    }

    /// Changes the rule for the specified endpoint to disallow handoff.
    fn without_fallback(endpoint: &str) -> RouteTable {
        let cfg = FALLBACK_SAMPLE.replace(
            &format!("endpoint = \"{endpoint}\"\nfallback = true"),
            &format!("endpoint = \"{endpoint}\"\nfallback = false"),
        );
        assert_ne!(
            cfg, FALLBACK_SAMPLE,
            "replacement did not apply; test precondition failed"
        );
        load_from_str(&cfg).expect("fallback sample should load")
    }

    /// If the primary is down and its rule authorizes handoff, use the next matching endpoint.
    #[test]
    fn fallback_true_walks_to_next_best_when_primary_down() {
        let t = fallback_table();
        let down = id(&t, "ep_exact");
        let up = |e: EndpointId| e != down;
        let route = t
            .resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up)
            .unwrap();
        assert_eq!(route.endpoint, id(&t, "ep_prefix"));
    }

    /// Without handoff authorization, reject the order even if the next endpoint is reachable.
    #[test]
    fn fallback_false_rejects_immediately() {
        let t = without_fallback("ep_exact");
        let down = id(&t, "ep_exact");
        let up = |e: EndpointId| e != down;
        assert_eq!(
            t.resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up),
            Err(RejectReason::LinkDown)
        );
    }

    /// Reject the order if every endpoint in the chain is unavailable.
    #[test]
    fn fallback_chain_exhausted_rejects() {
        let t = fallback_table();
        let up = |_: EndpointId| false;
        assert_eq!(
            t.resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up),
            Err(RejectReason::LinkDown)
        );
    }

    /// Fallback stops at the first rule that does not authorize handoff; it cannot skip
    /// that rule to find a lower reachable endpoint.
    #[test]
    fn fallback_stops_at_first_non_fallback_rule() {
        let t = without_fallback("ep_prefix");
        let a = id(&t, "ep_exact");
        let b = id(&t, "ep_prefix");
        // ep_any at level three is reachable, but level two forbids handoff and cannot be skipped.
        let up = |e: EndpointId| e != a && e != b;
        assert_eq!(
            t.resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up),
            Err(RejectReason::LinkDown)
        );
    }

    /// A fallback result includes the primary endpoint and level for later reconciliation.
    #[test]
    fn fallback_result_reports_primary_and_hops() {
        let t = fallback_table();
        let down = id(&t, "ep_exact");
        let up = |e: EndpointId| e != down;
        let route = t
            .resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up)
            .unwrap();
        assert_eq!(route.primary, id(&t, "ep_exact"));
        assert_eq!(route.endpoint, id(&t, "ep_prefix"));
        assert_eq!(route.hops, 1);
        assert!(route.is_fallback());
        assert!(!route.is_deep());
    }

    /// Reaching level two while backups remain unavailable warrants operator attention.
    #[test]
    fn deep_fallback_is_flagged() {
        let t = fallback_table();
        let a = id(&t, "ep_exact");
        let b = id(&t, "ep_prefix");
        let up = |e: EndpointId| e != a && e != b;
        let route = t
            .resolve_for_new_order("A0010483206", OrderClass::Basic, Market::Fx, &up)
            .unwrap();
        assert_eq!(route.endpoint, id(&t, "ep_any"));
        assert_eq!(route.primary, a);
        assert_eq!(route.hops, 2);
        assert!(route.is_deep());
    }

    /// The fund rule allows handoff, but its two general-order rules
    /// cannot accept other order categories.
    ///
    /// Exercises both an exhausted matching rule set and a case with no matching rule.
    const PARTIAL_SAMPLE: &str = r#"
[order_routing]
on_no_match = "reject"
on_unknown_market = "reject"

[[endpoint]]
name = "ep_fund"
kind = "vendor"
addr = "192.0.2.1:9999"

[[endpoint]]
name = "ep_any"
kind = "default"
addr = "192.0.2.3:9999"

[[route]]
id = "fund"
account = "A001*"
order = "*"
market = "*"
endpoint = "ep_fund"
fallback = true

[[route]]
id = "basic_fx"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_any"
fallback = false

[[route]]
id = "basic_cna"
account = "*"
order = "0"
market = "cna"
endpoint = "ep_any"
fallback = false
"#;

    /// With no matching rule, use on_no_match rather than the fallback chain, so the
    /// error code distinguishes missing configuration from an unavailable endpoint.
    #[test]
    fn no_match_does_not_enter_fallback_chain() {
        let t = load_from_str(PARTIAL_SAMPLE).expect("sample should load");
        let up = |_: EndpointId| true;
        assert_eq!(
            t.resolve_for_new_order("B0012260365", OrderClass::Other(2), Market::Fx, &up),
            Err(RejectReason::NoRoute)
        );
    }

    /// Reject when the entire fallback chain is unavailable; do not use default_endpoint.
    ///
    /// Using the default endpoint as a final backup would mix orders caused by missing
    /// configuration with those affected by endpoint outages, obscuring why an order
    /// was routed there.
    #[test]
    fn exhausted_chain_does_not_fall_back_to_default_endpoint() {
        let cfg = PARTIAL_SAMPLE.replace(
            "on_no_match = \"reject\"",
            "on_no_match = \"default\"\ndefault_endpoint = \"ep_any\"",
        );
        let t = load_from_str(&cfg).expect("sample should load");
        let down = id(&t, "ep_fund");
        let up = |e: EndpointId| e != down;
        // A non-general order matches only the fund rule. It allows handoff, but
        // there is no lower matching rule to take over.
        assert_eq!(
            t.resolve_for_new_order("A0010483206", OrderClass::Other(1), Market::Fx, &up),
            Err(RejectReason::LinkDown)
        );
    }
}
