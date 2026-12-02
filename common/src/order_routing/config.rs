// Parsing and load-time validation of the route table config file
//
// # Why all validation happens at load time, and any failure refuses startup
//
// A misconfigured route table almost always manifests as "silently going to the
// wrong place" rather than an explicit error: a rule pointing at a nonexistent
// endpoint makes that class of orders entirely unroutable; a missing rule for some
// market rejects every order of that market; two overlapping rules of equal
// specificity leave no way to decide the winner.
//
// These problems are plainly visible config errors at service startup but
// extremely hard to trace mid-session. So validation is always done up front, and
// any single failure refuses startup — better to not come up at all than to accept
// orders in a half-broken state.
//
// # File structure
//
// ```toml
// [order_routing]        # global policy, resource guardrails
// [endpoint_defaults]    # default channel parameters for endpoints
// [[endpoint]]           # endpoint definition (may repeat)
// [[route]]              # route rule (may repeat)
// ```

use std::collections::{HashMap, HashSet};

use anyhow::{bail, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::keys::{Market, OrderClass};
use super::matcher::{AccountPattern, ClassPattern, MarketPattern, RouteRule, RuleIndex};
use super::{Endpoint, EndpointId, EndpointKind, EndpointSlot, RouteTable};

/// Policy when no route matches an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoMatchPolicy {
    /// Reject the order.
    ///
    /// Default. A missing route indicates a configuration gap; silently using a
    /// default endpoint could delay discovery until reconciliation.
    Reject,
    /// Route through `default_endpoint`.
    Default,
}

/// Policy when an instrument's market is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownMarketPolicy {
    /// Reject the order (default).
    Reject,
    /// Treat it as the specified market.
    Assume(Market),
}

/// Built-in default endpoint cap.
const DEFAULT_MAX_ENDPOINTS: usize = 64;

/// Built-in default total outbox budget in bytes.
const DEFAULT_OUTBOX_TOTAL_BUDGET: usize = 1024 * 1024 * 1024;

/// Built-in defaults for endpoint channel parameters.
const DEFAULT_SHARDS: usize = 2;
const DEFAULT_SLOTS_PER_SHARD: usize = 2;
const DEFAULT_OUTBOX_HIGH_WATER: usize = 32 * 1024 * 1024;
const DEFAULT_OUTBOX_WAIT_MS: u64 = 10_000;

// ============================================================
// Raw configuration shape, used only for deserialization, without semantic validation.
// ============================================================

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    order_routing: RawGlobal,
    #[serde(default)]
    endpoint_defaults: RawDefaults,
    #[serde(default)]
    endpoint: Vec<RawEndpoint>,
    #[serde(default)]
    route: Vec<RawRoute>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGlobal {
    /// Detects the presence of an `enabled` line; it is not an enable switch.
    ///
    /// The route table is always active. `false` implies a nonexistent bypass path
    /// and prevents startup. `true` matches actual behavior, so loading succeeds
    /// and the caller can recommend removing the line.
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    on_no_match: Option<String>,
    #[serde(default)]
    on_unknown_market: Option<String>,
    #[serde(default)]
    default_endpoint: Option<String>,
    #[serde(default)]
    max_endpoints: Option<usize>,
    #[serde(default)]
    outbox_total_budget_bytes: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDefaults {
    shards: Option<usize>,
    slots_per_shard: Option<usize>,
    outbox_high_water_bytes: Option<usize>,
    outbox_wait_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEndpoint {
    name: String,
    kind: String,
    addr: String,
    shards: Option<usize>,
    slots_per_shard: Option<usize>,
    outbox_high_water_bytes: Option<usize>,
    outbox_wait_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoute {
    id: String,
    account: String,
    /// Order class pattern corresponding to [`OrderClass`].
    ///
    /// Explicit classes are strings (`"0"`, `"1"`, `"2"`), like `"special"` and `"*"`.
    /// A single field with mixed numeric and string forms complicates configuration audits.
    order: String,
    market: String,
    endpoint: String,
    /// Whether to fall back to the next matching rule if the endpoint is disconnected;
    /// defaults to `false` when omitted.
    ///
    /// This field accepts a bare boolean. The `order` field uses strings because
    /// it has numeric codes, `special`, and `*`; a boolean has no such variants.
    /// Cross-environment audits would also flag `true` versus `"true"` as drift.
    #[serde(default)]
    fallback: Option<bool>,
}

// ============================================================
// Loading.
// ============================================================

/// Build a route table from configuration text; callers must refuse startup on validation failure.
pub fn load_from_str(content: &str) -> Result<RouteTable> {
    let raw: RawFile = toml::from_str(content).map_err(annotate_toml_error)?;

    if raw.order_routing.enabled == Some(false) {
        bail!(
            "[order_routing] enabled = false: no single-destination bypass exists; the route table is always active.\
             Remove this line and verify that [[route]] rules define the intended order destinations"
        );
    }

    let max_endpoints = raw.order_routing.max_endpoints.unwrap_or(DEFAULT_MAX_ENDPOINTS);
    let outbox_budget = raw
        .order_routing
        .outbox_total_budget_bytes
        .unwrap_or(DEFAULT_OUTBOX_TOTAL_BUDGET);

    let on_no_match = parse_no_match(raw.order_routing.on_no_match.as_deref())?;
    let on_unknown_market = parse_unknown_market(raw.order_routing.on_unknown_market.as_deref())?;

    let endpoints = build_endpoints(&raw, max_endpoints)?;
    let (by_id, by_name) = index_endpoints(&endpoints)?;
    let (index_slot, slot_addrs) = build_slots(&endpoints)?;

    check_outbox_budget(&endpoints, &index_slot, &slot_addrs, outbox_budget)?;

    let rules = build_rules(&raw, &by_name)?;
    check_required_rules(&rules)?;
    check_no_inert_fallback(&rules)?;

    let default_endpoint = match raw.order_routing.default_endpoint.as_deref() {
        Some(name) => {
            let Some(idx) = by_name.get(name) else {
                bail!("[order_routing] default_endpoint refers to an unknown endpoint: {name}");
            };
            Some(endpoints[*idx].id())
        }
        None => None,
    };
    if on_no_match == NoMatchPolicy::Default && default_endpoint.is_none() {
        bail!("[order_routing] on_no_match = \"default\" requires default_endpoint");
    }

    Ok(RouteTable {
        residual_enabled_key: raw.order_routing.enabled.is_some(),
        on_no_match,
        on_unknown_market,
        default_endpoint,
        endpoints,
        by_id,
        by_name,
        index_slot,
        slot_addrs,
        rules,
        digest: digest_of(content),
    })
}

/// Add a practical hint to TOML type errors.
///
/// Serde reports a type mismatch when a boolean receives a string. Preserve its
/// line number and field path, and add a hint to remove the quotes.
fn annotate_toml_error(e: toml::de::Error) -> anyhow::Error {
    let raw = e.to_string();
    if raw.contains("fallback") {
        return anyhow::anyhow!(
            "{raw}\nHint: [[route]] fallback is a boolean. Use fallback = true or \
             fallback = false without quotes."
        );
    }
    anyhow::Error::new(e)
}

fn parse_no_match(raw: Option<&str>) -> Result<NoMatchPolicy> {
    match raw.unwrap_or("reject").trim().to_ascii_lowercase().as_str() {
        "reject" => Ok(NoMatchPolicy::Reject),
        "default" => Ok(NoMatchPolicy::Default),
        other => bail!("[order_routing] invalid on_no_match value: {other} (use reject or default)"),
    }
}

fn parse_unknown_market(raw: Option<&str>) -> Result<UnknownMarketPolicy> {
    let s = raw.unwrap_or("reject").trim().to_ascii_lowercase();
    match s.as_str() {
        "reject" => Ok(UnknownMarketPolicy::Reject),
        other => match Market::parse(other) {
            Some(m) => Ok(UnknownMarketPolicy::Assume(m)),
            None => bail!("[order_routing] invalid on_unknown_market value: {other} (use reject, fx, or cna)"),
        },
    }
}

fn build_endpoints(raw: &RawFile, max_endpoints: usize) -> Result<Vec<Endpoint>> {
    if raw.endpoint.is_empty() {
        bail!("route table defines no [[endpoint]] entries");
    }
    if raw.endpoint.len() > max_endpoints {
        bail!(
            "endpoint count {} exceeds max_endpoints = {}; each endpoint consumes connections and outbox capacity.\
             Verify that this many endpoints are needed before raising the cap",
            raw.endpoint.len(),
            max_endpoints
        );
    }

    let d = &raw.endpoint_defaults;
    let mut out = Vec::with_capacity(raw.endpoint.len());
    for e in &raw.endpoint {
        let Some(kind) = EndpointKind::parse(&e.kind) else {
            bail!(
                "endpoint {} has invalid kind: {} (use default or vendor)",
                e.name,
                e.kind
            );
        };
        if e.name.trim().is_empty() {
            bail!("endpoint name cannot be empty");
        }
        if e.addr.trim().is_empty() {
            bail!("endpoint {} addr cannot be empty", e.name);
        }

        let shards = e.shards.or(d.shards).unwrap_or(DEFAULT_SHARDS).max(1);
        let slots_per_shard = e
            .slots_per_shard
            .or(d.slots_per_shard)
            .unwrap_or(DEFAULT_SLOTS_PER_SHARD)
            .max(1);

        out.push(Endpoint {
            name: e.name.clone(),
            kind,
            addr: e.addr.clone(),
            shards,
            slots_per_shard,
            outbox_high_water_bytes: e
                .outbox_high_water_bytes
                .or(d.outbox_high_water_bytes)
                .unwrap_or(DEFAULT_OUTBOX_HIGH_WATER),
            outbox_wait_ms: e.outbox_wait_ms.or(d.outbox_wait_ms).unwrap_or(DEFAULT_OUTBOX_WAIT_MS),
        });
    }
    Ok(out)
}

/// Build ID and name indexes, checking for unique names, ID collisions, and sentinel IDs.
fn index_endpoints(endpoints: &[Endpoint]) -> Result<(HashMap<EndpointId, usize>, HashMap<String, usize>)> {
    let mut by_id: HashMap<EndpointId, usize> = HashMap::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();

    for (i, e) in endpoints.iter().enumerate() {
        if by_name.insert(e.name.clone(), i).is_some() {
            bail!("duplicate endpoint name: {}", e.name);
        }
        let id = e.id();
        if id.is_none() {
            bail!(
                "endpoint {} hashes to ID zero, which conflicts with the no-affinity sentinel;\
                 its order affinities would be recomputed as unassigned. Rename the endpoint",
                e.name
            );
        }
        if let Some(prev) = by_id.insert(id, i) {
            bail!(
                "endpoint IDs collide for {} and {}; their order affinities would interfere. Rename one endpoint",
                e.name,
                endpoints[prev].name
            );
        }
    }
    Ok((by_id, by_name))
}

/// Build connection slots for distinct addresses; endpoints sharing an address
/// must use identical channel parameters.
///
/// Connection resources are keyed by address to avoid duplicate connections and
/// outboxes to the same host. Endpoint IDs remain distinct for precise order affinity.
fn build_slots(endpoints: &[Endpoint]) -> Result<(Vec<EndpointSlot>, Vec<String>)> {
    let mut addr_slot: HashMap<String, EndpointSlot> = HashMap::new();
    let mut slot_addrs: Vec<String> = Vec::new();
    let mut index_slot: Vec<EndpointSlot> = Vec::with_capacity(endpoints.len());
    let mut slot_owner: Vec<usize> = Vec::new();

    for (i, e) in endpoints.iter().enumerate() {
        match addr_slot.get(&e.addr) {
            Some(slot) => {
                let owner = &endpoints[slot_owner[slot.0]];
                if owner.shards != e.shards
                    || owner.slots_per_shard != e.slots_per_shard
                    || owner.outbox_high_water_bytes != e.outbox_high_water_bytes
                    || owner.outbox_wait_ms != e.outbox_wait_ms
                {
                    bail!(
                        "endpoints {} and {} share address {} but have different channel parameters;\
                         one connection set cannot satisfy both configurations",
                        e.name,
                        owner.name,
                        e.addr
                    );
                }
                index_slot.push(*slot);
            }
            None => {
                let slot = EndpointSlot(slot_addrs.len());
                addr_slot.insert(e.addr.clone(), slot);
                slot_addrs.push(e.addr.clone());
                slot_owner.push(i);
                index_slot.push(slot);
            }
        }
    }
    Ok((index_slot, slot_addrs))
}

/// Require the sum of outbox caps to stay within the budget.
///
/// The cap bounds extra memory if every downstream endpoint disconnects. Validate
/// explicit caps instead of automatically splitting the budget, which would silently
/// shrink existing endpoint buffers whenever another endpoint is added.
fn check_outbox_budget(
    endpoints: &[Endpoint],
    index_slot: &[EndpointSlot],
    slot_addrs: &[String],
    budget: usize,
) -> Result<()> {
    let mut per_slot: Vec<Option<usize>> = vec![None; slot_addrs.len()];
    for (i, e) in endpoints.iter().enumerate() {
        per_slot[index_slot[i].0] = Some(e.outbox_high_water_bytes);
    }
    let total: usize = per_slot.iter().flatten().sum();
    if total > budget {
        bail!(
            "combined outbox caps of {} bytes exceed outbox_total_budget_bytes = {} bytes;\
             this is the worst-case memory use if all downstream endpoints disconnect.\
             Reduce endpoint outbox_high_water_bytes or raise the budget",
            total,
            budget
        );
    }
    Ok(())
}

fn build_rules(raw: &RawFile, by_name: &HashMap<String, usize>) -> Result<RuleIndex> {
    let mut rules = Vec::with_capacity(raw.route.len());
    let mut seen_id: HashSet<&str> = HashSet::new();
    let mut seen_key: HashMap<String, &str> = HashMap::new();

    for r in &raw.route {
        if !seen_id.insert(r.id.as_str()) {
            bail!("duplicate route rule ID: {}", r.id);
        }
        if !by_name.contains_key(&r.endpoint) {
            bail!("route rule {} refers to an unknown endpoint: {}", r.id, r.endpoint);
        }

        let account = parse_account_pattern(&r.account, &r.id)?;
        let class = parse_class_pattern(&r.order, &r.id)?;
        let market = parse_market_pattern(&r.market, &r.id)?;

        let rule = RouteRule {
            id: r.id.clone(),
            account,
            class,
            market,
            endpoint: r.endpoint.clone(),
            fallback: r.fallback.unwrap_or(false),
        };
        if let Some(prev) = seen_key.insert(rule.dedup_key(), r.id.as_str()) {
            bail!(
                "route rules {} and {} have identical (account, order, market) keys;\
                 overlapping rules cannot be ranked",
                r.id,
                prev
            );
        }
        rules.push(rule);
    }
    Ok(RuleIndex::build(rules))
}

fn parse_account_pattern(raw: &str, rule_id: &str) -> Result<AccountPattern> {
    let s = raw.trim();
    if s == "*" {
        return Ok(AccountPattern::Any);
    }
    if let Some(prefix) = s.strip_suffix('*') {
        if prefix.is_empty() {
            return Ok(AccountPattern::Any);
        }
        if prefix.len() >= AccountPattern::FULL_ACCOUNT_LEN {
            bail!(
                "route rule {rule_id} account prefix \"{prefix}\" is as long as a full account;\
                 it ties an exact account in specificity. Use the full account instead"
            );
        }
        return Ok(AccountPattern::Prefix(prefix.to_string()));
    }
    if s.len() != AccountPattern::FULL_ACCOUNT_LEN {
        bail!(
            "route rule {rule_id} account \"{s}\" is neither a {}-character full account nor a prefix pattern",
            AccountPattern::FULL_ACCOUNT_LEN
        );
    }
    Ok(AccountPattern::Exact(s.to_string()))
}

/// Parse the `order` field.
///
/// Explicit classes also use strings (`"0"`, `"1"`, `"2"`). TOML permits mixed
/// integer and string types across entries, which complicates key-by-key audits.
fn parse_class_pattern(raw: &str, rule_id: &str) -> Result<ClassPattern> {
    let s = raw.trim();
    match s.to_ascii_lowercase().as_str() {
        "*" => Ok(ClassPattern::Any),
        "special" => Ok(ClassPattern::Special),
        _ => match s.parse::<u8>() {
            Ok(v) => Ok(ClassPattern::Exact(OrderClass::from_code(v))),
            Err(_) => bail!(
                "route rule {rule_id} has invalid order class: {s}\
                 (use class codes such as \"0\", \"1\", \"2\", or \"special\" or \"*\")"
            ),
        },
    }
}

fn parse_market_pattern(raw: &str, rule_id: &str) -> Result<MarketPattern> {
    let s = raw.trim();
    if s == "*" {
        return Ok(MarketPattern::Any);
    }
    match Market::parse(s) {
        Some(m) => Ok(MarketPattern::Exact(m)),
        None => bail!("route rule {rule_id} has invalid market: {s} (use fx, cna, or *)"),
    }
}

/// Both markets need a matching rule for basic orders, or that market's basic orders cannot route.
fn check_required_rules(rules: &RuleIndex) -> Result<()> {
    const PROBE_ACCOUNT: &str = "00000000000";
    for market in [Market::Fx, Market::CnA] {
        if rules.resolve(PROBE_ACCOUNT, OrderClass::Basic, market).is_none() {
            bail!(
                "route table lacks a rule for basic orders in {}; all basic orders in that market would be unroutable",
                market.as_str()
            );
        }
    }
    Ok(())
}

/// Reject startup if `fallback = true` has no lower-priority rule to use.
///
/// An inert fallback flag looks valid but acts as if unset, with the mismatch
/// exposed only when an endpoint fails. Load-time validation prevents this.
///
/// For each flagged rule, representative probe keys test whether a less specific
/// rule matches the same order. One successful probe suffices. One account probe
/// covers all less specific account prefixes or wildcards; class and market values
/// are few enough to enumerate.
fn check_no_inert_fallback(rules: &RuleIndex) -> Result<()> {
    for rule in rules.iter() {
        if !rule.fallback {
            continue;
        }
        let limit = Some(rule.specificity());
        let account = probe_account(&rule.account);
        let has_next = probe_classes(rule.class).iter().any(|&class| {
            probe_markets(rule.market)
                .iter()
                .any(|&market| rules.resolve_below(&account, class, market, limit).is_some())
        });
        if !has_next {
            bail!(
                "route rule {} sets fallback = true but is the last matching rule for all its orders;\
                 no lower-priority rule can take over, so the flag has no effect.\
                 Remove fallback or add a broader rule",
                rule.id
            );
        }
    }
    Ok(())
}

/// Representative account probe: pad prefixes to full length and use a synthetic value for `*`.
fn probe_account(pattern: &AccountPattern) -> String {
    const PROBE_ACCOUNT: &str = "00000000000";
    match pattern {
        AccountPattern::Exact(a) => a.clone(),
        AccountPattern::Prefix(p) => {
            let mut s = p.clone();
            while s.len() < AccountPattern::FULL_ACCOUNT_LEN {
                s.push('0');
            }
            s
        }
        AccountPattern::Any => PROBE_ACCOUNT.to_string(),
    }
}

/// Representative order class probes.
///
/// Probe `Special` with two nonbasic classes and `Any` with basic and nonbasic
/// classes. Otherwise a fallback in the untested subset could appear inert.
fn probe_classes(pattern: ClassPattern) -> Vec<OrderClass> {
    match pattern {
        ClassPattern::Exact(c) => vec![c],
        ClassPattern::Special => vec![OrderClass::Other(1), OrderClass::Other(2)],
        ClassPattern::Any => vec![OrderClass::Basic, OrderClass::Other(1)],
    }
}

/// Representative market probes.
fn probe_markets(pattern: MarketPattern) -> Vec<Market> {
    match pattern {
        MarketPattern::Exact(m) => vec![m],
        MarketPattern::Any => vec![Market::Fx, Market::CnA],
    }
}

/// Digest of configuration content, ignoring comments and whitespace differences,
/// for checking that nodes loaded the same settings.
fn digest_of(content: &str) -> String {
    let normalized: String = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let hash = Sha256::digest(normalized.as_bytes());
    hash.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
[order_routing]

[[endpoint]]
name = "ep_a"
kind = "default"
addr = "192.0.2.1:9999"

[[route]]
id = "fx"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a"

[[route]]
id = "cna"
account = "*"
order = "0"
market = "cna"
endpoint = "ep_a"
"#;

    fn with(extra: &str) -> String {
        format!("{MINIMAL}{extra}")
    }

    #[test]
    fn minimal_config_loads() {
        let t = load_from_str(MINIMAL).unwrap();
        assert_eq!(t.endpoint_count(), 1);
        assert_eq!(t.rule_count(), 2);
        assert_eq!(t.on_no_match, NoMatchPolicy::Reject);
        assert_eq!(t.on_unknown_market, UnknownMarketPolicy::Reject);
    }

    /// Insert a setting under `[order_routing]`.
    fn with_global(line: &str) -> String {
        let cfg = MINIMAL.replacen("[order_routing]\n", &format!("[order_routing]\n{line}\n"), 1);
        assert_ne!(cfg, MINIMAL, "replacement failed; test precondition is invalid");
        cfg
    }

    /// Absence of `enabled` is normal; loading succeeds without a notice.
    #[test]
    fn absent_enabled_key_loads_without_notice() {
        let t = load_from_str(MINIMAL).expect("configuration without enabled should load");
        assert!(!t.has_residual_enabled_key());
    }

    /// `enabled = false` implies a nonexistent bypass path, so startup is rejected
    /// with actionable guidance.
    #[test]
    fn residual_enabled_false_is_rejected() {
        let err = load_from_str(&with_global("enabled = false")).unwrap_err().to_string();
        assert!(err.contains("no single-destination bypass exists"), "{err}");
        assert!(
            err.contains("Remove this line"),
            "error lacks actionable guidance: {err}"
        );
        assert!(
            err.contains("[[route]] rules"),
            "error lacks actionable guidance: {err}"
        );
    }

    /// `enabled = true` matches actual behavior; loading succeeds and flags the leftover key.
    #[test]
    fn residual_enabled_true_loads_and_is_flagged() {
        let t = load_from_str(&with_global("enabled = true")).expect("enabled = true should load");
        assert!(t.has_residual_enabled_key());
        let baseline = load_from_str(MINIMAL).unwrap();
        assert_eq!(t.endpoint_count(), baseline.endpoint_count());
        assert_eq!(t.rule_count(), baseline.rule_count());
        assert_eq!(t.on_no_match, baseline.on_no_match);
        assert_eq!(t.on_unknown_market, baseline.on_unknown_market);
    }

    #[test]
    fn defaults_apply_to_endpoints() {
        let t = load_from_str(MINIMAL).unwrap();
        let ep = t.endpoint_by_name("ep_a").unwrap();
        assert_eq!(ep.shards, DEFAULT_SHARDS);
        assert_eq!(ep.slots_per_shard, DEFAULT_SLOTS_PER_SHARD);
        assert_eq!(ep.outbox_high_water_bytes, DEFAULT_OUTBOX_HIGH_WATER);
        assert_eq!(ep.outbox_wait_ms, DEFAULT_OUTBOX_WAIT_MS);
    }

    #[test]
    fn rejects_dangling_endpoint_reference() {
        let cfg = with(
            r#"
[[route]]
id = "bad"
account = "*"
order = "1"
market = "*"
endpoint = "nope"
"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("unknown endpoint"), "{err}");
    }

    #[test]
    fn rejects_duplicate_rule_id() {
        let cfg = with(
            r#"
[[route]]
id = "fx"
account = "*"
order = "1"
market = "*"
endpoint = "ep_a"
"#,
        );
        assert!(load_from_str(&cfg)
            .unwrap_err()
            .to_string()
            .contains("duplicate route rule ID"));
    }

    #[test]
    fn rejects_duplicate_rule_triple() {
        let cfg = with(
            r#"
[[route]]
id = "fx_again"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a"
"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("identical"), "{err}");
    }

    #[test]
    fn rejects_duplicate_endpoint_name() {
        let cfg = with(
            r#"
[[endpoint]]
name = "ep_a"
kind = "default"
addr = "192.0.2.9:9999"
"#,
        );
        assert!(load_from_str(&cfg)
            .unwrap_err()
            .to_string()
            .contains("duplicate endpoint name"));
    }

    /// A prefix as long as a full account ties an exact account in specificity.
    #[test]
    fn rejects_account_prefix_as_long_as_full_account() {
        let cfg = with(
            r#"
[[route]]
id = "long_prefix"
account = "A0010483206*"
order = "1"
market = "*"
endpoint = "ep_a"
"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("as long as a full account"), "{err}");
    }

    #[test]
    fn rejects_missing_basic_market_rule() {
        let cfg = r#"
[order_routing]

[[endpoint]]
name = "ep_a"
kind = "default"
addr = "192.0.2.1:9999"

[[route]]
id = "fx_only"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a"
"#;
        let err = load_from_str(cfg).unwrap_err().to_string();
        assert!(err.contains("cna"), "{err}");
    }

    #[test]
    fn rejects_endpoint_count_over_limit() {
        let mut cfg = String::from(
            r#"
[order_routing]
max_endpoints = 1

[[route]]
id = "fx"
account = "*"
order = "0"
market = "fx"
endpoint = "ep0"

[[route]]
id = "cna"
account = "*"
order = "0"
market = "cna"
endpoint = "ep0"
"#,
        );
        for i in 0..2 {
            cfg.push_str(&format!(
                "\n[[endpoint]]\nname = \"ep{i}\"\nkind = \"default\"\naddr = \"192.0.2.{i}:9999\"\n"
            ));
        }
        assert!(load_from_str(&cfg).unwrap_err().to_string().contains("max_endpoints"));
    }

    #[test]
    fn rejects_outbox_budget_overrun() {
        let cfg = r#"
[order_routing]
outbox_total_budget_bytes = 1000

[[endpoint]]
name = "ep_a"
kind = "default"
addr = "192.0.2.1:9999"
outbox_high_water_bytes = 2000

[[route]]
id = "fx"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a"

[[route]]
id = "cna"
account = "*"
order = "0"
market = "cna"
endpoint = "ep_a"
"#;
        let err = load_from_str(cfg).unwrap_err().to_string();
        assert!(err.contains("outbox_total_budget_bytes"), "{err}");
    }

    #[test]
    fn rejects_shared_address_with_conflicting_channel_params() {
        let cfg = with(
            r#"
[[endpoint]]
name = "ep_b"
kind = "default"
addr = "192.0.2.1:9999"
shards = 8
"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("different channel parameters"), "{err}");
    }

    /// `order` accepts only strings; numeric-looking class codes need quotes.
    #[test]
    fn rejects_bare_integer_order_value() {
        let cfg = MINIMAL.replace(r#"order = "0""#, "order = 0");
        assert!(load_from_str(&cfg).is_err(), "unquoted order should be rejected");
    }

    #[test]
    fn rejects_unparsable_order_value() {
        let cfg = MINIMAL.replace(r#"order = "0""#, r#"order = "basic""#);
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("invalid order class"), "{err}");
    }

    #[test]
    fn rejects_invalid_policy_values() {
        for (key, value) in [("on_no_match", "nope"), ("on_unknown_market", "moon")] {
            let cfg = with_global(&format!("{key} = \"{value}\""));
            assert!(load_from_str(&cfg).is_err(), "{key} = {value} should be rejected");
        }
    }

    #[test]
    fn default_policy_requires_default_endpoint() {
        let cfg = with_global("on_no_match = \"default\"");
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("default_endpoint"), "{err}");
    }

    #[test]
    fn unknown_market_can_assume_a_market() {
        let cfg = with_global("on_unknown_market = \"fx\"");
        let t = load_from_str(&cfg).unwrap();
        assert_eq!(t.on_unknown_market, UnknownMarketPolicy::Assume(Market::Fx));
    }

    #[test]
    fn digest_ignores_comments_and_blank_lines() {
        let a = load_from_str(MINIMAL).unwrap();
        let commented = format!("# Description\n\n{MINIMAL}\n\n#  End note\n");
        let b = load_from_str(&commented).unwrap();
        assert_eq!(a.digest(), b.digest());
    }

    /// A rule without fallback rejects orders when its endpoint is down.
    #[test]
    fn down_endpoint_is_rejected_not_rerouted() {
        let cfg = with(
            r#"
[[endpoint]]
name = "ep_b"
kind = "default"
addr = "192.0.2.2:9999"
"#,
        );
        let t = load_from_str(&cfg).unwrap();
        let a = t.endpoint_by_name("ep_a").unwrap().id();
        let up = |e: EndpointId| e != a;
        assert_eq!(
            t.resolve_for_new_order("00000000000", OrderClass::Basic, Market::Fx, &up),
            Err(super::super::RejectReason::LinkDown)
        );
    }

    /// Omitted fallback means false, so only rules that need it must specify it.
    #[test]
    fn fallback_defaults_to_false() {
        let t = load_from_str(MINIMAL).unwrap();
        assert!(t.rules().all(|r| !r.fallback), "missing fallback must default to false");
    }

    /// Fallback accepts a bare boolean; a quoted string fails with actionable guidance.
    #[test]
    fn fallback_as_string_is_rejected() {
        let cfg = with(
            r#"
[[route]]
id = "quoted"
account = "A001*"
order = "*"
market = "*"
endpoint = "ep_a"
fallback = "true"
"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("without quotes"), "error lacks actionable guidance: {err}");
    }

    /// Reject an inert fallback and identify its rule in the error.
    #[test]
    fn inert_fallback_is_rejected() {
        let cfg = MINIMAL.replace(
            r#"id = "fx"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a""#,
            r#"id = "fx"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a"
fallback = true"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("fx"), "error should name the rule ID: {err}");
        assert!(err.contains("flag has no effect"), "{err}");
    }

    /// A class or market wildcard is not inert if any subset has a fallback rule.
    ///
    /// A single probe could falsely classify it as inert and prevent startup.
    #[test]
    fn inert_fallback_probe_covers_special_and_market_wildcards() {
        let cfg = with(
            r#"
[[endpoint]]
name = "ep_b"
kind = "vendor"
addr = "192.0.2.2:9999"

[[route]]
id = "fund_all"
account = "A001*"
order = "*"
market = "*"
endpoint = "ep_b"
fallback = true
"#,
        );
        // Only basic orders in FX/CNA have lower-priority rules; one successful
        // probe is enough to establish that fallback can apply.
        let t = load_from_str(&cfg).expect("fallback flag should not be considered inert");
        assert_eq!(t.rule_count(), 3);
    }

    /// Rules differing only in fallback still match the same orders and are duplicates.
    #[test]
    fn rules_differing_only_in_fallback_are_still_duplicates() {
        let cfg = with(
            r#"
[[route]]
id = "fx_again"
account = "*"
order = "0"
market = "fx"
endpoint = "ep_a"
fallback = true
"#,
        );
        let err = load_from_str(&cfg).unwrap_err().to_string();
        assert!(err.contains("identical"), "{err}");
    }
}
