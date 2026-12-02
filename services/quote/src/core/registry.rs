//! [`Registry`]: the subscription registry. A subscription is keyed by
//! `(subscriber, market, symbol)` and lasts until it is removed: by the subscriber (`remove`, or a
//! `sync` that leaves it out) or by an operator (administration interface). A disconnect is not a
//! removal.
//!
//! | Part | Contents |
//! |---|---|
//! | Allowlist | `[registry.subscribers.<name>]` with `max_symbols` and `tier`; other names are refused as a whole |
//! | Per subscriber | Its set, the instance of its last session, whether a session is connected, when one was last seen |
//! | Per symbol | Its subscribers (the reference count is their number) |
//! | Watchlist | `[markets.cna] watchlist`: active without subscribers |
//! | Active | A symbol with at least one subscriber, on the watchlist, or lingering (`[registry] linger_ms` after its last subscriber left) |
//!
//! **Tiers** ([`Registry::tier_of`]): the order of an active symbol within a market's round, 1
//! first. A symbol takes the smallest `tier` of its subscribers (a subscriber off the allowlist
//! counts as [`DEFAULT_SUBSCRIBER_TIER`]); without subscribers it is [`WATCHLIST_TIER`] on the
//! watchlist, else [`LINGER_TIER`] while lingering. Every [`Change`] lists the tiers of the active
//! symbols whose subscribers changed, which the caller hands to the market module with the
//! activation changes. **Reasons** ([`Registry::reasons`]): each active symbol's subscribers,
//! watchlist entry and linger end, for the fetch status.
//!
//! Operations ([`Registry::apply`]):
//!
//! | Op | Effect |
//! |---|---|
//! | `sync` | The items become the subscriber's complete set; subscribed symbols outside it are removed and listed in `removed` |
//! | `add` | The items are added; ones already in the set are kept as they are |
//! | `remove` | The items are removed; ones not in the set are ignored |
//! | `list` | Nothing changes |
//!
//! Items are taken in request order. An item the market does not know goes to `unknown`, a
//! refused one to `rejected` with its catalog code: a malformed symbol or an unserved market,
//! more symbols than the subscriber's `max_symbols`, or a new active symbol beyond the market's
//! fetch capacity. Every change reports the symbols that became active or inactive, which the
//! caller hands to the market module.
//!
//! **Orphans** ([`Registry::orphans`]): subscriptions of a subscriber that is no longer on the
//! allowlist, or whose last session ended more than `orphan_alert_after_days` ago. They are
//! shown and can be removed by an operator; they are removed automatically only when
//! `orphan_auto_remove_after_days` is set.
//!
//! **Persistence**: every [`Change`] names the subscriptions it added and removed, which the
//! caller writes to the store; at startup [`Registry::restore`] puts the stored subscriptions
//! back, with each subscriber offline until its first control request.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::quote::sub::{ControlFailure, ControlOp, QuoteRefusal, Rejected, SubItem};
use kunlun_common::quote::QuoteSymbol;
use serde_json::{json, Value};

use crate::config::{RegistryConfig, DEFAULT_SUBSCRIBER_TIER};

/// Microseconds in a day.
const DAY_US: i64 = 86_400_000_000;
/// Tier of a watchlist symbol without subscribers.
pub const WATCHLIST_TIER: u8 = 4;
/// Tier of a lingering symbol (no subscriber, not on the watchlist).
pub const LINGER_TIER: u8 = 5;

/// What the market says about an item before it is subscribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The symbol may be subscribed.
    Ok,
    /// The market does not know the symbol.
    Unknown,
    /// The item is refused.
    Refused(QuoteRefusal),
}

/// One subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subscription {
    /// When it was created (UTC unix microseconds).
    pub created_us: i64,
    /// When a request last named it.
    pub updated_us: i64,
}

/// One subscriber.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubscriberState {
    /// Instance of the last session.
    pub instance: Option<u64>,
    /// Whether a session is connected.
    pub online: bool,
    /// When a session was last seen (UTC unix microseconds).
    pub last_seen_us: i64,
    /// When its last `sync` arrived.
    pub last_sync_us: i64,
    /// The subscriber's set.
    pub symbols: BTreeMap<QuoteSymbol, Subscription>,
}

/// Result of one operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// The subscriber's set afterwards.
    pub active: Vec<QuoteSymbol>,
    /// Symbols removed from the set.
    pub removed: Vec<QuoteSymbol>,
    /// Symbols added to the set, with their subscription.
    pub added: Vec<(QuoteSymbol, Subscription)>,
    /// Items of the request that are in the set afterwards (`sync` and `add`), with their
    /// catch-up start.
    pub accepted: Vec<SubItem>,
    /// Items the market does not know.
    pub unknown: Vec<QuoteSymbol>,
    /// Refused items.
    pub rejected: Vec<Rejected>,
    /// Symbols that became active.
    pub activated: Vec<QuoteSymbol>,
    /// Symbols that became inactive.
    pub deactivated: Vec<QuoteSymbol>,
    /// Tiers of the active symbols whose subscribers changed ([`Registry::tier_of`]).
    pub tiers: Vec<(QuoteSymbol, u8)>,
}

/// Why an active symbol is fetched, as the registry knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolReason {
    /// Its subscribers, by name.
    pub subscribers: Vec<String>,
    /// Whether it is on the watchlist.
    pub watchlist: bool,
    /// End of its linger time (UTC unix microseconds) while it has no subscriber.
    pub lingering_until_us: Option<i64>,
}

/// Why a subscriber's subscriptions are orphans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanReason {
    /// The subscriber is not on the allowlist.
    NotAllowed,
    /// No session for longer than `orphan_alert_after_days`.
    Offline,
}

impl OrphanReason {
    /// Name for views and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            OrphanReason::NotAllowed => "not_allowed",
            OrphanReason::Offline => "offline",
        }
    }
}

/// A subscriber whose subscriptions are orphans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Orphan {
    /// Subscriber name.
    pub subscriber: String,
    /// Its symbols.
    pub symbols: usize,
    /// When a session was last seen.
    pub last_seen_us: i64,
    /// Why.
    pub reason: OrphanReason,
}

/// The subscription registry.
#[derive(Debug, Clone)]
pub struct Registry {
    allow: BTreeMap<String, usize>,
    tiers: BTreeMap<String, u8>,
    capacity: BTreeMap<u8, usize>,
    linger_us: i64,
    orphan_after_us: i64,
    auto_remove_after_us: Option<i64>,
    subs: BTreeMap<String, SubscriberState>,
    refs: BTreeMap<QuoteSymbol, BTreeSet<String>>,
    watch: BTreeSet<QuoteSymbol>,
    lingering: BTreeMap<QuoteSymbol, i64>,
}

impl Registry {
    /// A registry with the allowlist and timings of `cfg` and the watchlist `watch`.
    pub fn new(cfg: &RegistryConfig, watch: impl IntoIterator<Item = QuoteSymbol>) -> Self {
        let auto = i64::from(cfg.orphan_auto_remove_after_days);
        Self {
            allow: cfg
                .subscribers
                .iter()
                .map(|(k, v)| (k.clone(), v.max_symbols))
                .collect(),
            tiers: cfg.subscribers.iter().map(|(k, v)| (k.clone(), v.tier)).collect(),
            capacity: BTreeMap::new(),
            linger_us: i64::try_from(cfg.linger_ms.saturating_mul(1_000)).unwrap_or(i64::MAX),
            orphan_after_us: i64::from(cfg.orphan_alert_after_days).saturating_mul(DAY_US),
            auto_remove_after_us: (auto > 0).then(|| auto.saturating_mul(DAY_US)),
            subs: BTreeMap::new(),
            refs: BTreeMap::new(),
            watch: watch.into_iter().collect(),
            lingering: BTreeMap::new(),
        }
    }

    /// Limit the active symbols of `market` to `max` (its fetch capacity); new active symbols
    /// beyond it are refused.
    pub fn set_capacity(&mut self, market: u8, max: usize) {
        self.capacity.insert(market, max);
    }

    /// Whether `name` is on the allowlist.
    pub fn allowed(&self, name: &str) -> bool {
        self.allow.contains_key(name)
    }

    /// Whether `sym` is active.
    pub fn is_active(&self, sym: &QuoteSymbol) -> bool {
        self.refs.contains_key(sym) || self.watch.contains(sym) || self.lingering.contains_key(sym)
    }

    /// Every active symbol.
    pub fn active(&self) -> BTreeSet<QuoteSymbol> {
        self.refs
            .keys()
            .chain(self.watch.iter())
            .chain(self.lingering.keys())
            .cloned()
            .collect()
    }

    /// Number of active symbols of `market`.
    pub fn active_count(&self, market: u8) -> usize {
        self.active().iter().filter(|s| s.market == market).count()
    }

    /// Subscribers of `sym`.
    pub fn subscribers_of(&self, sym: &QuoteSymbol) -> Vec<String> {
        self.refs
            .get(sym)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Tier of `sym` in its market's round (see the module documentation); `None` when inactive.
    pub fn tier_of(&self, sym: &QuoteSymbol) -> Option<u8> {
        let subscribed = self.refs.get(sym).and_then(|subs| {
            subs.iter()
                .map(|s| self.tiers.get(s).copied().unwrap_or(DEFAULT_SUBSCRIBER_TIER))
                .min()
        });
        if subscribed.is_some() {
            subscribed
        } else if self.watch.contains(sym) {
            Some(WATCHLIST_TIER)
        } else if self.lingering.contains_key(sym) {
            Some(LINGER_TIER)
        } else {
            None
        }
    }

    /// Tiers of the active ones of `symbols` ([`Self::tier_of`]).
    pub fn tiers_of<'a>(&self, symbols: impl IntoIterator<Item = &'a QuoteSymbol>) -> Vec<(QuoteSymbol, u8)> {
        symbols
            .into_iter()
            .filter_map(|s| self.tier_of(s).map(|t| (s.clone(), t)))
            .collect()
    }

    /// Why each active symbol of `market` is fetched, by symbol.
    pub fn reasons(&self, market: u8) -> BTreeMap<String, SymbolReason> {
        self.active()
            .into_iter()
            .filter(|s| s.market == market)
            .map(|s| {
                let reason = SymbolReason {
                    subscribers: self.subscribers_of(&s),
                    watchlist: self.watch.contains(&s),
                    lingering_until_us: self.lingering.get(&s).copied(),
                };
                (s.symbol, reason)
            })
            .collect()
    }

    /// One subscriber.
    pub fn subscriber(&self, name: &str) -> Option<&SubscriberState> {
        self.subs.get(name)
    }

    /// Every subscriber known (allowlisted or holding subscriptions).
    pub fn subscribers(&self) -> impl Iterator<Item = (&String, &SubscriberState)> {
        self.subs.iter()
    }

    /// The allowlist with each subscriber's `max_symbols`.
    pub fn allowlist(&self) -> &BTreeMap<String, usize> {
        &self.allow
    }

    /// A session of `subscriber` (instance `instance`) was seen at `now_us`; returns `true` when
    /// this is a new instance or the subscriber was offline (its stored state changed).
    pub fn touch(&mut self, subscriber: &str, instance: u64, now_us: i64) -> bool {
        let st = self.subs.entry(subscriber.to_string()).or_default();
        let changed = st.instance != Some(instance) || !st.online;
        st.instance = Some(instance);
        st.online = true;
        st.last_seen_us = now_us;
        changed
    }

    /// Record whether `subscriber` has a connected session at `now_us`; returns `true` when the
    /// state changed. While connected, `last_seen_us` follows `now_us`.
    pub fn set_online(&mut self, subscriber: &str, online: bool, now_us: i64) -> bool {
        let Some(st) = self.subs.get_mut(subscriber) else {
            return false;
        };
        let changed = st.online != online;
        if online || changed {
            st.last_seen_us = now_us;
        }
        st.online = online;
        changed
    }

    /// Put back the subscriptions of `subscriber` (from a store), last seen at `last_seen_us`;
    /// returns the symbols that became active. The subscriber stays offline until a session of
    /// it arrives.
    pub fn restore(
        &mut self,
        subscriber: &str,
        symbols: impl IntoIterator<Item = (QuoteSymbol, Subscription)>,
        last_seen_us: i64,
    ) -> Vec<QuoteSymbol> {
        let mut activated = Vec::new();
        let list: Vec<(QuoteSymbol, Subscription)> = symbols.into_iter().collect();
        for (sym, _) in &list {
            self.addref(sym, subscriber, &mut activated);
        }
        let st = self.subs.entry(subscriber.to_string()).or_default();
        st.last_seen_us = st.last_seen_us.max(last_seen_us);
        st.symbols.extend(list);
        activated
    }

    /// Put back the last `sync` time of `subscriber` (from a store).
    pub fn restore_sync(&mut self, subscriber: &str, last_sync_us: i64) {
        let st = self.subs.entry(subscriber.to_string()).or_default();
        st.last_sync_us = st.last_sync_us.max(last_sync_us);
    }

    /// Apply one control operation of `subscriber` at `now_us`; `items` carry the market's
    /// verdict. A subscriber off the allowlist is refused and nothing changes.
    pub fn apply(
        &mut self,
        subscriber: &str,
        op: ControlOp,
        items: &[(SubItem, Verdict)],
        now_us: i64,
    ) -> Result<Change, ControlFailure> {
        let Some(&max) = self.allow.get(subscriber) else {
            return Err(ControlFailure::new(
                QuoteRefusal::SubscriberNotAllowed,
                format!("subscriber {subscriber:?} is not on the allowlist"),
            ));
        };
        let mut change = Change::default();
        let old: BTreeMap<QuoteSymbol, Subscription> =
            self.subs.get(subscriber).map(|s| s.symbols.clone()).unwrap_or_default();
        let mut next = match op {
            ControlOp::Sync => BTreeMap::new(),
            _ => old.clone(),
        };
        match op {
            ControlOp::List => {}
            ControlOp::Remove => {
                for (item, _) in items {
                    next.remove(&item.symbol());
                }
            }
            ControlOp::Sync | ControlOp::Add => {
                let mut new_active: BTreeMap<u8, usize> = BTreeMap::new();
                for (item, verdict) in items {
                    let sym = item.symbol();
                    match verdict {
                        Verdict::Unknown => {
                            change.unknown.push(sym);
                            continue;
                        }
                        Verdict::Refused(r) => {
                            change.rejected.push(Rejected::new(&sym, *r));
                            continue;
                        }
                        Verdict::Ok => {}
                    }
                    if let Some(sub) = next.get_mut(&sym) {
                        sub.updated_us = now_us;
                        if !change.accepted.iter().any(|a| a.symbol() == sym) {
                            change.accepted.push(item.clone());
                        }
                        continue;
                    }
                    if next.len() >= max {
                        change.rejected.push(Rejected::new(&sym, QuoteRefusal::SubscriberLimit));
                        continue;
                    }
                    if !old.contains_key(&sym) && !self.is_active(&sym) {
                        if let Some(&cap) = self.capacity.get(&sym.market) {
                            let pending = new_active.entry(sym.market).or_insert(0);
                            if self.active_count(sym.market) + *pending >= cap {
                                change.rejected.push(Rejected::new(&sym, QuoteRefusal::FetchCapacity));
                                continue;
                            }
                            *pending += 1;
                        }
                    }
                    let created_us = old.get(&sym).map_or(now_us, |s| s.created_us);
                    next.insert(
                        sym,
                        Subscription {
                            created_us,
                            updated_us: now_us,
                        },
                    );
                    change.accepted.push(item.clone());
                }
            }
        }
        for sym in old.keys().filter(|s| !next.contains_key(*s)) {
            change.removed.push(sym.clone());
            self.deref(sym, subscriber, now_us, &mut change.deactivated);
        }
        for (sym, sub) in next.iter().filter(|(s, _)| !old.contains_key(*s)) {
            self.addref(sym, subscriber, &mut change.activated);
            change.added.push((sym.clone(), *sub));
        }
        let touched: BTreeSet<&QuoteSymbol> = change.added.iter().map(|(s, _)| s).chain(&change.removed).collect();
        change.tiers = self.tiers_of(touched);
        change.active = next.keys().cloned().collect();
        let st = self
            .subs
            .entry(subscriber.to_string())
            .or_insert_with(|| SubscriberState {
                last_seen_us: now_us,
                ..SubscriberState::default()
            });
        st.symbols = next;
        if op == ControlOp::Sync {
            st.last_sync_us = now_us;
        }
        Ok(change)
    }

    /// Remove the subscriptions of `subscriber` (all, or only `symbol`) for an operator at
    /// `now_us`; `None` when the subscriber is not known. A subscriber off the allowlist is
    /// forgotten once it holds nothing.
    pub fn remove_admin(&mut self, subscriber: &str, symbol: Option<&QuoteSymbol>, now_us: i64) -> Option<Change> {
        let st = self.subs.get(subscriber)?;
        let gone: Vec<QuoteSymbol> = st
            .symbols
            .keys()
            .filter(|s| symbol.is_none_or(|x| x == *s))
            .cloned()
            .collect();
        let mut change = Change::default();
        for sym in gone {
            if let Some(st) = self.subs.get_mut(subscriber) {
                st.symbols.remove(&sym);
            }
            self.deref(&sym, subscriber, now_us, &mut change.deactivated);
            change.removed.push(sym);
        }
        change.tiers = self.tiers_of(&change.removed);
        let st = self.subs.get(subscriber)?;
        change.active = st.symbols.keys().cloned().collect();
        if st.symbols.is_empty() && !self.allow.contains_key(subscriber) {
            self.subs.remove(subscriber);
        }
        Some(change)
    }

    /// Symbols whose linger time ended by `now_us`; they are inactive from now on.
    pub fn expire_lingering(&mut self, now_us: i64) -> Vec<QuoteSymbol> {
        let due: Vec<QuoteSymbol> = self
            .lingering
            .iter()
            .filter(|(_, until)| **until <= now_us)
            .map(|(s, _)| s.clone())
            .collect();
        for s in &due {
            self.lingering.remove(s);
        }
        due.into_iter().filter(|s| !self.is_active(s)).collect()
    }

    /// Subscribers whose subscriptions are orphans at `now_us`.
    pub fn orphans(&self, now_us: i64) -> Vec<Orphan> {
        self.subs
            .iter()
            .filter(|(_, st)| !st.symbols.is_empty())
            .filter_map(|(name, st)| {
                let reason = if !self.allow.contains_key(name) {
                    OrphanReason::NotAllowed
                } else if !st.online && now_us.saturating_sub(st.last_seen_us) > self.orphan_after_us {
                    OrphanReason::Offline
                } else {
                    return None;
                };
                Some(Orphan {
                    subscriber: name.clone(),
                    symbols: st.symbols.len(),
                    last_seen_us: st.last_seen_us,
                    reason,
                })
            })
            .collect()
    }

    /// Remove the subscriptions of subscribers offline longer than
    /// `orphan_auto_remove_after_days` (when set); returns each subscriber with its change.
    pub fn auto_remove(&mut self, now_us: i64) -> Vec<(String, Change)> {
        let Some(after) = self.auto_remove_after_us else {
            return Vec::new();
        };
        let due: Vec<String> = self
            .subs
            .iter()
            .filter(|(_, st)| !st.symbols.is_empty() && !st.online && now_us.saturating_sub(st.last_seen_us) > after)
            .map(|(n, _)| n.clone())
            .collect();
        due.into_iter()
            .filter_map(|n| self.remove_admin(&n, None, now_us).map(|c| (n, c)))
            .collect()
    }

    fn addref(&mut self, sym: &QuoteSymbol, subscriber: &str, activated: &mut Vec<QuoteSymbol>) {
        let was = self.is_active(sym);
        self.refs.entry(sym.clone()).or_default().insert(subscriber.to_string());
        self.lingering.remove(sym);
        if !was {
            activated.push(sym.clone());
        }
    }

    fn deref(&mut self, sym: &QuoteSymbol, subscriber: &str, now_us: i64, deactivated: &mut Vec<QuoteSymbol>) {
        let Some(set) = self.refs.get_mut(sym) else {
            return;
        };
        set.remove(subscriber);
        if !set.is_empty() {
            return;
        }
        self.refs.remove(sym);
        if self.watch.contains(sym) {
            return;
        }
        if self.linger_us > 0 {
            self.lingering
                .insert(sym.clone(), now_us.saturating_add(self.linger_us));
        } else {
            deactivated.push(sym.clone());
        }
    }

    /// Administration view: every subscriber with its set and state, and every active symbol
    /// with its subscribers; with `orphans_only`, the orphans alone.
    pub fn view(&self, now_us: i64, orphans_only: bool) -> Value {
        let orphans: BTreeMap<String, Orphan> = self
            .orphans(now_us)
            .into_iter()
            .map(|o| (o.subscriber.clone(), o))
            .collect();
        let names: BTreeSet<&String> = self.allow.keys().chain(self.subs.keys()).collect();
        let subscribers: Vec<Value> = names
            .into_iter()
            .filter(|n| !orphans_only || orphans.contains_key(*n))
            .map(|name| {
                let st = self.subs.get(name).cloned().unwrap_or_default();
                json!({
                    "name": name,
                    "allowed": self.allow.contains_key(name),
                    "max_symbols": self.allow.get(name),
                    "online": st.online,
                    "instance": st.instance,
                    "last_seen_us": (st.last_seen_us > 0).then_some(st.last_seen_us),
                    "count": st.symbols.len(),
                    "orphan": orphans.get(name).map(|o| o.reason.as_str()),
                    "symbols": st.symbols.iter().map(|(s, sub)| json!({
                        "market": s.market,
                        "symbol": s.symbol,
                        "created_us": sub.created_us,
                        "updated_us": sub.updated_us,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let symbols: Vec<Value> = if orphans_only {
            Vec::new()
        } else {
            self.active()
                .into_iter()
                .map(|s| {
                    json!({
                        "market": s.market,
                        "symbol": s.symbol,
                        "subscribers": self.subscribers_of(&s),
                        "watchlist": self.watch.contains(&s),
                        "lingering_until_us": self.lingering.get(&s),
                    })
                })
                .collect()
        };
        json!({ "subscribers": subscribers, "symbols": symbols })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SubscriberConfig;

    const NOW: i64 = 1_793_583_300_000_000;

    fn sym(s: &str) -> QuoteSymbol {
        QuoteSymbol {
            market: 2,
            symbol: s.into(),
        }
    }

    fn ok(s: &str) -> (SubItem, Verdict) {
        (SubItem::new(&sym(s), None), Verdict::Ok)
    }

    fn cfg() -> RegistryConfig {
        let mut c = RegistryConfig::default();
        c.subscribers.insert(
            "tiny".into(),
            SubscriberConfig {
                max_symbols: 2,
                tier: DEFAULT_SUBSCRIBER_TIER,
            },
        );
        c
    }

    fn tiers(c: &Change) -> Vec<(&str, u8)> {
        c.tiers.iter().map(|(s, t)| (s.symbol.as_str(), *t)).collect()
    }

    #[test]
    fn tiers_follow_the_subscribers_the_watchlist_and_the_linger_time() {
        let mut c = cfg();
        c.linger_ms = 60_000;
        let mut r = Registry::new(&c, [sym("000002")]);
        assert_eq!(
            r.tier_of(&sym("000002")),
            Some(WATCHLIST_TIER),
            "the watchlist without subscribers"
        );
        assert_eq!(r.tier_of(&sym("600519")), None, "inactive");
        // The smallest tier of the subscribers: order-cna 1, position 2, gateway 3.
        let ch = r
            .apply(
                "gateway",
                ControlOp::Add,
                &[ok("600519"), ok("000001"), ok("000002")],
                NOW,
            )
            .unwrap();
        assert_eq!(tiers(&ch), [("000001", 3), ("000002", 3), ("600519", 3)]);
        let ch = r.apply("position", ControlOp::Add, &[ok("600519")], NOW).unwrap();
        assert_eq!(tiers(&ch), [("600519", 2)]);
        let ch = r.apply("order-cna", ControlOp::Sync, &[ok("600519")], NOW).unwrap();
        assert_eq!(tiers(&ch), [("600519", 1)]);
        assert!(
            r.apply("order-cna", ControlOp::List, &[], NOW)
                .unwrap()
                .tiers
                .is_empty(),
            "nothing changed"
        );
        // Subscribers leave: the next smallest tier, then the watchlist, then the linger time.
        let ch = r.apply("order-cna", ControlOp::Sync, &[], NOW).unwrap();
        assert_eq!(tiers(&ch), [("600519", 2)]);
        let ch = r.apply("gateway", ControlOp::Sync, &[], NOW).unwrap();
        assert_eq!(
            tiers(&ch),
            [("000001", LINGER_TIER), ("000002", WATCHLIST_TIER), ("600519", 2)]
        );
        let reasons = r.reasons(2);
        assert_eq!(reasons.keys().collect::<Vec<_>>(), ["000001", "000002", "600519"]);
        assert_eq!(
            reasons["000001"],
            SymbolReason {
                subscribers: vec![],
                watchlist: false,
                lingering_until_us: Some(NOW + 60_000_000)
            }
        );
        assert_eq!(
            reasons["000002"],
            SymbolReason {
                subscribers: vec![],
                watchlist: true,
                lingering_until_us: None
            }
        );
        assert_eq!(
            reasons["600519"],
            SymbolReason {
                subscribers: vec!["position".into()],
                watchlist: false,
                lingering_until_us: None
            }
        );
        assert!(r.reasons(1).is_empty(), "another market");
        // The linger time ends: inactive, no tier.
        assert_eq!(names(&r.expire_lingering(NOW + 60_000_000)), ["000001"]);
        assert_eq!(r.tier_of(&sym("000001")), None);
        // An operator's removal reports the tiers of the symbols still active.
        let ch = r.remove_admin("position", None, NOW).unwrap();
        assert_eq!(
            (tiers(&ch), names(&ch.deactivated)),
            (vec![("600519", LINGER_TIER)], vec![])
        );
        // A subscriber off the allowlist (restored from a store) counts as the default tier.
        r.restore(
            "old-name",
            [(
                sym("300750"),
                Subscription {
                    created_us: 1,
                    updated_us: 1,
                },
            )],
            NOW,
        );
        assert_eq!(
            r.tiers_of([&sym("300750"), &sym("999999")]),
            vec![(sym("300750"), DEFAULT_SUBSCRIBER_TIER)]
        );
        // A configured tier.
        let mut c = cfg();
        c.subscribers.insert(
            "tiny".into(),
            SubscriberConfig {
                max_symbols: 2,
                tier: 1,
            },
        );
        let mut r = Registry::new(&c, []);
        r.apply("tiny", ControlOp::Add, &[ok("600519")], NOW).unwrap();
        assert_eq!(r.tier_of(&sym("600519")), Some(1));
    }

    fn names(v: &[QuoteSymbol]) -> Vec<&str> {
        v.iter().map(|s| s.symbol.as_str()).collect()
    }

    #[test]
    fn sync_replaces_the_set_and_add_remove_are_idempotent() {
        let mut r = Registry::new(&cfg(), []);
        let c = r
            .apply("order-cna", ControlOp::Sync, &[ok("600519"), ok("000001")], NOW)
            .unwrap();
        assert_eq!(names(&c.active), ["000001", "600519"]);
        assert_eq!(names(&c.activated), ["000001", "600519"]);
        assert_eq!(c.accepted.len(), 2);
        assert_eq!(c.added.len(), 2, "both are new to the subscriber's set");
        assert_eq!(r.subscriber("order-cna").unwrap().last_sync_us, NOW);
        // Add of a present symbol keeps it; add of a new one activates it.
        let c = r
            .apply("order-cna", ControlOp::Add, &[ok("600519"), ok("601318")], NOW + 1)
            .unwrap();
        assert_eq!(names(&c.activated), ["601318"]);
        assert_eq!(
            c.added,
            vec![(
                sym("601318"),
                Subscription {
                    created_us: NOW + 1,
                    updated_us: NOW + 1
                }
            )],
            "only the new symbol is written"
        );
        assert_eq!(
            r.subscriber("order-cna").unwrap().last_sync_us,
            NOW,
            "add is not a sync"
        );
        assert_eq!(c.accepted.len(), 2);
        assert_eq!(
            r.subscriber("order-cna").unwrap().symbols[&sym("600519")],
            Subscription {
                created_us: NOW,
                updated_us: NOW + 1
            }
        );
        // A sync outside the set removes; the removed symbols become inactive.
        let c = r.apply("order-cna", ControlOp::Sync, &[ok("601318")], NOW + 2).unwrap();
        assert_eq!(names(&c.removed), ["000001", "600519"]);
        assert_eq!(names(&c.deactivated), ["000001", "600519"]);
        assert_eq!(names(&c.active), ["601318"]);
        // Remove of an absent symbol is ignored.
        let c = r
            .apply("order-cna", ControlOp::Remove, &[ok("000001"), ok("601318")], NOW + 3)
            .unwrap();
        assert_eq!(names(&c.removed), ["601318"]);
        assert!(c.active.is_empty());
        let c = r
            .apply("order-cna", ControlOp::Remove, &[ok("601318")], NOW + 4)
            .unwrap();
        assert!(c.removed.is_empty() && c.deactivated.is_empty());
        // List changes nothing.
        r.apply("order-cna", ControlOp::Add, &[ok("600519")], NOW).unwrap();
        let c = r.apply("order-cna", ControlOp::List, &[], NOW).unwrap();
        assert_eq!(
            (names(&c.active), c.removed.len(), c.activated.len()),
            (vec!["600519"], 0, 0)
        );
    }

    #[test]
    fn reference_counts_across_subscribers() {
        let mut r = Registry::new(&cfg(), []);
        assert_eq!(
            r.apply("order-cna", ControlOp::Add, &[ok("600519")], NOW)
                .unwrap()
                .activated
                .len(),
            1
        );
        assert!(r
            .apply("position", ControlOp::Add, &[ok("600519")], NOW)
            .unwrap()
            .activated
            .is_empty());
        assert_eq!(r.subscribers_of(&sym("600519")), ["order-cna", "position"]);
        assert!(
            r.apply("order-cna", ControlOp::Sync, &[], NOW)
                .unwrap()
                .deactivated
                .is_empty(),
            "position still holds it"
        );
        assert!(r.is_active(&sym("600519")));
        assert_eq!(
            names(
                &r.apply("position", ControlOp::Remove, &[ok("600519")], NOW)
                    .unwrap()
                    .deactivated
            ),
            ["600519"]
        );
        assert!(!r.is_active(&sym("600519")));
    }

    #[test]
    fn refusals_and_limits() {
        let mut r = Registry::new(&cfg(), []);
        let err = r.apply("ordre", ControlOp::Sync, &[ok("600519")], NOW).unwrap_err();
        assert_eq!(
            QuoteRefusal::from_code(err.code),
            Some(QuoteRefusal::SubscriberNotAllowed)
        );
        assert!(r.subscriber("ordre").is_none(), "nothing was created");
        assert!(!r.is_active(&sym("600519")));
        let items = [
            ok("600519"),
            (SubItem::new(&sym("699999"), None), Verdict::Unknown),
            (
                SubItem::new(
                    &QuoteSymbol {
                        market: 1,
                        symbol: "EURUSD".into(),
                    },
                    None,
                ),
                Verdict::Refused(QuoteRefusal::MarketNotServed),
            ),
            ok("000001"),
            ok("601318"),
        ];
        let c = r.apply("tiny", ControlOp::Sync, &items, NOW).unwrap();
        assert_eq!(names(&c.active), ["000001", "600519"]);
        assert_eq!(names(&c.unknown), ["699999"]);
        let codes: Vec<(String, u32)> = c.rejected.iter().map(|x| (x.symbol.clone(), x.code)).collect();
        assert_eq!(codes, [("EURUSD".to_string(), 4007), ("601318".to_string(), 6006)]);
        // Fetch capacity counts only new active symbols.
        let mut r = Registry::new(&cfg(), []);
        r.set_capacity(2, 2);
        r.apply("position", ControlOp::Add, &[ok("600519"), ok("000001")], NOW)
            .unwrap();
        let c = r
            .apply("order-cna", ControlOp::Add, &[ok("600519"), ok("601318")], NOW)
            .unwrap();
        assert_eq!(names(&c.active), ["600519"], "already active symbols fit");
        assert_eq!(c.rejected[0].code, QuoteRefusal::FetchCapacity.code());
    }

    #[test]
    fn watchlist_and_linger() {
        let mut c = cfg();
        c.linger_ms = 60_000;
        let mut r = Registry::new(&c, [sym("000001")]);
        assert!(r.is_active(&sym("000001")));
        assert!(
            r.apply("gateway", ControlOp::Add, &[ok("000001")], NOW)
                .unwrap()
                .activated
                .is_empty(),
            "watched symbols are active already"
        );
        assert!(r
            .apply("gateway", ControlOp::Sync, &[], NOW)
            .unwrap()
            .deactivated
            .is_empty());
        r.apply("gateway", ControlOp::Add, &[ok("600519")], NOW).unwrap();
        let ch = r.apply("gateway", ControlOp::Remove, &[ok("600519")], NOW).unwrap();
        assert!(ch.deactivated.is_empty(), "lingering");
        assert!(r.is_active(&sym("600519")));
        assert!(r.expire_lingering(NOW + 59_000_000).is_empty());
        // Subscribed again while lingering: no activation, no expiry.
        assert!(r
            .apply("gateway", ControlOp::Add, &[ok("600519")], NOW)
            .unwrap()
            .activated
            .is_empty());
        r.apply("gateway", ControlOp::Remove, &[ok("600519")], NOW + 1_000_000)
            .unwrap();
        assert_eq!(names(&r.expire_lingering(NOW + 61_000_001)), ["600519"]);
        assert!(!r.is_active(&sym("600519")));
    }

    #[test]
    fn sessions_orphans_and_operator_removal() {
        let mut r = Registry::new(&cfg(), []);
        assert!(r.touch("position", 7, NOW), "a first session");
        assert!(!r.touch("position", 7, NOW + 1), "the same session");
        assert!(r.touch("position", 8, NOW), "a new instance");
        r.apply("position", ControlOp::Add, &[ok("600519")], NOW).unwrap();
        assert!(
            r.orphans(NOW + 30 * DAY_US).is_empty(),
            "online subscribers are never orphans"
        );
        assert!(r.set_online("position", false, NOW + DAY_US));
        assert!(!r.set_online("position", false, NOW + 2 * DAY_US));
        assert_eq!(r.subscriber("position").unwrap().last_seen_us, NOW + DAY_US);
        assert!(r.orphans(NOW + 8 * DAY_US).is_empty());
        let o = r.orphans(NOW + 8 * DAY_US + 1);
        assert_eq!(
            (o[0].subscriber.as_str(), o[0].reason, o[0].symbols),
            ("position", OrphanReason::Offline, 1)
        );
        assert!(
            r.auto_remove(NOW + 100 * DAY_US).is_empty(),
            "never removed automatically by default"
        );
        // A subscriber restored from a store that is no longer allowed.
        let activated = r.restore(
            "old-name",
            [(
                sym("000001"),
                Subscription {
                    created_us: 1,
                    updated_us: 1,
                },
            )],
            NOW,
        );
        assert_eq!(names(&activated), ["000001"]);
        r.restore_sync("old-name", 5);
        let st = r.subscriber("old-name").unwrap();
        assert_eq!(
            (st.online, st.instance, st.last_sync_us),
            (false, None, 5),
            "restored subscribers are offline"
        );
        let o = r.orphans(NOW);
        assert_eq!((o.len(), o[0].reason), (1, OrphanReason::NotAllowed));
        let view = r.view(NOW, true);
        assert_eq!(view["subscribers"].as_array().unwrap().len(), 1);
        assert_eq!(view["subscribers"][0]["orphan"], "not_allowed");
        // An operator removes it; the name is forgotten.
        let ch = r.remove_admin("old-name", None, NOW).unwrap();
        assert_eq!(
            (names(&ch.removed), names(&ch.deactivated)),
            (vec!["000001"], vec!["000001"])
        );
        assert!(r.subscriber("old-name").is_none());
        assert!(r.remove_admin("nobody", None, NOW).is_none());
        // One symbol only.
        r.apply("position", ControlOp::Add, &[ok("000001")], NOW).unwrap();
        let ch = r.remove_admin("position", Some(&sym("000001")), NOW).unwrap();
        assert_eq!(names(&ch.active), ["600519"]);
        // Automatic removal when configured.
        let mut c = cfg();
        c.orphan_auto_remove_after_days = 30;
        let mut r = Registry::new(&c, []);
        r.apply("position", ControlOp::Add, &[ok("600519")], NOW).unwrap();
        r.set_online("position", false, NOW);
        assert!(r.auto_remove(NOW + 30 * DAY_US).is_empty());
        let gone = r.auto_remove(NOW + 30 * DAY_US + 1);
        assert_eq!(
            (gone[0].0.as_str(), names(&gone[0].1.deactivated)),
            ("position", vec!["600519"])
        );
        let full = r.view(NOW, false);
        assert_eq!(
            full["subscribers"].as_array().unwrap().len(),
            5,
            "the allowlist is listed"
        );
    }
}
