// Route rule matching: the most specific rule wins
//
// # Why not "file order, first match wins"
//
// The last time this path got it wrong, orders were sent to the wrong downstream
// host. Under first-match semantics, a rule appended at the bottom of the table
// can be silently shadowed by a wildcard rule above it — the config looks
// perfectly legal to every validation tool, and the mistake only surfaces
// mid-session as "some clients' orders went to the wrong place".
//
// Most-specific-wins turns "two rules overlap" into a decidable, discrete fact:
// identical triples are a fatal error at load time; every other overlap is settled
// by specificity, independent of declaration order.
//
// # The specificity ordering
//
// Take the lexicographic maximum of the `(account specificity, class specificity,
// market specificity)` triple:
//
// ```text
// account specificity = 11             full 11-character account
//                     = prefix length  prefixes like "A001*" (without the *)
//                     = 0              "*"
// class specificity   = 2 exact class / 1 group "special" / 0 "*"
// market specificity  = 1 fx|cna / 0 "*"
// ```
//
// Account ranks first because "a dedicated-line rule for a specific fund or
// account" is semantically meant to override the general rules; the operator's
// intent when writing that rule is unambiguous.
//
// # The bucket index only narrows the candidate set; it does not decide the winner
//
// Once the rule count grows, a linear scan of the whole table is undesirable, so
// rules are bucketed by `(class pattern, market pattern)`. But **bucket traversal
// order must not replace the comparison order** — that would defeat specificity on
// the account dimension:
//
// ```text
// rule A: account="A001*"  class="*"   market="*"     → (4, 0, 0)
// rule B: account="*"      class=0     market="fx"    → (0, 2, 1)
// query: a regular FX order from an account starting with A001 (both rules match)
// ```
//
// The correct answer is A; "check the (class=0, fx) bucket first and return on a
// hit" would pick B, silently disabling the fund dedicated-line rule. So a query
// visits every applicable bucket, takes the first matching candidate in each, and
// only then compares triples to take the maximum.
//
// # The specificity of a match set is a strict total order (the sole basis of the fallback chain)
//
// Fix a query key `(a, c, m)`. Suppose rules R and S both match it and
// `spec(R) == spec(S)`:
//
// - **Account dimension**: an account pattern matching `a` can only be `Exact(a)`
//   (specificity 11, at most one rule), `Prefix(p)` where `p` is a prefix of `a`
//   and `|p| < 11` (specificity `|p|`; two prefixes of equal length that both match
//   `a` must be the same string), or `Any` (specificity 0). The three specificities
//   never overlap, so **equal specificity ⇒ same account pattern**. `|p| < 11` is
//   enforced at load time: a prefix as long as a full account is rejected at
//   startup, precisely because it would tie with a full account and leave no winner.
// - **Class dimension**: patterns matching `c` are ⊆ `{Exact(c), Special (only when
//   c is not a regular order), Any}`; specificities 2 / 1 / 0 are all distinct ⇒
//   equal specificity ⇒ same pattern.
// - **Market dimension**: ⊆ `{Exact(m), Any}`; specificities 1 / 0 ⇒ same reasoning.
//
// Across all three dimensions: `spec(R) == spec(S)` ⇒ R and S have identical
// patterns on all three dimensions ⇒ `R.dedup_key() == S.dedup_key()` ⇒ the two
// rules are rejected at load time as duplicate definitions. So for a rule table
// that passed load validation, the specificities of the match set for any query
// key form a **strict total order**: no ties, the "next-best rule" is uniquely
// determined, and [`RuleIndex::resolve_below`] needs no supplementary tiebreaker.
//
// This property is also the hidden cost of "relaxing the account prefix length
// limit": allowing a prefix of length 11 would tie `Prefix` with `Exact`, the
// total order would break immediately, and nothing in the account pattern parsing
// function itself would reveal the consequence.
//
// # Specificity is also the termination argument for the fallback chain
//
// The fallback chain re-queries with "the previous level's specificity" as the
// upper bound ([`RuleIndex::resolve_below`]). Specificity strictly decreases and
// the candidate set is finite, so fallback must terminate in finitely many steps —
// **it is structurally impossible to cycle** — which is exactly why no (arbitrary)
// cap on chain length is needed, or appropriate.

use std::collections::HashMap;

use super::keys::{Market, OrderClass};

/// Account match pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountPattern {
    /// Exact 11-character account ID.
    Exact(String),
    /// Prefix (written as `"A001*"` in configuration; stored without `*`).
    Prefix(String),
    /// All accounts.
    Any,
}

impl AccountPattern {
    /// Exact account ID length; a prefix must be shorter to avoid tying `Exact`.
    pub const FULL_ACCOUNT_LEN: usize = 11;

    /// Whether the pattern matches an account.
    pub fn matches(&self, full_account: &str) -> bool {
        match self {
            AccountPattern::Exact(a) => a == full_account,
            AccountPattern::Prefix(p) => full_account.starts_with(p.as_str()),
            AccountPattern::Any => true,
        }
    }

    /// Specificity score; larger values are more specific.
    pub fn specificity(&self) -> usize {
        match self {
            AccountPattern::Exact(_) => Self::FULL_ACCOUNT_LEN,
            AccountPattern::Prefix(p) => p.len(),
            AccountPattern::Any => 0,
        }
    }
}

/// Order class match pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClassPattern {
    /// Exact class.
    Exact(OrderClass),
    /// Any non-general order (nonzero class code).
    Special,
    /// All classes.
    Any,
}

impl ClassPattern {
    pub fn matches(&self, class: OrderClass) -> bool {
        match self {
            ClassPattern::Exact(c) => *c == class,
            ClassPattern::Special => class.is_special(),
            ClassPattern::Any => true,
        }
    }

    pub fn specificity(&self) -> usize {
        match self {
            ClassPattern::Exact(_) => 2,
            ClassPattern::Special => 1,
            ClassPattern::Any => 0,
        }
    }
}

/// Market match pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MarketPattern {
    Exact(Market),
    Any,
}

impl MarketPattern {
    pub fn matches(&self, market: Market) -> bool {
        match self {
            MarketPattern::Exact(m) => *m == market,
            MarketPattern::Any => true,
        }
    }

    pub fn specificity(&self) -> usize {
        match self {
            MarketPattern::Exact(_) => 1,
            MarketPattern::Any => 0,
        }
    }
}

/// Individual routing rule.
#[derive(Debug, Clone)]
pub struct RouteRule {
    /// Stable short label from configuration, used as an array key by audit tools;
    /// it does not affect matching.
    pub id: String,
    pub account: AccountPattern,
    pub class: ClassPattern,
    pub market: MarketPattern,
    /// Destination endpoint name when the rule matches.
    pub endpoint: String,
    /// Whether an unreachable endpoint may hand an order to the next matching rule
    /// with strictly lower specificity.
    ///
    /// Authorization belongs to **this level**, not the receiving level: `false`
    /// means reject covered orders instead of rerouting them. An omitted setting is false.
    ///
    /// New, cancel, and replace requests share the same chain and authorization.
    /// New orders enter at the top; cancel and replace requests enter at the sticky
    /// route's level.
    pub fallback: bool,
}

impl RouteRule {
    /// Whether the rule matches a routing key.
    pub fn matches(&self, full_account: &str, class: OrderClass, market: Market) -> bool {
        self.account.matches(full_account) && self.class.matches(class) && self.market.matches(market)
    }

    /// Specificity tuple, compared lexicographically.
    pub fn specificity(&self) -> (usize, usize, usize) {
        (
            self.account.specificity(),
            self.class.specificity(),
            self.market.specificity(),
        )
    }

    /// Natural key for duplicate detection: three identical patterns are a duplicate.
    ///
    /// Deliberately excludes `fallback`: rules differing only in handoff permission
    /// cover exactly the same orders and remain an ambiguous duplicate. The key
    /// identifies which orders a rule covers, not how it handles them.
    pub fn dedup_key(&self) -> String {
        let account = match &self.account {
            AccountPattern::Exact(a) => format!("={a}"),
            AccountPattern::Prefix(p) => format!("^{p}"),
            AccountPattern::Any => "*".to_string(),
        };
        let class = match self.class {
            ClassPattern::Exact(c) => format!("={}", c.as_code()),
            ClassPattern::Special => "special".to_string(),
            ClassPattern::Any => "*".to_string(),
        };
        let market = match self.market {
            MarketPattern::Exact(m) => m.as_str().to_string(),
            MarketPattern::Any => "*".to_string(),
        };
        format!("{account}|{class}|{market}")
    }
}

/// Rule index bucketed by `(class pattern, market pattern)`, with each bucket
/// sorted by descending account specificity.
///
/// Buckets only narrow the candidate set; [`RouteRule::specificity`] determines the winner.
#[derive(Debug, Default)]
pub struct RuleIndex {
    buckets: HashMap<(ClassPattern, MarketPattern), Vec<RouteRule>>,
}

impl RuleIndex {
    /// Builds an index from rules. Within each bucket, the first match after sorting
    /// by descending account specificity is its best candidate.
    pub fn build(rules: Vec<RouteRule>) -> Self {
        let mut buckets: HashMap<(ClassPattern, MarketPattern), Vec<RouteRule>> = HashMap::new();
        for rule in rules {
            buckets.entry((rule.class, rule.market)).or_default().push(rule);
        }
        for bucket in buckets.values_mut() {
            bucket.sort_by_key(|a| std::cmp::Reverse(a.account.specificity()));
        }
        Self { buckets }
    }

    /// Finds the most specific matching rule, or `None` if none matches.
    ///
    /// Takes one candidate from each applicable bucket, then selects the maximum
    /// specificity tuple; bucket iteration order is not a tie breaker.
    pub fn resolve(&self, full_account: &str, class: OrderClass, market: Market) -> Option<&RouteRule> {
        self.resolve_below(full_account, class, market, None)
    }

    /// Finds the most specific matching rule **strictly below `below`**, or `None`.
    ///
    /// `below = None` imposes no upper bound and is equivalent to [`Self::resolve`].
    /// Normal routing therefore follows the same path as before fallback support.
    ///
    /// The fallback chain repeatedly uses the previous rule's specificity as the
    /// upper bound. Specificity strictly decreases over a finite candidate set,
    /// so the chain terminates without cycles. The module's total-order argument
    /// excludes ties, making the next-best rule unique.
    ///
    /// Returns one rule rather than allocating a candidate list. New orders are on
    /// the hot path, and fallback is rarely needed; cursor-style lookup avoids an
    /// allocation when no fallback occurs.
    pub fn resolve_below(
        &self,
        full_account: &str,
        class: OrderClass,
        market: Market,
        below: Option<(usize, usize, usize)>,
    ) -> Option<&RouteRule> {
        let class_pats = [ClassPattern::Exact(class), ClassPattern::Special, ClassPattern::Any];
        let market_pats = [MarketPattern::Exact(market), MarketPattern::Any];

        let mut best: Option<&RouteRule> = None;
        for cp in class_pats {
            // General orders cannot match the Special bucket; skip it.
            if matches!(cp, ClassPattern::Special) && !class.is_special() {
                continue;
            }
            for mp in market_pats {
                let Some(bucket) = self.buckets.get(&(cp, mp)) else {
                    continue;
                };
                // Class and market are fixed within a bucket, and account specificity
                // is descending. After skipping entries above the bound, the first
                // match is the bucket's best candidate.
                let Some(candidate) = bucket
                    .iter()
                    .find(|r| r.account.matches(full_account) && below.is_none_or(|limit| r.specificity() < limit))
                else {
                    continue;
                };
                best = match best {
                    Some(cur) if cur.specificity() >= candidate.specificity() => Some(cur),
                    _ => Some(candidate),
                };
            }
        }
        best
    }

    /// Total number of indexed rules.
    pub fn len(&self) -> usize {
        self.buckets.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    /// Visits all rules in unspecified order.
    pub fn iter(&self) -> impl Iterator<Item = &RouteRule> {
        self.buckets.values().flatten()
    }
}

/// Naive full-table scan used only as a test reference for the bucketed index.
///
/// The reference includes the specificity bound, so comparisons between bucketed
/// and full-table lookup cover the entire fallback chain without a separate case
/// for every level.
#[cfg(test)]
fn resolve_naive_below<'a>(
    rules: &'a [RouteRule],
    full_account: &str,
    class: OrderClass,
    market: Market,
    below: Option<(usize, usize, usize)>,
) -> Option<&'a RouteRule> {
    rules
        .iter()
        .filter(|r| r.matches(full_account, class, market))
        .filter(|r| below.is_none_or(|limit| r.specificity() < limit))
        .max_by_key(|r| r.specificity())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, account: AccountPattern, class: ClassPattern, market: MarketPattern) -> RouteRule {
        RouteRule {
            id: id.to_string(),
            account,
            class,
            market,
            endpoint: id.to_string(),
            fallback: false,
        }
    }

    /// Account specificity ranks first: a dedicated fund rule must
    /// beat a general rule specific only to class or market.
    ///
    /// This case fails if bucket iteration order replaces specificity comparison.
    #[test]
    fn account_prefix_beats_class_and_market_exactness() {
        let rules = vec![
            rule(
                "fund_line",
                AccountPattern::Prefix("A001".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule(
                "global_basic_fx",
                AccountPattern::Any,
                ClassPattern::Exact(OrderClass::Basic),
                MarketPattern::Exact(Market::Fx),
            ),
        ];
        let idx = RuleIndex::build(rules.clone());
        let hit = idx
            .resolve("A0010483206", OrderClass::Basic, Market::Fx)
            .expect("should match");
        assert_eq!(hit.id, "fund_line");
        assert_eq!(
            resolve_naive_below(&rules, "A0010483206", OrderClass::Basic, Market::Fx, None).map(|r| r.id.as_str()),
            Some("fund_line")
        );
    }

    #[test]
    fn exact_account_beats_prefix() {
        let rules = vec![
            rule(
                "prefix",
                AccountPattern::Prefix("A001".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule(
                "exact",
                AccountPattern::Exact("A0010483206".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
        ];
        let idx = RuleIndex::build(rules);
        assert_eq!(
            idx.resolve("A0010483206", OrderClass::Basic, Market::Fx).unwrap().id,
            "exact"
        );
    }

    #[test]
    fn longer_prefix_wins() {
        let rules = vec![
            rule(
                "short",
                AccountPattern::Prefix("A0".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule(
                "long",
                AccountPattern::Prefix("A001".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
        ];
        let idx = RuleIndex::build(rules);
        assert_eq!(
            idx.resolve("A0010483206", OrderClass::Basic, Market::Fx).unwrap().id,
            "long"
        );
    }

    #[test]
    fn special_group_matches_non_basic_orders_only() {
        let rules = vec![rule(
            "special",
            AccountPattern::Any,
            ClassPattern::Special,
            MarketPattern::Any,
        )];
        let idx = RuleIndex::build(rules);
        assert!(idx.resolve("A0010483206", OrderClass::Other(1), Market::Fx).is_some());
        assert!(idx.resolve("A0010483206", OrderClass::Other(2), Market::Fx).is_some());
        assert!(idx.resolve("A0010483206", OrderClass::Other(7), Market::Fx).is_some());
        assert!(idx.resolve("A0010483206", OrderClass::Basic, Market::Fx).is_none());
    }

    #[test]
    fn exact_class_beats_special_group() {
        let rules = vec![
            rule(
                "special_group",
                AccountPattern::Any,
                ClassPattern::Special,
                MarketPattern::Any,
            ),
            rule(
                "oiq_exact",
                AccountPattern::Any,
                ClassPattern::Exact(OrderClass::Other(2)),
                MarketPattern::Any,
            ),
        ];
        let idx = RuleIndex::build(rules);
        assert_eq!(
            idx.resolve("A0010483206", OrderClass::Other(2), Market::Fx).unwrap().id,
            "oiq_exact"
        );
        assert_eq!(
            idx.resolve("A0010483206", OrderClass::Other(1), Market::Fx).unwrap().id,
            "special_group"
        );
    }

    #[test]
    fn no_match_returns_none() {
        let rules = vec![rule(
            "cna_only",
            AccountPattern::Any,
            ClassPattern::Exact(OrderClass::Basic),
            MarketPattern::Exact(Market::CnA),
        )];
        let idx = RuleIndex::build(rules);
        assert!(idx.resolve("A0010483206", OrderClass::Basic, Market::Fx).is_none());
    }

    #[test]
    fn dedup_key_distinguishes_patterns() {
        let a = rule(
            "a",
            AccountPattern::Prefix("A001".into()),
            ClassPattern::Any,
            MarketPattern::Any,
        );
        let b = rule(
            "b",
            AccountPattern::Prefix("A002".into()),
            ClassPattern::Any,
            MarketPattern::Any,
        );
        let c = rule(
            "c",
            AccountPattern::Prefix("A001".into()),
            ClassPattern::Any,
            MarketPattern::Any,
        );
        assert_ne!(a.dedup_key(), b.dedup_key());
        assert_eq!(a.dedup_key(), c.dedup_key());
    }

    /// Fallback rules have strictly decreasing specificity and follow the most-specific-first order.
    #[test]
    fn resolve_below_walks_specificity_descending() {
        let rules = vec![
            rule(
                "exact",
                AccountPattern::Exact("A0010483206".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule(
                "prefix",
                AccountPattern::Prefix("A001".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule("any", AccountPattern::Any, ClassPattern::Any, MarketPattern::Any),
        ];
        let idx = RuleIndex::build(rules);

        let mut walked = Vec::new();
        let mut cursor = idx.resolve("A0010483206", OrderClass::Basic, Market::Fx);
        while let Some(r) = cursor {
            walked.push((r.id.clone(), r.specificity()));
            cursor = idx.resolve_below("A0010483206", OrderClass::Basic, Market::Fx, Some(r.specificity()));
        }

        let ids: Vec<&str> = walked.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["exact", "prefix", "any"]);
        for pair in walked.windows(2) {
            assert!(pair[0].1 > pair[1].1, "specificity must strictly decrease: {walked:?}");
        }
    }

    /// No rule remains below the least specific level.
    #[test]
    fn resolve_below_none_when_exhausted() {
        let rules = vec![rule("any", AccountPattern::Any, ClassPattern::Any, MarketPattern::Any)];
        let idx = RuleIndex::build(rules);
        let last = idx.resolve("A0010483206", OrderClass::Basic, Market::Fx).unwrap();
        assert!(idx
            .resolve_below("A0010483206", OrderClass::Basic, Market::Fx, Some(last.specificity()))
            .is_none());
    }

    /// Unbounded lookup equals `resolve()`; fallback support must not change normal routing.
    #[test]
    fn resolve_is_resolve_below_none() {
        let accounts = ["A0010483206", "A0011000006", "B0012260365"];
        let rules = vec![
            rule(
                "exact",
                AccountPattern::Exact("A0010483206".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule(
                "prefix",
                AccountPattern::Prefix("A001".into()),
                ClassPattern::Any,
                MarketPattern::Any,
            ),
            rule(
                "basic_fx",
                AccountPattern::Any,
                ClassPattern::Exact(OrderClass::Basic),
                MarketPattern::Exact(Market::Fx),
            ),
            rule(
                "special",
                AccountPattern::Any,
                ClassPattern::Special,
                MarketPattern::Any,
            ),
        ];
        let idx = RuleIndex::build(rules);
        for acct in accounts {
            for class in [OrderClass::Basic, OrderClass::Other(1), OrderClass::Other(2)] {
                for market in [Market::Fx, Market::CnA] {
                    assert_eq!(
                        idx.resolve(acct, class, market).map(|r| r.id.as_str()),
                        idx.resolve_below(acct, class, market, None).map(|r| r.id.as_str()),
                        "resolve must equal unbounded resolve_below: acct={acct} class={class:?} market={market:?}"
                    );
                }
            }
        }
    }

    /// Bucketed and full-table lookup must agree for every rule set and query.
    ///
    /// A deterministic pseudorandom sequence generates many cases. Bucketing is a
    /// performance optimization and cannot change semantics. Bounds are included,
    /// covering the entire fallback chain.
    #[test]
    fn bucketed_index_agrees_with_naive_scan() {
        let accounts = ["A0010483206", "A0011000005", "B0012260365", "C9Z90289236"];
        let classes = [
            OrderClass::Basic,
            OrderClass::Other(1),
            OrderClass::Other(2),
            OrderClass::Other(7),
        ];
        let markets = [Market::Fx, Market::CnA];

        let account_pats = [
            AccountPattern::Any,
            AccountPattern::Prefix("A0".into()),
            AccountPattern::Prefix("A001".into()),
            AccountPattern::Prefix("B001".into()),
            AccountPattern::Exact("A0010483206".into()),
        ];
        let class_pats = [
            ClassPattern::Any,
            ClassPattern::Special,
            ClassPattern::Exact(OrderClass::Basic),
            ClassPattern::Exact(OrderClass::Other(2)),
        ];
        let market_pats = [
            MarketPattern::Any,
            MarketPattern::Exact(Market::Fx),
            MarketPattern::Exact(Market::CnA),
        ];

        // A linear congruential generator creates deterministic rule subsets with overlap.
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };

        for _ in 0..400 {
            let n = 1 + next() % 6;
            let mut rules = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for i in 0..n {
                let r = rule(
                    &format!("r{i}"),
                    account_pats[next() % account_pats.len()].clone(),
                    class_pats[next() % class_pats.len()],
                    market_pats[next() % market_pats.len()],
                );
                // Duplicate tuples are rejected at load time and excluded from test data.
                if seen.insert(r.dedup_key()) {
                    rules.push(r);
                }
            }
            let idx = RuleIndex::build(rules.clone());
            for acct in accounts {
                for class in classes {
                    for market in markets {
                        // Walk each fallback level from no bound, comparing with the
                        // full-table scan until the chain ends.
                        let mut below: Option<(usize, usize, usize)> = None;
                        loop {
                            let bucketed = idx.resolve_below(acct, class, market, below).map(|r| r.specificity());
                            let naive =
                                resolve_naive_below(&rules, acct, class, market, below).map(|r| r.specificity());
                            assert_eq!(
                                bucketed, naive,
                                "bucketed and full-table lookup differ: acct={acct} class={class:?} market={market:?} below={below:?} rules={rules:?}"
                            );
                            let Some(spec) = bucketed else { break };
                            // The bound strictly decreases, so the loop terminates.
                            below = Some(spec);
                        }
                    }
                }
            }
        }
    }

    /// For any query, matching rules have distinct specificity, so the next-best rule is unique.
    ///
    /// Load-time tuple deduplication guarantees this property, removing the need
    /// for a fallback tie breaker.
    #[test]
    fn matching_rules_have_distinct_specificity() {
        let accounts = ["A0010483206", "A0011000005", "B0012260365", "C9Z90289236"];
        let classes = [
            OrderClass::Basic,
            OrderClass::Other(1),
            OrderClass::Other(2),
            OrderClass::Other(7),
        ];
        let markets = [Market::Fx, Market::CnA];

        let account_pats = [
            AccountPattern::Any,
            AccountPattern::Prefix("A0".into()),
            AccountPattern::Prefix("A001".into()),
            AccountPattern::Prefix("B001".into()),
            AccountPattern::Exact("A0010483206".into()),
        ];
        let class_pats = [
            ClassPattern::Any,
            ClassPattern::Special,
            ClassPattern::Exact(OrderClass::Basic),
            ClassPattern::Exact(OrderClass::Other(2)),
        ];
        let market_pats = [
            MarketPattern::Any,
            MarketPattern::Exact(Market::Fx),
            MarketPattern::Exact(Market::CnA),
        ];

        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };

        for _ in 0..400 {
            let n = 1 + next() % 6;
            let mut rules = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for i in 0..n {
                let r = rule(
                    &format!("r{i}"),
                    account_pats[next() % account_pats.len()].clone(),
                    class_pats[next() % class_pats.len()],
                    market_pats[next() % market_pats.len()],
                );
                // Duplicate tuples are rejected at load time and excluded from test data.
                if seen.insert(r.dedup_key()) {
                    rules.push(r);
                }
            }
            for acct in accounts {
                for class in classes {
                    for market in markets {
                        let mut specs = std::collections::HashSet::new();
                        for r in rules.iter().filter(|r| r.matches(acct, class, market)) {
                            assert!(
                                specs.insert(r.specificity()),
                                "matching rules have equal specificity: acct={acct} class={class:?} \
                                 market={market:?} spec={:?} rules={rules:?}",
                                r.specificity()
                            );
                        }
                    }
                }
            }
        }
    }
}
