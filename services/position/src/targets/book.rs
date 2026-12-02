//! The target book: per account × market × symbol, the version, the active target, the last
//! event, and the last expiry.
//!
//! Every change is a [`TargetRec`]; [`TargetBook::apply`] is the only way the book changes, for
//! the live path and for WAL replay alike, so replaying the records rebuilds the same book. A key
//! is never removed: its version keeps rising across trading days, so `(account, market, symbol,
//! rev, revision)` names every event of the key once.
//!
//! | Record | Version | Active target | Last event | Last expiry |
//! |---|---|---|---|---|
//! | `set` | `+1` | the new target | this record | unchanged |
//! | `clear` | `+1` | none | this record | unchanged |
//! | `expire` | `+1` | none | this record | `{rev, day, revision 0}` with the ended target and the day totals |
//! | `revise` | unchanged | unchanged | unchanged | its revision and day totals |
//!
//! [`TargetBook::decide`] turns a client's `TargetSet` into a [`Decision`] (see the version rules
//! in [`super`]); an active target of a day before the market's trading day no longer counts.

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{classify_symbol, Market};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy, TargetSource};
use kunlun_common::wire::client::{TargetAction, TargetSet};
use serde::{Deserialize, Serialize};

use super::TargetsSettings;
use crate::funding::from_minor;
use crate::store::dto::{opt_side_str, side_str};
use crate::store::wal::{TargetChange, TargetLegs, TargetRec};

/// Reason of a refused change: the market or the symbol is not an A-share one.
pub const REJECT_MARKET: &str = "market not supported";
/// Reason of a refused change: the amount is above `[targets] max_amount`.
pub const REJECT_AMOUNT: &str = "amount too large";
/// Reason of a refused change: the account already has `[targets] max_per_account` active targets
/// on the target day.
pub const REJECT_COUNT: &str = "too many targets";

/// Key of a target.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetKey {
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
}

impl TargetKey {
    /// Key of `symbol` of `market` for `account`.
    pub fn new(account: FullAccount, market: Market, symbol: &str) -> Self {
        Self {
            account,
            market,
            symbol: symbol.to_string(),
        }
    }

    /// Key a `TargetSet` is about.
    pub fn of(set: &TargetSet) -> Self {
        Self::new(set.full_account, set.market, &set.symbol)
    }

    fn of_rec(rec: &TargetRec) -> Self {
        Self::new(rec.account, rec.market, &rec.symbol)
    }
}

/// The active target of a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveTarget {
    /// Target day (`YYYYMMDD`).
    pub day: u32,
    /// Side.
    #[serde(with = "side_str")]
    pub side: Side,
    /// Target traded amount.
    pub amount: Amount,
    /// Currency of the amount.
    pub ccy: Ccy,
    /// Time it was set (microseconds since the Unix epoch).
    pub set_us: i64,
    /// Dispatch session that set it.
    pub session_id: u64,
    /// Who set it.
    pub source: TargetSource,
    /// Note.
    #[serde(default)]
    pub note: String,
    /// Side of the target it replaced; `null` when there was none.
    #[serde(default, with = "opt_side_str")]
    pub prev_side: Option<Side>,
    /// Amount of the target it replaced; `null` when there was none.
    #[serde(default)]
    pub prev_amount: Option<Amount>,
}

/// The last event of a key that raised its version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastEvent {
    /// Version after the event.
    pub rev: u32,
    /// Version the change was based on.
    pub base_rev: u32,
    /// `set`, `clear`, or `expire`.
    pub action: TargetChange,
    /// Side of a set.
    #[serde(default, with = "opt_side_str")]
    pub side: Option<Side>,
    /// Amount of a set.
    #[serde(default)]
    pub amount: Option<Amount>,
    /// Note of a set.
    #[serde(default)]
    pub note: String,
    /// Target day of the record.
    pub day: u32,
    /// Time of the event.
    pub ts_us: i64,
    /// Dispatch session of the change; 0 for the rollover.
    #[serde(default)]
    pub session_id: u64,
    /// Who made the change.
    pub source: TargetSource,
    /// Side before the event.
    #[serde(default, with = "opt_side_str")]
    pub prev_side: Option<Side>,
    /// Amount before the event.
    #[serde(default)]
    pub prev_amount: Option<Amount>,
}

impl LastEvent {
    fn of(rec: &TargetRec) -> Self {
        Self {
            rev: rec.rev,
            base_rev: rec.base_rev,
            action: rec.action,
            side: rec.side,
            amount: rec.amount,
            note: rec.note.clone(),
            day: rec.day,
            ts_us: rec.ts_us,
            session_id: rec.session_id,
            source: rec.source,
            prev_side: rec.prev_side,
            prev_amount: rec.prev_amount,
        }
    }
}

/// The last expiry of a key, for the revisions of its day totals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastExpire {
    /// Version of the expiry.
    pub rev: u32,
    /// Target day that ended.
    pub day: u32,
    /// Revisions of the day totals written since (0: none).
    pub revision: u32,
    /// Side of the target that ended.
    #[serde(default, with = "opt_side_str")]
    pub side: Option<Side>,
    /// Amount of the target that ended.
    #[serde(default)]
    pub amount: Option<Amount>,
    /// Currency of the amount.
    #[serde(default)]
    pub ccy: Option<Ccy>,
    /// Day totals of the expiry, or of its last revision.
    #[serde(default)]
    pub legs: Option<TargetLegs>,
}

impl LastExpire {
    /// The last expiry an `expire` record leaves.
    fn of(rec: &TargetRec) -> Self {
        Self {
            rev: rec.rev,
            day: rec.day,
            revision: 0,
            side: rec.prev_side,
            amount: rec.prev_amount,
            ccy: Some(rec.ccy),
            legs: rec.legs,
        }
    }
}

/// State of one key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyState {
    /// Version: raised by every set, clear, and expiry; 0 before the first.
    pub rev: u32,
    /// Active target.
    #[serde(default)]
    pub active: Option<ActiveTarget>,
    /// Last event that raised the version.
    #[serde(default)]
    pub last: Option<LastEvent>,
    /// Last expiry.
    #[serde(default)]
    pub last_expire: Option<LastExpire>,
}

impl KeyState {
    /// The active target while its day is not before `market_day`.
    pub fn active_on(&self, market_day: u32) -> Option<&ActiveTarget> {
        self.active.as_ref().filter(|a| a.day >= market_day)
    }
}

/// One key in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetKeyDto {
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Version.
    pub rev: u32,
    /// Active target.
    #[serde(default)]
    pub active: Option<ActiveTarget>,
    /// Last event.
    #[serde(default)]
    pub last: Option<LastEvent>,
    /// Last expiry.
    #[serde(default)]
    pub last_expire: Option<LastExpire>,
}

/// The target book in a snapshot: every key ever changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetsDto {
    /// Keys.
    #[serde(default)]
    pub keys: Vec<TargetKeyDto>,
}

/// A client's change as the book decides it.
#[derive(Clone, Copy, Debug)]
pub struct Change<'a> {
    /// Dispatch session that sent it.
    pub session_id: u64,
    /// The change.
    pub set: &'a TargetSet,
    /// Target day of a new target (`YYYYMMDD`).
    pub day: u32,
    /// Trading day of the market in the engine (0 without one); an active target of an earlier
    /// day no longer counts.
    pub market_day: u32,
    /// Currency of the symbol.
    pub ccy: Ccy,
    /// Minor-unit decimal places of `ccy`.
    pub dp: u8,
    /// Time of the change.
    pub ts_us: i64,
}

/// What to do with a client's change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The same change was applied before (rule 1): nothing is written; answered with status 0.
    Replay,
    /// Apply this record (rules 2 and 3).
    Apply(Box<TargetRec>),
    /// A clear without an active target (rule 4): nothing is written; answered with status 0.
    ClearNoop,
    /// The version the client saw is not the current one (rule 5): status 5013.
    Conflict,
    /// Not allowed, with the reason: status 5014.
    Rejected(&'static str),
}

/// The target book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetBook {
    keys: BTreeMap<TargetKey, KeyState>,
}

impl TargetBook {
    /// The book of a snapshot.
    pub fn restore(d: TargetsDto) -> Self {
        Self {
            keys: d
                .keys
                .into_iter()
                .map(|k| {
                    (
                        TargetKey {
                            account: k.account,
                            market: k.market,
                            symbol: k.symbol,
                        },
                        KeyState {
                            rev: k.rev,
                            active: k.active,
                            last: k.last,
                            last_expire: k.last_expire,
                        },
                    )
                })
                .collect(),
        }
    }

    /// The book for a snapshot.
    pub fn dto(&self) -> TargetsDto {
        TargetsDto {
            keys: self
                .keys
                .iter()
                .map(|(k, s)| TargetKeyDto {
                    account: k.account,
                    market: k.market,
                    symbol: k.symbol.clone(),
                    rev: s.rev,
                    active: s.active.clone(),
                    last: s.last.clone(),
                    last_expire: s.last_expire,
                })
                .collect(),
        }
    }

    /// State of `key`.
    pub fn get(&self, key: &TargetKey) -> Option<&KeyState> {
        self.keys.get(key)
    }

    /// Every key, in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&TargetKey, &KeyState)> {
        self.keys.iter()
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether no key was ever changed.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Keys of `account`, in key order.
    pub fn keys_of<'a>(&'a self, account: &'a FullAccount) -> impl Iterator<Item = (&'a TargetKey, &'a KeyState)> + 'a {
        let from = TargetKey {
            account: *account,
            market: Market::Fx,
            symbol: String::new(),
        };
        self.keys.range(from..).take_while(move |(k, _)| k.account == *account)
    }

    /// Active targets of `account` on target day `day`.
    pub fn active_count(&self, account: &FullAccount, day: u32) -> usize {
        self.keys_of(account)
            .filter(|(_, s)| s.active.as_ref().is_some_and(|a| a.day == day))
            .count()
    }

    /// Active targets of every account.
    pub fn active_total(&self) -> usize {
        self.keys.values().filter(|s| s.active.is_some()).count()
    }

    /// Keys of `market` whose active target's day is before `day`.
    pub fn expired_before(&self, market: Market, day: u32) -> Vec<TargetKey> {
        self.keys
            .iter()
            .filter(|(k, s)| k.market == market && s.active.as_ref().is_some_and(|a| a.day < day))
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// What to do with `c`: the market, symbol, and amount checks, then the version rules, then
    /// the number of active targets of the account on the target day.
    pub fn decide(&self, c: &Change<'_>, limits: &TargetsSettings) -> Decision {
        let set = c.set;
        if set.market != Market::CnA || classify_symbol(&set.symbol).market() != Some(Market::CnA) {
            return Decision::Rejected(REJECT_MARKET);
        }
        let amount = match set.action {
            TargetAction::Set => Some(from_minor(i64::try_from(set.amount_minor).unwrap_or(i64::MAX), c.dp)),
            TargetAction::Clear => None,
        };
        if amount.is_some_and(|a| a > limits.max_amount) {
            return Decision::Rejected(REJECT_AMOUNT);
        }
        let key = TargetKey::of(set);
        let state = self.keys.get(&key);
        let rev = state.map_or(0, |s| s.rev);
        let action = match set.action {
            TargetAction::Set => TargetChange::Set,
            TargetAction::Clear => TargetChange::Clear,
        };
        let replay = state.and_then(|s| s.last.as_ref()).is_some_and(|l| {
            l.rev == rev
                && l.base_rev == set.base_rev
                && l.action == action
                && l.side == set.side
                && l.amount == amount
                && l.note == set.note
        });
        if replay {
            return Decision::Replay;
        }
        let active = state.and_then(|s| s.active_on(c.market_day));
        let applies = match (active, set.action) {
            (Some(_), _) => set.base_rev == rev,
            (None, TargetAction::Set) => set.base_rev == 0 || set.base_rev == rev,
            (None, TargetAction::Clear) => {
                return Decision::ClearNoop;
            }
        };
        if !applies {
            return Decision::Conflict;
        }
        if set.action == TargetAction::Set {
            let replaces = active.is_some_and(|a| a.day == c.day);
            let others = self
                .active_count(&set.full_account, c.day)
                .saturating_sub(usize::from(replaces));
            if others >= usize::try_from(limits.max_per_account).unwrap_or(usize::MAX) {
                return Decision::Rejected(REJECT_COUNT);
            }
        }
        let day = match set.action {
            TargetAction::Set => c.day,
            TargetAction::Clear => active.map_or(c.day, |a| a.day),
        };
        Decision::Apply(Box::new(TargetRec {
            account: set.full_account,
            market: set.market,
            symbol: set.symbol.clone(),
            ccy: c.ccy,
            day,
            action,
            side: set.side.filter(|_| set.action == TargetAction::Set),
            amount,
            prev_side: active.map(|a| a.side),
            prev_amount: active.map(|a| a.amount),
            rev: rev.saturating_add(1),
            revision: 0,
            base_rev: set.base_rev,
            source: TargetSource::Client,
            session_id: c.session_id,
            request_id: set.request_id,
            note: if set.action == TargetAction::Set {
                set.note.clone()
            } else {
                String::new()
            },
            ts_us: c.ts_us,
            legs: None,
        }))
    }

    /// Apply one record (live and when the WAL is replayed); a record that does not follow the
    /// key's state changes nothing.
    pub fn apply(&mut self, rec: &TargetRec) -> Result<(), String> {
        let key = TargetKey::of_rec(rec);
        let current = self.keys.get(&key).cloned().unwrap_or_default();
        let next = match rec.action {
            TargetChange::Set | TargetChange::Clear | TargetChange::Expire => {
                if rec.rev != current.rev.saturating_add(1) {
                    return Err(format!(
                        "{} of {} {} has version {} after {}",
                        rec.action.as_str(),
                        rec.account,
                        rec.symbol,
                        rec.rev,
                        current.rev
                    ));
                }
                let active = match rec.action {
                    TargetChange::Set => {
                        let (Some(side), Some(amount)) = (rec.side, rec.amount) else {
                            return Err(format!(
                                "set of {} {} without a side and an amount",
                                rec.account, rec.symbol
                            ));
                        };
                        Some(ActiveTarget {
                            day: rec.day,
                            side,
                            amount,
                            ccy: rec.ccy,
                            set_us: rec.ts_us,
                            session_id: rec.session_id,
                            source: rec.source,
                            note: rec.note.clone(),
                            prev_side: rec.prev_side,
                            prev_amount: rec.prev_amount,
                        })
                    }
                    _ => None,
                };
                let last_expire = match rec.action {
                    TargetChange::Expire => Some(LastExpire::of(rec)),
                    _ => current.last_expire,
                };
                KeyState {
                    rev: rec.rev,
                    active,
                    last: Some(LastEvent::of(rec)),
                    last_expire,
                }
            }
            TargetChange::Revise => {
                let Some(le) = current
                    .last_expire
                    .filter(|le| le.rev == rec.rev && rec.revision > le.revision)
                else {
                    return Err(format!(
                        "revision {} of {} {} does not follow the expiry of version {}",
                        rec.revision, rec.account, rec.symbol, rec.rev
                    ));
                };
                KeyState {
                    last_expire: Some(LastExpire {
                        revision: rec.revision,
                        legs: rec.legs,
                        ..le
                    }),
                    ..current
                }
            }
        };
        self.keys.insert(key, next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u32 = 20261106;

    fn acct() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn limits() -> TargetsSettings {
        TargetsSettings {
            enabled: true,
            max_amount: Amount::from_units(10_000_000_000),
            max_per_account: 200,
        }
    }

    fn set_req(symbol: &str, side: Side, amount_minor: u64, base_rev: u32, note: &str) -> TargetSet {
        TargetSet {
            full_account: acct(),
            request_id: 12,
            market: Market::CnA,
            symbol: symbol.into(),
            action: TargetAction::Set,
            side: Some(side),
            amount_minor,
            base_rev,
            note: note.into(),
        }
    }

    fn clear_req(symbol: &str, base_rev: u32) -> TargetSet {
        TargetSet {
            action: TargetAction::Clear,
            side: None,
            amount_minor: 0,
            note: String::new(),
            ..set_req(symbol, Side::Buy, 0, base_rev, "")
        }
    }

    fn change(set: &TargetSet, day: u32) -> Change<'_> {
        Change {
            session_id: 7,
            set,
            day,
            market_day: DAY,
            ccy: Ccy::CNY,
            dp: 2,
            ts_us: 1_000,
        }
    }

    /// Decide and apply when the decision is to apply; returns the decision.
    fn run(book: &mut TargetBook, set: &TargetSet, day: u32) -> Decision {
        let d = book.decide(&change(set, day), &limits());
        if let Decision::Apply(rec) = &d {
            book.apply(rec).unwrap();
        }
        d
    }

    fn key(symbol: &str) -> TargetKey {
        TargetKey::new(acct(), Market::CnA, symbol)
    }

    fn expire(book: &mut TargetBook, symbol: &str) -> TargetRec {
        let s = book.get(&key(symbol)).unwrap().clone();
        let a = s.active.clone().unwrap();
        let rec = TargetRec {
            account: acct(),
            market: Market::CnA,
            symbol: symbol.into(),
            ccy: Ccy::CNY,
            day: a.day,
            action: TargetChange::Expire,
            side: None,
            amount: None,
            prev_side: Some(a.side),
            prev_amount: Some(a.amount),
            rev: s.rev + 1,
            revision: 0,
            base_rev: s.rev,
            source: TargetSource::Rollover,
            session_id: 0,
            request_id: 0,
            note: String::new(),
            ts_us: 2_000,
            legs: Some(TargetLegs {
                day: a.day,
                buy_qty: 1000,
                buy_amt: Amount::from_units(1_705_000),
                ..Default::default()
            }),
        };
        book.apply(&rec).unwrap();
        rec
    }

    #[test]
    fn the_version_rules_in_order() {
        let mut book = TargetBook::default();
        // Rule 3: a new symbol with base_rev 0.
        let first = set_req("600519", Side::Buy, 300_000_000, 0, "分三天建仓");
        let Decision::Apply(rec) = run(&mut book, &first, DAY) else {
            panic!("a new symbol is set");
        };
        assert_eq!(
            (rec.rev, rec.base_rev, rec.action, rec.amount, rec.prev_side),
            (1, 0, TargetChange::Set, Some(Amount::from_units(3_000_000)), None)
        );
        assert_eq!(
            (rec.session_id, rec.request_id, rec.source, rec.day),
            (7, 12, TargetSource::Client, DAY)
        );
        let s = book.get(&key("600519")).unwrap();
        assert_eq!(
            (
                s.rev,
                s.active.as_ref().unwrap().side,
                s.active.as_ref().unwrap().note.as_str()
            ),
            (1, Side::Buy, "分三天建仓")
        );
        // Rule 1: the same change again is a replay, the version stays.
        assert_eq!(run(&mut book, &first, DAY), Decision::Replay);
        assert_eq!(book.get(&key("600519")).unwrap().rev, 1);
        // Rule 5: the same base with other content is a conflict.
        assert_eq!(
            run(&mut book, &set_req("600519", Side::Buy, 400_000_000, 0, ""), DAY),
            Decision::Conflict
        );
        assert_eq!(
            run(
                &mut book,
                &set_req("600519", Side::Sell, 300_000_000, 0, "分三天建仓"),
                DAY
            ),
            Decision::Conflict
        );
        // Rule 2: a change based on the active target's version replaces it.
        let second = set_req("600519", Side::Sell, 50_000_000, 1, "");
        let Decision::Apply(rec) = run(&mut book, &second, DAY) else {
            panic!("the active version is current");
        };
        assert_eq!(
            (rec.rev, rec.prev_side, rec.prev_amount),
            (2, Some(Side::Buy), Some(Amount::from_units(3_000_000)))
        );
        // An older version is a conflict now, and so is the first change resent.
        assert_eq!(run(&mut book, &first, DAY), Decision::Conflict);
        assert_eq!(run(&mut book, &clear_req("600519", 1), DAY), Decision::Conflict);
        // Rule 2 with a clear.
        let Decision::Apply(rec) = run(&mut book, &clear_req("600519", 2), DAY) else {
            panic!("a clear of the current version applies");
        };
        assert_eq!(
            (rec.rev, rec.side, rec.amount, rec.prev_side, rec.day),
            (3, None, None, Some(Side::Sell), DAY)
        );
        assert!(book.get(&key("600519")).unwrap().active.is_none());
        // The clear resent is a replay; any clear without a target succeeds without a record.
        assert_eq!(run(&mut book, &clear_req("600519", 2), DAY), Decision::Replay);
        assert_eq!(run(&mut book, &clear_req("600519", 0), DAY), Decision::ClearNoop);
        assert_eq!(run(&mut book, &clear_req("000001", 0), DAY), Decision::ClearNoop);
        assert_eq!(book.get(&key("600519")).unwrap().rev, 3);
        assert!(
            book.get(&key("000001")).is_none(),
            "nothing is written for a clear without a target"
        );
        // Rule 3: without an active target, base_rev 0 or the row's version sets; another is a conflict.
        assert_eq!(
            run(&mut book, &set_req("600519", Side::Buy, 1_000, 2, ""), DAY),
            Decision::Conflict
        );
        assert!(matches!(
            run(&mut book, &set_req("600519", Side::Buy, 1_000, 3, ""), DAY),
            Decision::Apply(_)
        ));
        assert_eq!(book.get(&key("600519")).unwrap().rev, 4);
        assert!(matches!(
            run(&mut book, &clear_req("600519", 4), DAY),
            Decision::Apply(_)
        ));
        assert!(matches!(
            run(&mut book, &set_req("600519", Side::Buy, 2_000, 0, ""), DAY),
            Decision::Apply(_)
        ));
        assert_eq!(book.get(&key("600519")).unwrap().rev, 6);
    }

    #[test]
    fn versions_keep_rising_across_days_and_revisions_keep_them() {
        let mut book = TargetBook::default();
        run(&mut book, &set_req("600519", Side::Buy, 100_000, 0, ""), DAY);
        let exp = expire(&mut book, "600519");
        let s = book.get(&key("600519")).unwrap();
        let ended = LastExpire {
            rev: 2,
            day: DAY,
            revision: 0,
            side: Some(Side::Buy),
            amount: Some(Amount::from_units(1_000)),
            ccy: Some(Ccy::CNY),
            legs: exp.legs,
        };
        assert_eq!((s.rev, s.active.is_none(), s.last_expire), (2, true, Some(ended)));
        assert_eq!(s.last.as_ref().unwrap().source, TargetSource::Rollover);
        // A revision keeps the version and the last event; only its number and totals move.
        let legs = TargetLegs {
            day: DAY,
            buy_qty: 1100,
            buy_amt: Amount::from_units(1_875_500),
            ..TargetLegs::default()
        };
        let revise = TargetRec {
            action: TargetChange::Revise,
            revision: 1,
            ts_us: 3_000,
            legs: Some(legs),
            ..exp.clone()
        };
        book.apply(&revise).unwrap();
        let s = book.get(&key("600519")).unwrap();
        assert_eq!(
            (s.rev, s.last_expire.unwrap().revision, s.last.as_ref().unwrap().action),
            (2, 1, TargetChange::Expire)
        );
        assert_eq!(
            s.last_expire,
            Some(LastExpire {
                revision: 1,
                legs: Some(legs),
                ..ended
            })
        );
        assert!(book.apply(&revise).is_err(), "a revision is written once");
        assert!(
            book.apply(&TargetRec {
                rev: 1,
                revision: 2,
                ..revise.clone()
            })
            .is_err(),
            "of the last expiry only"
        );
        // The next day the key starts from its version: base_rev 0 or 2 sets, version 3.
        let set = set_req("600519", Side::Sell, 100, 2, "");
        let next = Change {
            market_day: 20261109,
            ..change(&set, 20261109)
        };
        let Decision::Apply(rec) = book.decide(&next, &limits()) else {
            panic!("the version of the row applies");
        };
        assert_eq!((rec.rev, rec.prev_side), (3, None));
        book.apply(&rec).unwrap();
        // Records out of order change nothing.
        let before = book.clone();
        assert!(book.apply(&rec).is_err());
        assert!(book
            .apply(&TargetRec {
                side: None,
                rev: 4,
                ..(*rec).clone()
            })
            .is_err());
        assert_eq!(book, before);
    }

    #[test]
    fn a_target_of_an_earlier_day_no_longer_counts() {
        let mut book = TargetBook::default();
        run(&mut book, &set_req("600519", Side::Buy, 100_000, 0, ""), DAY);
        assert_eq!(book.expired_before(Market::CnA, 20261109), vec![key("600519")]);
        assert!(book.expired_before(Market::CnA, DAY).is_empty());
        assert!(book.expired_before(Market::Fx, 20261109).is_empty());
        // On the next trading day the old target is not active: base_rev 0 sets, a clear is a no-op.
        let set = set_req("600519", Side::Sell, 5_000, 0, "");
        let next = Change {
            market_day: 20261109,
            ..change(&set, 20261109)
        };
        assert!(matches!(book.decide(&next, &limits()), Decision::Apply(r) if r.prev_side.is_none() && r.rev == 2));
        let clear = clear_req("600519", 0);
        assert_eq!(
            book.decide(
                &Change {
                    market_day: 20261109,
                    ..change(&clear, 20261109)
                },
                &limits()
            ),
            Decision::ClearNoop
        );
    }

    #[test]
    fn markets_amounts_and_counts_are_limited() {
        let mut book = TargetBook::default();
        let fx = TargetSet {
            market: Market::Fx,
            symbol: "USDJPY".into(),
            ..set_req("600519", Side::Buy, 1, 0, "")
        };
        assert_eq!(run(&mut book, &fx, DAY), Decision::Rejected(REJECT_MARKET));
        assert_eq!(
            run(&mut book, &set_req("USDJPY", Side::Buy, 1, 0, ""), DAY),
            Decision::Rejected(REJECT_MARKET),
            "an A-share target needs an A-share code"
        );
        // 10,000,000,000.00 is the largest amount.
        assert!(matches!(
            run(&mut book, &set_req("600519", Side::Buy, 1_000_000_000_000, 0, ""), DAY),
            Decision::Apply(_)
        ));
        assert_eq!(
            run(&mut book, &set_req("000001", Side::Buy, 1_000_000_000_001, 0, ""), DAY),
            Decision::Rejected(REJECT_AMOUNT)
        );
        assert_eq!(
            run(&mut book, &set_req("000001", Side::Buy, u64::MAX, 0, ""), DAY),
            Decision::Rejected(REJECT_AMOUNT)
        );
        // Two active targets per account and target day.
        let two = TargetsSettings {
            max_per_account: 2,
            ..limits()
        };
        let decide = |book: &mut TargetBook, set: &TargetSet, day: u32| {
            let d = book.decide(&change(set, day), &two);
            if let Decision::Apply(r) = &d {
                book.apply(r).unwrap();
            }
            d
        };
        assert!(matches!(
            decide(&mut book, &set_req("000001", Side::Buy, 100, 0, ""), DAY),
            Decision::Apply(_)
        ));
        assert_eq!(
            decide(&mut book, &set_req("000002", Side::Buy, 100, 0, ""), DAY),
            Decision::Rejected(REJECT_COUNT)
        );
        // Replacing a target of the day does not add one; another day has its own count.
        assert!(matches!(
            decide(&mut book, &set_req("000001", Side::Sell, 100, 1, ""), DAY),
            Decision::Apply(_)
        ));
        assert!(matches!(
            decide(&mut book, &set_req("000002", Side::Buy, 100, 0, ""), 20261109),
            Decision::Apply(_)
        ));
        assert_eq!(book.active_count(&acct(), DAY), 2);
        assert_eq!(book.active_count(&acct(), 20261109), 1);
        // Moving a target to another day counts there.
        assert!(matches!(
            decide(&mut book, &set_req("600519", Side::Sell, 100, 1, ""), 20261109),
            Decision::Apply(_)
        ));
        assert_eq!(
            decide(&mut book, &set_req("000001", Side::Sell, 100, 2, ""), 20261109),
            Decision::Rejected(REJECT_COUNT)
        );
        // Clears are never counted, and other accounts have their own.
        assert!(matches!(
            decide(&mut book, &clear_req("000002", 1), DAY),
            Decision::Apply(_)
        ));
        let other = TargetSet {
            full_account: "A0010000002".parse().unwrap(),
            ..set_req("000003", Side::Buy, 100, 0, "")
        };
        assert!(matches!(decide(&mut book, &other, DAY), Decision::Apply(_)));
        assert_eq!((book.active_total(), book.len()), (3, 4));
    }

    #[test]
    fn the_book_survives_its_snapshot_form() {
        let mut book = TargetBook::default();
        run(
            &mut book,
            &set_req("600519", Side::Buy, 300_000_000, 0, "分三天建仓"),
            DAY,
        );
        run(&mut book, &set_req("000001", Side::Sell, 100, 0, ""), DAY);
        expire(&mut book, "000001");
        let other = TargetSet {
            full_account: "B0020000003".parse().unwrap(),
            ..set_req("600000", Side::Buy, 100, 0, "")
        };
        run(&mut book, &other, DAY);
        let json = serde_json::to_value(book.dto()).unwrap();
        assert_eq!(json["keys"][0]["symbol"], "000001");
        assert_eq!(json["keys"][1]["active"]["side"], "buy");
        assert_eq!(json["keys"][1]["active"]["amount"], "3000000");
        assert_eq!(json["keys"][1]["last"]["action"], "set");
        assert_eq!(json["keys"][0]["last_expire"]["rev"], 2);
        let again = TargetBook::restore(serde_json::from_value(json).unwrap());
        assert_eq!(again, book);
        assert_eq!(again.keys_of(&acct()).count(), 2);
        assert_eq!(again.keys_of(&"B0020000003".parse().unwrap()).count(), 1);
        assert_eq!(again.keys_of(&"A0010000002".parse().unwrap()).count(), 0);
        assert!(TargetBook::restore(TargetsDto::default()).is_empty());
    }
}
